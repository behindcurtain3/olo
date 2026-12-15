//! Files both ways ([`olo_armada_proto::files`]): a person's files put in an agent's own
//! folder, and the items agents send the people of their tree.
//!
//! An agent's folder (`STATE/agents/ID/files`) is its own, by its path (with no sandbox,
//! any process of the account can reach it): the daemon writes in it, through the folder's
//! descriptor, each file under
//! a name of its own first and then renamed to a free one, never over one there. The items
//! agents send are kept in the daemon's own folder (`STATE/deliveries`), named by their ids,
//! with a row each in the database. The daemon never opens a path an agent names: an
//! agent's `oa` reads its file, as the agent, and gives the bytes.
//! Both keep within limits said when they refuse, and go with the tree's `retention_days`.

use std::collections::HashMap;
use std::io::{BufRead as _, BufReader, Read as _, Write as _};
use std::os::fd::AsRawFd as _;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::time::Duration;

use olo_armada_proto::files::{self as f, Delivery, DeliveryKind, DeliveryOwner, FileAnswer, FileAsk, FileHeader, PastedFile, size_said};
use olo_armada_proto::{CallerContext, EventKind, Principal, Request, ResponseData, ServerPush, UserIdentity, new_id, now_ms};
use olo_sync::Mutex;
use sha2::Digest as _;

use super::ArmadaEngine;
use super::access::Who;
use super::runs::HeldDir;

#[path = "pin_files.rs"]
pub(crate) mod pin_files;

/// The name of an agent's own folder of the files a person put for it.
pub const AGENT_FILES: &str = "files";
/// The folder beside an agent's own where the daemon puts the pictures of its pins, drawn
/// for it (`STATE/agents/ID/pins`, [`crate::engine`]'s `pin_draw`): the daemon's alone to
/// write and to remove from. Nothing a person pastes or sends goes there, so a picture never
/// takes a person's file's place, nor counts as pasted, nor is listed as pasted.
pub const AGENT_PINS: &str = "pins";
/// How the file of a message too long for the road it comes by begins its name, in its
/// agent's folder ([`write_message`]): never listed among a person's files.
pub const MESSAGE_FILE: &str = ".olo-message-";
/// The daemon's own folder of the items agents sent, in its state folder.
const DELIVERIES: &str = "deliveries";
/// How long a file's stream may say nothing before it is given up.
pub(super) const STALL: Duration = Duration::from_secs(60);
/// How a file being written begins its name, in either folder: never shown to anyone, and
/// removed where one is left (the daemon ended as it wrote).
const PART: &str = ".olo-part-";
/// How long a part may go unwritten before it is taken for left by a transfer that ended
/// with a daemon. One under way is written to at least once a [`STALL`] (its stream gives
/// up after that much silence, and takes its part away), whichever daemon serves it; and
/// what a transfer has just renamed into place was written to as it ended. Nothing younger
/// is swept.
const PART_LEFT: Duration = Duration::from_secs(2 * STALL.as_secs());

/// The room transfers under way have taken, by what it counts against (an agent's folder,
/// a tree's sent files): two at once are each counted against the other.
#[derive(Default)]
pub struct Files {
    held: Mutex<HashMap<String, u64>>,
}

/// Room held for a transfer under way, given back as it ends, however it ends.
pub(super) struct Held<'a> {
    files: &'a Files,
    key: String,
    bytes: u64,
}

impl Drop for Held<'_> {
    fn drop(&mut self) {
        let mut held = self.files.held.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(n) = held.get_mut(&self.key) {
            *n = n.saturating_sub(self.bytes);
            if *n == 0 {
                held.remove(&self.key);
            }
        }
    }
}

impl Files {
    /// `bytes` held against `key`, where they fit within `most` beside `there` (what is
    /// kept) and what is held already; else what is kept and held, to say.
    pub(super) fn hold(&self, key: String, there: u64, bytes: u64, most: u64) -> Result<Held<'_>, u64> {
        let mut held = self.held.lock().unwrap_or_else(|e| e.into_inner());
        let used = there + held.get(&key).copied().unwrap_or(0);
        if used.saturating_add(bytes) > most {
            return Err(used);
        }
        *held.entry(key.clone()).or_default() += bytes;
        Ok(Held { files: self, key, bytes })
    }
}

/// Agent `agent_id`'s folder of files a person put for it (there or not).
pub fn agent_files_dir(engine: &ArmadaEngine, agent_id: &str) -> Option<PathBuf> {
    (!agent_id.is_empty() && !agent_id.contains(['/', '.'])).then(|| files_dir_in(&engine.state_dir, agent_id))
}

/// Agent `agent_id`'s own folder in the daemon's state `state`: where a message too long
/// for its road is put whole, and what people paste or send for it, for it to read. Its
/// rules name it as its own (`hooks::agent_rules`).
pub fn files_dir_in(state: &Path, agent_id: &str) -> PathBuf {
    state.join("agents").join(agent_id).join(AGENT_FILES)
}

/// Agent `agent_id`'s folder of its pins' pictures in the daemon's state `state`
/// ([`AGENT_PINS`]). Its rules name it (`hooks::agent_rules`).
pub fn pins_dir_in(state: &Path, agent_id: &str) -> PathBuf {
    state.join("agents").join(agent_id).join(AGENT_PINS)
}

/// Agent `agent_id`'s folder of its pins' pictures (there or not).
pub fn agent_pins_dir(engine: &ArmadaEngine, agent_id: &str) -> Option<PathBuf> {
    (!agent_id.is_empty() && !agent_id.contains(['/', '.'])).then(|| pins_dir_in(&engine.state_dir, agent_id))
}

/// The one name `path` names directly in agent `agent_id`'s folder of pins' pictures, by
/// its words alone: exactly that folder's path and one name more (no `/` in it, never `.`
/// or `..`). Nothing else (the folder itself, anything named in other words) is.
pub(crate) fn in_pins_folder<'a>(engine: &ArmadaEngine, agent_id: &str, path: &'a str) -> Option<&'a str> {
    let pins = agent_pins_dir(engine, agent_id)?;
    let name = path.strip_prefix(pins.to_str()?)?.strip_prefix('/')?;
    (!name.is_empty() && name != "." && name != ".." && !name.contains('/')).then_some(name)
}

/// The most an agent's own folder may hold for a look over all of it (a `Glob` or a `Grep`
/// of it) to be allowed by the daemon, which reads the folder once to judge it: past that,
/// its harness asks a person, as for any folder.
pub const OWN_LOOK_MOST: usize = 4096;

/// What a harness's `path` names in agent `agent_id`'s own folder, by its words alone: the
/// folder itself (`Some(None)`), one name directly in it (`Some(Some(name))`), or neither.
/// Exactly the folder's path as its rules give it ([`files_dir_in`]), or that and one name
/// more (no `/` in it, never `.` or `..`): anything named in other words (relative, through
/// a `.` or a `..`, a name in a folder in it) is neither.
pub(crate) fn in_own_folder<'a>(engine: &ArmadaEngine, agent_id: &str, path: &'a str) -> Option<Option<&'a str>> {
    let own = agent_files_dir(engine, agent_id)?;
    let rest = path.strip_prefix(own.to_str()?)?;
    let Some(name) = rest.strip_prefix('/') else { return rest.is_empty().then_some(None) };
    if name.is_empty() {
        return Some(None);
    }
    (name != "." && name != ".." && !name.contains('/')).then_some(Some(name))
}

/// Agent `agent_id`'s own folder, held where it is: opened from the daemon's state a folder
/// at a time, none of `agents`, its id's and its own through a link.
pub(crate) fn own_folder(engine: &ArmadaEngine, agent_id: &str) -> Option<HeldDir> {
    agent_folder(engine, agent_id, AGENT_FILES)
}

/// Agent `agent_id`'s folder of its pins' pictures ([`AGENT_PINS`]), held as
/// [`own_folder`] holds its own.
pub(crate) fn pins_folder(engine: &ArmadaEngine, agent_id: &str) -> Option<HeldDir> {
    agent_folder(engine, agent_id, AGENT_PINS)
}

fn agent_folder(engine: &ArmadaEngine, agent_id: &str, what: &str) -> Option<HeldDir> {
    use std::os::unix::fs::OpenOptionsExt as _;
    agent_files_dir(engine, agent_id)?;
    let state = std::fs::OpenOptions::new().read(true).custom_flags(libc::O_DIRECTORY | libc::O_CLOEXEC).open(&engine.state_dir).ok()?;
    let mut held = HeldDir(state.into());
    for name in ["agents", agent_id, what] {
        held = HeldDir(held.at(name, libc::O_RDONLY | libc::O_DIRECTORY, 0).ok()?);
    }
    Some(held)
}

pub use olo_armada_proto::files::MESSAGE_FILES_MAX;

/// The files a person sends `agent` with a message (`Request::Send`'s `files`): each a
/// bare name its upload into the agent's own folder answered, made a path here, a regular
/// file there now and never one a link names. Refused in words where one isn't.
pub fn message_files(engine: &ArmadaEngine, agent: &crate::db::StoredAgent, names: &[String]) -> Result<Vec<olo_armada_proto::EntryFile>, (String, String)> {
    use std::os::unix::fs::OpenOptionsExt as _;
    if names.len() > MESSAGE_FILES_MAX {
        return Err(("too_many_files".into(), format!("a message carries at most {MESSAGE_FILES_MAX} files ({} given)", names.len())));
    }
    let refuse = |why: String| Err(("bad_file".to_owned(), why));
    let Some(dir) = agent_files_dir(engine, &agent.agent_id) else {
        return refuse(format!("{} has no folder of its own for files", agent.manifest.handle));
    };
    let mut out = Vec::with_capacity(names.len());
    for name in names {
        if name.is_empty() || name == "." || name == ".." || name.contains(['/', '\0']) || name.starts_with(PART) {
            return refuse(format!("`{name}` isn't a file's name in {}'s folder: a message names the files put there, by name alone", agent.manifest.handle));
        }
        let path = dir.join(name);
        let opened = std::fs::OpenOptions::new().read(true).custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_CLOEXEC).open(&path);
        let size = match opened.and_then(|f| f.metadata()) {
            Ok(m) if m.is_file() => m.len(),
            _ => return refuse(format!("{}'s folder has no file `{name}` (put it there first; a link is never followed)", agent.manifest.handle)),
        };
        out.push(olo_armada_proto::EntryFile { path: path.to_string_lossy().into_owned(), size, block: None });
    }
    Ok(out)
}

/// Serves a connection turned to a file's stream (`said`: its header, after
/// [`f::FILES_HEADER`]): `principal`'s, on the daemon's own socket where `people`.
pub fn serve(engine: &ArmadaEngine, said: &str, mut reader: BufReader<UnixStream>, mut out: UnixStream, principal: &Principal, people: bool) {
    // (One that stalls gives its room back: a minute with nothing said is the end of it.)
    let _ = out.set_read_timeout(Some(STALL));
    let _ = out.set_write_timeout(Some(STALL));
    let last = match serde_json::from_str::<FileHeader>(said) {
        Err(e) => Some(FileAnswer::refused("bad_header", format!("not a file's header: {e}"))),
        Ok(header) => match (header.ask, principal) {
            (FileAsk::Put { tree_id, handle, name, size, confirms }, Principal::Operator) if people => put(engine, &tree_id, &handle, &name, size, confirms, header.user.as_ref(), &mut reader, &mut out),
            (FileAsk::Get { tree_id, item_id }, Principal::Operator) if people => get(engine, &tree_id, &item_id, &mut out),
            // (An agent's: a file on a pin of its own, or its project's where it is the lead.)
            (FileAsk::Get { tree_id, item_id }, Principal::Agent { .. }) => pin_files::get(engine, principal, &tree_id, &item_id, &mut out),
            (FileAsk::HomeGet { path }, _) => match super::access::may_use_home_files(engine, principal, people) {
                Ok(()) => super::home_files::get(engine, &path, &mut out),
                Err((code, why)) => Some(FileAnswer::refused(code, why)),
            },
            (FileAsk::HomePut { dir }, _) => match super::access::may_use_home_files(engine, principal, people) {
                Ok(()) => super::home_files::upload::serve(engine, &dir, &mut reader, &mut out),
                Err((code, why)) => Some(FileAnswer::refused(code, why)),
            },
            (FileAsk::Send { name, size, note, pin, file }, Principal::Agent { .. }) => Some(send(engine, principal, &name, size, &note, pin.as_deref(), file, &mut reader, &mut out)),
            // (A picture comes from an agent's own run, its shots; a send names no tree, and a
            // person at the host has none of their own to send for.)
            (FileAsk::Send { pin: Some(_), file: true, .. }, _) => Some(FileAnswer::refused(
                "forbidden",
                "a file is put on a pin by an agent, with `oa pin file` where it runs, on a pin of its own: a person sends nothing to a pin, and takes a file off one with `oa pin file … --rm`",
            )),
            (FileAsk::Send { pin: Some(_), .. }, _) => Some(FileAnswer::refused(
                "forbidden",
                "a pin’s pictures are sent by an agent, with `oa pin set … --picture` where it runs: a person sets a pin’s view and data, and asks its agent or the project’s lead for its pictures",
            )),
            (FileAsk::Send { .. }, _) => Some(FileAnswer::refused("forbidden", "only an agent sends a file to the people of its project, with `oa file send` where it runs")),
            _ => Some(FileAnswer::refused("forbidden", "a person’s to do, by the daemon’s own socket")),
        },
    };
    if let Some(last) = last {
        say(&mut out, &last);
    }
}

fn say(out: &mut UnixStream, answer: &FileAnswer) {
    if let Ok(json) = serde_json::to_string(answer) {
        let _ = out.write_all(format!("{json}\n").as_bytes());
    }
}

/// A person's file put in agent `handle`'s own folder: the last answer; none where the app,
/// which `confirms`, ended the stream before saying it had the path (the file taken away).
#[allow(clippy::too_many_arguments)]
fn put(engine: &ArmadaEngine, tree_id: &str, handle: &str, name: &str, size: u64, confirms: bool, user: Option<&UserIdentity>, reader: &mut BufReader<UnixStream>, out: &mut UnixStream) -> Option<FileAnswer> {
    let Ok(agent) = engine.db.get_agent(tree_id, handle) else {
        return Some(FileAnswer::refused("no_agent", format!("`{handle}` isn’t an agent of `{tree_id}`")));
    };
    if agent.lineage.read_only_fork {
        return Some(FileAnswer::refused("fork_read_only", format!("{handle} is a read-only fork: nothing is pasted into it")));
    }
    // (Made as each run starts: not there for a live one, its run began before the daemon
    // took files, in a sandbox of an older build's that doesn't show the folder. One not
    // running has it made now, and its next run shows it: a message with files to an agent
    // stopped, or never started, waits in its inbox as words do.)
    let dir = match agent_files_dir(engine, &agent.agent_id).filter(|d| d.is_dir()) {
        Some(dir) => dir,
        None if !agent.state.is_live() => match engine.agent_dir(&agent.agent_id, AGENT_FILES) {
            Ok(dir) => dir,
            Err(e) => return Some(FileAnswer::refused("files_folder", format!("{handle}’s folder of files: {e}"))),
        },
        None => {
            return Some(FileAnswer::refused(
                "restart_to_paste",
                format!("{handle} was started before Olo Agent Armada took files, and can’t see them: restart it (Stop, then Start) to paste files into it"),
            ));
        }
    };
    let folder = match HeldDir::open(&dir) {
        Ok(folder) => folder,
        Err(e) => return Some(FileAnswer::refused("files_folder", format!("{handle}’s folder of files: {e}"))),
    };
    sweep_folder(&folder, retention_days(engine, tree_id), PART_LEFT);
    let there: u64 = folder.names().iter().filter_map(|n| stat_at(&folder, n)).filter(|st| st.st_mode & libc::S_IFMT == libc::S_IFREG).map(|st| st.st_size as u64).sum();
    let _held = match engine.files.hold(format!("agent:{}", agent.agent_id), there, size, f::AGENT_FILES_MAX) {
        Ok(held) => held,
        Err(used) => {
            return Some(FileAnswer::refused(
                "full",
                format!(
                    "{handle}’s folder of pasted files holds {} of {}, and {} more doesn’t fit: remove what it no longer needs (Agent ▸ Remove Pasted Files…, or `oa file pasted {tree_id} {handle} --rm NAME`)",
                    size_said(used),
                    size_said(f::AGENT_FILES_MAX),
                    size_said(size)
                ),
            ));
        }
    };
    if let Some(why) = disk_short(&engine.state_dir, size) {
        return Some(FileAnswer::refused("disk_full", why));
    }
    say(out, &FileAnswer::go_on());
    let (part, digest) = match take_bytes(&folder, reader, size) {
        Ok(taken) => taken,
        Err(why) => return Some(FileAnswer::refused("short", why)),
    };
    let kept = match place(&folder, &part, &f::safe_name(name)) {
        Ok(kept) => kept,
        Err(e) => {
            unlink(&folder, &part);
            return Some(FileAnswer::refused("files_folder", format!("{handle}’s folder of files: {e}")));
        }
    };
    let path = dir.join(&kept).to_string_lossy().into_owned();
    let answer = FileAnswer { ok: true, path: Some(path), size, sha256: Some(digest), ..FileAnswer::default() };
    if confirms {
        // (Kept once the app has its path: one stopped before its answer reached it would
        // otherwise leave a file in the agent's folder that nobody was told of.)
        say(out, &FileAnswer { confirm: true, ..answer.clone() });
        let mut said = String::new();
        if !reader.by_ref().take(64).read_line(&mut said).is_ok_and(|_| said.trim() == f::TAKEN) {
            unlink(&folder, &kept);
            return None;
        }
    }
    let _ = engine.db.record_audit(user, "file_put", &format!("{tree_id}/{handle}"), serde_json::json!({ "name": kept, "size": size }));
    Some(answer)
}

/// An item's bytes, after an answer that says how many and their digest.
fn get(engine: &ArmadaEngine, tree_id: &str, item_id: &str, out: &mut UnixStream) -> Option<FileAnswer> {
    let Some(item) = engine.db.get_delivery(tree_id, item_id).ok().flatten() else {
        return Some(FileAnswer::refused("no_item", "that item isn’t on the host any more"));
    };
    let gone = || Some(FileAnswer::refused("item_damaged", format!("{}’s bytes aren’t on the host as they were sent", item.name)));
    let Ok(file) = deliveries(engine).and_then(|d| d.at(&item.item_id, libc::O_RDONLY, 0)).map(std::fs::File::from) else { return gone() };
    if !file.metadata().is_ok_and(|m| m.is_file() && m.len() == item.size) {
        return gone();
    }
    say(out, &FileAnswer { ok: true, size: item.size, sha256: Some(item.sha256.clone()), item: Some(item.clone()), ..FileAnswer::default() });
    let _ = std::io::copy(&mut (&file).take(item.size), out);
    None
}

/// A file an agent sends the people of its tree, kept as an item for them; or, where `pin`
/// names one of its pins, a picture for that pin ([`send_picture`]), or (`file`) a file put
/// on it for the person to save ([`pin_files::put`]).
#[allow(clippy::too_many_arguments)]
fn send(engine: &ArmadaEngine, principal: &Principal, name: &str, size: u64, note: &str, pin: Option<&str>, file: bool, reader: &mut BufReader<UnixStream>, out: &mut UnixStream) -> FileAnswer {
    let caller = CallerContext { principal: principal.clone(), ..CallerContext::default() };
    let agent = match engine.who(&caller) {
        Ok(Who::Agent(agent)) => *agent,
        Ok(Who::Person) => return FileAnswer::refused("forbidden", "only an agent sends a file to the people of its project"),
        Err((code, why)) => return FileAnswer::refused(code, why),
    };
    let (tree_id, handle) = (agent.manifest.tree_id.clone(), agent.manifest.handle.clone());
    if agent.lineage.is_fork && agent.lineage.read_only_fork {
        return FileAnswer::refused(
            "fork_read_only",
            format!("`{handle}` is a read-only fork: it sends nothing until a person makes it its project’s lead (`oa tree adopt {tree_id} {handle} --from-fork`)"),
        );
    }
    match pin {
        Some(pin) if file => return pin_files::put(engine, &caller, &agent, pin, name, size, note, reader, out),
        Some(pin) => return send_picture(engine, &agent, pin, name, size, reader, out),
        None => {}
    }
    let chars = note.chars().count();
    if chars > f::NOTE_MAX {
        return FileAnswer::refused("note_too_long", format!("a note is {} characters at most, and this one is {chars}", f::NOTE_MAX));
    }
    if size > f::DELIVERY_FILE_MAX {
        return FileAnswer::refused("too_big", format!("a file sent is {} at most, and this one is {}", size_said(f::DELIVERY_FILE_MAX), size_said(size)));
    }
    sweep_tree(engine, &tree_id);
    let _held = match room_for_sent(engine, &tree_id, size) {
        Ok(held) => held,
        Err(refused) => return *refused,
    };
    if let Some(why) = disk_short(&engine.state_dir, size) {
        return FileAnswer::refused("disk_full", why);
    }
    let folder = match deliveries(engine) {
        Ok(folder) => folder,
        Err(e) => return FileAnswer::refused("files_folder", format!("the daemon’s folder of sent files: {e}")),
    };
    say(out, &FileAnswer::go_on());
    let (part, digest) = match take_bytes(&folder, reader, size) {
        Ok(taken) => taken,
        Err(why) => return FileAnswer::refused("short", why),
    };
    let item_id = new_id();
    if let Err(e) = rename_at(&folder, &part, &item_id, false) {
        unlink(&folder, &part);
        return FileAnswer::refused("files_folder", format!("the daemon’s folder of sent files: {e}"));
    }
    let shown = f::shown_name(name);
    let item = Delivery {
        item_id: item_id.clone(),
        tree_id: tree_id.clone(),
        kind: DeliveryKind::File,
        from_handle: handle.clone(),
        from_agent_id: Some(agent.agent_id.clone()),
        at_ms: now_ms(),
        name: if shown.trim().is_empty() { "file".into() } else { shown },
        size,
        sha256: digest.clone(),
        note: f::shown_note(note),
        owner: DeliveryOwner::Sent,
        pixels: None,
    };
    if let Err(e) = engine.db.save_delivery(&item) {
        unlink(&folder, &item_id);
        let (code, why) = e.refusal();
        return FileAnswer::refused(code, why);
    }
    let _ = engine.emit(
        &tree_id,
        Some(&agent.agent_id),
        Some(&handle),
        EventKind::FileSent,
        format!("{handle} sent {} ({}) to the people of the project", item.name, size_said(size)),
        serde_json::json!({ "item_id": item_id, "name": item.name, "size": size }),
        None,
    );
    tell_tree(engine, &tree_id);
    FileAnswer { ok: true, size, sha256: Some(digest), item: Some(item), ..FileAnswer::default() }
}

/// Room for `size` more bytes among tree `tree_id`'s sent files (what was sent to its people
/// and what is on its pins for them: one room, `DELIVERY_TREE_*`), held while they come; or
/// the refusal, in words that say how to make room.
fn room_for_sent<'a>(engine: &'a ArmadaEngine, tree_id: &str, size: u64) -> Result<Held<'a>, Box<FileAnswer>> {
    // (Every row counted, a newer build's too, but the pins' pictures: they have a room of
    // their own and `oa file list` doesn't show them. A store that can't be read is no
    // empty one.)
    let room = engine.db.delivery_room(tree_id).and_then(|(count, bytes)| {
        let pictures: Vec<Delivery> = engine.db.list_deliveries(Some(tree_id))?.into_iter().filter(|d| d.owner.is_picture_of(None)).collect();
        Ok((count.saturating_sub(pictures.len()), bytes.saturating_sub(pictures.iter().map(|d| d.size).sum())))
    });
    let (count, there) = match room {
        Ok(room) => room,
        Err(e) => return Err(Box::new(FileAnswer::refused("db_error", format!("the project’s sent files couldn’t be read: {e}")))),
    };
    let rm = format!("remove some (`oa file rm {tree_id} ITEM`, or a pin’s: `oa pin file {tree_id} PIN --rm KEY`), or ask the person to");
    if count >= f::DELIVERY_TREE_ITEMS {
        return Err(Box::new(FileAnswer::refused("files_full", format!("the project’s sent files are {count} items, its most: {rm}"))));
    }
    engine.files.hold(format!("tree:{tree_id}"), there, size, f::DELIVERY_TREE_MAX).map_err(|used| {
        Box::new(FileAnswer::refused("files_full", format!("the project’s sent files come to {} of {}, and {} more doesn’t fit: {rm}", size_said(used), size_said(f::DELIVERY_TREE_MAX), size_said(size))))
    })
}

/// How long a pin's picture may wait for its pin to name it (`PinSet`) before it is taken
/// for one left by a set that never came.
const PICTURE_UNNAMED_FOR: i64 = 10 * 60_000;

/// A picture for agent `agent`'s pin `pin` (made with it, or set again): kept as the pin's
/// item, shown to nobody until the pin names it (`PinSet`'s `pictures`), and gone with it.
/// Its bytes are checked before it is kept, read and never decoded (this daemon holds the
/// Vault's key: an agent's bytes are no input to a decoder in it): a PNG's or a JPEG's
/// first bytes, its header's size in pixels, its name's ending agreeing, and every limit
/// (`PIN_PICTURE_*`), each refused in words. Whoever sent it, `oa` or not, is not trusted
/// to have checked.
fn send_picture(engine: &ArmadaEngine, agent: &crate::db::StoredAgent, pin: &str, name: &str, size: u64, reader: &mut BufReader<UnixStream>, out: &mut UnixStream) -> FileAnswer {
    use olo_armada_proto::{PIN_PICTURE_MAX_BYTES, PIN_PICTURES_MOST, PIN_PICTURES_TREE_MAX};
    let (tree_id, handle) = (agent.manifest.tree_id.clone(), agent.manifest.handle.clone());
    if pin.is_empty() || pin.len() > 64 || !pin.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.')) {
        return FileAnswer::refused("invalid_request", "a pin's name is letters, digits, '-', '_' and '.', at most 64 of them");
    }
    // (Its own pin, or any for the tree's lead: as `PinSet` allows.)
    match engine.db.get_pin(&tree_id, pin) {
        Ok(Some(there)) if there.owner != handle && !engine.is_tree_lead_or_operator(&tree_id, Some(agent)) => {
            return FileAnswer::refused("pin_forbidden", format!("pin `{pin}` is {}'s: only it, the project’s lead or the person can set it", there.owner));
        }
        Ok(_) => {}
        Err(e) => {
            let (code, why) = e.refusal();
            return FileAnswer::refused(code, why);
        }
    }
    if size > PIN_PICTURE_MAX_BYTES {
        return FileAnswer::refused("too_big", format!("a pin’s picture is {} at most, and this one is {}", size_said(PIN_PICTURE_MAX_BYTES), size_said(size)));
    }
    sweep_tree(engine, &tree_id);
    let items = match engine.db.list_deliveries(Some(&tree_id)) {
        Ok(items) => items,
        Err(e) => return FileAnswer::refused("db_error", format!("the project’s pins’ pictures couldn’t be read: {e}")),
    };
    let of_pin = |d: &&Delivery| d.owner.is_picture_of(Some(pin));
    // (Its pictures shown, and a set of new ones on its way to replace them.)
    if items.iter().filter(of_pin).count() >= 2 * PIN_PICTURES_MOST {
        return FileAnswer::refused("pictures_full", format!("pin `{pin}` has {} pictures waiting or shown: set it (oa pin set) before sending more", 2 * PIN_PICTURES_MOST));
    }
    let there: u64 = items.iter().filter(|d| d.owner.is_picture_of(None)).map(|d| d.size).sum();
    let _held = match engine.files.hold(format!("pins:{tree_id}"), there, size, PIN_PICTURES_TREE_MAX) {
        Ok(held) => held,
        Err(used) => {
            return FileAnswer::refused(
                "pictures_full",
                format!("the project’s pins’ pictures come to {} of {}, and {} more doesn’t fit: set fewer, or remove a pin", size_said(used), size_said(PIN_PICTURES_TREE_MAX), size_said(size)),
            );
        }
    };
    if let Some(why) = disk_short(&engine.state_dir, size) {
        return FileAnswer::refused("disk_full", why);
    }
    let folder = match deliveries(engine) {
        Ok(folder) => folder,
        Err(e) => return FileAnswer::refused("files_folder", format!("the daemon’s folder of sent files: {e}")),
    };
    say(out, &FileAnswer::go_on());
    let (part, digest) = match take_bytes(&folder, reader, size) {
        Ok(taken) => taken,
        Err(why) => return FileAnswer::refused("short", why),
    };
    // (Read whole, 8 MB at most, for its header: a camera's JPEG has 64 KB of Exif, and as
    // much again of XMP and its colour profile, before its frame's.)
    let mut head = Vec::with_capacity(size as usize);
    let read = folder.at(&part, libc::O_RDONLY, 0).map(std::fs::File::from).and_then(|file| (&file).take(PIN_PICTURE_MAX_BYTES).read_to_end(&mut head));
    let shown = f::shown_name(name);
    let checked = match read {
        Ok(_) => olo_armada_proto::picture_header(&shown, &head),
        Err(e) => Err(format!("it couldn’t be read back on the host: {e}")),
    };
    let (width, height) = match checked {
        Ok((_, w, h)) => (w, h),
        Err(why) => {
            unlink(&folder, &part);
            return FileAnswer::refused("bad_picture", format!("{shown}: {why}"));
        }
    };
    let item_id = new_id();
    if let Err(e) = rename_at(&folder, &part, &item_id, false) {
        unlink(&folder, &part);
        return FileAnswer::refused("files_folder", format!("the daemon’s folder of sent files: {e}"));
    }
    let item = Delivery {
        item_id: item_id.clone(),
        tree_id,
        kind: DeliveryKind::File,
        from_handle: handle,
        from_agent_id: Some(agent.agent_id.clone()),
        at_ms: now_ms(),
        name: shown,
        size,
        sha256: digest.clone(),
        note: String::new(),
        owner: DeliveryOwner::Pin { name: pin.to_owned(), file: None },
        pixels: Some((width, height)),
    };
    if let Err(e) = engine.db.save_delivery(&item) {
        unlink(&folder, &item_id);
        let (code, why) = e.refusal();
        return FileAnswer::refused(code, why);
    }
    FileAnswer { ok: true, size, sha256: Some(digest), item: Some(item), ..FileAnswer::default() }
}

/// Pin `pin`'s items (its pictures and its files) that it no longer names, gone: those
/// `gone` (named before, not now), and any it never named sent longer ago than
/// [`PICTURE_UNNAMED_FOR`] (a set that never came, a file whose pin was never written).
/// `named`: every item the pin names ([`pin_items`]). Every one where `all` (the pin
/// removed).
pub(crate) fn forget_pin_items(engine: &ArmadaEngine, tree_id: &str, pin: &str, named: &[String], gone: &[String], all: bool) {
    let Ok(items) = engine.db.list_deliveries(Some(tree_id)) else { return };
    let folder = deliveries(engine).ok();
    let before = now_ms() - PICTURE_UNNAMED_FOR;
    for item in items {
        let DeliveryOwner::Pin { name, .. } = &item.owner else { continue };
        if name != pin || (!all && named.contains(&item.item_id)) {
            continue;
        }
        if all || gone.contains(&item.item_id) || item.at_ms < before {
            let _ = engine.db.remove_delivery(&item.item_id);
            if let Some(folder) = &folder {
                unlink(folder, &item.item_id);
            }
        }
    }
}

/// Every item pin `pin` names: its pictures' and its files'.
pub(crate) fn pin_items(pin: &olo_armada_proto::PinInfo) -> Vec<String> {
    pin.pictures.iter().map(|p| p.item_id.clone()).chain(pin.files.iter().map(|f| f.item_id.clone())).collect()
}

/// Item `item_id` of tree `tree_id`, where it is a picture sent for pin `pin`.
pub(crate) fn pin_picture_item(engine: &ArmadaEngine, tree_id: &str, pin: &str, item_id: &str) -> Option<Delivery> {
    engine.db.get_delivery(tree_id, item_id).ok().flatten().filter(|d| d.owner.is_picture_of(Some(pin)) && d.pixels.is_some())
}

/// The requests of what was sent ([`Request::DeliveryList`], [`Request::DeliveryRemove`]): a tree's
/// own agents' (its lead every item, another what it sent) and a person's; and of what was
/// pasted ([`Request::PastedList`], [`Request::PastedRemove`]), a person's alone.
pub(crate) fn request(engine: &ArmadaEngine, caller: &CallerContext, req: Request) -> Result<ResponseData, (String, String)> {
    let dbe = |e: crate::db::DbError| e.refusal();
    let who = engine.who(caller)?;
    // (The agent asking, where it isn't the tree's lead: its own items alone.)
    let not_lead = |tree_id: &str| match &who {
        Who::Agent(me) if engine.tree_owner(tree_id).as_deref() != Some(me.manifest.handle.as_str()) => Some((me.agent_id.clone(), me.manifest.handle.clone())),
        _ => None,
    };
    match req {
        Request::DeliveryList { tree_id } => {
            let mut items = sent(engine, &tree_id).map_err(dbe)?;
            if let Some((me, _)) = not_lead(&tree_id) {
                items.retain(|d| d.from_agent_id.as_deref() == Some(me.as_str()));
            }
            Ok(ResponseData::Deliveries(items))
        }
        Request::DeliveryRemove { tree_id, item_ids } => {
            // (All of them may go, or none does.)
            let mut going = Vec::new();
            for id in &item_ids {
                let item = one_sent(engine, &tree_id, id)?;
                if let Some((me, handle)) = not_lead(&tree_id)
                    && item.from_agent_id.as_deref() != Some(me.as_str())
                {
                    return Err(("forbidden".into(), format!("`{handle}` may remove only what it sent: `{}` is {}’s", item.name, item.from_handle)));
                }
                going.push(item);
            }
            let folder = deliveries(engine).ok();
            for item in &going {
                engine.db.remove_delivery(&item.item_id).map_err(dbe)?;
                if let Some(folder) = &folder {
                    unlink(folder, &item.item_id);
                }
            }
            let names: Vec<&str> = going.iter().map(|d| d.name.as_str()).collect();
            let _ = engine.db.record_audit(caller.user.as_ref(), "delivery_remove", &tree_id, serde_json::json!({ "items": item_ids, "names": names }));
            tell_tree(engine, &tree_id);
            Ok(ResponseData::Ok)
        }
        Request::PastedList { tree_id, handle } => {
            person(&who)?;
            let folder = pasted_folder(engine, &tree_id, &handle)?;
            Ok(pasted_list(engine, &tree_id, folder.as_ref()))
        }
        Request::PastedRemove { tree_id, handle, names, all } => {
            person(&who)?;
            let folder = pasted_folder(engine, &tree_id, &handle)?;
            let going: Vec<String> = match &folder {
                None if all || names.is_empty() => Vec::new(),
                None => return Err(("no_file".into(), format!("nothing was pasted into {handle}"))),
                Some(folder) if all => pasted_names(folder),
                Some(folder) => {
                    // (Names of the folder alone, every one there, or none goes.)
                    let there = pasted_names(folder);
                    for name in &names {
                        if !there.contains(name) {
                            return Err(("no_file".into(), format!("“{}” isn’t a file pasted into {handle}", f::shown_name(name))));
                        }
                    }
                    names
                }
            };
            if let Some(folder) = &folder {
                for name in &going {
                    unlink(folder, name);
                }
            }
            if !going.is_empty() {
                let _ = engine.db.record_audit(caller.user.as_ref(), "pasted_remove", &format!("{tree_id}/{handle}"), serde_json::json!({ "names": going }));
            }
            Ok(pasted_list(engine, &tree_id, folder.as_ref()))
        }
        _ => Err(("bad_request".into(), "not a request of what was sent".into())),
    }
}

/// Refused but to a person.
fn person(who: &Who) -> Result<(), (String, String)> {
    match who {
        Who::Person => Ok(()),
        Who::Agent(_) => Err(("forbidden".into(), "what a person pasted into an agent is theirs: a person’s to list and remove".into())),
    }
}

/// Agent `handle`'s folder of what people pasted, held (none where nothing was ever pasted,
/// or its run began before the daemon took files); or why not.
fn pasted_folder(engine: &ArmadaEngine, tree_id: &str, handle: &str) -> Result<Option<HeldDir>, (String, String)> {
    let agent = engine.db.get_agent(tree_id, handle).map_err(|_| ("no_agent".to_owned(), format!("`{handle}` isn’t an agent of `{tree_id}`")))?;
    match agent_files_dir(engine, &agent.agent_id).filter(|d| d.is_dir()) {
        None => Ok(None),
        Some(dir) => HeldDir::open(&dir).map(Some).map_err(|e| ("files_folder".to_owned(), format!("{handle}’s folder of files: {e}"))),
    }
}

/// The files of a folder of pasted files: what has arrived, not what is arriving, nor a
/// message's whole text the daemon put there for its agent.
fn pasted_names(folder: &HeldDir) -> Vec<String> {
    folder.names().into_iter().filter(|n| !n.starts_with(PART) && !n.starts_with(MESSAGE_FILE) && stat_at(folder, n).is_some_and(|st| st.st_mode & libc::S_IFMT == libc::S_IFREG)).collect()
}

/// The path of message `id`'s whole text in agent `agent_id`'s folder ([`write_message`]),
/// where the agent reads it (its id plain, else none).
pub(crate) fn message_path(engine: &ArmadaEngine, agent_id: &str, id: &str) -> Option<PathBuf> {
    let plain = !id.is_empty() && id.len() <= 64 && id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-');
    agent_files_dir(engine, agent_id).filter(|_| plain).map(|dir| dir.join(format!("{MESSAGE_FILE}{id}.txt")))
}

/// `text`, the whole of message `id`, written in agent `agent_id`'s own folder
/// (`STATE/agents/ID/files`, which it is shown at that path) for it to read where the road
/// it comes by can't carry it whole (`deliver`): 0600, the account's, under a name of its
/// own first and then renamed, never over one there (one written before, for the same
/// message, is kept). Gone with the folder's other files: the agent's prune, or the tree's
/// `retention_days`. Its path.
pub(crate) fn write_message(engine: &ArmadaEngine, agent_id: &str, id: &str, text: &str) -> std::io::Result<PathBuf> {
    let path = message_path(engine, agent_id, id).ok_or_else(|| std::io::Error::other(format!("`{id}` isn't a message's id")))?;
    let dir = engine.agent_dir(agent_id, AGENT_FILES).map_err(std::io::Error::other)?;
    let folder = HeldDir::open(&dir)?;
    let name = path.file_name().and_then(|n| n.to_str()).unwrap_or_default().to_owned();
    if stat_at(&folder, &name).is_some() {
        return Ok(path);
    }
    match publish_text(&folder, &name, |file| file.write_all(text.as_bytes())) {
        Ok(()) => Ok(path),
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => Ok(path),
        Err(e) => Err(e),
    }
}

/// Write the handover's readable transcript beside the other files for this
/// agent. A failed read or write never leaves a partial copy under its name.
pub(super) fn write_handover_copy(engine: &ArmadaEngine, agent_id: &str, cli: olo_armada_proto::CliKind, source: &Path) -> std::io::Result<(PathBuf, u64)> {
    let dir = engine.agent_dir(agent_id, AGENT_FILES).map_err(std::io::Error::other)?;
    let folder = HeldDir::open(&dir)?;
    let name = format!("handover-{}.txt", new_id());
    let bytes = publish_text(&folder, &name, |file| {
        let mut out = std::io::BufWriter::new(file);
        let bytes = super::handover_copy::write(cli, source, &mut out)?;
        out.flush()?;
        Ok(bytes)
    })?;
    Ok((dir.join(&name), bytes))
}

pub(super) fn account_copies(engine: &ArmadaEngine, agent: &str, cli: olo_armada_proto::CliKind, change: &str, source: &Path) -> std::io::Result<PathBuf> {
    use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
    let dir = engine.agent_dir(agent, AGENT_FILES).map_err(std::io::Error::other)?;
    let folder = HeldDir::open(&dir)?;
    let name = format!("account-{change}.jsonl");
    let mut input = std::fs::OpenOptions::new().read(true).custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK).open(source)?;
    let meta = input.metadata()?;
    if !meta.is_file() || meta.len() == 0 {
        return Err(std::io::ErrorKind::InvalidData.into());
    }
    publish_text(&folder, &name, |file| {
        let bytes = std::io::copy(&mut input, file)?;
        let after = source.symlink_metadata()?;
        if bytes != meta.len() || meta.dev() != after.dev() || meta.ino() != after.ino()
            || meta.len() != after.len() || meta.modified()? != after.modified()? {
            return Err(std::io::ErrorKind::InvalidData.into());
        }
        Ok(())
    })?;
    let native = dir.join(&name);
    let readable = format!("account-{change}.txt");
    publish_text(&folder, &readable, |file| {
        let mut out = std::io::BufWriter::new(file);
        super::handover_copy::account_copy(cli, &native, &mut out)?;
        out.flush()
    })?;
    std::fs::File::from(folder.0).sync_all()?;
    Ok(dir.join(readable))
}

fn publish_text<T>(folder: &HeldDir, name: &str, write: impl FnOnce(&mut std::fs::File) -> std::io::Result<T>) -> std::io::Result<T> {
    let part = format!("{PART}{}", new_id());
    let mut file = folder.at(&part, libc::O_WRONLY | libc::O_CREAT | libc::O_EXCL, 0o600).map(std::fs::File::from)?;
    let written = write(&mut file).and_then(|value| file.sync_all().map(|()| value));
    drop(file);
    let result = written.and_then(|value| rename_at(folder, &part, name, true).map(|()| value));
    if result.is_err() {
        unlink(folder, &part);
    }
    result
}

fn pasted_list(engine: &ArmadaEngine, tree_id: &str, folder: Option<&HeldDir>) -> ResponseData {
    let mut files: Vec<PastedFile> = folder
        .map(|folder| {
            pasted_names(folder)
                .into_iter()
                .filter_map(|name| stat_at(folder, &name).map(|st| PastedFile { name, size: st.st_size as u64, at_ms: st.st_mtime * 1000 }))
                .collect()
        })
        .unwrap_or_default();
    files.sort_by(|a, b| b.at_ms.cmp(&a.at_ms).then_with(|| a.name.cmp(&b.name)));
    ResponseData::Pasted { files, retention_days: retention_days(engine, tree_id).unwrap_or(0) }
}


/// What the tree's agents sent its people (not a pin's files), newest first.
fn sent(engine: &ArmadaEngine, tree_id: &str) -> Result<Vec<Delivery>, crate::db::DbError> {
    Ok(engine.db.list_deliveries(Some(tree_id))?.into_iter().filter(|d| d.owner.is_sent()).collect())
}

/// Item `id` of what the tree's agents sent its people, or why it isn't one (a pin's is
/// the pin's to remove).
fn one_sent(engine: &ArmadaEngine, tree_id: &str, id: &str) -> Result<Delivery, (String, String)> {
    match engine.db.get_delivery(tree_id, id) {
        Ok(Some(item)) if item.owner.is_sent() => Ok(item),
        Ok(_) => Err(("no_item".to_owned(), format!("`{id}` isn’t an item sent by an agent of `{tree_id}`"))),
        Err(e) => Err(e.refusal()),
    }
}

/// Every connected app told what the tree's agents sent, as it is now.
fn tell_tree(engine: &ArmadaEngine, tree_id: &str) {
    // (A store that can't be read now is said as nothing: what the apps have stands.)
    if let Ok(items) = sent(engine, tree_id) {
        engine.broadcast(ServerPush::DeliveriesUpdated { tree_id: tree_id.to_owned(), items });
    }
}

/// As the daemon starts: what a transfer that ended with the daemon before left half
/// written (in its folder of sent items and in every agent's), items whose bytes or rows
/// are gone, the folders of agents no longer kept, and what is older than its tree keeps.
///
/// It runs as the daemon already serves, so nothing written within [`PART_LEFT`] is taken
/// (a transfer under way, or one that has just ended), and each file goes on what the
/// database says of it as it goes, never on a list read before. A read that fails takes
/// nothing: a store that can't be read is no empty one.
pub fn sweep_at_start(engine: &ArmadaEngine) {
    super::home_files::upload::recover(engine);
    if let Ok(folder) = deliveries(engine) {
        sweep_deliveries(engine, &folder);
    }
    sweep_agents(engine);
}

fn sweep_deliveries(engine: &ArmadaEngine, folder: &HeldDir) {
    // (Read first: where the rows can't be read, not even a part left over is taken.)
    let ids = match engine.db.delivery_ids() {
        Ok(ids) => ids,
        Err(e) => {
            tracing::warn!(error = %e, "the sent files' rows couldn't be read: nothing of them was swept");
            return;
        }
    };
    for name in folder.names() {
        let Some(st) = stat_at(folder, &name) else { continue };
        if st.st_mode & libc::S_IFMT != libc::S_IFREG || written_within(&st, PART_LEFT) {
            continue;
        }
        let left = name.starts_with(PART)
            || match engine.db.delivery_kept(&name) {
                Ok(kept) => !kept,
                Err(e) => {
                    tracing::warn!(error = %e, "the sent files' rows couldn't be read: nothing of them was swept");
                    return;
                }
            };
        if left {
            unlink(folder, &name);
        }
    }
    let mut trees = std::collections::BTreeSet::new();
    for (item_id, tree_id) in ids {
        // (A row is saved once its bytes are in place: one without them lost them.)
        if stat_at(folder, &item_id).is_none() {
            let _ = engine.db.remove_delivery(&item_id);
        }
        trees.insert(tree_id);
    }
    for tree in trees {
        sweep_tree(engine, &tree);
    }
}

fn sweep_agents(engine: &ArmadaEngine) {
    let Ok(agents) = std::fs::read_dir(engine.state_dir.join("agents")) else { return };
    for entry in agents.flatten() {
        let id = entry.file_name().to_string_lossy().into_owned();
        match engine.db.agent_tree(&id) {
            Err(e) => {
                tracing::warn!(error = %e, "the agents' rows couldn't be read: no folder of pasted files was swept");
                return;
            }
            // (Pruned as the daemon was down, by a build before D4: its pasted files go
            // with it. The rest stays: its old `~/.ssh` is named by `oa status` and never
            // removed at a start (`old_ssh_folders`), for a key made there may be wanted.)
            Ok(None) => {
                for what in [AGENT_FILES, AGENT_PINS] {
                    for left in crate::temp::remove_from(&engine.state_dir.join("agents").join(&id), what) {
                        tracing::warn!("a pruned agent's {what}: {left}");
                    }
                }
            }
            // (Its pins' pictures by the same days: a pin's picture is drawn again at its
            // next look.)
            Ok(Some(tree)) => {
                for dir in [agent_files_dir(engine, &id), agent_pins_dir(engine, &id)] {
                    if let Some(dir) = dir.filter(|d| d.is_dir())
                        && let Ok(folder) = HeldDir::open(&dir)
                    {
                        sweep_folder(&folder, retention_days(engine, &tree), PART_LEFT);
                    }
                }
            }
        }
    }
}

/// Whether `st` was written to within `within`.
fn written_within(st: &libc::stat, within: Duration) -> bool {
    now_ms() / 1000 - st.st_mtime < within.as_secs() as i64
}

/// What a tree's agents sent, older than it keeps it, gone (a pin's pictures and files live
/// as long as it names them, but one its pin never named goes after
/// [`PICTURE_UNNAMED_FOR`]).
fn sweep_tree(engine: &ArmadaEngine, tree_id: &str) {
    if let Ok(items) = engine.db.list_deliveries(Some(tree_id)) {
        let before = now_ms() - PICTURE_UNNAMED_FOR;
        let mut pins: Vec<&str> = items.iter().filter(|d| d.at_ms < before).filter_map(|d| if let DeliveryOwner::Pin { name, .. } = &d.owner { Some(name.as_str()) } else { None }).collect();
        pins.sort_unstable();
        pins.dedup();
        for pin in pins {
            // (A store that can't be read takes nothing.)
            let Ok(shown) = engine.db.get_pin(tree_id, pin) else { continue };
            let named: Vec<String> = shown.as_ref().map(pin_items).unwrap_or_default();
            forget_pin_items(engine, tree_id, pin, &named, &[], false);
        }
    }
    let Some(days) = retention_days(engine, tree_id).filter(|d| *d > 0) else { return };
    let before = now_ms() - i64::from(days) * 86_400_000;
    let Ok(items) = engine.db.list_deliveries(Some(tree_id)) else { return };
    let folder = deliveries(engine).ok();
    for item in items.into_iter().filter(|d| d.owner.is_sent() && d.at_ms < before) {
        let _ = engine.db.remove_delivery(&item.item_id);
        if let Some(folder) = &folder {
            unlink(folder, &item.item_id);
        }
    }
}

/// In an agent's folder: files older than `days` (none where 0, or not known), and parts
/// not written to for `parts_after` (left by a transfer that ended with a daemon), gone.
fn sweep_folder(folder: &HeldDir, days: Option<u32>, parts_after: Duration) {
    for name in folder.names() {
        let Some(st) = stat_at(folder, &name) else { continue };
        if st.st_mode & libc::S_IFMT != libc::S_IFREG {
            continue;
        }
        let old = if name.starts_with(PART) {
            !written_within(&st, parts_after)
        } else {
            days.is_some_and(|days| days > 0 && !written_within(&st, Duration::from_secs(u64::from(days) * 86_400)))
        };
        if old {
            unlink(folder, &name);
        }
    }
}

/// How many days tree `tree_id` keeps what is sent and pasted (0: till removed); not known
/// where its row can't be read, and nothing is taken for its age then.
fn retention_days(engine: &ArmadaEngine, tree_id: &str) -> Option<u32> {
    engine.db.get_tree(tree_id).ok().map(|t| t.retention_days)
}

/// The daemon's own folder of sent items, made where it isn't, private.
fn deliveries(engine: &ArmadaEngine) -> std::io::Result<HeldDir> {
    let dir = engine.state_dir.join(DELIVERIES);
    crate::endpoints::make_private_dir(&dir).map_err(std::io::Error::other)?;
    HeldDir::open(&dir)
}

/// Exactly `size` bytes of `reader` written to a new part of `folder`: its name and their
/// SHA-256; or why not, the part gone.
fn take_bytes(folder: &HeldDir, reader: &mut BufReader<UnixStream>, size: u64) -> Result<(String, String), String> {
    let part = format!("{PART}{}", new_id());
    let mut file = folder.at(&part, libc::O_WRONLY | libc::O_CREAT | libc::O_EXCL, 0o600).map(std::fs::File::from).map_err(|e| format!("a file couldn’t be made on the host: {e}"))?;
    match receive_bytes(reader, &mut file, size) {
        Ok(digest) => Ok((part, digest)),
        Err(why) => {
            drop(file);
            unlink(folder, &part);
            Err(why)
        }
    }
}

/// Read exactly one file from FILES and hash the bytes as they are written.
pub(super) fn receive_bytes(reader: &mut impl std::io::Read, file: &mut impl std::io::Write, size: u64) -> Result<String, String> {
    let mut hash = sha2::Sha256::new();
    let mut buf = vec![0u8; size.min(64 * 1024) as usize];
    let mut got = 0u64;
    let mut failed = None;
    while got < size {
        let want = usize::try_from((size - got).min(buf.len() as u64)).unwrap_or(buf.len());
        match reader.read(&mut buf[..want]) {
            Ok(0) => break,
            Ok(n) => {
                hash.update(&buf[..n]);
                if let Err(e) = file.write_all(&buf[..n]) {
                    failed = Some(format!("writing it on the host: {e}"));
                    break;
                }
                got += n as u64;
            }
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
            Err(e) if matches!(e.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut) => {
                failed = Some("nothing more came for a minute".into());
                break;
            }
            Err(e) => {
                failed = Some(e.to_string());
                break;
            }
        }
    }
    if failed.is_none() && got < size {
        failed = Some(format!("it ended at {} of {}", size_said(got), size_said(size)));
    }
    if let Some(why) = failed {
        return Err(why);
    }
    Ok(f::digest_hex(&hash.finalize()))
}

/// Part `part` of `folder` given the first free name of `name`'s ("name 2.ext", …): never
/// over one there. Its name.
fn place(folder: &HeldDir, part: &str, name: &str) -> std::io::Result<String> {
    for n in 1..=10_000 {
        let want = f::numbered(name, n);
        match rename_at(folder, part, &want, true) {
            Ok(()) => return Ok(want),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(e) => return Err(e),
        }
    }
    Err(std::io::Error::other(format!("no free name for {name}")))
}

/// `from` renamed `to` in `folder`; where `fresh`, never over one there (`AlreadyExists`).
fn rename_at(folder: &HeldDir, from: &str, to: &str, fresh: bool) -> std::io::Result<()> {
    let (from, to) = (HeldDir::name(from)?, HeldDir::name(to)?);
    let fd = folder.0.as_raw_fd();
    // SAFETY: a descriptor we hold, names of ours.
    let done = unsafe { libc::renameat2(fd, from.as_ptr(), fd, to.as_ptr(), if fresh { libc::RENAME_NOREPLACE } else { 0 }) };
    if done == 0 { Ok(()) } else { Err(std::io::Error::last_os_error()) }
}

fn unlink(folder: &HeldDir, name: &str) {
    if let Ok(c) = HeldDir::name(name) {
        // SAFETY: a descriptor we hold, a name of ours.
        unsafe { libc::unlinkat(folder.0.as_raw_fd(), c.as_ptr(), 0) };
    }
}

/// What `name` in `folder` is, never through a link.
fn stat_at(folder: &HeldDir, name: &str) -> Option<libc::stat> {
    let c = HeldDir::name(name).ok()?;
    // SAFETY: a descriptor we hold, a name of ours, a buffer of the size asked.
    let mut st = unsafe { std::mem::zeroed::<libc::stat>() };
    (unsafe { libc::fstatat(folder.0.as_raw_fd(), c.as_ptr(), &mut st, libc::AT_SYMLINK_NOFOLLOW) } == 0).then_some(st)
}

/// Why `size` more bytes don't fit on the disk of `dir` (keeping [`f::DISK_RESERVE`] free).
fn disk_short(dir: &Path, size: u64) -> Option<String> {
    let c = std::ffi::CString::new(dir.as_os_str().as_encoded_bytes()).ok()?;
    // SAFETY: a path of ours, a buffer of the size asked.
    let mut st = unsafe { std::mem::zeroed::<libc::statvfs>() };
    if unsafe { libc::statvfs(c.as_ptr(), &mut st) } != 0 {
        return None;
    }
    let free = st.f_bavail.saturating_mul(st.f_frsize);
    (free < size.saturating_add(f::DISK_RESERVE)).then(|| format!("the host’s disk has {} free and keeps {} free, so {} doesn’t fit", size_said(free), size_said(f::DISK_RESERVE), size_said(size)))
}

#[cfg(test)]
pub(super) mod tests {
    use std::io::{BufRead as _, BufReader, Read as _, Write as _};
    use std::os::unix::net::UnixStream;
    use std::sync::Arc;

    use olo_armada_proto::files::{self as f, Delivery, FileAnswer, FileAsk, FileHeader};
    use olo_armada_proto::{AgentManifest, CallerContext, CliKind, EventKind, Principal, Request, ResponseData, RpcEnvelope, ServerPush, new_id};

    use super::{AGENT_FILES, ArmadaEngine};

    pub(super) fn test_engine() -> (Arc<ArmadaEngine>, crate::engine::tests::TestDir) {
        let dir = crate::engine::tests::short_test_dir("ft");
        let run = dir.join("run");
        std::os::unix::fs::DirBuilderExt::mode(std::fs::DirBuilder::new().recursive(true), 0o700).create(&run).unwrap();
        let eng = ArmadaEngine::open_in(dir.join("state"), dir.join("armadad.sock"), dir.join("home"), "olo-agent-armada".into(), run).unwrap();
        // (Every agent is in a project: these tests' are `t`'s.)
        eng.db.upsert_tree(&serde_json::from_value(serde_json::json!({ "tree_id": "t", "name": "t", "root_cwd": "/srv/t" })).unwrap()).unwrap();
        (eng, dir)
    }

    /// Agent `handle` of tree `t` (a harness's, so a lead can be one), below `parent`.
    pub(in crate::engine) fn add(eng: &ArmadaEngine, handle: &str, parent: Option<&str>) -> String {
        let mut m = AgentManifest::minimal("t", handle, CliKind::Claude, "/srv/t");
        m.parent_handle = parent.map(str::to_owned);
        if parent.is_none() {
            m.role = Some("lead".into());
        }
        assert!(eng.handle(RpcEnvelope { id: 1, caller: CallerContext::operator(), request: Request::AgentUpsert { manifest: m, start_now: false } }).ok);
        eng.db.get_agent("t", handle).unwrap().agent_id
    }

    /// Agent `handle`'s socket's principal, as a run of it has (one opened for it).
    pub(in crate::engine) fn agent(eng: &Arc<ArmadaEngine>, handle: &str) -> Principal {
        let id = eng.db.get_agent("t", handle).unwrap().agent_id;
        let ep = eng.endpoints.get("t", handle).unwrap_or_else(|| eng.endpoints.open(eng, "t", handle, &id, false).unwrap());
        ep.principal()
    }

    /// A connection to the daemon's socket (or an agent's, by its `principal`) turned to a
    /// file's stream asking `ask`: it, and the daemon's first answer.
    pub(super) fn ask(eng: &Arc<ArmadaEngine>, principal: Principal, ask: FileAsk) -> (UnixStream, BufReader<UnixStream>, FileAnswer) {
        let (ours, theirs) = UnixStream::pair().unwrap();
        let people = principal == Principal::Operator;
        let serving = eng.clone();
        std::thread::spawn(move || crate::endpoints::serve_rpc(&serving, theirs, principal, people));
        let mut out = ours.try_clone().unwrap();
        let header = serde_json::to_string(&FileHeader { ask, user: None }).unwrap();
        out.write_all(format!("{} {header}\n", f::FILES_HEADER).as_bytes()).unwrap();
        let mut answers = BufReader::new(ours);
        let first = answer(&mut answers);
        (out, answers, first)
    }

    pub(super) fn answer(from: &mut BufReader<UnixStream>) -> FileAnswer {
        let mut line = String::new();
        from.read_line(&mut line).unwrap();
        serde_json::from_str(&line).unwrap_or_else(|e| panic!("not an answer ({e}): {line:?}"))
    }

    /// `bytes` put in agent `handle`'s folder as `name`, by a person: the last answer.
    fn put(eng: &Arc<ArmadaEngine>, handle: &str, name: &str, bytes: &[u8]) -> FileAnswer {
        let (mut out, mut answers, first) = ask(eng, Principal::Operator, FileAsk::Put { tree_id: "t".into(), handle: handle.into(), name: name.into(), size: bytes.len() as u64, confirms: false });
        if !first.ok {
            return first;
        }
        out.write_all(bytes).unwrap();
        answer(&mut answers)
    }

    pub(in crate::engine) fn names(dir: &std::path::Path) -> Vec<String> {
        let mut names: Vec<String> = std::fs::read_dir(dir).unwrap().flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect();
        names.sort();
        names
    }

    /// A person's file lands in the agent's own folder, whatever its name says: never above
    /// it, never over a file there, never runnable, nothing left of one that ended early.
    #[test]
    fn a_pasted_file_lands_in_its_agents_own_folder_under_a_safe_free_name() {
        let (eng, dir) = test_engine();
        let id = add(&eng, "w", None);
        let folder = eng.agent_dir(&id, AGENT_FILES).unwrap();

        let first = put(&eng, "w", "../../escape.txt", b"hello");
        assert!(first.ok, "{first:?}");
        assert_eq!(first.path.as_deref(), Some(folder.join("escape.txt").to_str().unwrap()));
        assert_eq!(std::fs::read(folder.join("escape.txt")).unwrap(), b"hello");
        let mode = std::os::unix::fs::PermissionsExt::mode(&std::fs::metadata(folder.join("escape.txt")).unwrap().permissions());
        assert_eq!(mode & 0o111, 0, "a pasted file can be run: {mode:o}");
        let again = put(&eng, "w", "escape.txt", b"second");
        assert_eq!(again.path.as_deref(), Some(folder.join("escape 2.txt").to_str().unwrap()), "{again:?}");
        assert_eq!(std::fs::read(folder.join("escape.txt")).unwrap(), b"hello", "the file there was replaced");
        assert!(put(&eng, "w", "..", b"x").path.is_some_and(|p| p.ends_with("/files/file")));
        // (A person's own name, its joiner as they wrote it.)
        let persian = "گزارش\u{200c}ها.pdf";
        assert_eq!(put(&eng, "w", persian, b"x").path, Some(folder.join(persian).to_string_lossy().into_owned()));

        // (One that ends early: refused, and nothing of it left.)
        let (mut out, mut answers, first) = ask(&eng, Principal::Operator, FileAsk::Put { tree_id: "t".into(), handle: "w".into(), name: "cut.bin".into(), size: 10, confirms: false });
        assert!(first.ok, "{first:?}");
        out.write_all(b"abc").unwrap();
        out.shutdown(std::net::Shutdown::Write).unwrap();
        let cut = answer(&mut answers);
        assert_eq!(cut.code.as_deref(), Some("short"), "{cut:?}");
        assert_eq!(names(&folder), ["escape 2.txt", "escape.txt", "file", "گزارش\u{200c}ها.pdf"]);
        assert_eq!(names(&folder.parent().unwrap().join("..")).len(), 1, "something was put beside the agent's folder");
        let _ = std::fs::remove_dir_all(dir);
    }

    /// Nothing is put for a read-only fork, nor for a run that can't see its folder (one
    /// started before the daemon took files: it says to restart it), nor by an agent, nor
    /// past the folder's room; nor sent by a read-only fork. Each says why, before a byte.
    /// An agent never started is put its file, in a folder made for its first run (it was
    /// told to restart, so a message with files to it was never sent).
    #[test]
    fn files_are_refused_to_a_fork_an_old_run_an_agent_and_past_the_room() {
        let (eng, dir) = test_engine();
        let id = add(&eng, "w", None);
        let old = add(&eng, "old", Some("w"));
        eng.db.update_agent("t", "old", |a| a.state = olo_armada_proto::AgentState::Working).unwrap();
        let never = add(&eng, "never", Some("w"));
        let first = put(&eng, "never", "a.txt", b"x");
        assert!(first.ok, "{first:?}");
        assert!(super::agent_files_dir(&eng, &never).is_some_and(|d| d.join("a.txt").is_file()), "an agent never started wasn't put its file");
        eng.agent_dir(&id, AGENT_FILES).unwrap();
        assert!(eng.handle(RpcEnvelope { id: 2, caller: CallerContext::operator(), request: Request::AgentFork { tree_id: "t".into(), handle: "w".into(), new_handle: Some("w-fork".into()) } }).ok);
        let fork_id = eng.db.get_agent("t", "w-fork").unwrap().agent_id;
        eng.agent_dir(&fork_id, AGENT_FILES).unwrap();

        let refused = |answer: FileAnswer, code: &str| {
            assert!(!answer.ok && answer.code.as_deref() == Some(code), "{code}: {answer:?}");
            answer.why()
        };
        refused(put(&eng, "w-fork", "a.txt", b"x"), "fork_read_only");
        assert!(refused(put(&eng, "old", "a.txt", b"x"), "restart_to_paste").contains("restart it"));
        assert!(super::agent_files_dir(&eng, &old).is_some_and(|d| !d.exists()), "the folder of a run that can't see it was made");
        let by_agent = ask(&eng, agent(&eng, "w"), FileAsk::Put { tree_id: "t".into(), handle: "w".into(), name: "a.txt".into(), size: 1, confirms: false }).2;
        refused(by_agent, "forbidden");
        let past = ask(&eng, Principal::Operator, FileAsk::Put { tree_id: "t".into(), handle: "w".into(), name: "big".into(), size: f::AGENT_FILES_MAX + 1, confirms: false }).2;
        assert!(refused(past, "full").contains("doesn’t fit"));
        let fork_send = ask(&eng, agent(&eng, "w-fork"), FileAsk::Send { name: "a.txt".into(), size: 1, note: String::new(), pin: None, file: false }).2;
        refused(fork_send, "fork_read_only");
        assert!(eng.db.list_deliveries(Some("t")).unwrap().is_empty());
        let _ = std::fs::remove_dir_all(dir);
    }

    /// What an agent sends is kept as an item for its tree's people, told in the tree's events
    /// and to every app, and given back whole; another agent sees and removes only its own.
    #[test]
    fn an_agents_file_is_kept_told_and_given_back_whole() {
        let (eng, dir) = test_engine();
        add(&eng, "lead", None);
        add(&eng, "b", Some("lead"));
        add(&eng, "c", Some("lead"));
        let pushes = eng.subscribe_push();
        let bytes: Vec<u8> = (0..200_000u32).map(|i| (i % 251) as u8).collect();
        // (A name that hides how it reads, and a note that would set the person's terminal's
        // title: kept as they can be shown.)
        let (name, note) = ("report\u{202e}fdp\u{200b}.exe", "the weekly report \u{1f469}\u{200d}\u{1f4bb}\x1b]0;owned\x07\r\nsecond line");
        let (mut out, mut answers, first) = ask(&eng, agent(&eng, "b"), FileAsk::Send { name: name.into(), size: bytes.len() as u64, note: note.into(), pin: None, file: false });
        assert!(first.ok, "{first:?}");
        out.write_all(&bytes).unwrap();
        let sent = answer(&mut answers);
        let item: Delivery = sent.item.clone().unwrap_or_else(|| panic!("{sent:?}"));
        assert_eq!(
            (item.from_handle.as_str(), item.size, item.note.as_str(), item.name.as_str()),
            ("b", bytes.len() as u64, "the weekly report \u{1f469}\u{200d}\u{1f4bb}\u{fffd}]0;owned\u{fffd}\nsecond line", "report\u{fffd}fdp\u{fffd}.exe")
        );
        assert!(eng.db.list_events_since("t", 0, &[EventKind::FileSent], 10).unwrap().iter().any(|e| e.payload["item_id"] == item.item_id.as_str()));
        let told = pushes.try_iter().find_map(|p| match p {
            ServerPush::DeliveriesUpdated { tree_id, items } if tree_id == "t" => Some(items),
            _ => None,
        });
        assert_eq!(told, Some(vec![item.clone()]));

        let (_out, mut back, said) = ask(&eng, Principal::Operator, FileAsk::Get { tree_id: "t".into(), item_id: item.item_id.clone() });
        assert_eq!((said.ok, said.size, said.sha256.as_deref()), (true, item.size, Some(item.sha256.as_str())), "{said:?}");
        let mut got = Vec::new();
        back.read_to_end(&mut got).unwrap();
        assert!(got == bytes, "the bytes given back aren't those sent");

        let list = |who: Principal| {
            let caller = CallerContext { principal: who, ..CallerContext::operator() };
            match eng.handle(RpcEnvelope { id: 3, caller, request: Request::DeliveryList { tree_id: "t".into() } }).data {
                Some(ResponseData::Deliveries(items)) => items.len(),
                other => panic!("{other:?}"),
            }
        };
        assert_eq!((list(agent(&eng, "lead")), list(agent(&eng, "c")), list(Principal::Operator)), (1, 0, 1));
        let remove = |who: Principal| {
            let caller = CallerContext { principal: who, ..CallerContext::operator() };
            eng.handle(RpcEnvelope { id: 4, caller, request: Request::DeliveryRemove { tree_id: "t".into(), item_ids: vec![item.item_id.clone()] } })
        };
        assert!(!remove(agent(&eng, "c")).ok, "another agent removed what b sent");
        assert!(remove(agent(&eng, "b")).ok);
        assert!(eng.db.list_deliveries(Some("t")).unwrap().is_empty());
        assert!(names(&eng.state_dir.join("deliveries")).is_empty(), "its bytes were left");
        let _ = std::fs::remove_dir_all(dir);
    }

    /// A file over a file's most, or more than the tree's store has room for, is refused
    /// before a byte is sent, saying how much there is; nothing is kept.
    #[test]
    fn a_send_past_the_limits_is_refused_before_any_byte() {
        let (eng, dir) = test_engine();
        add(&eng, "lead", None);
        let big = ask(&eng, agent(&eng, "lead"), FileAsk::Send { name: "huge.iso".into(), size: f::DELIVERY_FILE_MAX + 1, note: String::new(), pin: None, file: false }).2;
        assert_eq!(big.code.as_deref(), Some("too_big"), "{big:?}");
        assert!(big.why().contains("at most"), "{big:?}");
        // (A tree's store all but full.)
        eng.db
            .save_delivery(&Delivery {
                item_id: new_id(),
                tree_id: "t".into(),
                kind: Default::default(),
                from_handle: "lead".into(),
                from_agent_id: None,
                at_ms: olo_armada_proto::now_ms(),
                name: "old.bin".into(),
                size: f::DELIVERY_TREE_MAX - 10,
                sha256: String::new(),
                note: String::new(),
                owner: Default::default(),
                pixels: None,
            })
            .unwrap();
        let full = ask(&eng, agent(&eng, "lead"), FileAsk::Send { name: "more.txt".into(), size: 100, note: String::new(), pin: None, file: false }).2;
        assert_eq!(full.code.as_deref(), Some("files_full"), "{full:?}");
        assert!(full.why().contains("oa file rm"), "{full:?}");
        assert_eq!(eng.db.list_deliveries(Some("t")).unwrap().len(), 1);
        let _ = std::fs::remove_dir_all(dir);
    }

    /// A paste from an app that confirms is kept only once the app says it has the file's
    /// path: one whose stream ends before then (Stop pressed as the answer was on its way,
    /// over a network or from a host that paused) leaves nothing in the agent's folder.
    #[test]
    fn a_paste_is_kept_only_once_the_app_has_its_path() {
        let (eng, dir) = test_engine();
        let id = add(&eng, "w", None);
        let folder = eng.agent_dir(&id, AGENT_FILES).unwrap();
        let paste = |name: &str, taken: bool| {
            let (ours, theirs) = UnixStream::pair().unwrap();
            let serving = eng.clone();
            let (ended, done) = std::sync::mpsc::channel();
            std::thread::spawn(move || {
                crate::endpoints::serve_rpc(&serving, theirs, Principal::Operator, true);
                let _ = ended.send(());
            });
            let mut out = ours.try_clone().unwrap();
            let put = FileAsk::Put { tree_id: "t".into(), handle: "w".into(), name: name.into(), size: 3, confirms: true };
            let header = serde_json::to_string(&FileHeader { ask: put, user: None }).unwrap();
            out.write_all(format!("{} {header}\n", f::FILES_HEADER).as_bytes()).unwrap();
            let mut answers = BufReader::new(ours);
            assert!(answer(&mut answers).ok);
            out.write_all(b"abc").unwrap();
            if taken {
                let with_path = answer(&mut answers);
                assert!(with_path.ok && with_path.confirm && with_path.path.is_some(), "{with_path:?}");
                out.write_all(format!("{}\n", f::TAKEN).as_bytes()).unwrap();
                let kept = answer(&mut answers);
                assert!(kept.ok && !kept.confirm, "{kept:?}");
            }
            drop((out, answers));
            done.recv_timeout(std::time::Duration::from_secs(10)).expect("the daemon didn't end the stream");
        };
        paste("stopped.txt", false);
        assert!(names(&folder).is_empty(), "a paste stopped before its answer left {:?}", names(&folder));
        paste("kept.txt", true);
        assert_eq!(names(&folder), ["kept.txt"]);
        let _ = std::fs::remove_dir_all(dir);
    }

    /// `path` made with `bytes`, last written `ago` before now.
    fn written(path: &std::path::Path, bytes: &[u8], ago: std::time::Duration) {
        std::fs::write(path, bytes).unwrap();
        std::fs::File::options().write(true).open(path).unwrap().set_modified(std::time::SystemTime::now() - ago).unwrap();
    }

    /// An item kept with a row, its bytes last written `ago`.
    fn kept_item(eng: &ArmadaEngine, ago: std::time::Duration) -> String {
        let item_id = new_id();
        let item = Delivery {
            item_id: item_id.clone(),
            tree_id: "t".into(),
            kind: Default::default(),
            from_handle: "w".into(),
            from_agent_id: None,
            at_ms: olo_armada_proto::now_ms(),
            name: "kept.bin".into(),
            size: 4,
            sha256: String::new(),
            note: String::new(),
            owner: Default::default(),
            pixels: None,
        };
        eng.db.save_delivery(&item).unwrap();
        written(&eng.state_dir.join("deliveries").join(&item_id), b"kept", ago);
        item_id
    }

    /// The sweep as the daemon starts, while it serves: what a transfer under way or just
    /// ended wrote stays (a part being written, bytes renamed into place whose row is being
    /// saved), as does an item whose row only a newer build reads; what a daemon that ended
    /// left (an old part, bytes no row names, a row whose bytes are gone, the folder of an
    /// agent pruned) goes.
    #[test]
    fn the_sweep_takes_only_what_was_left_over() {
        let (eng, dir) = test_engine();
        let id = add(&eng, "w", None);
        let pasted = eng.agent_dir(&id, AGENT_FILES).unwrap();
        let pruned = eng.agent_dir("01a20000-0000-7000-8000-00000000dead", AGENT_FILES).unwrap();
        super::deliveries(&eng).unwrap();
        let sent = eng.state_dir.join("deliveries");
        let (now, long) = (std::time::Duration::ZERO, std::time::Duration::from_secs(600));
        let moment_ago = new_id();
        written(&sent.join(&moment_ago), b"just renamed", now);
        written(&sent.join(".olo-part-going"), b"arriving", now);
        written(&sent.join(".olo-part-left"), b"left", long);
        written(&sent.join(new_id()), b"no row", long);
        let kept = kept_item(&eng, long);
        let newer = kept_item(&eng, long);
        let conn = rusqlite::Connection::open(eng.state_dir.join("armada.db")).unwrap();
        conn.execute("UPDATE deliveries SET delivery_json = '{\"of_a_newer_build\":true}' WHERE item_id = ?1", [&newer]).unwrap();
        let lost = kept_item(&eng, long);
        std::fs::remove_file(sent.join(&lost)).unwrap();
        written(&pasted.join("notes.txt"), b"pasted", long);
        written(&pasted.join(".olo-part-going"), b"arriving", now);
        written(&pasted.join(".olo-part-left"), b"left", long);

        super::sweep_at_start(&eng);

        let mut want = vec![".olo-part-going".to_owned(), kept.clone(), moment_ago, newer.clone()];
        want.sort();
        assert_eq!(names(&sent), want);
        assert!(eng.db.delivery_kept(&kept).unwrap() && eng.db.delivery_kept(&newer).unwrap());
        assert!(!eng.db.delivery_kept(&lost).unwrap(), "a row whose bytes are gone was kept");
        assert_eq!(names(&pasted), [".olo-part-going", "notes.txt"]);
        assert!(!pruned.exists(), "a pruned agent's folder was kept");
        let _ = std::fs::remove_dir_all(dir);
    }

    /// A database that can't be read (damaged, or of a build this one doesn't read) is no
    /// empty one: the sweep takes nothing, of the items' bytes or of the agents' folders.
    #[test]
    fn a_store_that_cant_be_read_is_swept_of_nothing() {
        let (eng, dir) = test_engine();
        let id = add(&eng, "w", None);
        let pasted = eng.agent_dir(&id, AGENT_FILES).unwrap();
        super::deliveries(&eng).unwrap();
        let sent = eng.state_dir.join("deliveries");
        let long = std::time::Duration::from_secs(600);
        let item = kept_item(&eng, long);
        written(&sent.join(".olo-part-left"), b"left", long);
        written(&pasted.join("notes.txt"), b"pasted", long);
        written(&pasted.join(".olo-part-left"), b"left", long);
        let conn = rusqlite::Connection::open(eng.state_dir.join("armada.db")).unwrap();
        conn.execute_batch("ALTER TABLE deliveries RENAME TO deliveries_unread; ALTER TABLE agents RENAME TO agents_unread;").unwrap();

        super::sweep_at_start(&eng);

        assert_eq!(names(&sent), [".olo-part-left".to_owned(), item]);
        assert_eq!(names(&pasted), [".olo-part-left", "notes.txt"]);
        let _ = std::fs::remove_dir_all(dir);
    }

    /// What people pasted into an agent is listed and removed by a person alone (never by the
    /// agent, nor its lead), by names of its folder only, or all of it.
    #[test]
    fn what_was_pasted_is_listed_and_removed_by_a_person_alone() {
        let (eng, dir) = test_engine();
        let id = add(&eng, "lead", None);
        let b = add(&eng, "b", Some("lead"));
        let folder = eng.agent_dir(&b, AGENT_FILES).unwrap();
        eng.agent_dir(&id, AGENT_FILES).unwrap();
        assert!(put(&eng, "b", "a.txt", b"aaa").ok);
        assert!(put(&eng, "b", "b.txt", b"bb").ok);
        std::fs::write(folder.parent().unwrap().join("beside.txt"), b"not pasted").unwrap();
        let asked = |who: Principal, request: Request| eng.handle(RpcEnvelope { id: 5, caller: CallerContext { principal: who, ..CallerContext::operator() }, request });
        let listed = |reply: olo_armada_proto::RpcReply| match reply.data {
            Some(ResponseData::Pasted { files, .. }) => files.into_iter().map(|p| (p.name, p.size)).collect::<Vec<_>>(),
            _ => panic!("{reply:?}"),
        };
        let list = || Request::PastedList { tree_id: "t".into(), handle: "b".into() };
        let mut got = listed(asked(Principal::Operator, list()));
        got.sort();
        assert_eq!(got, [("a.txt".to_owned(), 3), ("b.txt".to_owned(), 2)]);
        let rm = |names: &[&str], all: bool| Request::PastedRemove { tree_id: "t".into(), handle: "b".into(), names: names.iter().map(|n| n.to_string()).collect(), all };
        for who in [agent(&eng, "b"), agent(&eng, "lead")] {
            assert_eq!(asked(who.clone(), list()).error_code.as_deref(), Some("forbidden"));
            assert_eq!(asked(who, rm(&[], true)).error_code.as_deref(), Some("forbidden"));
        }
        let outside = asked(Principal::Operator, rm(&["a.txt", "../beside.txt"], false));
        assert_eq!(outside.error_code.as_deref(), Some("no_file"), "{outside:?}");
        assert_eq!(names(&folder), ["a.txt", "b.txt"], "a removal with a name outside the folder took one");
        assert_eq!(listed(asked(Principal::Operator, rm(&["a.txt"], false))), [("b.txt".to_owned(), 2)]);
        assert!(listed(asked(Principal::Operator, rm(&[], true))).is_empty());
        assert!(names(&folder).is_empty());
        assert!(folder.parent().unwrap().join("beside.txt").exists());
        let _ = std::fs::remove_dir_all(dir);
    }

    /// A reader from before the wire had levels (an `oa` a run started with, an app not yet
    /// updated) fails on an event kind it doesn't know: it is sent none, its cursor past
    /// them. A reader that says it reads them is sent every one.
    #[test]
    fn an_older_reader_is_never_sent_a_kind_it_cant_read() {
        let (eng, dir) = test_engine();
        add(&eng, "lead", None);
        let (mut out, mut answers, first) = ask(&eng, agent(&eng, "lead"), FileAsk::Send { name: "r.txt".into(), size: 2, note: String::new(), pin: None, file: false });
        assert!(first.ok, "{first:?}");
        out.write_all(b"hi").unwrap();
        assert!(answer(&mut answers).ok);
        let watch = RpcEnvelope {
            id: 9,
            caller: CallerContext::operator(),
            request: Request::Watch { tree_id: "t".into(), since: Some(0), role_cursor: None, kinds: Vec::new(), timeout_secs: 0, limit: 100, ack_seq: None, auto_ack: false, handles: Vec::new(), full: false },
        };
        let kinds_said = |line: String| {
            let (ours, theirs) = UnixStream::pair().unwrap();
            let serving = eng.clone();
            std::thread::spawn(move || crate::endpoints::serve_rpc(&serving, theirs, Principal::Operator, true));
            (&ours).write_all(format!("{line}\n").as_bytes()).unwrap();
            let mut reply = String::new();
            BufReader::new(&ours).read_line(&mut reply).unwrap();
            let reply: serde_json::Value = serde_json::from_str(&reply).unwrap();
            let events = reply["data"]["data"]["events"].as_array().unwrap_or_else(|| panic!("{reply}")).clone();
            (events.iter().map(|e| e["kind"].as_str().unwrap().to_owned()).collect::<Vec<_>>(), reply["data"]["data"]["cursor"].as_u64().unwrap())
        };
        let (old, old_cursor) = kinds_said(serde_json::to_string(&watch).unwrap());
        let (new, new_cursor) = kinds_said(watch.line().unwrap());
        assert!(new.iter().any(|k| k == "file_sent"), "{new:?}");
        assert!(!old.iter().any(|k| k == "file_sent"), "an older reader was sent a kind it fails on: {old:?}");
        assert_eq!(old.len() + 1, new.len());
        assert_eq!(old_cursor, new_cursor, "the older reader would be sent it again");
        let _ = std::fs::remove_dir_all(dir);
    }

    /// A PNG's first bytes: its signature and its header, of `w` × `h` (its checksum right,
    /// where `crc_right`), then `rest`. The daemon reads no more than that of a picture.
    pub(super) fn png_head(w: u32, h: u32, crc_right: bool, rest: &[u8]) -> Vec<u8> {
        let mut chunk = b"IHDR".to_vec();
        chunk.extend(w.to_be_bytes());
        chunk.extend(h.to_be_bytes());
        chunk.extend([8, 6, 0, 0, 0]);
        let mut crc = 0xFFFF_FFFFu32;
        for b in &chunk {
            crc ^= u32::from(*b);
            for _ in 0..8 {
                crc = if crc & 1 != 0 { (crc >> 1) ^ 0xEDB8_8320 } else { crc >> 1 };
            }
        }
        let crc = if crc_right { !crc } else { crc };
        let mut bytes = b"\x89PNG\r\n\x1a\n".to_vec();
        bytes.extend(13u32.to_be_bytes());
        bytes.extend(chunk);
        bytes.extend(crc.to_be_bytes());
        bytes.extend(rest);
        bytes
    }

    /// `bytes` sent by agent `handle` as `name`, a picture for its pin `pin`: the last answer.
    pub(super) fn picture(eng: &Arc<ArmadaEngine>, handle: &str, pin: &str, name: &str, bytes: &[u8]) -> FileAnswer {
        let (mut out, mut answers, first) = ask(eng, agent(eng, handle), FileAsk::Send { name: name.into(), size: bytes.len() as u64, note: String::new(), pin: Some(pin.into()), file: false });
        if !first.ok {
            return first;
        }
        out.write_all(bytes).unwrap();
        answer(&mut answers)
    }

    pub(super) fn pin_request(eng: &Arc<ArmadaEngine>, by: Option<&str>, request: Request) -> Result<Vec<olo_armada_proto::PinInfo>, String> {
        let caller = match by {
            Some(handle) => CallerContext { principal: agent(eng, handle), ..CallerContext::default() },
            None => CallerContext::operator(),
        };
        let reply = eng.handle(RpcEnvelope { id: 7, caller, request });
        match reply.data {
            Some(ResponseData::Pins(pins)) if reply.ok => Ok(pins),
            _ => Err(format!("{}: {}", reply.error_code.unwrap_or_default(), reply.error.unwrap_or_default())),
        }
    }

    /// What an agent gives the daemon for a pin's picture, without its own `oa` (which
    /// decodes each whole), is read by its header alone and refused in words, before it is
    /// kept: another format named as a PNG (a GIF, a WebP), a header cut short or damaged,
    /// pixels past the limits, a name that says another format, bytes past the limit (before
    /// one is sent), and another agent's pin. Nothing is left of what was refused; what was
    /// taken is said with its size in pixels (a JPEG's read from its frame header, after
    /// the 120 KB of metadata a camera puts before it).
    #[test]
    fn a_pins_picture_is_read_by_its_header_alone_and_refused_in_words() {
        let (eng, dir) = test_engine();
        add(&eng, "lead", None);
        add(&eng, "w", Some("lead"));
        let refused: [(&str, Vec<u8>, &str); 8] = [
            ("anim.png", b"GIF89a\x01\x00\x01\x00\x80\x00\x00".to_vec(), "not a PNG or a JPEG"),
            ("still.png", b"RIFF\x24\x00\x00\x00WEBPVP8 \x18\x00\x00\x00".to_vec(), "not a PNG or a JPEG"),
            ("cut.png", png_head(64, 64, true, b"")[..20].to_vec(), "cut short"),
            ("bent.png", png_head(64, 64, false, b"IDAT"), "damaged"),
            ("wide.png", png_head(100_000, 2, true, b"IDAT"), "8192 at most on a side"),
            ("many.png", png_head(8000, 6000, true, b"IDAT"), "40 megapixels at most"),
            ("named.jpg", png_head(64, 64, true, b"IDAT"), "name it .png"),
            ("none.png", png_head(0, 64, true, b"IDAT"), "no pixels"),
        ];
        for (name, bytes, said) in refused {
            let got = picture(&eng, "lead", "shots", name, &bytes);
            assert!(!got.ok && got.code.as_deref() == Some("bad_picture") && got.why().contains(said), "{name}: {got:?}");
        }
        let big = ask(&eng, agent(&eng, "lead"), FileAsk::Send { name: "big.png".into(), size: olo_armada_proto::PIN_PICTURE_MAX_BYTES + 1, note: String::new(), pin: Some("shots".into()), file: false }).2;
        assert_eq!(big.code.as_deref(), Some("too_big"), "{big:?}");
        assert!(names(&eng.state_dir.join("deliveries")).is_empty(), "something refused was kept");

        // (A JPEG: its start, an APP0, a table, then its frame header, 480 high and 640 wide.)
        let mut jpeg = vec![0xFF, 0xD8, 0xFF, 0xE0, 0x00, 0x10];
        jpeg.extend(b"JFIF\x00\x01\x01\x00\x00\x01\x00\x01\x00\x00");
        jpeg.extend([0xFF, 0xDB, 0x00, 0x04, 0x00, 0x01]);
        jpeg.extend([0xFF, 0xC0, 0x00, 0x11, 0x08, 0x01, 0xE0, 0x02, 0x80, 0x03]);
        jpeg.extend([0u8; 9]);
        // (A camera's: two segments of 60 KB of Exif and XMP between its start and the rest.)
        let mut camera = vec![0xFF, 0xD8];
        for app in [0xE1, 0xE1] {
            camera.extend([0xFF, app, 0xEA, 0x60]);
            camera.extend(vec![0u8; 0xEA60 - 2]);
        }
        camera.extend(&jpeg[2..]);
        for (name, bytes, pixels) in [("shot.jpeg", jpeg, (640, 480)), ("camera.jpg", camera, (640, 480)), ("shot.png", png_head(1280, 800, true, b"IDAT"), (1280, 800))] {
            let got = picture(&eng, "lead", "shots", name, &bytes);
            assert!(got.ok, "{name}: {got:?}");
            assert_eq!(got.item.and_then(|i| i.pixels), Some(pixels), "{name}");
        }
        pin_request(
            &eng,
            Some("lead"),
            Request::PinSet {
                tree_id: "t".into(),
                name: "shots".into(),
                title: Some("Shots".into()),
                view: Some(serde_json::json!({ "type": "text", "text": "x" })),
                data: None,
                owner: None,
                wide: None,
                pictures: None,
                look: false,
                kind: None,
            },
        )
        .unwrap();
        let theirs = picture(&eng, "w", "shots", "w.png", &png_head(8, 8, true, b"IDAT"));
        assert_eq!(theirs.code.as_deref(), Some("pin_forbidden"), "{theirs:?}");
        // (A person's, at the host: refused in words that say what to do.)
        let person = ask(&eng, Principal::Operator, FileAsk::Send { name: "p.png".into(), size: 8, note: String::new(), pin: Some("shots".into()), file: false }).2;
        assert!(!person.ok && person.why().contains("a pin’s pictures are sent by an agent"), "{person:?}");
        let _ = std::fs::remove_dir_all(dir);
    }

    /// A pin's pictures take none of the room of what was sent to the people, which `oa file
    /// list` shows: a send that fits beside those is taken, however many pictures there are.
    #[test]
    fn a_pins_pictures_take_none_of_the_room_of_the_files_sent() {
        let (eng, dir) = test_engine();
        add(&eng, "lead", None);
        // (What was sent, 50 bytes short of the tree's room.)
        eng.db
            .save_delivery(&Delivery {
                item_id: new_id(),
                tree_id: "t".into(),
                kind: Default::default(),
                from_handle: "lead".into(),
                from_agent_id: None,
                at_ms: olo_armada_proto::now_ms(),
                name: "old.bin".into(),
                size: f::DELIVERY_TREE_MAX - 50,
                sha256: String::new(),
                note: String::new(),
                owner: Default::default(),
                pixels: None,
            })
            .unwrap();
        for name in ["a.png", "b.png"] {
            assert!(picture(&eng, "lead", "shots", name, &png_head(8, 8, true, b"IDAT and the rest of it")).ok, "{name}");
        }
        let send = |name: &str, bytes: &[u8]| {
            let (mut out, mut answers, first) = ask(&eng, agent(&eng, "lead"), FileAsk::Send { name: name.into(), size: bytes.len() as u64, note: String::new(), pin: None, file: false });
            if !first.ok {
                return first;
            }
            out.write_all(bytes).unwrap();
            answer(&mut answers)
        };
        let fits = send("fits.txt", &[b'x'; 40]);
        assert!(fits.ok, "a send was refused for the pins' pictures: {fits:?}");
        let over = send("over.txt", &[b'x'; 20]);
        assert_eq!(over.code.as_deref(), Some("files_full"), "{over:?}");
        let _ = std::fs::remove_dir_all(dir);
    }

    /// A pin's pictures are its own: kept as it names them, never in what was sent to the
    /// people, fetched by a person as any item is; replaced whole by a set that gives others,
    /// those its new view no longer names gone, and every one gone with the pin. Where it
    /// sits is a person's to choose (an agent is refused), and their choice stands over its
    /// agent's.
    #[test]
    fn a_pins_pictures_go_with_it_and_a_persons_place_for_it_stands() {
        let (eng, dir) = test_engine();
        add(&eng, "lead", None);
        let sent = eng.state_dir.join("deliveries");
        let send = |name: &str, w: u32| {
            let got = picture(&eng, "lead", "shots", name, &png_head(w, 10, true, name.as_bytes()));
            assert!(got.ok, "{name}: {got:?}");
            got.item.unwrap().item_id
        };
        let set_with = |view: Option<serde_json::Value>, data: Option<serde_json::Value>, pictures: Option<Vec<(&str, &str)>>, wide: Option<bool>| {
            let pictures = pictures.map(|p| p.into_iter().map(|(key, item_id)| olo_armada_proto::PinPictureSet { key: key.into(), item_id: item_id.into() }).collect());
            pin_request(&eng, Some("lead"), Request::PinSet { tree_id: "t".into(), name: "shots".into(), title: Some("Shots".into()), view, data, owner: None, wide, pictures, look: false, kind: None })
        };
        let set = |view, pictures, wide| set_with(view, None, pictures, wide);
        let both = serde_json::json!({ "type": "pictures", "items": [{ "picture": "before" }, { "picture": "after" }] });
        let (a, b) = (send("before.png", 20), send("after.png", 30));
        let pins = set(Some(both.clone()), Some(vec![("before", &a), ("after", &b)]), Some(true)).unwrap();
        let shown: Vec<(&str, &str, u32)> = pins[0].pictures.iter().map(|p| (p.key.as_str(), p.name.as_str(), p.width)).collect();
        assert_eq!(shown, [("before", "before.png", 20), ("after", "after.png", 30)]);
        assert!(pins[0].is_wide());
        let list = eng.handle(RpcEnvelope { id: 8, caller: CallerContext::operator(), request: Request::DeliveryList { tree_id: "t".into() } });
        assert!(matches!(list.data, Some(ResponseData::Deliveries(ref items)) if items.is_empty()), "a pin's picture was listed as sent: {list:?}");
        let (_, mut answers, first) = ask(&eng, Principal::Operator, FileAsk::Get { tree_id: "t".into(), item_id: a.clone() });
        assert!(first.ok, "{first:?}");
        let mut bytes = Vec::new();
        answers.read_to_end(&mut bytes).unwrap();
        assert_eq!(bytes, png_head(20, 10, true, b"before.png"));

        // (Where it sits: the person's choice, which its agent's set doesn't move.)
        let place = |by: Option<&str>, wide: Option<bool>| pin_request(&eng, by, Request::PinPlace { tree_id: "t".into(), name: "shots".into(), wide });
        assert!(place(Some("lead"), Some(false)).unwrap_err().starts_with("pin_forbidden"));
        assert!(!place(None, Some(false)).unwrap()[0].is_wide());
        let after = set(None, None, Some(true)).unwrap();
        assert!(after[0].wide && !after[0].is_wide(), "its agent's set moved a person's choice");
        assert!(place(None, None).unwrap()[0].is_wide(), "the agent's own stands once the person's is taken away");
        // (Where it sits is no change to tell in Activity; its pictures alone are one.)
        let changed = || eng.db.list_events_since("t", 0, &[EventKind::PinChanged], 100).unwrap().len();
        assert_eq!(changed(), 0, "where a pin sits was told as a change");

        // (Replaced whole: those not given again go, bytes and all.)
        let c = send("third.png", 40);
        let pins = set(None, Some(vec![("before", &c)]), None).unwrap();
        assert_eq!(pins[0].pictures.iter().map(|p| p.item_id.as_str()).collect::<Vec<_>>(), [c.as_str()]);
        assert_eq!(changed(), 1, "its pictures alone changed, and it wasn't told");
        assert_eq!(names(&sent), [c.as_str()]);
        // (The same picture sent again under its key, as an agent's pin set again with its
        // pictures is: a new item, the same bytes, nothing a person sees changed; the item it
        // replaces goes. Other bytes under that key are a change. A change within a minute
        // of the last one told is counted, and told when the minute ends: told now, as the
        // daemon does when it hands over, to be read.)
        let told = || {
            eng.write_counted_pin_changes();
            changed()
        };
        let again = send("third.png", 40);
        assert_ne!(again, c);
        set(None, Some(vec![("before", &again)]), None).unwrap();
        assert_eq!(told(), 1, "the same picture sent again was told as a change");
        assert_eq!(names(&sent), [again.as_str()]);
        let other_bytes = send("fourth.png", 40);
        set(None, Some(vec![("before", &other_bytes)]), None).unwrap();
        assert_eq!(told(), 2, "other bytes under its key weren't told as a change");
        assert_eq!(names(&sent), [other_bytes.as_str()]);
        // (Another pin's item, or none sent, can't be named.)
        let other = picture(&eng, "lead", "other", "o.png", &png_head(5, 5, true, b"")).item.unwrap().item_id;
        assert!(set(None, Some(vec![("x", &other)]), None).unwrap_err().starts_with("no_item"));
        // (A view that reads it from its data still names it: kept; and one whose picture is
        // read from its data might, so every one is.)
        let from_data = serde_json::json!({ "type": "pictures", "items": "{{shots}}" });
        let pins = set_with(Some(from_data), Some(serde_json::json!({ "shots": [{ "picture": "before" }] })), None, None).unwrap();
        assert_eq!(pins[0].pictures.len(), 1, "a view reading its pictures from its data lost them");
        let pins = set_with(Some(serde_json::json!({ "type": "picture", "picture": "{{now}}" })), Some(serde_json::json!({ "now": "before" })), None, None).unwrap();
        assert_eq!(pins[0].pictures.len(), 1, "a picture read from the data was lost");
        // (A view and data that no longer name it: gone.)
        let pins = set_with(Some(serde_json::json!({ "type": "text", "text": "none now" })), Some(serde_json::json!({})), None, None).unwrap();
        assert!(pins[0].pictures.is_empty());
        assert_eq!(names(&sent), [other.as_str()]);
        // (Gone with its pin.)
        let d = send("last.png", 50);
        set(Some(both), Some(vec![("after", &d)]), None).unwrap();
        pin_request(&eng, Some("lead"), Request::PinRemove { tree_id: "t".into(), name: "shots".into() }).unwrap();
        assert_eq!(names(&sent), [other], "a removed pin's picture was left");
        let _ = std::fs::remove_dir_all(dir);
    }
}
