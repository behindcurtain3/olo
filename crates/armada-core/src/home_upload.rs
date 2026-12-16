//! Receive a person's File Manager upload on FILES. The manifest and conflict
//! choice come before staging. TAKEN is the batch's permission to publish.

use std::collections::{HashMap, HashSet};
use std::ffi::{CStr, CString, OsStr};
use std::fs::{self, File, OpenOptions};
use std::io::{self, BufRead, BufReader, Read, Write};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};

use olo_armada_proto::files::{self, FileAnswer, home_upload as wire};
use olo_armada_proto::new_id;
use serde::{Deserialize, Serialize};

use super::{ArmadaEngine, Found, Home, open_at, stat_at, stat_of};

const STAGE_PREFIX: &str = ".olo-upload-";
const RECOVERY_DIR: &str = "home-uploads";
const MAX_RECORD: u64 = 64 * 1024 * 1024;

pub(super) fn staging_name(name: &[u8]) -> bool {
    name.strip_prefix(STAGE_PREFIX.as_bytes()).is_some_and(|id| id.len() == 36 && uuid_bytes(id))
}

fn uuid_bytes(id: &[u8]) -> bool {
    id.iter().enumerate().all(|(index, byte)| match index {
        8 | 13 | 18 | 23 => *byte == b'-',
        _ => byte.is_ascii_hexdigit(),
    })
}

#[derive(Debug)]
struct Refusal {
    code: &'static str,
    error: String,
}

impl Refusal {
    fn new(code: &'static str, error: impl Into<String>) -> Self {
        Self { code, error: error.into() }
    }
}

impl From<io::Error> for Refusal {
    fn from(error: io::Error) -> Self {
        Self::new("upload_failed", format!("The host couldn’t finish the upload. {error}"))
    }
}

fn frame<T: serde::de::DeserializeOwned>(reader: &mut impl BufRead) -> Result<T, Refusal> {
    let mut line = Vec::new();
    reader.take(wire::MAX_FRAME as u64 + 1).read_until(b'\n', &mut line)?;
    if line.len() > wire::MAX_FRAME {
        return Err(Refusal::new("upload_frame", "An upload record is too long. Shorten its folder or file names."));
    }
    if !line.ends_with(b"\n") {
        return Err(io::Error::from(io::ErrorKind::UnexpectedEof).into());
    }
    serde_json::from_slice(&line).map_err(|_| Refusal::new("upload_frame", "The host couldn’t read an upload record. Start the upload again."))
}

fn say(out: &mut UnixStream, reply: &wire::Reply) -> io::Result<()> {
    write_record(out, reply)
}

pub(crate) fn serve(engine: &ArmadaEngine, dir: &str, reader: &mut BufReader<UnixStream>, out: &mut UnixStream) -> Option<FileAnswer> {
    let home = match Home::open(&engine.home_dir) {
        Ok(home) => home,
        Err(e) => return Some(FileAnswer::refused("no_home", format!("This host’s home can’t be opened: {e}"))),
    };
    let dest = match home.find(dir, true) {
        Ok(dest) if dest.is_folder() => dest,
        Ok(_) => return Some(FileAnswer::refused("not_a_folder", "Choose a folder to upload into.")),
        Err(why) => return Some(FileAnswer::refused(why.code(), why.said(dir))),
    };
    if serde_json::to_writer(&mut *out, &FileAnswer::go_on()).is_err() || out.write_all(b"\n").is_err() {
        return None;
    }
    recover(engine);
    if let Err(why) = upload(engine, &home, dir, &dest, reader, out) {
        let _ = say(out, &wire::Reply::Refused { code: why.code.into(), error: why.error });
    }
    None
}

fn manifest(reader: &mut impl BufRead) -> Result<(Vec<wire::Entry>, Vec<usize>), Refusal> {
    let mut entries = Vec::new();
    let mut roots = Vec::new();
    let mut within_root = HashMap::new();
    let mut bounds = wire::Bounds::default();
    loop {
        match frame(reader)? {
            wire::Ask::Entry(entry) => {
                bounds.add(&entry).map_err(|why| Refusal::new("upload_limit", why))?;
                if let Some(split) = entry.path.iter().rposition(|&b| b == b'/') {
                    if roots.len().checked_sub(1) != Some(entry.root) || within_root.get(&entry.path[..split]) != Some(&true) {
                        return Err(Refusal::new("upload_manifest", "An upload entry has no parent folder. Choose the files again."));
                    }
                } else {
                    if entry.root != roots.len() {
                        return Err(Refusal::new("upload_manifest", "The upload lists its roots out of order. Choose the files again."));
                    }
                    roots.push(entries.len());
                    within_root.clear();
                }
                if entry.path.split(|&b| b == b'/').any(staging_name) || within_root.insert(entry.path.clone(), entry.kind == wire::Kind::Folder).is_some() {
                    return Err(Refusal::new("upload_manifest", "The upload contains a repeated or reserved name. Rename the item and try again."));
                }
                entries.push(entry);
            }
            wire::Ask::EndManifest => return Ok((entries, roots)),
            _ => return Err(Refusal::new("upload_manifest", "The host expected the list of files to upload. Start the upload again.")),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
struct Identity {
    dev: u64,
    ino: u64,
    kind: u32,
}

impl Identity {
    fn of(st: libc::stat) -> Self {
        Self { dev: st.st_dev, ino: st.st_ino, kind: st.st_mode & libc::S_IFMT }
    }
}

/// Keep the identity and modification stamp that the person was asked about.
struct Existing(libc::stat);

impl Existing {
    fn unchanged(&self, st: libc::stat) -> bool {
        Identity::of(self.0) == Identity::of(st) && (self.0.st_ctime, self.0.st_ctime_nsec) == (st.st_ctime, st.st_ctime_nsec)
    }
}

struct Conflict {
    replace: Option<Existing>,
}

#[derive(Clone, Serialize, Deserialize)]
struct StageName {
    name: String,
    identity: Identity,
}

struct Root {
    final_name: CString,
    replace: Option<Existing>,
    stage: StageName,
    published: bool,
}

fn lookup(dir: &Found, name: &CStr) -> io::Result<Option<libc::stat>> {
    match stat_at(dir.fd.as_raw_fd(), name) {
        Ok(st) => Ok(Some(st)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

fn name_c(name: &[u8]) -> io::Result<CString> {
    CString::new(name).map_err(|_| io::ErrorKind::InvalidInput.into())
}

fn same_at(dir: &Found, name: &CStr, identity: Identity) -> bool {
    lookup(dir, name).is_ok_and(|st| st.is_some_and(|st| Identity::of(st) == identity))
}

fn rename(dir: i32, from: &CStr, to: &CStr, flags: u32) -> io::Result<()> {
    // SAFETY: the descriptor and the two single component names are held.
    if unsafe { libc::renameat2(dir, from.as_ptr(), dir, to.as_ptr(), flags) } == 0 { Ok(()) } else { Err(io::Error::last_os_error()) }
}

fn mkdir(dir: i32, name: &CStr) -> io::Result<()> {
    // SAFETY: the descriptor and the name are held.
    if unsafe { libc::mkdirat(dir, name.as_ptr(), 0o777) } == 0 { Ok(()) } else { Err(io::Error::last_os_error()) }
}

fn make_file(dir: i32, name: &CStr, executable: u32) -> io::Result<File> {
    // SAFETY: the descriptor is held. Exclusivity applies to the final component.
    let fd = unsafe { libc::openat(dir, name.as_ptr(), libc::O_WRONLY | libc::O_CLOEXEC | libc::O_EXCL | libc::O_CREAT | libc::O_NOFOLLOW, 0o666 | executable) };
    if fd < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: fd has just been opened and belongs to this file.
    Ok(unsafe { File::from_raw_fd(fd) })
}

fn stage(dir: &Found, kind: &wire::Kind) -> io::Result<StageName> {
    let name = format!("{STAGE_PREFIX}{}", new_id());
    let c = name_c(name.as_bytes())?;
    let fd = dir.fd.as_raw_fd();
    let st = match kind {
        wire::Kind::Folder => {
            mkdir(fd, &c)?;
            stat_at(fd, &c)?
        }
        wire::Kind::File { executable, .. } => {
            let file = make_file(fd, &c, *executable)?;
            stat_of(file.as_raw_fd())?
        }
    };
    Ok(StageName { name, identity: Identity::of(st) })
}

fn walk_staged(dir: &Found, root: &Root, path: &[u8]) -> io::Result<(OwnedFd, CString)> {
    let source = name_c(root.stage.name.as_bytes())?;
    let mut parent = open_at(dir.fd.as_raw_fd(), &source, libc::O_PATH | libc::O_DIRECTORY)?;
    if Identity::of(stat_of(parent.as_raw_fd())?) != root.stage.identity {
        return Err(io::Error::other("The upload’s temporary folder changed."));
    }
    let mut parts = path.split(|&b| b == b'/').skip(1).peekable();
    while let Some(part) = parts.next() {
        let name = name_c(part)?;
        if parts.peek().is_none() {
            return Ok((parent, name));
        }
        parent = open_at(parent.as_raw_fd(), &name, libc::O_PATH | libc::O_DIRECTORY)?;
    }
    Err(io::ErrorKind::InvalidInput.into())
}

fn receive(reader: &mut BufReader<UnixStream>, file: &mut File, size: u64) -> Result<(), Refusal> {
    let digest = super::super::files::receive_bytes(reader, file, size).map_err(|why| Refusal::new("short", why))?;
    match frame(reader)? {
        wire::Ask::Digest { sha256 } if sha256 == digest => Ok(()),
        _ => Err(Refusal::new("bad_digest", "A file’s SHA-256 did not match. Start the upload again.")),
    }
}

fn take_entry(dest: &Found, root: &Root, entry: &wire::Entry, reader: &mut BufReader<UnixStream>) -> Result<(), Refusal> {
    if !entry.path.contains(&b'/') {
        if let wire::Kind::File { size, .. } = entry.kind {
            let name = name_c(root.stage.name.as_bytes())?;
            let held = open_at(dest.fd.as_raw_fd(), &name, libc::O_PATH)?;
            if Identity::of(stat_of(held.as_raw_fd())?) != root.stage.identity {
                return Err(io::Error::other("The upload’s temporary file changed.").into());
            }
            let mut file = OpenOptions::new().write(true).open(held_path(held.as_raw_fd()))?;
            receive(reader, &mut file, size)?;
        }
        return Ok(());
    }
    let (parent, name) = walk_staged(dest, root, &entry.path)?;
    let fd = parent.as_raw_fd();
    match entry.kind {
        wire::Kind::Folder => mkdir(fd, &name)?,
        wire::Kind::File { size, executable } => {
            let partial = name_c(format!("{STAGE_PREFIX}{}", new_id()).as_bytes())?;
            let mut file = make_file(fd, &partial, executable)?;
            receive(reader, &mut file, size)?;
            rename(fd, &partial, &name, libc::RENAME_NOREPLACE)?;
        }
    }
    Ok(())
}

fn numbered(name: &[u8], n: u32) -> Vec<u8> {
    if let Ok(name) = std::str::from_utf8(name) {
        return files::numbered(name, n).into_bytes();
    }
    let suffix = format!(" {n}");
    let max = wire::MAX_NAME - suffix.len();
    let extension = name.iter().rposition(|&b| b == b'.').filter(|&i| i > 0 && name.len() - i < max / 2).unwrap_or(name.len());
    let (stem, ext) = name.split_at(extension);
    [&stem[..stem.len().min(max - ext.len())], suffix.as_bytes(), ext].concat()
}

fn keep_both(dest: &Found, name: &[u8], used: &HashSet<Vec<u8>>, originals: &HashSet<&[u8]>) -> io::Result<CString> {
    for n in 2..=100_001 {
        let next = numbered(name, n);
        if used.contains(&next) || originals.contains(next.as_slice()) {
            continue;
        }
        let next = name_c(&next)?;
        if lookup(dest, &next)?.is_none() {
            return Ok(next);
        }
    }
    Err(io::Error::other("No numbered name is available. Rename the conflicting item and try again."))
}

fn room_for<'a>(engine: &'a ArmadaEngine, dest: &Found, size: u64) -> Result<super::super::files::Held<'a>, Refusal> {
    // SAFETY: the kernel fills this buffer using a descriptor we hold.
    let mut fs: libc::statvfs = unsafe { std::mem::zeroed() };
    if unsafe { libc::fstatvfs(dest.fd.as_raw_fd(), &mut fs) } != 0 {
        return Err(io::Error::last_os_error().into());
    }
    let free = fs.f_bavail.saturating_mul(fs.f_frsize);
    engine.files.hold(format!("home-upload:{}", dest.st.st_dev), wire::ROOM_KEPT, size, free).map_err(|_| {
        Refusal::new(
            "disk_full",
            format!(
                "This upload needs {}. The destination has {} free and keeps {} free. Free some space or wait for another upload to finish.",
                files::size_said(size),
                files::size_said(free),
                files::size_said(wire::ROOM_KEPT)
            ),
        )
    })
}

fn check_dest(home: &Home, dir: &str, dest: &Found) -> Result<(), Refusal> {
    if home.find(dir, true).is_ok_and(|now| Identity::of(now.st) == Identity::of(dest.st)) {
        return Ok(());
    }
    Err(Refusal::new("upload_moved", "The destination folder changed. Open it and start the upload again."))
}

fn upload(engine: &ArmadaEngine, home: &Home, dir: &str, dest: &Found, reader: &mut BufReader<UnixStream>, out: &mut UnixStream) -> Result<(), Refusal> {
    let (entries, roots) = manifest(reader)?;
    let mut originals = HashSet::new();
    let mut conflicts = Vec::with_capacity(roots.len());
    for (root, &offset) in roots.iter().enumerate() {
        let entry = &entries[offset];
        let old = lookup(dest, &name_c(&entry.path)?)?;
        let duplicate = !originals.insert(entry.path.as_slice());
        let conflict = if duplicate || old.is_some() {
            let replace = old.filter(|st| !duplicate && st.st_mode & libc::S_IFMT == libc::S_IFREG && matches!(entry.kind, wire::Kind::File { .. })).map(Existing);
            say(out, &wire::Reply::Conflict { root, replaceable: replace.is_some() })?;
            Some(Conflict { replace })
        } else {
            None
        };
        conflicts.push(conflict);
    }
    say(out, &wire::Reply::EndConflicts)?;
    // A person may take longer than a transfer's stall limit to answer.
    // A closed stream still wakes this read.
    out.set_read_timeout(None)?;
    let decision = frame(reader);
    out.set_read_timeout(Some(super::super::files::STALL))?;
    let wire::Ask::Choice { choice } = decision? else {
        return Err(Refusal::new("upload_choice", "The host expected a choice for the upload. Start the upload again."));
    };
    if choice == wire::Choice::Stop {
        return Ok(());
    }
    let mut used = HashSet::new();
    let mut chosen = Vec::with_capacity(roots.len());
    for (&offset, conflict) in roots.iter().zip(conflicts) {
        let entry = &entries[offset];
        let selected = match (conflict, choice) {
            (None, _) => Some((name_c(&entry.path)?, None)),
            (Some(_), wire::Choice::KeepBoth) => Some((keep_both(dest, &entry.path, &used, &originals)?, None)),
            (Some(Conflict { replace: Some(old) }), wire::Choice::Replace) => Some((name_c(&entry.path)?, Some(old))),
            _ => None,
        };
        if let Some((name, _)) = &selected {
            used.insert(name.to_bytes().to_vec());
        }
        chosen.push(selected);
    }
    let bytes = entries
        .iter()
        .filter_map(|entry| match entry.kind {
            wire::Kind::File { size, .. } if chosen[entry.root].is_some() => Some(size),
            _ => None,
        })
        .sum();
    check_dest(home, dir, dest)?;
    let uploads_any = chosen.iter().any(Option::is_some);
    let _room = uploads_any.then(|| room_for(engine, dest, bytes)).transpose()?;
    let record = uploads_any.then(|| Recovery::start(engine, dest)).transpose()?;
    let mut batch = Batch { dest, roots: Vec::with_capacity(roots.len()), record, committed: false };
    for (root, (selected, &offset)) in chosen.into_iter().zip(&roots).enumerate() {
        let item = selected
            .map(|(final_name, replace)| {
                let stage = stage(dest, &entries[offset].kind)?;
                Ok::<Root, io::Error>(Root { final_name, replace, stage, published: false })
            })
            .transpose()?;
        batch.roots.push(item);
        if let Some(item) = &batch.roots[root] {
            if let Some(record) = &mut batch.record {
                record.add(&item.stage)?;
            }
            say(out, &wire::Reply::Take { root, name: item.final_name.to_bytes().to_vec() })?;
        }
    }
    if let Some(record) = &batch.record {
        record.file.sync_all()?;
    }
    say(out, &wire::Reply::Ready)?;
    for entry in &entries {
        if let Some(root) = &batch.roots[entry.root] {
            take_entry(dest, root, entry, reader)?;
        }
    }
    say(out, &wire::Reply::Prepared)?;
    let mut taken = String::new();
    reader.take(64).read_line(&mut taken)?;
    if taken.strip_suffix('\n') != Some(files::TAKEN) {
        return Ok(());
    }
    check_dest(home, dir, dest)?;
    batch.publish()?;
    drop(batch);
    say(out, &wire::Reply::Committed)?;
    Ok(())
}

struct Batch<'a> {
    dest: &'a Found,
    roots: Vec<Option<Root>>,
    record: Option<Recovery>,
    committed: bool,
}

impl Batch<'_> {
    fn publish(&mut self) -> Result<(), Refusal> {
        let fd = self.dest.fd.as_raw_fd();
        let result = (|| {
            for root in self.roots.iter_mut().flatten() {
                let part = name_c(root.stage.name.as_bytes())?;
                if !same_at(self.dest, &part, root.stage.identity) {
                    return Err(io::Error::other("A temporary upload item changed."));
                }
                if let Some(old) = &root.replace {
                    if !lookup(self.dest, &root.final_name)?.is_some_and(|st| old.unchanged(st)) {
                        return Err(io::Error::other("A file chosen for replacement changed. Start the upload again."));
                    }
                    rename(fd, &part, &root.final_name, libc::RENAME_EXCHANGE)?;
                    root.published = true;
                    if !same_at(self.dest, &part, Identity::of(old.0)) {
                        return Err(io::Error::other("A file chosen for replacement changed. Start the upload again."));
                    }
                } else {
                    rename(fd, &part, &root.final_name, libc::RENAME_NOREPLACE)?;
                    root.published = true;
                }
            }
            Ok(())
        })();
        if let Err(error) = result {
            self.rollback()?;
            let error = if error.kind() == io::ErrorKind::AlreadyExists { "A name was taken during the upload. Start the upload again to choose what to do.".into() } else { error.to_string() };
            return Err(Refusal::new("upload_publication", error));
        }
        self.committed = true;
        Ok(())
    }

    fn rollback(&mut self) -> Result<(), Refusal> {
        let fd = self.dest.fd.as_raw_fd();
        let mut left = Vec::new();
        for root in self.roots.iter_mut().flatten().rev().filter(|root| root.published) {
            let part = name_c(root.stage.name.as_bytes())?;
            let flags = if root.replace.is_some() { libc::RENAME_EXCHANGE } else { libc::RENAME_NOREPLACE };
            if !same_at(self.dest, &root.final_name, root.stage.identity) || rename(fd, &root.final_name, &part, flags).is_err() {
                left.push(root.final_name.to_string_lossy());
            } else {
                root.published = false;
            }
        }
        if left.is_empty() {
            Ok(())
        } else {
            // The account changed these entries from outside Armada while
            // committing. Keep any saved original instead of guessing at it.
            Err(Refusal::new("upload_rollback", format!("The destination changed during the upload. Check these names on the host: {}.", left.join(", "))))
        }
    }
}

impl Drop for Batch<'_> {
    fn drop(&mut self) {
        let mut cleaned = true;
        for root in self.roots.iter().flatten() {
            let stage = &root.stage;
            if root.published {
                if !self.committed {
                    cleaned = false;
                } else if let Some(old) = &root.replace {
                    cleaned &= remove_stage(self.dest, &StageName { name: stage.name.clone(), identity: Identity::of(old.0) }).is_ok();
                }
            } else {
                cleaned &= remove_stage(self.dest, stage).is_ok();
            }
        }
        if cleaned && let Some(record) = &self.record {
            let _ = fs::remove_file(&record.path);
        }
    }
}

fn held_path(fd: i32) -> PathBuf {
    PathBuf::from(format!("/proc/self/fd/{fd}"))
}

fn remove_stage(dest: &Found, stage: &StageName) -> io::Result<()> {
    if !staging_name(stage.name.as_bytes()) || !lookup(dest, &name_c(stage.name.as_bytes())?)?.is_some_and(|st| Identity::of(st) == stage.identity) {
        return Ok(());
    }
    let path = held_path(dest.fd.as_raw_fd()).join(&stage.name);
    if stage.identity.kind == libc::S_IFDIR { fs::remove_dir_all(path) } else { fs::remove_file(path) }
}

#[derive(Serialize, Deserialize)]
struct Recorded {
    /// The actual path from home, with every link resolved before staging.
    dest: Vec<u8>,
    identity: Identity,
}

struct Recovery {
    path: PathBuf,
    file: File,
}

fn record_dir(engine: &ArmadaEngine) -> io::Result<PathBuf> {
    let path = engine.state_dir.join(RECOVERY_DIR);
    match fs::DirBuilder::new().mode(0o700).create(&path) {
        Ok(()) => {}
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists && fs::symlink_metadata(&path)?.is_dir() => {}
        Err(e) => return Err(e),
    }
    Ok(path)
}

fn lock(file: &File) -> io::Result<()> {
    // SAFETY: file holds the descriptor for the lifetime of the lock.
    if unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } == 0 { Ok(()) } else { Err(io::Error::last_os_error()) }
}

impl Recovery {
    fn start(engine: &ArmadaEngine, dest: &Found) -> io::Result<Self> {
        let path = record_dir(engine)?.join(format!("{}.json", new_id()));
        let mut file = OpenOptions::new().write(true).create_new(true).mode(0o600).open(&path)?;
        let record = Recorded { dest: dest.parts.iter().map(|s| s.as_bytes()).collect::<Vec<_>>().join(&b'/'), identity: Identity::of(dest.st) };
        let result = (|| {
            lock(&file)?;
            // A sweep can take the lock before a newly created record's
            // writer. Never stage through a descriptor it already unlinked.
            if stat_of(file.as_raw_fd())?.st_nlink == 0 {
                return Err(io::ErrorKind::NotFound.into());
            }
            write_record(&mut file, &record)
        })();
        if result.is_err() {
            let _ = fs::remove_file(&path);
        }
        result?;
        Ok(Self { path, file })
    }

    fn add(&mut self, stage: &StageName) -> io::Result<()> {
        write_record(&mut self.file, stage)
    }
}

fn write_record(out: &mut impl Write, value: &impl Serialize) -> io::Result<()> {
    let mut line = serde_json::to_vec(value)?;
    line.push(b'\n');
    out.write_all(&line)
}

/// Visit the daemon's upload records on startup and before another upload.
/// The lock excludes every live batch, including one served by the previous
/// daemon during an upgrade. Never search the account's home for temp names.
pub(crate) fn recover(engine: &ArmadaEngine) {
    let Ok(directory) = super::super::runs::HeldDir::open(&engine.state_dir.join(RECOVERY_DIR)) else { return };
    let Ok(records) = fs::read_dir(held_path(directory.0.as_raw_fd())) else { return };
    let Ok(home) = Home::open(&engine.home_dir) else { return };
    for entry in records.flatten() {
        let path = entry.path();
        if path.extension() != Some(OsStr::new("json")) || !entry.file_type().is_ok_and(|kind| kind.is_file()) {
            continue;
        }
        if let Err(error) = recover_one(&home, &path) {
            tracing::warn!(%error, "couldn’t recover a File Manager upload");
        }
    }
}

fn recover_one(home: &Home, path: &Path) -> io::Result<()> {
    let file = OpenOptions::new().read(true).custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK).open(path)?;
    if !file.metadata()?.is_file() || lock(&file).is_err() {
        return Ok(());
    }
    let mut from = BufReader::new((&file).take(MAX_RECORD));
    let mut line = Vec::new();
    from.read_until(b'\n', &mut line)?;
    if line.ends_with(b"\n") {
        let record: Recorded = serde_json::from_slice(&line)?;
        let found = home.find_bytes(&record.dest, false);
        if let Ok(dest) = found
            && dest.is_folder()
            && Identity::of(dest.st) == record.identity
        {
            loop {
                line.clear();
                from.read_until(b'\n', &mut line)?;
                if !line.ends_with(b"\n") {
                    break;
                }
                // All complete records survive a daemon dying while
                // appending its last (still empty) temporary item.
                let stage: StageName = serde_json::from_slice(&line)?;
                remove_stage(&dest, &stage)?;
            }
        }
    }
    fs::remove_file(path)
}

#[cfg(test)]
mod tests {
    use std::net::Shutdown;
    use std::os::unix::fs::{MetadataExt, symlink};
    use std::sync::Arc;
    use std::time::Duration;

    use olo_armada_proto::{
        Principal,
        files::{FileAsk, FileHeader},
    };
    use sha2::{Digest, Sha256};

    use super::*;
    use crate::engine::files::tests::{add, agent, names};

    const HANG_GUARD: Duration = Duration::from_secs(60);
    const INBOX: &str = "Inbox";

    struct Client {
        to: UnixStream,
        from: BufReader<UnixStream>,
    }

    impl Client {
        fn connect(engine: &Arc<ArmadaEngine>, principal: Principal, dir: &str) -> (Self, FileAnswer) {
            let (app, daemon) = UnixStream::pair().unwrap();
            app.set_read_timeout(Some(HANG_GUARD)).unwrap();
            app.set_write_timeout(Some(HANG_GUARD)).unwrap();
            let engine = engine.clone();
            std::thread::spawn(move || {
                let people = principal == Principal::Operator;
                crate::endpoints::serve_rpc(&engine, daemon, principal, people);
            });
            let mut to = app.try_clone().unwrap();
            let ask = FileHeader { ask: FileAsk::HomePut { dir: dir.into() }, user: None };
            writeln!(to, "{} {}", files::FILES_HEADER, serde_json::to_string(&ask).unwrap()).unwrap();
            let mut from = BufReader::new(app);
            let first = frame(&mut from).unwrap();
            (Self { to, from }, first)
        }

        fn start(engine: &Arc<ArmadaEngine>) -> Self {
            let (client, answer) = Self::connect(engine, Principal::Operator, INBOX);
            assert!(answer.ok, "{answer:?}");
            client
        }

        fn ask(&mut self, ask: wire::Ask) {
            serde_json::to_writer(&mut self.to, &ask).unwrap();
            self.to.write_all(b"\n").unwrap();
        }

        fn reply(&mut self) -> wire::Reply {
            frame(&mut self.from).unwrap()
        }

        fn manifest(&mut self, entries: Vec<wire::Entry>) -> Vec<(usize, bool)> {
            for entry in entries {
                self.ask(wire::Ask::Entry(entry));
            }
            self.ask(wire::Ask::EndManifest);
            let mut conflicts = Vec::new();
            loop {
                match self.reply() {
                    wire::Reply::Conflict { root, replaceable } => conflicts.push((root, replaceable)),
                    wire::Reply::EndConflicts => return conflicts,
                    other => panic!("expected conflicts, got {other:?}"),
                }
            }
        }

        fn choice(&mut self, choice: wire::Choice) {
            self.ask(wire::Ask::Choice { choice });
        }

        fn ready(&mut self) -> Vec<Vec<u8>> {
            let mut names = Vec::new();
            loop {
                match self.reply() {
                    wire::Reply::Take { name, .. } => names.push(name),
                    wire::Reply::Ready => return names,
                    other => panic!("expected ready, got {other:?}"),
                }
            }
        }

        fn file(&mut self, bytes: &[u8]) {
            self.to.write_all(bytes).unwrap();
            self.ask(wire::Ask::Digest { sha256: files::digest_hex(&Sha256::digest(bytes)) });
        }

        fn prepared(&mut self) {
            assert!(matches!(self.reply(), wire::Reply::Prepared));
        }

        fn taken(&mut self) {
            writeln!(self.to, "{}", files::TAKEN).unwrap();
        }

        fn eof(self) {
            let _ = self.close();
        }

        fn close(mut self) -> Vec<u8> {
            self.to.shutdown(Shutdown::Write).unwrap();
            let mut replied = Vec::new();
            self.from.read_to_end(&mut replied).unwrap();
            replied
        }
    }

    fn fixture() -> (Arc<ArmadaEngine>, crate::engine::tests::TestDir) {
        let dir = crate::engine::tests::short_test_dir("up");
        let run = dir.join("r");
        fs::DirBuilder::new().mode(0o700).recursive(true).create(&run).unwrap();
        fs::create_dir_all(dir.join("home").join(INBOX)).unwrap();
        let engine = ArmadaEngine::open_in(dir.join("state"), dir.join("d.sock"), dir.join("home"), "dana".into(), run).unwrap();
        engine.db.upsert_tree(&serde_json::from_value(serde_json::json!({ "tree_id": "t", "name": "Work", "root_cwd": "/srv/t" })).unwrap()).unwrap();
        (engine, dir)
    }

    fn file(root: usize, path: impl AsRef<[u8]>, bytes: &[u8]) -> wire::Entry {
        wire::Entry { root, path: path.as_ref().to_vec(), kind: wire::Kind::File { size: bytes.len() as u64, executable: 0 } }
    }

    fn folder(root: usize, path: &[u8]) -> wire::Entry {
        wire::Entry { root, path: path.to_vec(), kind: wire::Kind::Folder }
    }

    #[test]
    fn upload_refuses_a_destination_through_a_link_out_of_home() {
        let (engine, dir) = fixture();
        let outside = dir.join("outside");
        fs::create_dir(&outside).unwrap();
        symlink(&outside, engine.home_dir.join("out")).unwrap();
        let (client, answer) = Client::connect(&engine, Principal::Operator, "out");
        assert_eq!(answer.code.as_deref(), Some("outside_home"));
        client.eof();
        assert!(names(&outside).is_empty());
    }

    #[test]
    fn upload_refuses_an_agents_socket() {
        let (engine, _dir) = fixture();
        add(&engine, "lead", None);
        let (client, answer) = Client::connect(&engine, agent(&engine, "lead"), INBOX);
        assert!(!answer.ok, "{answer:?}");
        assert!(answer.why().contains("is an agent"));
        client.eof();
        assert!(names(&engine.home_dir.join(INBOX)).is_empty());
    }

    #[test]
    fn upload_stages_only_after_a_choice_and_obeys_all_four_answers() {
        use wire::Choice::{KeepBoth, Replace, Skip, Stop};
        for choice in [None, Some(Stop), Some(Skip), Some(KeepBoth), Some(Replace)] {
            let (engine, _dir) = fixture();
            let home = &engine.home_dir.join(INBOX);
            fs::write(home.join("notes.txt"), b"original").unwrap();
            fs::create_dir(home.join("folder")).unwrap();
            fs::write(home.join("folder/kept.txt"), b"kept").unwrap();
            let mut host = Client::start(&engine);
            assert_eq!(host.manifest(vec![file(0, "notes.txt", b"new"), file(1, "folder", b"new"), file(2, "fresh", b"new")]), vec![(0, true), (1, false)]);
            assert_eq!(names(home), ["folder", "notes.txt"]);
            if let Some(choice) = choice {
                host.choice(choice);
                if choice != Stop {
                    let kept = host.ready();
                    let expected: &[&[u8]] = match choice {
                        Skip => &[b"fresh"],
                        KeepBoth => &[b"notes 2.txt", b"folder 2", b"fresh"],
                        Replace => &[b"notes.txt", b"fresh"],
                        Stop => unreachable!(),
                    };
                    assert_eq!(kept, expected);
                    for _ in kept {
                        host.file(b"new");
                    }
                    host.prepared();
                    assert_eq!(fs::read(home.join("notes.txt")).unwrap(), b"original");
                    host.taken();
                    assert!(matches!(host.reply(), wire::Reply::Committed));
                }
            }
            let replies = host.close();
            if choice == Some(Stop) {
                assert!(replies.is_empty(), "Stop is answered by closing the stream");
            }
            let expected = match choice {
                Some(KeepBoth) => vec!["folder", "folder 2", "fresh", "notes 2.txt", "notes.txt"],
                Some(Skip | Replace) => vec!["folder", "fresh", "notes.txt"],
                _ => vec!["folder", "notes.txt"],
            };
            assert_eq!(names(home), expected);
            assert_eq!(fs::read(home.join("folder/kept.txt")).unwrap(), b"kept");
            let expected: &[u8] = if choice == Some(Replace) { b"new" } else { b"original" };
            assert_eq!(fs::read(home.join("notes.txt")).unwrap(), expected);
        }
    }

    #[test]
    fn upload_stop_removes_the_whole_staged_batch() {
        let (engine, _dir) = fixture();
        let mut host = Client::start(&engine);
        assert!(host.manifest(vec![file(0, "first", b"one"), file(1, "second", b"two")]).is_empty());
        host.choice(wire::Choice::Skip);
        assert_eq!(host.ready().len(), 2);
        host.file(b"one");
        host.file(b"two");
        host.prepared();
        assert!(names(&engine.home_dir.join(INBOX)).iter().all(|name| staging_name(name.as_bytes())));
        host.eof();
        assert!(names(&engine.home_dir.join(INBOX)).is_empty());
    }

    #[test]
    fn upload_bad_digest_removes_files_staged_before_it_too() {
        let (engine, _dir) = fixture();
        let mut host = Client::start(&engine);
        assert!(host.manifest(vec![file(0, "first", b"one"), file(1, "second", b"two")]).is_empty());
        host.choice(wire::Choice::Skip);
        assert_eq!(host.ready().len(), 2);
        host.file(b"one");
        host.to.write_all(b"two").unwrap();
        host.ask(wire::Ask::Digest { sha256: files::digest_hex(&Sha256::digest(b"bad")) });
        assert!(matches!(host.reply(), wire::Reply::Refused { code, .. } if code == "bad_digest"));
        host.eof();
        assert!(names(&engine.home_dir.join(INBOX)).is_empty());
    }

    #[test]
    fn upload_publishes_a_whole_folder_with_empty_folders_and_raw_names() {
        let (engine, _dir) = fixture();
        let mut host = Client::start(&engine);
        let mut script = file(0, "tree/script", b"hi");
        script.kind = wire::Kind::File { size: 2, executable: 0o100 };
        assert!(host.manifest(vec![folder(0, b"tree"), folder(0, b"tree/empty"), script, file(0, b"tree/byte\xff", b"raw")]).is_empty());
        host.choice(wire::Choice::Skip);
        assert_eq!(host.ready(), [b"tree"]);
        host.file(b"hi");
        host.file(b"raw");
        host.prepared();
        let root = engine.home_dir.join(INBOX).join("tree");
        assert!(!root.exists());
        host.taken();
        assert!(matches!(host.reply(), wire::Reply::Committed));
        host.eof();
        assert_eq!(names(&engine.home_dir.join(INBOX)), ["tree"]);
        assert!(names(&root.join("empty")).is_empty());
        let script = root.join("script");
        assert_eq!(fs::read(&script).unwrap(), b"hi");
        assert_eq!(script.metadata().unwrap().mode() & 0o111, 0o100);
        let raw = root.join(OsStr::from_bytes(b"byte\xff"));
        assert_eq!(fs::read(&raw).unwrap(), b"raw");
        assert_eq!(raw.metadata().unwrap().mode() & 0o111, 0);
    }

    #[test]
    fn upload_rolls_back_the_first_replacement_if_the_second_root_cannot_publish() {
        let (engine, _dir) = fixture();
        let home = &engine.home_dir.join(INBOX);
        fs::write(home.join("a"), b"original").unwrap();
        let mut host = Client::start(&engine);
        assert_eq!(host.manifest(vec![file(0, "a", b"aa"), file(1, "b", b"bb")]), vec![(0, true)]);
        host.choice(wire::Choice::Replace);
        assert_eq!(host.ready(), [b"a", b"b"]);
        host.file(b"aa");
        host.file(b"bb");
        host.prepared();
        fs::write(home.join("b"), b"someone else").unwrap();
        host.taken();
        assert!(matches!(host.reply(), wire::Reply::Refused { code, .. } if code == "upload_publication"));
        host.eof();
        assert_eq!(names(home), ["a", "b"]);
        assert_eq!(fs::read(home.join("a")).unwrap(), b"original");
        assert_eq!(fs::read(home.join("b")).unwrap(), b"someone else");
    }

    #[test]
    fn upload_startup_cleans_only_recorded_names_that_are_still_the_same_files() {
        let (engine, dir) = fixture();
        let home = Home::open(&engine.home_dir).unwrap();
        let dest = home.find("", true).unwrap();
        let mut held = Recovery::start(&engine, &dest).unwrap();
        let first = stage(&dest, &wire::Kind::Folder).unwrap();
        held.add(&first).unwrap();
        let other = stage(&dest, &wire::Kind::File { size: 2, executable: 0 }).unwrap();
        held.add(&other).unwrap();
        held.file.sync_all().unwrap();
        fs::write(engine.home_dir.join(&first.name).join("staged"), b"data").unwrap();
        let record = held.path.clone();
        let reused = engine.home_dir.join(&other.name);
        fs::rename(&reused, engine.home_dir.join("held elsewhere")).unwrap();
        fs::write(&reused, b"someone else").unwrap();
        let unrecorded = stage(&dest, &wire::Kind::Folder).unwrap();
        recover(&engine);
        assert!(engine.home_dir.join(&first.name).exists(), "the live batch was still locked");
        drop(held);
        drop(engine);
        let restarted = ArmadaEngine::open_in(dir.join("state"), dir.join("d.sock"), dir.join("home"), "dana".into(), dir.join("r")).unwrap();
        crate::engine::files::sweep_at_start(&restarted);
        assert!(!restarted.home_dir.join(&first.name).exists());
        assert_eq!(fs::read(reused).unwrap(), b"someone else");
        assert!(restarted.home_dir.join(unrecorded.name).exists());
        assert!(!record.exists());
    }

    #[test]
    fn upload_refuses_an_over_depth_manifest_and_a_batch_that_exceeds_free_room() {
        let (engine, _dir) = fixture();
        let mut host = Client::start(&engine);
        let deep = vec!["a"; wire::MAX_DEPTH + 1].join("/");
        host.ask(wire::Ask::Entry(file(0, deep, b"")));
        assert!(matches!(host.reply(), wire::Reply::Refused { code, error } if code == "upload_limit" && error.contains("folder levels")));
        host.eof();

        let home = Home::open(&engine.home_dir).unwrap();
        let dest = home.find(INBOX, true).unwrap();
        let key = format!("home-upload:{}", dest.st.st_dev);
        let _reservation = engine.files.hold(key, 0, u64::MAX - wire::ROOM_KEPT, u64::MAX).unwrap();
        let mut host = Client::start(&engine);
        let entry = file(0, "too-large", b"x");
        assert!(host.manifest(vec![entry]).is_empty());
        host.choice(wire::Choice::Skip);
        assert!(matches!(host.reply(), wire::Reply::Refused { code, .. } if code == "disk_full"));
        host.eof();
        assert!(names(&engine.home_dir.join(INBOX)).is_empty());
    }
}
