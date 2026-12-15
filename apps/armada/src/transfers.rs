//! Files from the person's desktop to the host, as the app brings them: a paste (files
//! copied in Tracker, a picture) or a drop on an agent's terminal puts each file in that
//! agent's own folder on the host (`olo_armada_proto::files`), on a worker, its progress
//! shown under the terminal with a way to stop it; then its path is typed in the terminal,
//! quoted for a shell, through its own paste. Where they go is chosen in one place
//! ([`ArmadaApp::terminal_files`]), for the terminal's lock to turn (ARMADA-HOST-4 B: a
//! locked agent's terminal gives them to the message bar's attachments instead).

use std::io::{BufRead as _, BufReader, Read as _, Write as _};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use olo_armada_proto::files::{self as f, FileAnswer, FileAsk, PastedFile, size_said};
use olo_armada_proto::{AgentState, Request, ResponseData};
use olo_kit::{Cx, Element, IntoElement as _, ParentElement as _, Styled as _, div, px};
use olo_kit_base::metrics as m;

use crate::transport::ArmadaConn;
use crate::{ArmadaApp, Msg};

/// What the clipboard holds, as a paste takes it.
#[derive(Clone, Debug)]
pub enum Clipboard {
    /// Files copied (in Tracker, a file manager): those that are files here.
    Files(Vec<PathBuf>),
    Text(String),
    /// A picture, of its own kind.
    Picture { mime: String, bytes: Vec<u8> },
    Nothing,
}

/// Whether the clipboard offers files or a picture (as last heard: nothing is read).
pub fn offers_files() -> bool {
    olo_kit::clipboard::types().iter().any(|t| olo_kit_base::clipboard::FILES.contains(&t.as_str()) || t.starts_with("image/"))
}

/// What the clipboard holds, handed to `then` when read (on another thread): files copied,
/// where they are files here (Tracker offers their paths as text too, which typed on the
/// host would name nothing there); else its text; else a picture (Olo Rex Client's order:
/// a picture copied in a browser with its address as text pastes the address).
pub fn read_clipboard(then: impl FnOnce(Clipboard) + Send + 'static) {
    let text_else_picture = move |then: Then| {
        olo_kit::clipboard::paste_item(move |item| {
            if let Some(text) = item.and_then(|i| i.text()).filter(|t| !t.is_empty()) {
                then(Clipboard::Text(text));
                return;
            }
            picture_else_nothing(then);
        });
    };
    files_else(Box::new(then), text_else_picture);
}

/// What the clipboard holds as a file to attach (a pin's `attach` block), handed to `then`
/// when read: files copied, where they are files here; else a picture, though it has its
/// address as text too; never its words.
pub fn read_files_or_picture(then: impl FnOnce(Clipboard) + Send + 'static) {
    files_else(Box::new(then), picture_else_nothing);
}

/// What a read of the clipboard is handed to.
type Then = Box<dyn FnOnce(Clipboard) + Send>;

/// The files the clipboard offers, where they are files here, to `then`; `otherwise` read
/// where it offers none.
fn files_else(then: Then, otherwise: impl FnOnce(Then) + Send + 'static) {
    let types = olo_kit::clipboard::types();
    if !types.iter().any(|t| olo_kit_base::clipboard::FILES.contains(&t.as_str())) {
        otherwise(then);
        return;
    }
    olo_kit::clipboard::paste_as(olo_kit_base::clipboard::FILES.iter().map(|t| (*t).to_owned()).collect(), move |got| {
        let paths = got.and_then(|(mime, bytes)| olo_kit_base::clipboard::copied_files(&mime, &bytes)).map(|(paths, _)| paths).unwrap_or_default();
        let here: Vec<PathBuf> = paths.into_iter().filter(|p| std::fs::symlink_metadata(p).is_ok()).collect();
        if here.is_empty() { otherwise(then) } else { then(Clipboard::Files(here)) }
    });
}

/// The clipboard's picture, of its own kind, to `then`; else nothing.
fn picture_else_nothing(then: Then) {
    olo_kit::clipboard::paste_as(vec!["image/png".into(), "image/".into()], move |got| {
        then(got.map_or(Clipboard::Nothing, |(mime, bytes)| Clipboard::Picture { mime, bytes }));
    });
}

/// Where files pasted or dropped on the terminal go ([`ArmadaApp::terminal_files`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Dest {
    /// Put in the agent's folder on the host, their paths typed in the terminal.
    Terminal,
}

/// The agent a paste is for, as it was when pasted: its run too, so that what arrives
/// after another run began, or another agent was shown, is typed into none.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Target {
    /// The host's entry, as the app keys it.
    pub host: String,
    pub tree_id: String,
    pub handle: String,
    pub pty_id: Option<String>,
    pub into: Dest,
}

/// A file to put: one of this computer's, or a picture's bytes with the name given it
/// (held once, whoever holds them till they go: a pin's attach block holds a pasted one).
pub(crate) enum Source {
    Path(PathBuf),
    Bytes { name: String, bytes: Arc<[u8]> },
}

/// How far an upload is: the file going (the `index`th of `count`) and the bytes of all.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Progress {
    pub name: String,
    pub index: usize,
    pub count: usize,
    pub done: u64,
    pub total: u64,
}

impl Progress {
    pub(crate) fn upload_label(&self) -> String {
        if self.count > 1 {
            olo_kit::tr!("Uploading {} of {}: {}…", self.index, self.count, self.name)
        } else {
            olo_kit::tr!("Uploading {}…", self.name)
        }
    }
}

/// How an upload ended: the paths on the host of those that arrived, and why the rest
/// didn't (said once), or that the person stopped it; and the names of any of it left in
/// the agent's folder that were to be taken away and couldn't be.
#[derive(Clone, Debug, Default)]
pub struct Uploaded {
    pub paths: Vec<String>,
    pub failed: Option<String>,
    pub stopped: bool,
    pub left: Vec<String>,
    /// One the host was told was taken and never said it kept: it may be there or not.
    unsure: Option<String>,
}

/// An upload under way.
pub struct Upload {
    pub target: Target,
    pub stop: Arc<AtomicBool>,
    pub progress: Progress,
    /// Stop was pressed: said at once, while what arrived is taken away.
    pub stopping: bool,
}

#[derive(Clone, Debug)]
pub enum FilesMsg {
    /// Files dropped on the terminal (their paths), or a paste there that the clipboard
    /// offers files or a picture to (none: it is read).
    Offered(Option<Vec<PathBuf>>),
    /// What the clipboard held, pasted into `Dest`.
    Pasted(Dest, Clipboard),
    Progress(Progress),
    Done(Target, Uploaded),
    Stop,
    /// The Agent menu's Remove Pasted Files…: what is there read, then asked about.
    RemovePasted,
    /// What was pasted into that agent, read as it was chosen on that host (its key); or why not.
    PastedRead(String, Result<PastedHere, String>),
    /// The alert's Remove: the files it named.
    RemovePastedConfirmed(PastedHere),
    /// How many went, or why not.
    PastedRemoved(PastedHere, Result<(), String>),
}

/// What people pasted into an agent's own folder, as read from its host when Remove Pasted
/// Files… was chosen: what its alert names, and all that its Remove takes, on that host
/// alone (the same tree and handle on another host are another agent).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PastedHere {
    /// The host it was read on ([`ArmadaApp::host_key`]'s).
    pub host: String,
    pub tree_id: String,
    pub handle: String,
    pub files: Vec<PastedFile>,
}

/// "pasted-2026-12-07-221503.png": when (UTC, a name and not a time to read), with no
/// spaces (an agent reads a path with one as two words), its kind's ending.
pub(crate) fn picture_name(mime: &str) -> String {
    let ending = match mime {
        "image/jpeg" => "jpg",
        "image/svg+xml" => "svg",
        m => m.strip_prefix("image/").filter(|e| !e.is_empty() && e.chars().all(|c| c.is_ascii_alphanumeric())).unwrap_or("png"),
    };
    let secs = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs());
    let (days, rest) = (secs / 86_400, secs % 86_400);
    // (Days to a date: Howard Hinnant's civil_from_days.)
    let z = days as i64 + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!("pasted-{year:04}-{month:02}-{day:02}-{:02}{:02}{:02}.{ending}", rest / 3600, rest / 60 % 60, rest % 60)
}

/// How long a host may take nothing, or say nothing, before an upload is given up.
pub(crate) const HOST_SILENT: Duration = Duration::from_secs(90);
/// How soon Stop is heard while a host takes nothing.
pub(crate) const STOP_HEARD: Duration = Duration::from_millis(250);
/// How long taking files away may take, all of it: a host that says nothing is not waited
/// on past this (Stop is a minute's silence otherwise).
pub(crate) const TAKE_AWAY_WITHIN: Duration = Duration::from_secs(10);

/// The files an alert named (`here`, as read when it was asked for) taken away: those
/// alone, never what was pasted since; one already gone doesn't refuse the rest.
fn remove_named(conn: &Arc<ArmadaConn>, here: &PastedHere) -> Result<(), String> {
    take_away(conn, &here.tree_id, &here.handle, here.files.iter().map(|p| p.name.clone()).collect(), TAKE_AWAY_WITHIN)
}

/// The files of `sources` put in `target`'s agent's folder on the host, one after another,
/// `progress` told as they go (at most ten times a second); stopped where `stop` is set, and
/// then what had arrived of them taken away too: a stopped paste leaves nothing. (What
/// couldn't be taken away in [`TAKE_AWAY_WITHIN`] is named in `left`.)
fn upload(conn: &Arc<ArmadaConn>, target: &Target, sources: Vec<Source>, stop: &AtomicBool, progress: &dyn Fn(Progress)) -> Uploaded {
    let mut out = put_each(conn, target, sources, stop, progress);
    let name = |path: &String| std::path::Path::new(path).file_name().map(|n| n.to_string_lossy().into_owned());
    // (The one under way the host takes away itself; and where the paste failed, the one
    // whose end the host never said, which it may have kept.)
    let going: Vec<String> = if out.stopped { std::mem::take(&mut out.paths).iter().chain(out.unsure.iter()).filter_map(name).collect() } else { out.unsure.iter().filter_map(name).collect() };
    if take_away(conn, &target.tree_id, &target.handle, going.clone(), TAKE_AWAY_WITHIN).is_err() {
        out.left = going;
    }
    out
}

/// Files `files` (attached: this computer's, or a pasted picture's bytes) put in agent
/// `handle`'s own folder for what names them (the bar's message, a pin's press), as a paste
/// puts them: one after another, each read as it is now, `progress` told as they go; what
/// arrived of one that failed taken away. The paths on the host of those put. (Nothing is
/// typed: what goes with them names them.)
pub(crate) fn put_for_message(conn: &Arc<ArmadaConn>, tree_id: &str, handle: &str, files: Vec<crate::attachments::Attached>, stop: &AtomicBool, progress: &dyn Fn(Progress)) -> Uploaded {
    let target = Target { host: String::new(), tree_id: tree_id.to_owned(), handle: handle.to_owned(), pty_id: None, into: Dest::Terminal };
    let mut out = upload(conn, &target, files.into_iter().map(crate::attachments::Attached::into_source).collect(), stop, progress);
    // (A message's files are all or none: those put before one failed, taken away.)
    if out.failed.is_some() {
        let put: Vec<String> = std::mem::take(&mut out.paths).iter().filter_map(|p| std::path::Path::new(p).file_name().map(|n| n.to_string_lossy().into_owned())).collect();
        if take_away(conn, tree_id, handle, put.clone(), TAKE_AWAY_WITHIN).is_err() {
            out.left.extend(put);
        }
    }
    out
}

/// Files `names` of agent `handle`'s folder of pasted files taken away: those of them still
/// there (one already gone doesn't refuse the rest), all within `within`, or why not (a
/// host that says nothing is not waited on past it).
pub(crate) fn take_away(conn: &Arc<ArmadaConn>, tree_id: &str, handle: &str, names: Vec<String>, within: Duration) -> Result<(), String> {
    if names.is_empty() {
        return Ok(());
    }
    let (said, heard) = std::sync::mpsc::channel();
    let (conn, tree_id, handle) = (conn.clone(), tree_id.to_owned(), handle.to_owned());
    let asked = std::thread::Builder::new().name("armada-take-away".into()).spawn(move || {
        let remove = |names: Vec<String>| match conn.call_reply(Request::PastedRemove { tree_id: tree_id.clone(), handle: handle.clone(), names, all: false }) {
            Ok(reply) if reply.ok => Ok(None),
            Ok(reply) => Ok(Some(reply)),
            Err(e) => Err(e),
        };
        let done = match remove(names.clone()) {
            Ok(None) => Ok(()),
            // (One of them already gone: those still there.)
            Ok(Some(refused)) if refused.error_code.as_deref() == Some("no_file") => match conn.call(Request::PastedList { tree_id: tree_id.clone(), handle: handle.clone() }) {
                Ok(ResponseData::Pasted { files, .. }) => {
                    let there: Vec<String> = names.into_iter().filter(|n| files.iter().any(|p| &p.name == n)).collect();
                    match if there.is_empty() { Ok(None) } else { remove(there) } {
                        Ok(None) => Ok(()),
                        Ok(Some(refused)) => Err(refused.error.unwrap_or_default()),
                        Err(e) => Err(e),
                    }
                }
                Ok(_) => Err(olo_kit::tr!("the host’s answer wasn’t understood ({})", "pasted_list")),
                Err(e) => Err(e),
            },
            Ok(Some(refused)) => Err(refused.error.unwrap_or_default()),
            Err(e) => Err(e),
        };
        let _ = said.send(done);
    });
    if let Err(e) = asked {
        return Err(e.to_string());
    }
    heard.recv_timeout(within).unwrap_or_else(|_| Err(olo_kit::tr!("the host said nothing for {} seconds", within.as_secs())))
}

fn put_each(conn: &ArmadaConn, target: &Target, sources: Vec<Source>, stop: &AtomicBool, progress: &dyn Fn(Progress)) -> Uploaded {
    let mut out = Uploaded::default();
    // (Each opened first: a folder, or one not there, is said before anything goes.)
    let mut opened = Vec::new();
    for source in sources {
        match source {
            Source::Path(path) => {
                let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| "file".into());
                // (Opened without waiting, then looked at: a pipe's open waits for a writer.)
                let file = match std::os::unix::fs::OpenOptionsExt::custom_flags(std::fs::OpenOptions::new().read(true), libc::O_NONBLOCK).open(&path) {
                    Ok(file) => file,
                    Err(e) => {
                        // (In words, never the system's: a file attached to a pin and gone
                        // at its press was "No such file or directory (os error 2)" on its
                        // block, 2026-12-09.)
                        out.failed = Some(match e.kind() {
                            std::io::ErrorKind::NotFound => olo_kit::tr!("Couldn’t upload “{}”: it’s no longer there.", name),
                            std::io::ErrorKind::PermissionDenied => olo_kit::tr!("Couldn’t upload “{}”: it can’t be read.", name),
                            _ => olo_kit::tr!("Couldn’t upload “{}”: {}.", name, e),
                        });
                        return out;
                    }
                };
                match file.metadata() {
                    Ok(meta) if meta.is_file() => opened.push((name, meta.len(), Box::new(file) as Box<dyn std::io::Read + Send>)),
                    Ok(meta) if meta.is_dir() => {
                        out.failed = Some(olo_kit::tr!("“{}” is a folder: Olo Agent Armada pastes files. Paste the files in it, or an archive of it.", name));
                        return out;
                    }
                    _ => {
                        out.failed = Some(olo_kit::tr!("“{}” isn’t a file: nothing was uploaded.", name));
                        return out;
                    }
                }
            }
            Source::Bytes { name, bytes } => opened.push((name, bytes.len() as u64, Box::new(std::io::Cursor::new(bytes)) as Box<dyn std::io::Read + Send>)),
        }
    }
    let total: u64 = opened.iter().map(|(_, size, _)| size).sum();
    let count = opened.len();
    let mut done = 0u64;
    let mut told = Instant::now();
    for (index, (name, size, mut bytes)) in opened.into_iter().enumerate() {
        let tell = |done: u64| progress(Progress { name: name.clone(), index: index + 1, count, done, total });
        tell(done);
        let failed = |why: String| Some(olo_kit::tr!("Couldn’t upload “{}”: {}.", name, olo_kit_base::words::of_said(why.trim_end_matches('.'))));
        let put = FileAsk::Put { tree_id: target.tree_id.clone(), handle: target.handle.clone(), name: name.clone(), size, confirms: true };
        let stream = match conn.open_files(put) {
            Ok(stream) => stream,
            Err(e) => {
                out.failed = failed(e);
                return out;
            }
        };
        // (Written and read a little at a time: a host that stops taking it, or answering,
        // paused or its network stalled, mustn't keep Stop from being heard.)
        let _ = stream.set_read_timeout(Some(STOP_HEARD));
        let _ = stream.set_write_timeout(Some(STOP_HEARD));
        let Ok(mut to_host) = stream.try_clone() else {
            out.failed = failed(olo_kit::tr!("the host couldn’t be reached").into());
            return out;
        };
        let mut answers = BufReader::new(stream);
        match answer(&mut answers, stop) {
            Ok(Some(first)) if first.ok => {}
            Ok(Some(first)) => {
                out.failed = failed(first.why());
                return out;
            }
            Ok(None) => {
                out.stopped = true;
                return out;
            }
            Err(e) => {
                out.failed = failed(e);
                return out;
            }
        }
        let mut reported = 0;
        match send_bytes(&mut bytes, &mut to_host, size, stop, |_, sent| {
            if sent > reported && told.elapsed() >= Duration::from_millis(100) {
                reported = sent;
                told = Instant::now();
                tell(done + sent);
            }
        }) {
            Ok(true) => {}
            Ok(false) => {
                out.stopped = true;
                return out;
            }
            Err(why) => {
                out.failed = failed(why);
                return out;
            }
        }
        done += size;
        match answer(&mut answers, stop) {
            // (The host keeps it once it hears we have its path, and says so: one stopped
            // before then is taken away there, as nothing of it would be told here.)
            Ok(Some(last)) if last.ok && last.confirm => {
                if to_host.write_all(format!("{}\n", f::TAKEN).as_bytes()).is_err() {
                    out.failed = failed(olo_kit::tr!("the connection ended").to_owned());
                    return out;
                }
                match answer(&mut answers, stop) {
                    Ok(Some(kept)) if kept.ok => out.paths.extend(last.path),
                    // (Taken, so kept there: taken away with the rest of what arrived.)
                    Ok(None) => {
                        out.paths.extend(last.path);
                        out.stopped = true;
                        return out;
                    }
                    // (Said taken, and its end never said: it may be there, and is taken away.)
                    Ok(Some(kept)) => {
                        out.unsure = last.path;
                        out.failed = failed(kept.why());
                        return out;
                    }
                    Err(e) => {
                        out.unsure = last.path;
                        out.failed = failed(e);
                        return out;
                    }
                }
            }
            Ok(Some(last)) if last.ok => out.paths.extend(last.path),
            Ok(Some(last)) => {
                out.failed = failed(last.why());
                return out;
            }
            Ok(None) => {
                out.stopped = true;
                return out;
            }
            Err(e) => {
                out.failed = failed(e);
                return out;
            }
        }
    }
    out
}

/// The host's next answer on a file's stream; none where `stop` was set as it waited. Read
/// a quarter second at a time (the stream's read timeout, [`STOP_HEARD`]), `stop` looked at
/// between: [`HOST_SILENT`] of nothing is a failure.
pub(crate) fn answer(from: &mut BufReader<std::os::unix::net::UnixStream>, stop: &AtomicBool) -> Result<Option<FileAnswer>, String> {
    read_frame(from, stop, f::MAX_FILES_HEADER)
}

/// The FILES byte pump, shared by terminal pastes and File Manager uploads.
pub(crate) fn send_bytes(file: &mut impl std::io::Read, to: &mut std::os::unix::net::UnixStream, size: u64, stop: &AtomicBool, mut sent_bytes: impl FnMut(&[u8], u64)) -> Result<bool, String> {
    let mut buf = vec![0u8; size.min(64 * 1024) as usize];
    let mut sent = 0u64;
    while sent < size {
        if stop.load(Ordering::Relaxed) {
            return Ok(false);
        }
        let want = (size - sent).min(buf.len() as u64) as usize;
        let n = match file.read(&mut buf[..want]) {
            Ok(0) => break,
            Ok(n) => n,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e.to_string()),
        };
        if !write_pieces(to, &buf[..n], stop, |written| {
            sent += written.len() as u64;
            sent_bytes(written, sent);
        })? {
            return Ok(false);
        }
    }
    if sent < size {
        return Err(olo_kit::tr!("it changed as it was read ({} of {})", size_said(sent), size_said(size)));
    }
    Ok(true)
}

pub(crate) fn write_bytes(to: &mut std::os::unix::net::UnixStream, bytes: &[u8], stop: &AtomicBool) -> Result<bool, String> {
    write_pieces(to, bytes, stop, |_| {})
}

fn write_pieces(to: &mut std::os::unix::net::UnixStream, mut bytes: &[u8], stop: &AtomicBool, mut progress: impl FnMut(&[u8])) -> Result<bool, String> {
    let mut took = Instant::now();
    while !bytes.is_empty() {
        if stop.load(Ordering::Relaxed) {
            return Ok(false);
        }
        match to.write(bytes) {
            Ok(0) => return Err(olo_kit::tr!("the connection ended").to_owned()),
            Ok(n) => {
                progress(&bytes[..n]);
                bytes = &bytes[n..];
                took = Instant::now();
            }
            Err(e) if matches!(e.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut | std::io::ErrorKind::Interrupted) => {
                // A short burst may fill the socket before the progress
                // reporter's next update. Let it publish the bytes that
                // did go even while this write is stalled.
                progress(&[]);
                if took.elapsed() >= HOST_SILENT {
                    return Err(olo_kit::tr!("the host took nothing for {} seconds", HOST_SILENT.as_secs()));
                }
            }
            Err(e) => return Err(olo_kit::tr!("the connection ended ({})", e)),
        }
    }
    Ok(true)
}

pub(crate) fn read_frame<T: serde::de::DeserializeOwned>(from: &mut BufReader<std::os::unix::net::UnixStream>, stop: &AtomicBool, limit: usize) -> Result<Option<T>, String> {
    let mut line = Vec::new();
    let mut heard = Instant::now();
    loop {
        if stop.load(Ordering::Relaxed) {
            return Ok(None);
        }
        let (before, room) = (line.len(), (limit as u64).saturating_sub(line.len() as u64));
        // (What a read that timed out part way through the line took is in `line` already:
        // the next goes on from there.)
        match from.by_ref().take(room).read_until(b'\n', &mut line) {
            Ok(_) => break,
            Err(e) if matches!(e.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut | std::io::ErrorKind::Interrupted) => {
                if line.len() > before {
                    heard = Instant::now();
                }
                if heard.elapsed() >= HOST_SILENT {
                    return Err(olo_kit::tr!("the host said nothing for {} seconds", HOST_SILENT.as_secs()));
                }
            }
            Err(e) => return Err(e.to_string()),
        }
    }
    let line = String::from_utf8_lossy(&line);
    if line.trim().is_empty() {
        return Err(olo_kit::tr!("the host ended the upload").into());
    }
    serde_json::from_str(&line).map(Some).map_err(|e| olo_kit::tr!("the host’s answer wasn’t understood ({})", e))
}

/// The paths as typed: each read back by a shell as one word, a space after the last.
fn typed(paths: &[String]) -> String {
    paths.iter().map(|p| f::sh_quote(p) + " ").collect()
}

impl ArmadaApp {
    pub(crate) fn files_message(&mut self, msg: FilesMsg, cx: &mut Cx<Self>) {
        match msg {
            FilesMsg::Offered(Some(paths)) => self.files_message(FilesMsg::Pasted(self.terminal_files(), Clipboard::Files(paths)), cx),
            FilesMsg::Offered(None) => {
                let (to, into) = (cx.messenger(), self.terminal_files());
                read_clipboard(move |got| {
                    to.send(Msg::Files(FilesMsg::Pasted(into, got)));
                });
            }
            FilesMsg::Pasted(Dest::Terminal, Clipboard::Text(text)) => self.terminal.update(cx, |t, cx| t.paste_text(text, cx)),
            FilesMsg::Pasted(_, Clipboard::Nothing) => {}
            FilesMsg::Pasted(into, Clipboard::Files(paths)) => self.start_upload(into, paths.into_iter().map(Source::Path).collect(), cx),
            FilesMsg::Pasted(into, Clipboard::Picture { mime, bytes }) => self.start_upload(into, vec![Source::Bytes { name: picture_name(&mime), bytes: bytes.into() }], cx),
            FilesMsg::Progress(progress) => {
                if let Some(upload) = &mut self.upload {
                    upload.progress = progress;
                    cx.invalidate();
                }
            }
            FilesMsg::Stop => {
                if let Some(upload) = &mut self.upload {
                    upload.stop.store(true, Ordering::Relaxed);
                    // (Said at once: the worker may yet be taking away what arrived.)
                    upload.stopping = true;
                    cx.invalidate();
                }
            }
            FilesMsg::Done(target, uploaded) => {
                self.upload = None;
                self.uploaded(target, uploaded, cx);
                cx.invalidate();
            }
            FilesMsg::RemovePasted => {
                let (Some(agent), Some(conn)) = (self.current_agent(), self.conn.clone()) else { return };
                let (host, tree_id, handle) = (self.host_key(), agent.tree_id.clone(), agent.handle.clone());
                cx.work(
                    move || {
                        let read = match conn.call(Request::PastedList { tree_id: tree_id.clone(), handle: handle.clone() }) {
                            Ok(ResponseData::Pasted { files, .. }) => Ok(PastedHere { host: host.clone(), tree_id, handle, files }),
                            Ok(_) => Ok(PastedHere { host: host.clone(), tree_id, handle, files: Vec::new() }),
                            Err(e) => Err(olo_kit::tr!("Couldn’t read the files pasted into {}: {}.", handle, olo_kit_base::words::of_said(e.trim_end_matches('.')))),
                        };
                        (host, read)
                    },
                    |(host, read)| Msg::Files(FilesMsg::PastedRead(host, read)),
                );
            }
            // (Read on a host no longer the one connected: about another agent now, so nothing
            // is said or asked of it.)
            FilesMsg::PastedRead(host, _) if host != self.host_key() => {}
            FilesMsg::PastedRead(_, Err(why)) => {
                self.toast = Some((why, true));
                cx.invalidate();
            }
            FilesMsg::PastedRead(_, Ok(here)) if here.files.is_empty() => {
                self.toast = Some((olo_kit::tr!("Nothing is pasted into {}.", here.handle), false));
                cx.invalidate();
            }
            FilesMsg::PastedRead(_, Ok(here)) => {
                let bytes: u64 = here.files.iter().map(|p| p.size).sum();
                let message = format!(
                    "{}\n\n{}",
                    olo_kit::tr!("Remove the files pasted into {}?", here.handle),
                    olo_kit::tr!(
                        "{}, {} in all, in {}’s folder on the host. Once they’re gone, {} can’t read them; nothing else of the agent’s is touched.",
                        olo_kit::words::count(here.files.len() as u64, "1 file", "{n} files"),
                        size_said(bytes),
                        here.handle,
                        here.handle
                    )
                );
                let to = cx.messenger();
                // (Cancel last, the default, and Escape's.)
                olo_kit::widgets::open_alert(cx, "Olo Agent Armada", "warning", &message, &["Remove", "Cancel"], move |choice, _| {
                    if *choice == Some(0) {
                        to.send(Msg::Files(FilesMsg::RemovePastedConfirmed(here.clone())));
                    }
                });
            }
            // (Asked on one host, and another connected since: its files of those names are
            // another agent's, and nothing is taken from it.)
            FilesMsg::RemovePastedConfirmed(here) if here.host != self.host_key() => {
                self.toast = Some((olo_kit::tr!("Nothing was removed from {}’s folder: another host is connected now.", here.handle), true));
                cx.invalidate();
            }
            FilesMsg::RemovePastedConfirmed(here) => {
                let Some(conn) = self.conn.clone() else { return };
                cx.work(
                    move || {
                        let done = remove_named(&conn, &here);
                        (here, done)
                    },
                    |(here, done)| Msg::Files(FilesMsg::PastedRemoved(here, done)),
                );
            }
            FilesMsg::PastedRemoved(here, Ok(())) => {
                let said = olo_kit::words::fill(
                    &olo_kit::words::count(here.files.len() as u64, "1 file removed from {}’s folder.", "{n} files removed from {}’s folder."),
                    &[&here.handle],
                );
                self.toast = Some((said, false));
                cx.invalidate();
            }
            FilesMsg::PastedRemoved(here, Err(why)) => {
                self.toast = Some((olo_kit::tr!("Couldn’t remove the files pasted into {}: {}.", here.handle, olo_kit_base::words::of_said(why.trim_end_matches('.'))), true));
                cx.invalidate();
            }
        }
    }

    /// Where files pasted or dropped on the terminal go: the one place it is chosen. Today
    /// always put on the host with their paths typed in the terminal (a person's own
    /// terminal, an agent's); the terminal's lock (ARMADA-HOST-4 B) adds the other answer,
    /// an agent's locked terminal giving them to the message bar's attachments.
    pub(crate) fn terminal_files(&self) -> Dest {
        Dest::Terminal
    }

    fn start_upload(&mut self, into: Dest, sources: Vec<Source>, cx: &mut Cx<Self>) {
        let say = |this: &mut Self, said: &str, cx: &mut Cx<Self>| {
            this.toast = Some((said.to_owned(), true));
            cx.invalidate();
        };
        let Some(agent) = self.current_agent() else { return };
        if agent.lineage.read_only_fork {
            return say(self, &olo_kit::tr!("{} is a read-only fork: nothing is pasted into it.", agent.handle), cx);
        }
        // (Its paths would be typed into a terminal nobody reads: the files wait for a run.)
        if !agent.has_pty || matches!(agent.state, AgentState::Stopped | AgentState::Done | AgentState::Exited { .. }) {
            return say(self, &olo_kit::tr!("{} isn’t running: start it to paste files into it.", agent.handle), cx);
        }
        let Some(conn) = self.conn.clone() else { return say(self, olo_kit::tr!("Not connected to olo-armadad."), cx) };
        if !self.status.as_ref().is_some_and(|s| s.files) {
            return say(self, olo_kit::tr!("This host’s olo-armadad is older, and takes no files: update it (Hosts…, Update…) to paste files."), cx);
        }
        if self.upload.is_some() {
            return say(self, olo_kit::tr!("Files are being uploaded: wait for them, or stop them, before pasting more."), cx);
        }
        if sources.len() > f::PASTE_MAX_FILES {
            return say(self, &olo_kit::tr!("{} files at once is more than Olo Agent Armada pastes ({} at most).", sources.len(), f::PASTE_MAX_FILES), cx);
        }
        let target = Target { host: self.host_key(), tree_id: agent.tree_id.clone(), handle: agent.handle.clone(), pty_id: agent.pty_id.clone(), into };
        let stop = Arc::new(AtomicBool::new(false));
        let first = match &sources[..] {
            [Source::Path(p), ..] => p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default(),
            [Source::Bytes { name, .. }, ..] => name.clone(),
            [] => return,
        };
        self.upload = Some(Upload { target: target.clone(), stop: stop.clone(), progress: Progress { name: first, index: 1, count: sources.len(), done: 0, total: 0 } , stopping: false });
        self.toast = None;
        let to = cx.messenger();
        let _ = std::thread::Builder::new().name("armada-upload".into()).spawn(move || {
            let told = to.clone();
            let uploaded = upload(&conn, &target, sources, &stop, &move |p| {
                told.send(Msg::Files(FilesMsg::Progress(p)));
            });
            to.send(Msg::Files(FilesMsg::Done(target, uploaded)));
        });
        cx.invalidate();
    }

    /// What arrived typed where it was pasted, if that is still there to type into; what
    /// didn't, said once.
    fn uploaded(&mut self, target: Target, uploaded: Uploaded, cx: &mut Cx<Self>) {
        let here = self.host_key() == target.host && self.current_agent().is_some_and(|a| a.tree_id == target.tree_id && a.handle == target.handle && a.pty_id == target.pty_id);
        let arrived = uploaded.paths.len();
        if uploaded.stopped {
            let left = uploaded.left.len();
            let said = if left == 0 {
                olo_kit::tr!("Upload stopped: nothing of it is left on the host.").to_owned()
            } else {
                // (Those that had arrived are taken away as it stops: these couldn't be.)
                olo_kit::tr!(
                    "Upload stopped, but {} already in {}’s folder couldn’t be taken away: Agent ▸ Remove Pasted Files… removes them.",
                    olo_kit::words::count(left as u64, "1 file", "{n} files"),
                    target.handle
                )
            };
            self.toast = Some((said, false));
            return;
        }
        if arrived > 0 {
            if here {
                let text = typed(&uploaded.paths);
                match target.into {
                    Dest::Terminal => self.terminal.update(cx, |t, cx| t.paste_text(text, cx)),
                }
            } else if uploaded.failed.is_none() {
                let at = uploaded.paths.iter().map(|p| f::sh_quote(p)).collect::<Vec<_>>().join(" ");
                self.toast = Some((olo_kit::tr!("Uploaded to {}’s folder (another agent is shown now, so nothing was typed): {}", target.handle, at), false));
            }
        }
        if let Some(why) = uploaded.failed {
            // (The one whose end the host never said, which couldn't be taken away either.)
            let said = if uploaded.left.is_empty() {
                why
            } else {
                format!("{why} {}", olo_kit::tr!("One file may still be in {}’s folder: Agent ▸ Remove Pasted Files… removes it.", target.handle))
            };
            self.toast = Some((said, true));
        }
    }

    /// How the upload under way for the agent shown stands, under its terminal: how far
    /// (a bar), the file going, and a way to stop it.
    pub(crate) fn upload_strip(&self, compact: bool, cx: &mut Cx<Self>) -> Option<Element> {
        let upload = self.upload.as_ref()?;
        let agent = self.current_agent()?;
        if self.host_key() != upload.target.host || agent.tree_id != upload.target.tree_id || agent.handle != upload.target.handle {
            return None;
        }
        let p = &upload.progress;
        let label = if upload.stopping { olo_kit::tr!("Stopping…").to_owned() } else { p.upload_label() };
        let trailing = if p.total > 0 && !upload.stopping { olo_kit::tr!("{} of {}", size_said(p.done), size_said(p.total)) } else { String::new() };
        let fraction = if p.total > 0 { p.done as f32 / p.total as f32 } else { 0.0 };
        let bar_h = if compact { 6.0 } else { 8.0 };
        let bar = olo_kit::widgets::StatusBar::new(fraction).label(label).trailing(trailing).color(olo_kit::style::neutral_bar(&olo_kit::theme::palette())).bar_height(bar_h);
        // ("Stop Upload": the agent's own Stop is just above it.)
        let stop = olo_kit::widgets::Button::new("Stop Upload")
            .small()
            .tip("Stop the upload: what came of it is taken away on the host.")
            .enabled(!upload.stopping)
            .on_click(cx.msg(Msg::Files(FilesMsg::Stop)));
        // (Stop beside the bar, centred on it, as a BeOS status window's: on the line of the
        // figures above it, it stood a few pixels off them, neither level nor apart.)
        let under_bar = (olo_kit::widgets::SMALL_BUTTON_HEIGHT - bar_h) / 2.0;
        // (A tight window's page ends 4 pt from its bottom edge: a button there wants the window's inset.)
        let tight = f32::from(cx.viewport_size().height) < crate::TIGHT_WINDOW_H;
        Some(
            div()
                .flex()
                .flex_row()
                .items_end()
                .gap(px(m::SPACING))
                .w_full()
                .flex_shrink_0()
                .pb(px(if tight { m::WINDOW_INSET - 4.0 } else { 0.0 }))
                .child(div().flex_1().min_w_0().pb(px(under_bar)).child(bar))
                .child(div().flex_shrink_0().child(stop))
                .into_element(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A host that goes quiet (paused, or its network stalled) after the put's header, after
    /// its yes, or after every byte: Stop still ends the upload within two seconds, said as
    /// stopped, not as a failure.
    #[test]
    fn stop_is_heard_whenever_the_host_goes_quiet() {
        let dir = crate::test_dir::TestDir::new("upload-test");
        type Host = fn(&mut std::os::unix::net::UnixStream);
        let quiet_after: [(&str, Host); 3] = [
            ("the header", |_| {}),
            ("its yes", |stream| say(stream, &olo_armada_proto::files::FileAnswer { ok: true, ..Default::default() })),
            ("every byte", |stream| {
                say(stream, &olo_armada_proto::files::FileAnswer { ok: true, ..Default::default() });
                let mut all = vec![0u8; 4096];
                stream.read_exact(&mut all).unwrap();
            }),
        ];
        for (n, (when, host)) in quiet_after.into_iter().enumerate() {
            let sock = dir.join(format!("{n}.sock"));
            let listener = std::os::unix::net::UnixListener::bind(&sock).unwrap();
            let host = std::thread::spawn(move || {
                let (mut stream, _) = listener.accept().unwrap();
                header(&mut stream);
                host(&mut stream);
                std::thread::sleep(Duration::from_secs(4));
            });
            let stop = stop_soon();
            let began = Instant::now();
            let done = upload(&conn(sock), &target(), vec![Source::Bytes { name: "big.bin".into(), bytes: vec![0; 4096].into() }], &stop, &|_| {});
            assert!(done.stopped && done.failed.is_none(), "quiet after {when}: {done:?}");
            assert!(began.elapsed() < Duration::from_secs(2), "quiet after {when}: Stop was heard only after {:?}", began.elapsed());
            host.join().unwrap();
        }
    }

    /// A paste of two files stopped on the second: the first, already in the agent's folder,
    /// is taken away by name too, so nothing of the paste is left that nobody was told of.
    #[test]
    fn a_stopped_paste_takes_away_what_had_arrived() {
        let dir = crate::test_dir::TestDir::new("upload-stop");
        let sock = dir.join("d.sock");
        let listener = std::os::unix::net::UnixListener::bind(&sock).unwrap();
        let host = std::thread::spawn(move || {
            let (mut first, _) = listener.accept().unwrap();
            header(&mut first);
            say(&mut first, &olo_armada_proto::files::FileAnswer { ok: true, ..Default::default() });
            first.read_exact(&mut [0u8; 3]).unwrap();
            say(&mut first, &olo_armada_proto::files::FileAnswer { ok: true, path: Some("/state/agents/a1/files/a.txt".into()), ..Default::default() });
            let (mut second, _) = listener.accept().unwrap();
            header(&mut second);
            // (Quiet till Stop: then the app asks again, on a connection of its own.)
            let (mut asked, _) = listener.accept().unwrap();
            let mut line = String::new();
            BufReader::new(&asked).read_line(&mut line).unwrap();
            let env: olo_armada_proto::RpcEnvelope = serde_json::from_str(&line).unwrap();
            let reply = olo_armada_proto::RpcReply::ok(env.id, ResponseData::Pasted { files: Vec::new(), retention_days: 30 });
            asked.write_all(format!("{}\n", serde_json::to_string(&reply).unwrap()).as_bytes()).unwrap();
            drop(second);
            env.request
        });
        let stop = stop_soon();
        let sources = vec![Source::Bytes { name: "a.txt".into(), bytes: b"abc".to_vec().into() }, Source::Bytes { name: "b.bin".into(), bytes: vec![0; 4096].into() }];
        let done = upload(&conn(sock), &target(), sources, &stop, &|_| {});
        assert!(done.stopped && done.paths.is_empty(), "{done:?}");
        match host.join().unwrap() {
            Request::PastedRemove { tree_id, handle, names, all } => assert_eq!((tree_id.as_str(), handle.as_str(), names, all), ("t", "a", vec!["a.txt".to_owned()], false)),
            other => panic!("the host was asked {other:?}"),
        }
    }

    fn conn(sock: PathBuf) -> Arc<ArmadaConn> {
        let user = olo_armada_proto::UserIdentity { handle: "zoe".into(), email: String::new(), display_name: String::new(), auth_level: olo_armada_proto::AuthLevel::LocalPeer { uid: 0 } };
        Arc::new(ArmadaConn::LocalUnix { sock_path: sock, user, next_id: Arc::new(std::sync::atomic::AtomicU64::new(1)), wait: crate::transport::ANSWER_WAIT })
    }

    /// A paste stopped on its second file while the host, having kept the first, says
    /// nothing more (paused, or its network gone): the upload still ends within
    /// [`TAKE_AWAY_WITHIN`] of the press, said as stopped, the first file named as left.
    #[test]
    fn a_stop_ends_in_time_while_the_host_keeps_what_arrived_and_goes_quiet() {
        let dir = crate::test_dir::TestDir::new("upload-quiet");
        let sock = dir.join("d.sock");
        let listener = std::os::unix::net::UnixListener::bind(&sock).unwrap();
        std::thread::spawn(move || {
            let (mut first, _) = listener.accept().unwrap();
            header(&mut first);
            say(&mut first, &olo_armada_proto::files::FileAnswer { ok: true, ..Default::default() });
            first.read_exact(&mut [0u8; 3]).unwrap();
            let path = Some("/state/agents/a1/files/a.txt".to_owned());
            say(&mut first, &olo_armada_proto::files::FileAnswer { ok: true, path: path.clone(), confirm: true, ..Default::default() });
            let mut taken = String::new();
            BufReader::new(&first).read_line(&mut taken).unwrap();
            assert_eq!(taken.trim(), f::TAKEN);
            say(&mut first, &olo_armada_proto::files::FileAnswer { ok: true, path, ..Default::default() });
            let (mut second, _) = listener.accept().unwrap();
            header(&mut second);
            // (Quiet from here on: the clean-up's connection is never even taken.)
            std::thread::sleep(Duration::from_secs(TAKE_AWAY_WITHIN.as_secs() + 5));
        });
        let stop = stop_soon();
        let sources = vec![Source::Bytes { name: "a.txt".into(), bytes: b"abc".to_vec().into() }, Source::Bytes { name: "b.bin".into(), bytes: vec![0; 4096].into() }];
        let began = Instant::now();
        let done = upload(&conn(sock), &target(), sources, &stop, &|_| {});
        // (Stop is pressed 400 ms in.)
        let after_press = began.elapsed().saturating_sub(Duration::from_millis(400));
        assert!(done.stopped && done.failed.is_none() && done.paths.is_empty(), "{done:?}");
        assert_eq!(done.left, ["a.txt"]);
        assert!(after_press < TAKE_AWAY_WITHIN + Duration::from_secs(2), "the upload ended {after_press:?} after Stop");
    }

    /// Remove takes the files its alert named, read when it was asked for: one pasted since
    /// stays, and one that went meanwhile doesn't refuse the rest. (The host here keeps a
    /// folder as the daemon does: a name not there refuses the whole call.)
    #[test]
    fn remove_takes_what_the_alert_named_and_nothing_pasted_since() {
        let dir = crate::test_dir::TestDir::new("remove-named");
        let sock = dir.join("d.sock");
        let listener = std::os::unix::net::UnixListener::bind(&sock).unwrap();
        let file = |name: &str| PastedFile { name: name.into(), size: 1, at_ms: 0 };
        // (Read for the alert: a.txt and c.txt. Since then c.txt went and b.txt came.)
        let alert = PastedHere { host: String::new(), tree_id: "t".into(), handle: "a".into(), files: vec![file("a.txt"), file("c.txt")] };
        let folder = Arc::new(std::sync::Mutex::new(vec![file("a.txt"), file("b.txt")]));
        let kept = folder.clone();
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let mut stream = stream.unwrap();
                let mut line = String::new();
                BufReader::new(&stream).read_line(&mut line).unwrap();
                let env: olo_armada_proto::RpcEnvelope = serde_json::from_str(&line).unwrap();
                let mut files = kept.lock().unwrap();
                let reply = match env.request {
                    Request::PastedList { .. } => olo_armada_proto::RpcReply::ok(env.id, ResponseData::Pasted { files: files.clone(), retention_days: 30 }),
                    Request::PastedRemove { all: true, .. } => {
                        files.clear();
                        olo_armada_proto::RpcReply::ok(env.id, ResponseData::Pasted { files: Vec::new(), retention_days: 30 })
                    }
                    Request::PastedRemove { names, .. } if names.iter().all(|n| files.iter().any(|p| &p.name == n)) => {
                        files.retain(|p| !names.contains(&p.name));
                        olo_armada_proto::RpcReply::ok(env.id, ResponseData::Pasted { files: files.clone(), retention_days: 30 })
                    }
                    Request::PastedRemove { .. } => olo_armada_proto::RpcReply::err(env.id, "no_file", "not a file pasted into a"),
                    other => panic!("asked {other:?}"),
                };
                stream.write_all(format!("{}\n", serde_json::to_string(&reply).unwrap()).as_bytes()).unwrap();
            }
        });
        assert_eq!(remove_named(&conn(sock), &alert), Ok(()));
        assert_eq!(*folder.lock().unwrap(), [file("b.txt")]);
    }

    fn target() -> Target {
        Target { host: "local".into(), tree_id: "t".into(), handle: "a".into(), pty_id: None, into: Dest::Terminal }
    }

    /// Stop, pressed 400 ms from now.
    fn stop_soon() -> Arc<AtomicBool> {
        let stop = Arc::new(AtomicBool::new(false));
        let pressed = stop.clone();
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(400));
            pressed.store(true, Ordering::Relaxed);
        });
        stop
    }

    /// The put's header read, byte by byte (so nothing after it is taken).
    fn header(stream: &mut std::os::unix::net::UnixStream) {
        let mut byte = [0u8; 1];
        while stream.read(&mut byte).unwrap_or(0) == 1 && byte[0] != b'\n' {}
    }

    fn say(stream: &mut std::os::unix::net::UnixStream, answer: &olo_armada_proto::files::FileAnswer) {
        stream.write_all(format!("{}\n", serde_json::to_string(answer).unwrap()).as_bytes()).unwrap();
    }
}
