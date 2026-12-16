//! Files on a pin, for the person to save (ARMADA-HOST-3 F; Ben, 2026-12-08: "agents should
//! also be able to pin artifacts / downloadable files for me on the board too if i ask it
//! to put/share it on the agent pins board"): `oa pin file`.
//!
//! A file on a pin travels as what agents send the people of their tree does ([`super`]):
//! the agent's own `oa` reads it, as the agent, and gives the daemon its bytes on the
//! agent's socket (`FileAsk::Send` with `pin` and `file`). The daemon opens no path an agent
//! names and reads nothing of the bytes for what they are: it keeps them in its own folder of
//! sent items under the item's id, counted in the project's room for sent files and refused
//! in the same words when it is full, and names the item on the pin
//! ([`olo_armada_proto::PinFile`]: its name made bare, size, SHA-256, note, when, by whom).
//! A pushed pin carries that much and never the bytes: they leave the host by a person's
//! Save (`FileAsk::Get`, as Activity's) or by its owner's or its project lead's
//! `oa pin file --get`.
//!
//! Only an agent puts a file on a pin, on one of its own (or, the project's lead, any of its
//! project's), never on a person's terminal's, and never a read-only fork. A file is kept as
//! long as its pin has it: taken off (`Request::PinFileRemove`), gone with the pin
//! (`PinRemove`), and gone when the agent that owns the pin is removed (the pin stays). It
//! never ages out by the project's `retention_days`: it is the pin's.

use std::io::BufReader;
use std::os::unix::net::UnixStream;

use olo_armada_proto::files::{self as f, Delivery, DeliveryKind, DeliveryOwner, FileAnswer, size_said};
use olo_armada_proto::{CallerContext, PIN_FILES_MOST, PinFile, PinInfo, Principal, PrunePart, ResponseData, new_id, now_ms, pin_file_key};

use super::{ArmadaEngine, Who, deliveries, disk_short, rename_at, room_for_sent, say, sweep_tree, take_bytes, unlink};
use crate::db::{DbError, StoredAgent};

/// Whether agent `agent` may put a file named `name` (bare) on pin `pin` of its project:
/// the pin as it is, or why not (the refusal said before a byte is taken, and again once
/// the bytes are in, under the pins' writes).
fn may_put(engine: &ArmadaEngine, agent: &StoredAgent, pin: &str, name: &str) -> Result<PinInfo, (String, String)> {
    let tree_id = &agent.manifest.tree_id;
    let Some(there) = engine.db.get_pin(tree_id, pin).map_err(|e| e.refusal())? else {
        return Err((
            "no_such_pin".into(),
            format!("project `{tree_id}` has no pin `{pin}`: make it first (oa pin set {tree_id} {pin} --title … --view …), then put files on it"),
        ));
    };
    if there.owner != agent.manifest.handle && !engine.is_tree_lead_or_operator(tree_id, Some(agent)) {
        return Err(("pin_forbidden".into(), format!("pin `{pin}` is {}’s: only it or the project’s lead puts files on it", there.owner)));
    }
    if engine.is_persons_terminal(tree_id, &there.owner) {
        return Err(("pin_forbidden".into(), format!("pin `{pin}` is a person’s terminal’s: a person’s pin holds no files (send one to the people with: oa file send PATH)")));
    }
    if there.files.len() >= PIN_FILES_MOST && !there.files.iter().any(|f| f.name == name) {
        return Err((
            "pin_files_full".into(),
            format!("pin `{pin}` holds {PIN_FILES_MOST} files, its most: take one off first (oa pin file {tree_id} {pin} --rm KEY)"),
        ));
    }
    Ok(there)
}

/// The key a file named `name` takes on `pin`: the one it has there where a file of that
/// name is on it (put again, it replaces it); else its name made a key, numbered where
/// another file has that key ("report-2.md").
fn key_on(pin: &PinInfo, name: &str) -> String {
    if let Some(there) = pin.files.iter().find(|f| f.name == name) {
        return there.key.clone();
    }
    let key = pin_file_key(name);
    let (stem, ending) = match key.rfind('.') {
        Some(at) if at > 0 => key.split_at(at),
        _ => (key.as_str(), ""),
    };
    (1..=PIN_FILES_MOST + 1)
        .map(|n| {
            if n == 1 {
                return key.clone();
            }
            let suffix = format!("-{n}{ending}");
            let mut stem = stem.to_owned();
            stem.truncate(64usize.saturating_sub(suffix.len()));
            format!("{}{suffix}", stem.trim_end_matches(['-', '.']))
        })
        .find(|k| !pin.files.iter().any(|f| &f.key == k))
        .unwrap_or_else(|| format!("file-{}", new_id().chars().take(8).collect::<String>()))
}

/// A file agent `agent` puts on its pin `pin` (`FileAsk::Send` with `pin` and `file`; its
/// fork and the asker checked by [`super::send`]): the last answer, the item kept.
#[allow(clippy::too_many_arguments)]
pub(super) fn put(engine: &ArmadaEngine, caller: &CallerContext, agent: &StoredAgent, pin: &str, name: &str, size: u64, note: &str, reader: &mut BufReader<UnixStream>, out: &mut UnixStream) -> FileAnswer {
    let (tree_id, handle) = (agent.manifest.tree_id.clone(), agent.manifest.handle.clone());
    if !olo_armada_proto::pin_picture_key_ok(pin) {
        return FileAnswer::refused("invalid_request", "a pin's name is letters, digits, '-', '_' and '.', at most 64 of them");
    }
    let bare = f::bare_name(name);
    if let Err((code, why)) = may_put(engine, agent, pin, &bare) {
        return FileAnswer::refused(code, why);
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
    // (The pin read again, and written, under the pins' writes: removed, given to another
    // or filled as the bytes came, it is said, and nothing is kept.)
    let _writing = engine.pin_writes.lock().unwrap_or_else(|e| e.into_inner());
    let mut there = match may_put(engine, agent, pin, &bare) {
        Ok(there) => there,
        Err((code, why)) => {
            unlink(&folder, &item_id);
            return FileAnswer::refused(code, format!("{why} (it changed as the file came: nothing was kept)"));
        }
    };
    let key = key_on(&there, &bare);
    let at_ms = now_ms();
    let item = Delivery {
        item_id: item_id.clone(),
        tree_id: tree_id.clone(),
        kind: DeliveryKind::File,
        from_handle: handle.clone(),
        from_agent_id: Some(agent.agent_id.clone()),
        at_ms,
        name: bare.clone(),
        size,
        sha256: digest.clone(),
        note: f::shown_note(note),
        owner: DeliveryOwner::Pin { name: pin.to_owned(), file: Some(key.clone()) },
        pixels: None,
    };
    if let Err(e) = engine.db.save_delivery(&item) {
        unlink(&folder, &item_id);
        let (code, why) = e.refusal();
        return FileAnswer::refused(code, why);
    }
    let file = PinFile { key, item_id: item_id.clone(), name: bare, size, sha256: digest.clone(), note: item.note.clone(), at_ms, by: handle };
    let replaced = match there.files.iter().position(|f| f.name == file.name) {
        Some(at) => Some(std::mem::replace(&mut there.files[at], file)),
        None => {
            there.files.push(file);
            None
        }
    };
    if let Err(e) = engine.db.save_pin(&there) {
        let _ = engine.db.remove_delivery(&item_id);
        unlink(&folder, &item_id);
        let (code, why) = e.refusal();
        return FileAnswer::refused(code, why);
    }
    if let Some(old) = replaced {
        let _ = engine.db.remove_delivery(&old.item_id);
        unlink(&folder, &old.item_id);
    }
    told(engine, &tree_id, &there, caller, Some(agent));
    FileAnswer { ok: true, size, sha256: Some(digest), item: Some(item), ..FileAnswer::default() }
}

/// Every app told the project's pins as they are now, and pin `pin`'s change counted for
/// Activity as a set's is (a pin that gains or loses a file is a pin that changed).
fn told(engine: &ArmadaEngine, tree_id: &str, pin: &PinInfo, caller: &CallerContext, agent: Option<&StoredAgent>) {
    if let Ok(pins) = engine.db.list_pins(tree_id) {
        engine.pins_pushed(tree_id, &pins);
    }
    engine.pin_changed(tree_id, &pin.name, &pin.title, engine.actor_of(caller, agent));
}

/// Request `PinFileRemove`: pin `name`'s files `keys` taken off, every one or none, by its
/// owner, the project's lead or a person; their bytes gone from the host.
pub(crate) fn remove(engine: &ArmadaEngine, caller: &CallerContext, tree_id: &str, name: &str, keys: &[String]) -> Result<ResponseData, (String, String)> {
    let dbe = |e: DbError| e.refusal();
    let asking = engine.resolve_caller_agent(caller)?;
    if keys.is_empty() {
        return Err(("invalid_request".into(), format!("name the files to take off by their keys (oa pin file {tree_id} {name} lists them)")));
    }
    let _writing = engine.pin_writes.lock().unwrap_or_else(|e| e.into_inner());
    let Some(mut pin) = engine.db.get_pin(tree_id, name).map_err(dbe)? else {
        return Err(("no_such_pin".into(), format!("project `{tree_id}` has no pin `{name}`")));
    };
    if let Some(agent) = &asking
        && agent.manifest.handle != pin.owner
        && !engine.is_tree_lead_or_operator(tree_id, asking.as_ref())
    {
        return Err(("pin_forbidden".into(), format!("pin `{name}` is {}’s: only it, the project’s lead or the person takes its files off", pin.owner)));
    }
    if let Some(key) = keys.iter().find(|k| !pin.files.iter().any(|f| &f.key == *k)) {
        return Err(("no_such_file".into(), format!("pin `{name}` has no file `{key}` (oa pin file {tree_id} {name} lists them): nothing was taken off")));
    }
    let (going, staying): (Vec<PinFile>, Vec<PinFile>) = std::mem::take(&mut pin.files).into_iter().partition(|f| keys.contains(&f.key));
    pin.files = staying;
    engine.db.save_pin(&pin).map_err(dbe)?;
    forget(engine, &going);
    told(engine, tree_id, &pin, caller, asking.as_ref());
    Ok(ResponseData::Pins(engine.db.list_pins(tree_id).map_err(dbe)?))
}

/// The items of `files` gone from the host, rows and bytes.
fn forget(engine: &ArmadaEngine, files: &[PinFile]) {
    let folder = deliveries(engine).ok();
    for file in files {
        let _ = engine.db.remove_delivery(&file.item_id);
        if let Some(folder) = &folder {
            unlink(folder, &file.item_id);
        }
    }
}

/// An agent's `FileAsk::Get` (`oa pin file --get`): the bytes of a file on a pin of its own,
/// or of its project's where it is the lead, as a person's Save gets them; anything else
/// (an item sent to the people, a pin's picture, a file on another agent's pin, another
/// project's) refused before a byte is read.
pub(super) fn get(engine: &ArmadaEngine, principal: &Principal, tree_id: &str, item_id: &str, out: &mut UnixStream) -> Option<FileAnswer> {
    let caller = CallerContext { principal: principal.clone(), ..CallerContext::default() };
    let agent = match engine.who(&caller) {
        Ok(Who::Agent(agent)) => *agent,
        Ok(Who::Person) => return Some(FileAnswer::refused("forbidden", "a person’s to do, by the daemon’s own socket")),
        Err((code, why)) => return Some(FileAnswer::refused(code, why)),
    };
    let handle = agent.manifest.handle.clone();
    if agent.lineage.is_fork && agent.lineage.read_only_fork {
        return Some(FileAnswer::refused(
            "fork_read_only",
            format!("`{handle}` is a read-only fork: it gets nothing until a person makes it its project’s lead (`oa tree adopt {} {handle} --from-fork`)", agent.manifest.tree_id),
        ));
    }
    let refused = || Some(FileAnswer::refused("forbidden", format!("`{handle}` gets only the files on its own pins (the project’s lead: on any of its project’s pins), and `{item_id}` isn’t one")));
    if agent.manifest.tree_id != tree_id {
        return refused();
    }
    let Some(item) = engine.db.get_delivery(tree_id, item_id).ok().flatten() else {
        return Some(FileAnswer::refused("no_item", "that item isn’t on the host any more"));
    };
    let Some((pin, _)) = item.owner.pin_file() else { return refused() };
    let Ok(Some(there)) = engine.db.get_pin(tree_id, pin) else { return refused() };
    if !there.files.iter().any(|f| f.item_id == item.item_id) || (there.owner != handle && !engine.is_tree_lead_or_operator(tree_id, Some(&agent))) {
        return refused();
    }
    super::get(engine, tree_id, item_id, out)
}

/// What a prune of agent `handle` takes of its pins' files, for its list: how many, and
/// their bytes (none where its pins hold none).
pub(crate) fn in_prune(engine: &ArmadaEngine, tree_id: &str, handle: &str) -> Option<PrunePart> {
    let files: Vec<PinFile> = engine.db.list_pins(tree_id).unwrap_or_default().into_iter().filter(|p| p.owner == handle).flat_map(|p| p.files).collect();
    let bytes: u64 = files.iter().map(|f| f.size).sum();
    match files.len() {
        0 => None,
        1 => Some(PrunePart { what: "1 file on its pins: it goes (the pins stay)".into(), bytes: Some(bytes), ..PrunePart::default() }),
        n => Some(PrunePart { what: format!("{n} files on its pins: they go (the pins stay)"), bytes: Some(bytes), ..PrunePart::default() }),
    }
}

/// Agent `handle` pruned: the files on the pins it owns gone, rows and bytes; the pins stay,
/// told to every app. How many went.
pub(crate) fn owner_pruned(engine: &ArmadaEngine, tree_id: &str, handle: &str) -> usize {
    let _writing = engine.pin_writes.lock().unwrap_or_else(|e| e.into_inner());
    let Ok(pins) = engine.db.list_pins(tree_id) else { return 0 };
    let mut gone = 0;
    for mut pin in pins.into_iter().filter(|p| p.owner == handle && !p.files.is_empty()) {
        let files = std::mem::take(&mut pin.files);
        if engine.db.save_pin(&pin).is_ok() {
            gone += files.len();
            forget(engine, &files);
        }
    }
    if gone > 0
        && let Ok(pins) = engine.db.list_pins(tree_id)
    {
        engine.pins_pushed(tree_id, &pins);
    }
    gone
}

#[cfg(test)]
mod tests {
    use std::io::{Read as _, Write as _};
    use std::sync::Arc;

    use olo_armada_proto::files::{Delivery, FileAnswer, FileAsk};
    use olo_armada_proto::{AgentManifest, CallerContext, CliKind, EventKind, PinInfo, Principal, Request, ResponseData, RpcEnvelope, ServerPush};
    use sha2::Digest as _;

    use super::super::tests::{add, agent, answer, ask, names, picture, pin_request, png_head, test_engine};
    use crate::engine::ArmadaEngine;

    /// `bytes` put on pin `pin` as `name` by `who` (`FileAsk::Send` with `file`): the last
    /// answer, or the first where it refused before a byte.
    fn pin_file(eng: &Arc<ArmadaEngine>, who: Principal, pin: &str, name: &str, bytes: &[u8], note: &str) -> FileAnswer {
        let (mut out, mut answers, first) = ask(eng, who, FileAsk::Send { name: name.into(), size: bytes.len() as u64, note: note.into(), pin: Some(pin.into()), file: true });
        if !first.ok {
            return first;
        }
        out.write_all(bytes).unwrap();
        answer(&mut answers)
    }

    /// Item `item` of project `tree` asked for by `who`: the first answer, and every byte
    /// that came after it.
    fn get(eng: &Arc<ArmadaEngine>, who: Principal, tree: &str, item: &str) -> (FileAnswer, Vec<u8>) {
        let (_out, mut answers, first) = ask(eng, who, FileAsk::Get { tree_id: tree.into(), item_id: item.into() });
        let mut rest = Vec::new();
        answers.read_to_end(&mut rest).unwrap();
        (first, rest)
    }

    fn pin_of(eng: &ArmadaEngine, tree: &str, name: &str) -> PinInfo {
        eng.db.get_pin(tree, name).unwrap().unwrap_or_else(|| panic!("pin {name} is there"))
    }

    fn sha(bytes: &[u8]) -> String {
        sha2::Sha256::digest(bytes).iter().map(|b| format!("{b:02x}")).collect()
    }

    fn view(text: &str) -> Option<serde_json::Value> {
        Some(serde_json::json!({ "type": "text", "text": text }))
    }

    /// A pin `name` of agent `by`'s (a person's set where none, given to `owner`).
    fn set(eng: &Arc<ArmadaEngine>, by: Option<&str>, name: &str, owner: Option<&str>) -> Result<Vec<PinInfo>, String> {
        pin_request(eng, by, Request::PinSet { tree_id: "t".into(), name: name.into(), title: Some(name.into()), view: view(name), data: None, owner: owner.map(str::to_owned), wide: None, pictures: None, look: false, kind: None })
    }

    #[test]
    fn picture_and_file_uploads_keep_answers_paused_until_publication() {
        let (eng, dir) = test_engine();
        add(&eng, "lead", None);
        add(&eng, "w", Some("lead"));
        set(&eng, Some("w"), "maps", None).unwrap();
        let mut owner = eng.db.get_agent("t", "w").unwrap();
        owner.state = olo_armada_proto::AgentState::Working;
        eng.db.save_agent(&mut owner).unwrap();
        let caller = CallerContext { principal: agent(&eng, "w"), ..CallerContext::default() };
        let request = Request::PinUpdating { tree_id: "t".into(), name: "maps".into(), percent: Some(90), note: None, clear: false };
        let reply = eng.handle(RpcEnvelope { id: 9, caller, request });
        assert!(reply.ok, "{:?}", reply.error);
        let progress = || pin_request(&eng, None, Request::PinList { tree_id: "t".into() }).unwrap()[0].updating.as_ref().and_then(|u| u.percent);
        assert!(picture(&eng, "w", "maps", "map.png", &png_head(4, 4, true, b"")).ok);
        assert_eq!(progress(), Some(90));
        assert!(pin_file(&eng, agent(&eng, "w"), "maps", "map.txt", b"Labels", "").ok);
        assert_eq!(progress(), Some(90));
        set(&eng, Some("w"), "maps", None).unwrap();
        assert_eq!(progress(), None);
        let _ = std::fs::remove_dir_all(dir);
    }

    /// Files on a pin are its owner's (and its project lead's) to put, take off and get, and
    /// a person's to save: what an agent names is kept as a bare name, never opened; a pin
    /// pushed says each file and never its bytes, and is told as changed. The one place an
    /// agent reads what was sent is its own pins' files: Activity's items, a pin's picture,
    /// another agent's pin and another project's are refused before a byte, and a read-only
    /// fork has nothing. Refused before a byte too: another agent's pin, a person's
    /// terminal's, a full room (in words). A set keeps them, given to another owner they
    /// stay (theirs now), taken off they go, bytes and all, and the rest with the pin; its
    /// owner removed, they go and the pin stays, as its prune's list says.
    #[test]
    fn a_pins_files_are_its_owners_to_put_and_get_and_go_with_it() {
        let (eng, dir) = test_engine();
        add(&eng, "lead", None);
        add(&eng, "w", Some("lead"));
        add(&eng, "x", Some("lead"));
        let sent = eng.state_dir.join("deliveries");
        let pushes = eng.subscribe_push();
        set(&eng, Some("w"), "docs", None).unwrap();
        set(&eng, Some("lead"), "leads", None).unwrap();

        // (Put by its owner: a bare name, its note, by whom; the bytes under the item's id
        // alone, nothing made where the name points.)
        let report = b"# The report\nIts words.\n".to_vec();
        let put = pin_file(&eng, agent(&eng, "w"), "docs", "../.env\u{202e}x", &report, "The week's report");
        assert!(put.ok, "{put:?}");
        let item = put.item.unwrap();
        let on = pin_of(&eng, "t", "docs").files;
        assert_eq!(on.len(), 1);
        let file = &on[0];
        assert_eq!((file.name.as_str(), file.key.as_str(), file.size, file.sha256.as_str(), file.note.as_str(), file.by.as_str()), ("env\u{fffd}x", "env-x", report.len() as u64, sha(&report).as_str(), "The week's report", "w"));
        assert_eq!((file.item_id.as_str(), item.owner.pin_file()), (item.item_id.as_str(), Some(("docs", "env-x"))));
        assert_eq!(names(&sent), std::slice::from_ref(&item.item_id));
        assert!(!dir.join(".env\u{202e}x").exists() && !eng.state_dir.join(".env\u{202e}x").exists(), "a name the agent gave was a path");
        // (Pushed as said, never its bytes, at its second's end where the set's push was in
        // it; a change of the pin's, told as a set's is.)
        let (until, mut told) = (std::time::Instant::now() + std::time::Duration::from_secs(10), Vec::<PinInfo>::new());
        while told.last().is_none_or(|p| p.files.is_empty()) {
            match pushes.recv_timeout(until.saturating_duration_since(std::time::Instant::now())) {
                Ok(ServerPush::PinsUpdated { pins, .. }) => told.extend(pins.into_iter().filter(|p| p.name == "docs")),
                Ok(_) => {}
                Err(_) => break,
            }
        }
        assert_eq!(told.last().map(|p| p.files.clone()), Some(on.clone()), "the pin wasn't pushed with its file");
        assert!(!serde_json::to_string(&told).unwrap().contains("Its words"), "a pushed pin carried the bytes");
        eng.write_counted_pin_changes();
        assert_eq!(eng.db.list_events_since("t", 0, &[EventKind::PinChanged], 100).unwrap().len(), 1, "the file wasn't told as the pin's change");

        // (Got whole by its owner and its project's lead, and by a person as Activity's are.)
        let whole = |who: Principal, what: &str| {
            let (first, bytes) = get(&eng, who, "t", &item.item_id);
            assert!(first.ok && first.sha256.as_deref() == Some(sha(&report).as_str()) && bytes == report, "{what}: {first:?}");
        };
        whole(agent(&eng, "w"), "its owner");
        whole(agent(&eng, "lead"), "its project's lead");
        whole(Principal::Operator, "a person");

        // (Another project, and its own pin with a file.)
        eng.db.upsert_tree(&serde_json::from_value(serde_json::json!({ "tree_id": "u", "name": "u", "root_cwd": "/srv/u" })).unwrap()).unwrap();
        let mut m = AgentManifest::minimal("u", "y", CliKind::Claude, "/srv/u");
        m.role = Some("lead".into());
        assert!(eng.handle(RpcEnvelope { id: 1, caller: CallerContext::operator(), request: Request::AgentUpsert { manifest: m, start_now: false } }).ok);
        let y_id = eng.db.get_agent("u", "y").unwrap().agent_id;
        let y = eng.endpoints.open(&eng, "u", "y", &y_id, false).unwrap().principal();
        assert!(eng.handle(RpcEnvelope { id: 2, caller: CallerContext { principal: y.clone(), ..CallerContext::default() }, request: Request::PinSet { tree_id: "u".into(), name: "u-pin".into(), title: None, view: view("u"), data: None, owner: None, wide: None, pictures: None, look: false, kind: None } }).ok);
        let other_project = pin_file(&eng, y.clone(), "u-pin", "u.txt", b"theirs", "").item.unwrap().item_id;

        // (What an agent is refused, before a byte: an item sent to the people, its own
        // pin's picture, a file on another agent's pin of its project, another project's;
        // and another's file to one not its owner nor its lead, or of another project.)
        let (mut out, mut answers, first) = ask(&eng, agent(&eng, "w"), FileAsk::Send { name: "to-people.txt".into(), size: 2, note: String::new(), pin: None, file: false });
        assert!(first.ok);
        out.write_all(b"hi").unwrap();
        let to_people = answer(&mut answers).item.unwrap().item_id;
        let picture_of_its_own = picture(&eng, "w", "docs", "shot.png", &png_head(4, 4, true, b"")).item.unwrap().item_id;
        let on_leads = pin_file(&eng, agent(&eng, "lead"), "leads", "plan.md", b"the plan", "").item.unwrap().item_id;
        for (who, tree, id, what) in [
            (agent(&eng, "w"), "t", &to_people, "an item sent to the people"),
            (agent(&eng, "w"), "t", &picture_of_its_own, "its own pin's picture"),
            (agent(&eng, "w"), "t", &on_leads, "a file on another agent's pin"),
            (agent(&eng, "w"), "u", &other_project, "another project's pin's file"),
            (agent(&eng, "x"), "t", &item.item_id, "a file on another agent's pin, to one not its lead"),
            (y.clone(), "t", &item.item_id, "another project's agent"),
        ] {
            let (first, bytes) = get(&eng, who, tree, id);
            assert!(!first.ok && first.code.as_deref() == Some("forbidden") && bytes.is_empty(), "{what}: {first:?}, {} bytes", bytes.len());
        }
        let (first, bytes) = get(&eng, Principal::Operator, "t", &to_people);
        assert!(first.ok && bytes == b"hi", "a person's get of what was sent changed: {first:?}");

        // (Put refused before a byte: another agent's pin, a full room, a person's
        // terminal's; and by a read-only fork, which gets and takes off nothing either. The
        // lead puts on its builder's.)
        let refused = |got: FileAnswer, code: &str, said: &str, what: &str| assert!(!got.ok && got.code.as_deref() == Some(code) && got.why().contains(said), "{what}: {got:?}");
        refused(pin_file(&eng, agent(&eng, "x"), "docs", "x.txt", b"x", ""), "pin_forbidden", "only it or the project’s lead", "another agent's pin");
        assert!(pin_file(&eng, agent(&eng, "lead"), "docs", "from-lead.txt", b"lead's", "").ok, "the lead put nothing on its builder's pin");
        let mut full = item.clone();
        (full.item_id, full.owner, full.size) = ("stand-in-for-the-room".into(), Default::default(), olo_armada_proto::files::DELIVERY_TREE_MAX - 10);
        eng.db.save_delivery(&full).unwrap();
        refused(pin_file(&eng, agent(&eng, "w"), "docs", "more.txt", &[b'x'; 100], ""), "files_full", "the project’s sent files come to", "a full room");
        eng.db.remove_delivery(&full.item_id).unwrap();
        assert!(eng.handle(RpcEnvelope { id: 3, caller: CallerContext::operator(), request: Request::AgentFork { tree_id: "t".into(), handle: "w".into(), new_handle: Some("w-fork".into()) } }).ok);
        let fork = agent(&eng, "w-fork");
        refused(pin_file(&eng, fork.clone(), "docs", "f.txt", b"f", ""), "fork_read_only", "read-only fork", "a fork's put");
        let (first, bytes) = get(&eng, fork.clone(), "t", &item.item_id);
        assert!(first.code.as_deref() == Some("fork_read_only") && bytes.is_empty(), "a fork's get: {first:?}");
        let fork_rm = eng.handle(RpcEnvelope { id: 4, caller: CallerContext { principal: fork, ..CallerContext::default() }, request: Request::PinFileRemove { tree_id: "t".into(), name: "docs".into(), keys: vec!["env-x".into()] } });
        assert_eq!(fork_rm.error_code.as_deref(), Some("fork_read_only"), "{fork_rm:?}");

        // (A set keeps them, a new view and a picture too, even one put long ago; an item of
        // the pin's that it never came to name is swept after its ten minutes.)
        let mut aged = eng.db.get_delivery("t", &item.item_id).unwrap().unwrap();
        aged.at_ms -= 3_600_000;
        eng.db.save_delivery(&aged).unwrap();
        let mut stray = aged.clone();
        (stray.item_id, stray.owner) = ("never-named".into(), olo_armada_proto::files::DeliveryOwner::Pin { name: "docs".into(), file: Some("stray".into()) });
        eng.db.save_delivery(&stray).unwrap();
        let pins = pin_request(&eng, Some("w"), Request::PinSet { tree_id: "t".into(), name: "docs".into(), title: None, view: Some(serde_json::json!({ "type": "picture", "picture": "s" })), data: None, owner: None, wide: None, pictures: Some(vec![olo_armada_proto::PinPictureSet { key: "s".into(), item_id: picture_of_its_own.clone() }]), look: false, kind: None }).unwrap();
        let docs = pins.iter().find(|p| p.name == "docs").unwrap();
        assert_eq!(docs.files.iter().map(|f| f.key.as_str()).collect::<Vec<_>>(), ["env-x", "from-lead.txt"], "a set took a file");
        assert!(eng.db.get_delivery("t", &item.item_id).unwrap().is_some() && eng.db.get_delivery("t", "never-named").unwrap().is_none(), "the sweep took a named file, or left one never named");

        // (Given to another owner, they stay, and are its now: x gets them, w no longer.
        // Given to a person's terminal, they stay and nothing more is put.)
        set(&eng, None, "docs", Some("x")).unwrap();
        assert_eq!(pin_of(&eng, "t", "docs").files.len(), 2, "a pin given to another lost its files");
        assert!(get(&eng, agent(&eng, "x"), "t", &item.item_id).0.ok, "its owner now can't get it");
        assert_eq!(get(&eng, agent(&eng, "w"), "t", &item.item_id).0.code.as_deref(), Some("forbidden"), "its owner before still gets it");
        add(&eng, "term", Some("lead"));
        eng.db.update_agent("t", "term", |a| a.lineage.opened_by_person = true).unwrap();
        set(&eng, None, "docs", Some("term")).unwrap();
        refused(pin_file(&eng, agent(&eng, "lead"), "docs", "t.txt", b"t", ""), "pin_forbidden", "a person’s terminal’s", "a person's terminal's pin");
        assert_eq!(pin_of(&eng, "t", "docs").files.len(), 2, "a pin become a person's terminal's lost its files");

        // (Taken off: every key there or none; by its owner, its lead or a person, another
        // agent refused; the bytes gone. The rest go with the pin.)
        let rm = |who: Option<&str>, keys: &[&str]| {
            let caller = who.map_or_else(CallerContext::operator, |h| CallerContext { principal: agent(&eng, h), ..CallerContext::default() });
            eng.handle(RpcEnvelope { id: 5, caller, request: Request::PinFileRemove { tree_id: "t".into(), name: "docs".into(), keys: keys.iter().map(|k| (*k).to_owned()).collect() } })
        };
        assert_eq!(rm(Some("w"), &["env-x"]).error_code.as_deref(), Some("pin_forbidden"), "another agent took a file off");
        assert_eq!(rm(None, &["env-x", "no-such"]).error_code.as_deref(), Some("no_such_file"));
        assert_eq!(pin_of(&eng, "t", "docs").files.len(), 2, "a take-off refused took something");
        assert!(rm(None, &["env-x"]).ok);
        assert!(!names(&sent).contains(&item.item_id), "a file taken off left its bytes");
        let last = pin_of(&eng, "t", "docs").files[0].item_id.clone();
        pin_request(&eng, None, Request::PinRemove { tree_id: "t".into(), name: "docs".into() }).unwrap();
        assert!(!names(&sent).contains(&last) && !names(&sent).contains(&picture_of_its_own), "a removed pin left its file or picture");

        // (Its owner removed: the files on its pins go, its pins stay, as its list says.)
        add(&eng, "z", Some("lead"));
        set(&eng, Some("z"), "kept", None).unwrap();
        let kept = pin_file(&eng, agent(&eng, "z"), "kept", "notes.md", &[b'n'; 3000], "").item.unwrap().item_id;
        let what = eng.handle(RpcEnvelope { id: 6, caller: CallerContext::operator(), request: Request::AgentPruneWhat { tree_id: "t".into(), handle: "z".into() } });
        let Some(ResponseData::PruneWhat(list)) = what.data else { panic!("{what:?}") };
        assert!(list.goes.iter().any(|g| g.what == "1 file on its pins: it goes (the pins stay)" && g.bytes == Some(3000)), "{:?}", list.goes);
        let pruned = eng.handle(RpcEnvelope { id: 7, caller: CallerContext::operator(), request: Request::AgentPrune { tree_id: "t".into(), handle: "z".into(), agent_id: None } });
        assert!(pruned.ok, "{pruned:?}");
        assert!(pin_of(&eng, "t", "kept").files.is_empty() && !names(&sent).contains(&kept), "its owner's removal left a file on its pin");

        // (A pin's item from before files could be put on one reads as a picture.)
        let old: Delivery = serde_json::from_value(serde_json::json!({ "item_id": "i", "tree_id": "t", "from_handle": "w", "at_ms": 1, "name": "a.png", "size": 1, "sha256": "00", "owner": { "of": "pin", "name": "shots" }, "pixels": [2, 2] })).unwrap();
        assert!(old.owner.is_picture_of(Some("shots")) && old.owner.pin_file().is_none());
        let _ = std::fs::remove_dir_all(dir);
    }
}
