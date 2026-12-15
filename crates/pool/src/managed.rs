//! One writer per program. A run owns the program directory until its
//! last save. Only the pool handles the contents of a managed folder.
use super::native::{Account, Failure, Record, Save, Switch, valid_id};
use crate::{gateway::Shared, model::Provider, store::write_private};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    fs::{self, File, OpenOptions},
    io::{self, Read, Write},
    os::{fd::AsRawFd, unix::{fs::{DirBuilderExt, MetadataExt, OpenOptionsExt}, net::UnixStream}},
    path::{Path, PathBuf},
};
use zeroize::Zeroizing;

use Failure::{Busy, Invalid, Stale, Store, Temporary};
type Result<T> = std::result::Result<T, Failure>;
const LIMIT: u64 = 2 << 20;

#[path = "login.rs"]
mod login;
pub(crate) use login::Writers;

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Run {
    pub provider: Provider,
    pub generation: u64,
    pub id: String,
    pub operation: String,
}

impl Run {
    fn account(&self) -> Account<'_> {
        Account { provider: self.provider, id: &self.id, generation: self.generation }
    }

    fn saved(&self, pool: &Shared, check: bool) -> Result<Record> {
        if check { self.account().read(pool) } else { self.account().active(pool) }
    }

    fn folder(&self, check: bool) -> String {
        if check { format!(".check-{}", self.name()) } else { self.name() }
    }

    fn name(&self) -> String {
        format!("{}-{}", self.generation, self.id)
    }
}

fn owned(m: &fs::Metadata, mode: u32) -> bool {
    // SAFETY: geteuid has no preconditions.
    m.uid() == unsafe { libc::geteuid() } && m.mode() & 0o7777 == mode
}

// Pin each parent. Opening a path with O_NOFOLLOW protects only its
// final component. All children below are fixed names or validated IDs.
fn at(dir: &File) -> PathBuf {
    PathBuf::from(format!("/proc/self/fd/{}", dir.as_raw_fd()))
}

fn present(path: &Path) -> Result<bool> {
    match fs::symlink_metadata(path) {
        Ok(_) => Ok(true),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(_) => Err(Store),
    }
}

// A lost socket releases the file lock but leaves .writer. The next
// daemon must reconcile that generation before changing owners.
pub(super) fn idle(provider: Provider) -> Result<Option<File>> {
    let base = olo_xdg::config_dir().join("managed");
    if !present(&base)? {
        return Ok(None);
    }
    let base = directory(&base, false)?;
    let path = at(&base).join(provider.key());
    if !present(&path)? {
        return Ok(None);
    }
    let program = directory(&path, false)?;
    program.try_lock().map_err(|_| Busy)?;
    if present(&at(&program).join(".writer"))? || present(&at(&program).join(login::PENDING))? {
        return Err(Busy);
    }
    Ok(Some(program))
}

fn directory(path: &Path, create: bool) -> Result<File> {
    if create && let Err(e) = fs::DirBuilder::new().mode(0o700).create(path) && e.kind() != io::ErrorKind::AlreadyExists {
        return Err(Store);
    }
    let dir = OpenOptions::new().read(true).custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW).open(path).map_err(|_| Invalid)?;
    owned(&dir.metadata().map_err(|_| Store)?, 0o700).then_some(dir).ok_or(Invalid)
}

fn files(root: &File, provider: Provider, create: bool) -> Result<File> {
    if provider != Provider::Antigravity {
        return root.try_clone().map_err(|_| Store);
    }
    let gemini = directory(&at(root).join(".gemini"), create)?;
    directory(&at(&gemini).join("antigravity-cli"), create)
}

fn names(provider: Provider) -> (&'static str, Option<&'static str>) {
    match provider {
        Provider::Claude => (".credentials.json", Some(".claude.json")),
        Provider::Codex => ("auth.json", None),
        Provider::Antigravity => ("antigravity-oauth-token", None),
    }
}

fn write(dir: &File, name: &str, value: &impl Serialize) -> Result<()> {
    let bytes = Zeroizing::new(serde_json::to_vec(value).map_err(|_| Invalid)?);
    if bytes.len() as u64 > LIMIT {
        return Err(Invalid);
    }
    write_private(&at(dir).join(name), &bytes).and_then(|()| dir.sync_all()).map_err(|_| Store)
}

fn read(dir: &File, name: &str) -> Result<Zeroizing<Vec<u8>>> {
    let file = OpenOptions::new().read(true).custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK).open(at(dir).join(name)).map_err(|_| Invalid)?;
    let m = file.metadata().map_err(|_| Store)?;
    if !m.is_file() || !owned(&m, 0o600) || m.nlink() != 1 || m.len() > LIMIT {
        return Err(Invalid);
    }
    let mut bytes = Zeroizing::new(vec![0; m.len() as usize]);
    let mut file = file;
    file.read_exact(&mut bytes).map_err(|_| Stale)?;
    if file.metadata().map_err(|_| Store)?.len() != m.len() {
        return Err(Stale);
    }
    Ok(bytes)
}

fn snapshot(root: &File, p: Provider) -> Result<Record> {
    let (auth, metadata) = names(p);
    let pair = || -> Result<_> {
        let dir = files(root, p, false)?;
        Ok((read(&dir, auth)?, metadata.map(|name| read(&dir, name)).transpose()?))
    };
    // A rename of either file between these reads invalidates the pair.
    let first = pair()?;
    if first != pair()? {
        return Err(Stale);
    }
    let parse = |bytes: &Zeroizing<Vec<u8>>| serde_json::from_slice(bytes).map_err(|_| Invalid);
    Record::files(p, parse(&first.0)?, first.1.as_ref().map(parse).transpose()?)
}

// Written after the sealed record. If the pool stops between writes,
// only the corresponding complete operation may advance this receipt.
#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Receipt {
    operation: String,
    revision: u64,
}

pub(crate) struct Writer {
    run: Run,
    program: File,
    root: File,
    check: bool,
    recovering: bool,
}

// A check borrows a sealed record, never the run's settings or history.
// Keep the original bytes in the private staging folder until the
// receipt and the renewed sign-in agree. Only a conflict publishes a copy.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Before {
    revision: u64,
    receipt: [u8; 32],
    auth: [u8; 32],
    profile: Option<[u8; 32]>,
}

fn fingerprint(dir: &File, name: &str) -> Result<[u8; 32]> {
    Ok(Sha256::digest(&*read(dir, name)?).into())
}

impl Before {
    fn capture(program: &File, stage: &File, run: &Run, saved: &Record) -> Result<Option<Self>> {
        let path = at(program).join(run.name());
        if !present(&path)? {
            return Ok(None);
        }
        let root = directory(&path, false)?;
        let dir = files(&root, run.provider, false)?;
        let (auth, profile) = names(run.provider);
        let before = Self {
            revision: saved.revision,
            receipt: fingerprint(&root, ".revision")?,
            auth: fingerprint(&dir, auth)?,
            profile: profile.map(|key| fingerprint(&dir, key)).transpose()?,
        };
        let receipt: Receipt = serde_json::from_slice(&read(&root, ".revision")?).map_err(|_| Invalid)?;
        let current = snapshot(&root, run.provider)?;
        if receipt.revision != saved.revision || current.auth != saved.auth || current.metadata != saved.metadata {
            return Err(Stale);
        }
        let keep = |dir: &File, name: &str, hash| {
            let bytes = read(dir, name)?;
            if <[u8; 32]>::from(Sha256::digest(&*bytes)) != hash {
                return Err(Stale);
            }
            write_private(&at(stage).join(format!(".original-{name}")), &bytes).map_err(|_| Store)
        };
        keep(&root, ".revision", before.receipt)?;
        keep(&dir, auth, before.auth)?;
        if let (Some(key), Some(hash)) = (profile, before.profile) {
            keep(&dir, key, hash)?;
        }
        Ok(Some(before))
    }
}

impl Writer {
    fn repair(&self, dir: &File, name: &str, expected: [u8; 32], kind: &'static str) -> Result<()> {
        let source = format!(".original-{name}");
        let copy = format!("{name}.before-check");
        let path = at(&self.root).join(&source);
        if present(&path)? {
            if fingerprint(&self.root, &source)? != expected {
                return Err(Stale);
            }
            crate::store::rename_new(&path, &at(dir).join(&copy)).map_err(|_| Store)?;
        }
        if fingerprint(dir, &copy)? != expected {
            return Err(Stale);
        }
        dir.sync_all().and_then(|()| self.root.sync_all()).map_err(|_| Store)?;
        Err(Failure::Repair(kind))
    }

    fn reconcile(&self, pool: &Shared) -> Result<()> {
        let before: Option<Before> = serde_json::from_slice(&read(&self.root, ".before")?).map_err(|_| Invalid)?;
        let path = at(&self.program).join(self.run.name());
        let Some(before) = before else {
            return if present(&path)? { Err(Stale) } else { Ok(()) };
        };
        let saved = self.run.account().read(pool)?;
        let root = directory(&path, false)?;
        let dir = files(&root, self.run.provider, false)?;
        let (auth, profile) = names(self.run.provider);
        let next = read(&self.root, ".revision")?;
        let renewed = Zeroizing::new(serde_json::to_vec(&saved.auth).map_err(|_| Invalid)?);
        if let Some(name) = profile {
            let hash = before.profile.ok_or(Invalid)?;
            if fingerprint(&dir, name) != Ok(hash) {
                return self.repair(&dir, name, hash, "profile");
            }
        }
        let receipt = match read(&root, ".revision") {
            Ok(bytes) if bytes == next || <[u8; 32]>::from(Sha256::digest(&*bytes)) == before.receipt => bytes,
            _ => return self.repair(&root, ".revision", before.receipt, "revision"),
        };
        let current = match read(&dir, auth) {
            Ok(bytes) if bytes == renewed || <[u8; 32]>::from(Sha256::digest(&*bytes)) == before.auth => bytes,
            _ => return self.repair(&dir, auth, before.auth, "auth"),
        };
        // Never replace a run's Claude profile with the reduced profile
        // in the vault. If the account itself changed, keep both copies.
        if profile.is_some() && snapshot(&root, self.run.provider)?.metadata != saved.metadata {
            return Err(Stale);
        }
        if before.revision != saved.revision {
            let updated: Receipt = serde_json::from_slice(&next).map_err(|_| Invalid)?;
            if updated.revision != saved.revision || !valid_id(&updated.operation) {
                return Err(Stale);
            }
            if current != renewed {
                write(&dir, auth, &saved.auth)?;
            } else {
                dir.sync_all().map_err(|_| Store)?;
            }
            if receipt != next {
                write(&root, ".revision", &updated)?;
            } else {
                root.sync_all().map_err(|_| Store)?;
            }
        }
        Ok(())
    }
}

fn program(provider: Provider) -> Result<File> {
    open_program(provider, true)
}

fn open_program(provider: Provider, create: bool) -> Result<File> {
    let config = OpenOptions::new().read(true).custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW)
        .open(olo_xdg::config_dir()).map_err(|_| Invalid)?;
    let m = config.metadata().map_err(|_| Store)?;
    // SAFETY: geteuid has no preconditions.
    if m.uid() != unsafe { libc::geteuid() } || m.mode() & 0o022 != 0 {
        return Err(Invalid);
    }
    let base = directory(&at(&config).join("managed"), create)?;
    directory(&at(&base).join(provider.key()), create)
}

impl Writer {
    #[cfg(test)]
    pub fn open(pool: &Shared, run: Run) -> Result<Self> {
        Self::start(pool, run, false, false)
    }

    fn start(pool: &Shared, mut run: Run, mut check: bool, redirect: bool) -> Result<Self> {
        if !valid_id(&run.id) || !valid_id(&run.operation) {
            return Err(Invalid);
        }
        let program = program(run.provider)?;
        program.try_lock().map_err(|_| Busy)?;
        if check && present(&at(&program).join(login::PENDING))? {
            return Err(Busy);
        }
        let pending = at(&program).join(".writer");
        let resume = present(&pending)?;
        if resume {
            let owner: String = serde_json::from_slice(&read(&program, ".writer")?).map_err(|_| Invalid)?;
            if owner != run.folder(check) {
                let (generation, id) = owner.strip_prefix(".check-").and_then(|s| s.split_once('-')).ok_or(Stale)?;
                if !redirect || !valid_id(id) || generation != run.generation.to_string() {
                    return Err(Stale);
                }
                run.id = id.to_owned();
                check = true;
            }
        }
        let saved = run.saved(pool, check)?;
        let name = run.folder(check);
        let path = at(&program).join(&name);
        if !check {
            let selected = super::LOCAL.get().ok_or(Stale)?.entries.lock().unwrap()[&run.provider].program.as_ref().map_err(|_| Stale)?.selection.clone();
            if let Some(active) = selected
                && (!active.ready() || active.change.to.id != run.id || node(&directory(&path, false)?)? != active.root)
            {
                return Err(Stale);
            }
        }
        if check && !resume {
            // A crash before the lease or after its release can leave
            // a scratch home. No process may use it without the marker.
            for scratch in [&path, &at(&program).join(".check-new")] {
                if present(scratch)? {
                    directory(scratch, false)?;
                    fs::remove_dir_all(scratch).map_err(|_| Store)?;
                }
            }
        }
        if !present(&path)? {
            if resume {
                return Err(Invalid);
            }
            let stage = at(&program).join(if check { ".check-new".into() } else { format!(".new-{}", run.operation) });
            fs::DirBuilder::new().mode(0o700).create(&stage).map_err(|_| Store)?;
            let root = directory(&stage, false)?;
            if check {
                write(&root, ".before", &Before::capture(&program, &root, &run, &saved)?)?;
                directory(&at(&root).join("tmp"), true)?;
            }
            let dir = files(&root, run.provider, true)?;
            let (auth, metadata) = names(run.provider);
            write(&dir, auth, &saved.auth)?;
            if let Some(name) = metadata {
                write(&dir, name, saved.metadata.as_ref().ok_or(Invalid)?)?;
            }
            write(&root, ".revision", &Receipt { operation: run.operation.clone(), revision: saved.revision })?;
            fs::rename(stage, &path).and_then(|()| program.sync_all()).map_err(|_| Store)?;
        }
        drop(saved);
        let root = directory(&path, false)?;
        if !resume {
            write(&program, ".writer", &name)?;
        }
        let writer = Self { run, program, root, check, recovering: check && resume };
        // Recovery waits for any surviving process before its final save.
        if !writer.recovering {
            writer.sync(pool)?;
        }
        Ok(writer)
    }

    pub fn finish(&self, pool: &Shared) -> Result<()> {
        finish(|| self.sync(pool))?;
        if self.check {
            self.reconcile(pool)?;
        }
        fs::remove_file(at(&self.program).join(".writer")).and_then(|()| self.program.sync_all()).map_err(|_| Store)?;
        if self.check {
            fs::remove_dir_all(at(&self.program).join(self.run.folder(true))).and_then(|()| self.program.sync_all()).map_err(|_| Store)?;
        }
        Ok(())
    }

    pub fn path(&self) -> PathBuf {
        olo_xdg::config_dir().join("managed").join(self.run.provider.key()).join(self.run.folder(self.check))
    }

    pub fn sync(&self, pool: &Shared) -> Result<()> {
        let run = &self.run;
        let root = directory(&at(&self.program).join(run.folder(self.check)), false)?;
        let same = |file: &File| file.metadata().map(|m| (m.dev(), m.ino())).map_err(|_| Store);
        if same(&root)? != same(&self.root)? || same(&directory(&self.path(), false)?)? != same(&root)? {
            return Err(Stale);
        }
        let receipt: Receipt = serde_json::from_slice(&read(&root, ".revision")?).map_err(|_| Invalid)?;
        if !valid_id(&receipt.operation) {
            return Err(Invalid);
        }
        let operation = format!("{}-{}-{}", run.id, receipt.operation, receipt.revision);
        let account = run.account();
        let saved = run.saved(pool, self.check)?;
        let next = snapshot(&root, run.provider)?;
        let unchanged = saved.auth == next.auth && saved.metadata == next.metadata;
        let revision = if saved.revision == receipt.revision {
            if unchanged {
                return Ok(());
            }
            account.commit(pool, &operation, Save::Renew(&saved), next)?
        } else if saved.saved_by(&operation) && receipt.revision.checked_add(1) == Some(saved.revision) && unchanged {
            File::open(olo_xdg::config_dir()).and_then(|dir| dir.sync_all()).map_err(|_| Store)?;
            saved.revision
        } else {
            return Err(Stale);
        };
        write(&root, ".revision", &Receipt { operation: run.operation.clone(), revision })
    }
}

// A conflict gets one complete reread after the writers have left.
// Contention on the store lock is a separate, retryable outcome.
pub(super) fn finish(mut sync: impl FnMut() -> Result<()>) -> Result<()> {
    let mut result = sync();
    if matches!(result, Err(Stale | Invalid)) {
        result = sync();
    }
    if result == Err(Temporary) {
        result = sync();
    }
    result
}

// Each generation has its own directory. Only the sealed program row
// publishes one. No symlink or second pointer needs a coordinated rename.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Phase {
    Building,
    Staged,
    Reverted,
    Published,
    Retiring,
    Ready,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Publication {
    pub(super) change: Switch,
    phase: Phase,
    source: (u64, u64),
    root: (u64, u64),
    settings: [Option<[u8; 32]>; 2],
}

impl Publication {
    pub(super) fn published(&self) -> bool {
        matches!(self.phase, Phase::Published | Phase::Retiring | Phase::Ready)
    }

    pub(super) fn ready(&self) -> bool {
        self.phase == Phase::Ready
    }

    pub(super) fn valid(&self, provider: Provider, generation: u64, accounts: &super::native::Accounts) -> bool {
        let change = &self.change;
        let Ok(next) = change.next() else { return false };
        let (expected, id) = if self.published() { (next, &change.to.id) } else { (change.generation, &change.from.id) };
        change.provider == provider && generation == expected && accounts.active == *id
    }
}

fn node(dir: &File) -> Result<(u64, u64)> {
    let m = dir.metadata().map_err(|_| Store)?;
    Ok((m.dev(), m.ino()))
}

fn check_copy(root: &File, provider: Provider, saved: &Record, operation: Option<&str>) -> Result<()> {
    let receipt: Receipt = serde_json::from_slice(&read(root, ".revision")?).map_err(|_| Invalid)?;
    if receipt.revision != saved.revision || !valid_id(&receipt.operation) || operation.is_some_and(|op| op != receipt.operation) {
        return Err(Stale);
    }
    // Claude can keep unrelated entries beside its sign-in. Never
    // retire those or let a staged profile import unrelated settings.
    if provider == Provider::Claude {
        let exact = |name, value: &serde_json::Value| {
            let mut actual: serde_json::Value = serde_json::from_slice(&read(root, name)?).map_err(|_| Invalid)?;
            let matches = actual == *value;
            super::native::wipe(&mut actual);
            matches.then_some(()).ok_or(Stale)
        };
        exact(".credentials.json", &saved.auth)?;
        if operation.is_some() {
            exact(".claude.json", saved.metadata.as_ref().ok_or(Invalid)?)?;
        }
    }
    let observed = snapshot(root, provider)?;
    if observed.auth != saved.auth || observed.metadata != saved.metadata {
        return Err(Stale);
    }
    Ok(())
}

fn settings_file(provider: Provider) -> &'static str {
    if provider == Provider::Codex { "config.toml" } else { "settings.json" }
}

// The daemon checks launch flags and settings before sending P. Pin
// those settings across the pointer write. Never import another home.
fn staged_settings(root: &File, provider: Provider) -> Result<[Option<[u8; 32]>; 2]> {
    let dir = files(root, provider, false)?;
    let config = settings_file(provider);
    let (auth, profile) = names(provider);
    let only = |dir: &File, allowed: &[&str]| {
        for entry in fs::read_dir(at(dir)).map_err(|_| Store)? {
            let name = entry.map_err(|_| Store)?.file_name();
            if !allowed.iter().any(|&key| key == name) {
                return Err(Invalid);
            }
        }
        Ok(())
    };
    let mut allowed = vec![config, ".armada-status", auth];
    if let Some(name) = profile {
        allowed.push(name);
    }
    if provider == Provider::Antigravity {
        only(root, &[".gemini", ".revision"])?;
        let gemini = directory(&at(root).join(".gemini"), false)?;
        only(&gemini, &["antigravity-cli"])?;
        gemini.sync_all().map_err(|_| Store)?;
    } else {
        allowed.push(".revision");
    }
    only(&dir, &allowed)?;
    let digest = |name| if present(&at(&dir).join(name))? { fingerprint(&dir, name).map(Some) } else { Ok(None) };
    let hashes = [digest(config)?, digest(".armada-status")?];
    dir.sync_all().and_then(|()| root.sync_all()).map_err(|_| Store)?;
    Ok(hashes)
}

pub(crate) struct Installation {
    program: File,
    change: Switch,
}

impl Installation {
    pub(crate) fn open(change: Switch) -> Result<Self> {
        change.next()?;
        let program = open_program(change.provider, false)?;
        program.try_lock().map_err(|_| Busy)?;
        if present(&at(&program).join(".writer"))? || present(&at(&program).join(login::PENDING))? {
            return Err(Busy);
        }
        Ok(Self { program, change })
    }

    fn path(&self, incoming: bool) -> Result<PathBuf> {
        let c = &self.change;
        let (generation, id) = if incoming { (c.next()?, &c.to.id) } else { (c.generation, &c.from.id) };
        Ok(at(&self.program).join(format!("{generation}-{id}")))
    }

    // The final writer must have verified the outgoing directory, even
    // on a host where the person changes accounts before the first run.
    fn original(&self, saved: &Record) -> Result<(u64, u64)> {
        let dir = directory(&self.path(false)?, false)?;
        check_copy(&dir, self.change.provider, saved, None)?;
        node(&dir)
    }

    fn root(&self, selection: &Publication) -> Result<File> {
        let dir = directory(&self.path(true)?, false)?;
        if node(&dir)? != selection.root || node(&open_program(self.change.provider, false)?)? != node(&self.program)? {
            return Err(Stale);
        }
        Ok(dir)
    }

    // Pin an empty directory before writing any files. Only this exact
    // intent may finish building it after an interruption.
    pub(crate) fn prepare(&self, pool: &Shared) -> Result<bool> {
        let c = &self.change;
        let phase = c.step(pool, |slot, old, _| {
            if let Some(previous) = slot.as_ref().filter(|s| s.change == *c) {
                return Ok(previous.phase);
            }
            let source = self.original(old)?;
            if slot.as_ref().is_some_and(|prior| prior.root != source) {
                return Err(Stale);
            }
            let dir = directory(&self.path(true)?, true)?;
            if fs::read_dir(at(&dir)).map_err(|_| Store)?.next().is_some() {
                return Err(Stale);
            }
            self.program.sync_all().map_err(|_| Store)?;
            directory(&olo_xdg::config_dir().join("managed"), false)?.sync_all().map_err(|_| Store)?;
            *slot = Some(Publication { change: c.clone(), phase: Phase::Building, source, root: node(&dir)?, settings: [None; 2] });
            Ok(Phase::Building)
        })?;
        if matches!(phase, Phase::Published | Phase::Retiring | Phase::Ready) {
            self.complete(pool)?;
            return Ok(false);
        }
        c.step(pool, |slot, old, incoming| {
            let state = slot.as_mut().filter(|s| s.change == *c && !s.published()).ok_or(Stale)?;
            let root = self.root(state)?;
            if self.original(old)? != state.source {
                return Err(Stale);
            }
            let dir = files(&root, c.provider, state.phase == Phase::Building)?;
            let settings = staged_settings(&root, c.provider)?;
            if state.phase != Phase::Building {
                check_copy(&root, c.provider, incoming, Some(&c.operation))?;
                if state.phase == Phase::Reverted {
                    if state.settings != settings {
                        return Err(Stale);
                    }
                    // The caller must check the repaired files again.
                    state.phase = Phase::Staged;
                    return Ok(true);
                }
            }
            // Rebuild only the unpublished files in this pinned directory.
            // A different sign-in, link or unknown file needs repair.
            let (auth, metadata) = names(c.provider);
            let stage = |dir: &File, name, value: &serde_json::Value| {
                if present(&at(dir).join(name))? && read(dir, name)? != Zeroizing::new(serde_json::to_vec(value).map_err(|_| Invalid)?) {
                    return Err(Stale);
                }
                write(dir, name, value)
            };
            stage(&dir, auth, &incoming.auth)?;
            if let Some(name) = metadata {
                stage(&dir, name, incoming.metadata.as_ref().ok_or(Invalid)?)?;
            }
            stage(&root, ".revision", &serde_json::json!({"operation":c.operation,"revision":incoming.revision}))?;
            for (name, hash) in [settings_file(c.provider), ".armada-status"].into_iter().zip(settings) {
                if hash.is_some() {
                    fs::remove_file(at(&dir).join(name)).map_err(|_| Store)?;
                }
            }
            state.phase = Phase::Staged;
            state.settings = [None; 2];
            check_copy(&root, c.provider, incoming, Some(&c.operation))?;
            staged_settings(&root, c.provider)?;
            Ok(true)
        })
    }

    pub(crate) fn publish(&self, pool: &Shared) -> Result<()> {
        let c = &self.change;
        c.step(pool, |slot, old, incoming| {
            let state = slot.as_mut().filter(|s| s.change == *c && s.phase == Phase::Staged).ok_or(Stale)?;
            if self.original(old)? != state.source {
                return Err(Stale);
            }
            let root = self.root(state)?;
            check_copy(&root, c.provider, incoming, Some(&c.operation))?;
            state.settings = staged_settings(&root, c.provider)?;
            state.phase = Phase::Published;
            Ok(())
        })
    }

    fn complete(&self, pool: &Shared) -> Result<()> {
        self.verify(pool)?;
        self.retire(pool)
    }

    pub(crate) fn verify(&self, pool: &Shared) -> Result<()> {
        let c = &self.change;
        // First reopen both the sealed pointer and its directory. Roll
        // back only the pointer while the old files are still intact.
        c.step(pool, |slot, old, incoming| {
            let state = slot.as_mut().filter(|s| s.change == *c && s.published()).ok_or(Stale)?;
            let verify = || {
                let root = self.root(state)?;
                check_copy(&root, c.provider, incoming, Some(&c.operation))?;
                if !state.ready() && staged_settings(&root, c.provider)? != state.settings {
                    return Err(Stale);
                }
                if state.phase == Phase::Published && self.original(old)? != state.source {
                    return Err(Stale);
                }
                Ok(())
            };
            let verified = verify();
            if state.phase == Phase::Published {
                state.phase = if verified.is_ok() { Phase::Retiring } else { Phase::Reverted };
            }
            Ok(verified)
        })?
    }

    pub(crate) fn retire(&self, pool: &Shared) -> Result<()> {
        let c = &self.change;
        c.step(pool, |slot, old, incoming| {
            let state = slot.as_mut().filter(|s| s.change == *c && s.published()).ok_or(Stale)?;
            if state.ready() {
                return Ok(());
            }
            if state.phase != Phase::Retiring {
                return Err(Stale);
            }
            let root = self.root(state)?;
            check_copy(&root, c.provider, incoming, Some(&c.operation))?;
            if staged_settings(&root, c.provider)? != state.settings {
                return Err(Stale);
            }
            // Leave settings, the Claude profile and all transcripts in place.
            let prior = directory(&self.path(false)?, false)?;
            if node(&prior)? != state.source {
                return Err(Stale);
            }
            let dir = files(&prior, c.provider, false)?;
            let auth = at(&dir).join(names(c.provider).0);
            if present(&auth)? {
                check_copy(&prior, c.provider, old, None)?;
                if node(&files(&prior, c.provider, false)?)? != node(&dir)? {
                    return Err(Stale);
                }
                fs::remove_file(auth).map_err(|_| Store)?;
            }
            dir.sync_all().map_err(|_| Store)?;
            state.phase = Phase::Ready;
            Ok(())
        })
    }
}

fn switch(pool: &Shared, mut stream: UnixStream, change: Switch) -> io::Result<()> {
    let install = match Installation::open(change) {
        Ok(install) => install,
        Err(error) => return reply(&mut stream, Err(error)),
    };
    let result = match install.prepare(pool) {
        Ok(true) => {
            writeln!(stream, r#"{{"managed":"staged"}}"#)?;
            stream.set_read_timeout(None)?;
            let mut command = [0];
            stream.read_exact(&mut command)?;
            if command != *b"P" {
                return reply(&mut stream, Err(Invalid));
            }
            install.publish(pool).and_then(|()| install.complete(pool))
        }
        Ok(false) => Ok(()),
        Err(error) => Err(error),
    };
    drop(install);
    reply(&mut stream, result)
}

// This request never goes through answer(), which also serves forwarded
// requests. The kernel must name the process listening for this account.
#[derive(Deserialize)]
#[serde(tag = "do", rename_all = "snake_case", deny_unknown_fields)]
pub(crate) enum Request {
    Ownership { revision: u32, provider: Provider, step: super::Step, generation: u64, operation: String, target: super::Mode },
    Manage { run: Run },
    Check { run: Run },
    Login { provider: Provider, operation: String },
    NativeRoster { provider: Provider },
    NativeDirectory { revision: u32, provider: Provider },
    NativeAvailability { revision: u32, provider: Provider, generation: u64, account: super::native::Version, enabled: bool },
    NativeSwitch { change: Switch },
}

fn peer(stream: &UnixStream) -> Option<i32> {
    let mut cred = libc::ucred { pid: 0, uid: 0, gid: 0 };
    let mut size = std::mem::size_of_val(&cred) as libc::socklen_t;
    // SAFETY: cred and its size are writable for the duration of getsockopt.
    let result = unsafe { libc::getsockopt(stream.as_raw_fd(), libc::SOL_SOCKET, libc::SO_PEERCRED, (&mut cred as *mut libc::ucred).cast(), &mut size) };
    // SAFETY: geteuid has no preconditions.
    (result == 0 && cred.pid > 0 && cred.uid == unsafe { libc::geteuid() }).then_some(cred.pid)
}

fn verified(stream: &UnixStream) -> bool {
    let Some(pid) = peer(stream) else { return false };
    // Use the host's own settings in armadad's default_socket_path order.
    let setting = |name| std::env::var_os(name).filter(|v| !v.is_empty()).map(PathBuf::from);
    let path = setting("OLO_ARMADA_SOCK").or_else(|| {
        let state = setting("OLO_ARMADA_STATE_DIR").or_else(|| Some(setting("HOME")?.join(".local/state/olo-armada")))?;
        Some(state.join("armadad.sock"))
    });
    path.filter(|p| p.is_absolute()).and_then(|p| UnixStream::connect(p).ok()).as_ref().and_then(peer) == Some(pid)
}

fn reply(socket: &mut UnixStream, result: Result<()>) -> io::Result<()> {
    let state = match result {
        Ok(()) => "ok",
        Err(Busy) => "busy",
        Err(Temporary | Store) => "retry",
        Err(Invalid) => "incomplete",
        Err(_) => "conflict",
    };
    writeln!(socket, "{{\"managed\":\"{state}\"}}")
}

pub(crate) fn serve(pool: &Shared, mut stream: UnixStream, request: Request) -> io::Result<()> {
    if !verified(&stream) { return reply(&mut stream, Err(Invalid)) }
    let provider = match &request {
        Request::Ownership { revision, provider, step, generation, operation, target } => {
            if *revision != super::REVISION || !valid_id(operation) {
                return reply(&mut stream, Err(Invalid));
            }
            let change = super::Change { provider: *provider, generation: *generation, id: operation.clone(), target: *target };
            return match change.step(pool, *step) {
                Ok(view) => writeln!(stream, "{view}"),
                Err(e) if e == super::BUSY => reply(&mut stream, Err(Busy)),
                Err(_) => reply(&mut stream, Err(Stale)),
            };
        }
        Request::NativeSwitch { change } => change.provider,
        Request::Manage { run } | Request::Check { run } => run.provider,
        Request::Login { provider, .. } | Request::NativeRoster { provider }
        | Request::NativeDirectory { provider, .. } | Request::NativeAvailability { provider, .. } => *provider,
    };
    if !super::holds().contains(&(provider, super::Hold::Managed)) {
        return reply(&mut stream, Err(Invalid));
    }
    let (run, check) = match request {
        Request::Ownership { .. } => unreachable!(),
        Request::NativeSwitch { change } => return switch(pool, stream, change),
        Request::Manage { run } => (run, false),
        Request::Check { run } => (run, true),
        Request::Login { provider, operation } => return login::serve(pool, stream, provider, operation),
        Request::NativeDirectory { revision, provider } => {
            if revision != super::REVISION { return reply(&mut stream, Err(Invalid)) }
            return match Account::directory(pool, provider) {
                Ok(rows) => writeln!(stream, "{rows}"),
                Err(error) => reply(&mut stream, Err(error)),
            };
        }
        Request::NativeAvailability { revision, provider, generation, account, enabled } => {
            if revision != super::REVISION { return reply(&mut stream, Err(Invalid)) }
            let target = Account { provider, generation, id: &account.id };
            return reply(&mut stream, target.availability(pool, &account, enabled));
        }
        Request::NativeRoster { provider } => {
            return match Account::roster(pool, provider) {
                Ok(roster) => writeln!(stream, "{roster}"),
                Err(error) => reply(&mut stream, Err(error)),
            };
        }
    };
    let requested = run.id.clone();
    let writer = match Writer::start(pool, run, check, true) {
        Ok(writer) if writer.check => {
            // Sign-in may share an ordinary run, never a private check.
            std::sync::Arc::new(std::sync::Mutex::new(writer))
        }
        Ok(writer) => pool.writers.register(writer),
        Err(e) => return reply(&mut stream, Err(e)),
    };
    let recovering = {
        let w = writer.lock().unwrap();
        if w.recovering && (!check || w.run.id != requested) {
            writeln!(stream, "{}", serde_json::json!({"managed":"conflict","recover":true,"id":w.run.id,"generation":w.run.generation}))?;
        } else if w.recovering {
            writeln!(stream, r#"{{"managed":"recover"}}"#)?;
        } else {
            reply(&mut stream, Ok(()))?;
        }
        w.recovering
    };
    // The connection owns one run. No idle deadline or polling.
    stream.set_read_timeout(None)?;
    let mut command = [0];
    while stream.read_exact(&mut command).is_ok() {
        match command[0] {
            b'S' if !recovering => reply(&mut stream, writer.lock().unwrap().sync(pool))?,
            b'F' => {
                let result = writer.lock().unwrap().finish(pool);
                if result.is_ok() {
                    drop(writer);
                    return reply(&mut stream, Ok(()));
                }
                if let Err(Failure::Repair(kind)) = result {
                    let w = writer.lock().unwrap();
                    return writeln!(stream, "{}", serde_json::json!({"managed":"conflict","id":w.run.id,"generation":w.run.generation,"repair":kind}));
                }
                reply(&mut stream, result)?;
            }
            _ => break,
        }
    }
    Ok(())
}
