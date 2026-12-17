//! `oa pin set`, `oa pin data` and `oa pin look`: a pin's pictures and where it sits, and
//! what it looks like. Each picture is opened and decoded whole here, by the agent's own
//! `oa`, as the format its first bytes say and no other, before anything is sent; the
//! daemon, which holds the Vault's key, is given the bytes, reads their header and decodes
//! none of them ([`olo_armada_proto::picture_header`]). Then the pin is set, naming what was
//! sent. Its answer is what the pin looks like, as the person's app draws it
//! ([`ResponseData::PinLooked`]: a PNG in the agent's folder of pins' pictures, and in
//! words what was cut), where the daemon draws pins for their agents
//! (`DaemonStatus::pins` 2); a daemon older is asked for the pins alone, and that is said.
//! And the kinds of pin (`oa pin kinds`, `oa pin kind KIND`, `oa pin set … --kind KIND
//! --data FILE`), of a daemon that makes them (`DaemonStatus::pin_kinds`): one older is sent
//! no kind, and that is said.

use std::io::Read as _;
use std::os::unix::fs::OpenOptionsExt as _;
use std::path::Path;

use olo_armada_proto::files::{FileAsk, size_said};
use olo_armada_proto::pin_source::SourceAsk;
use olo_armada_proto::{PIN_PICTURE_MAX_BYTES, PIN_PICTURE_MAX_PIXELS, PIN_PICTURE_MAX_SIDE, PIN_PICTURES_MOST, PictureKind, PinAttached, PinInfo, PinPictureSet, Request, ResponseData, RpcEnvelope, RpcReply};

/// Whether this is `oa pin set`, `data` or `look`, or a fold of a pin's sections: what a
/// daemon older passes over without a word (pictures, a place, a look) or takes for another
/// (a section's fold, for the whole pin's), so these go by [`set`], which asks it first.
pub fn asks_more(args: &[String]) -> bool {
    args.first().is_some_and(|a| a == "pin")
        && match args.get(1).map(String::as_str) {
            Some("updating" | "set" | "data" | "look" | "kinds" | "kind") => true,
            // (A word of work, which a daemon older would take for the press's answer.)
            Some("answer") => args.iter().any(|a| a == "--working"),
            Some("collapse" | "expand" | "unfold") => args.iter().any(|a| a == "--section"),
            _ => false,
        }
}

/// `oa pin kinds` (every kind of the daemon at `sock`, a line each), or `oa pin kind KIND`
/// (`one`: its shape and an example that sets as it stands): the exit code.
fn kinds_out(sock: &Path, one: Option<String>, json: bool) -> i32 {
    let kinds = match call(sock, Request::PinKinds) {
        Ok(RpcReply { data: Some(ResponseData::PinKinds(kinds)), .. }) => kinds,
        Ok(reply) => {
            eprintln!("error ({}): {}", reply.error_code.as_deref().unwrap_or("error"), reply.error.as_deref().unwrap_or("unknown error"));
            return 1;
        }
        Err(why) => {
            eprintln!("error: {why}");
            return 1;
        }
    };
    let Some(one) = one else {
        if json {
            println!("{}", serde_json::to_string_pretty(&kinds).unwrap_or_default());
            return 0;
        }
        for k in &kinds {
            println!("{} (version {}): {}", k.name, k.version, k.about);
        }
        println!("Its shape and an example: oa pin kind KIND. Set one: oa pin set TREE NAME --kind KIND --data FILE");
        return 0;
    };
    let names: Vec<&str> = kinds.iter().map(|k| k.name.as_str()).collect();
    if one.is_empty() || one.starts_with("--") {
        eprintln!("error: oa pin kind KIND, one of: {}", names.join(", "));
        return 2;
    }
    let Some(k) = kinds.iter().find(|k| k.name == one) else {
        eprintln!("error: there is no kind of pin `{one}` here: this host makes {}", names.join(", "));
        return 1;
    };
    if json {
        println!("{}", serde_json::to_string_pretty(k).unwrap_or_default());
        return 0;
    }
    let pretty = |v: &serde_json::Value| serde_json::to_string_pretty(v).unwrap_or_default();
    println!("{}, version {}: {}", k.name, k.version, k.about);
    println!();
    println!("Its data's shape (\"key?\" may be left out; a list of words: one of them; [X]: a list of X; \"id\": letters, digits, '-', '_' and '.', none twice in a pin):");
    println!("{}", pretty(&k.shape));
    println!();
    println!("An example, which sets as it stands (oa pin set TREE NAME --kind {} --data FILE):", k.name);
    println!("{}", pretty(&k.example));
    // (Its presses and how to answer each, where it is pressed and its daemon says.)
    if let Some(pressed) = &k.pressed {
        println!();
        println!("When the person presses it: {pressed}");
    }
    0
}

/// The status of the daemon at `sock`; where it doesn't say it, its refusal in its own words
/// (its code, then why: "(forbidden) …"), never taken for a daemon older than what is asked.
fn status_at(sock: &Path) -> Result<olo_armada_proto::DaemonStatus, String> {
    let reply = call(sock, Request::DaemonStatus)?;
    match reply.data {
        Some(ResponseData::DaemonStatus(status)) => Ok(status),
        _ => Err(format!(
            "olo-armadad here didn’t say its status ({}): {}. Nothing was sent.",
            reply.error_code.as_deref().unwrap_or("error"),
            reply.error.as_deref().unwrap_or("it gave no reason")
        )),
    }
}

/// `oa pin set` with pictures or a place, run: the exit code.
pub fn set(args: &[String], json: bool) -> i32 {
    match crate::server::client_socket_path() {
        Ok(sock) => set_at(&sock, args, json),
        Err(why) => {
            eprintln!("error: {why}");
            2
        }
    }
}

/// [`set`], of the daemon at `sock`.
fn set_at(sock: &Path, args: &[String], json: bool) -> i32 {
    let (rest, asked) = match if args.get(1).is_some_and(|arg| arg == "updating") { Ok((args.to_vec(), Vec::new())) } else { pictures_asked(args) } {
        Ok(taken) => taken,
        Err(why) => {
            eprintln!("error: {why}");
            return 2;
        }
    };
    let mut req = match crate::cli::parse_request(&rest) {
        Ok(
            req @ (Request::PinUpdating { .. } | Request::PinSet { .. } | Request::PinData { .. } | Request::PinLook { .. } | Request::PinFold { .. } | Request::PinKinds | Request::PinAnswer { .. }),
        ) => req,
        Ok(_) => return 2,
        Err(e) => {
            eprintln!("error: {e}");
            return 2;
        }
    };
    // (A picture asked for is written by this `oa`, as whoever runs it: never by the daemon
    // at a path it is given.)
    let out = crate::cli::flag_val(args, "--out");
    let more = asked.len() + usize::from(args.iter().any(|a| a == "--wide"));
    // (Every one read before anything is sent: where one can't be, nothing of the pin changes.)
    let mut read = Vec::new();
    for (key, path) in asked {
        match picture_at(Path::new(&path)) {
            Ok(picture) => read.push((key, picture)),
            Err(why) => {
                eprintln!("error: {path}: {why}");
                return 1;
            }
        }
    }
    // (A status refused is said in its own words: "older" is said of a daemon that answers
    // one without what is asked, never of one that refused to say it.)
    let (level, kinds) = match status_at(sock) {
        Ok(status) => (status.pins, status.pin_kinds),
        Err(why) => {
            eprintln!("error: {why}");
            return 1;
        }
    };
    if matches!(&req, Request::PinUpdating { .. }) && level < olo_armada_proto::PINS_UPDATING {
        eprintln!("error: Update Olo on this host to report work on a pin. Answers are still open.");
        return 1;
    }
    // (A word of work, to a daemon older than it: it would take it for the press's answer.)
    if matches!(&req, Request::PinAnswer { working: true, .. }) && level < olo_armada_proto::PINS_FEEDBACK {
        eprintln!("error: olo-armadad here is older than a word of work on a press (`oa status` says its version): update Olo on this host, or answer the press (oa pin answer TREE NAME \"…\"). Nothing was said.");
        return 1;
    }
    // (A kind, to a daemon that makes none: it would set the pin with no view, or refuse
    // a new one for want of one.)
    if kinds == 0 && matches!(&req, Request::PinKinds | Request::PinSet { kind: Some(_), .. }) {
        eprintln!("error: olo-armadad here is older than kinds of pin (`oa status` says its version): update Olo on this host, or set the pin with --view and --data. Nothing was set.");
        return 1;
    }
    if matches!(req, Request::PinKinds) {
        return kinds_out(sock, (args.get(1).map(String::as_str) == Some("kind")).then(|| args.get(2).cloned().unwrap_or_default()), json);
    }
    // (A section's fold, to a daemon older than it: it would read it as the whole pin's.)
    if matches!(&req, Request::PinFold { ids, .. } if !ids.is_empty()) && level < olo_armada_proto::PINS_SECTION_FOLDS {
        eprintln!("error: olo-armadad here is older than a section’s fold (`oa status` says its version): update Olo on this host. Nothing was folded (asked, it would have folded the whole pin).");
        return 1;
    }
    if more > 0 && level < 1 {
        eprintln!("error: olo-armadad here is older than pins’ pictures and Full Width (`oa status` says its version): update Olo on this host");
        return 1;
    }
    // (An ask for the person (`--attention`), sent once the pin is set: refused before
    // anything changes by a daemon older than asks.)
    let attention = crate::cli::flag_val(args, "--attention");
    if args.iter().any(|a| a == "--attention") && attention.is_none() {
        eprintln!("error: --attention wants why the person should look now (in a line), or off");
        return 2;
    }
    if attention.is_some() && level < olo_armada_proto::PINS_ASK {
        eprintln!("error: olo-armadad here is older than a pin’s ask for the person (`oa status` says its version): update Olo on this host");
        return 1;
    }
    // (A daemon older than a pin's picture for its agent: the pins it answers, and that said.)
    let older = level < olo_armada_proto::PINS_FOLD;
    match &mut req {
        Request::PinLook { .. } if older => {
            eprintln!("error: olo-armadad here is older than a pin’s picture (`oa status` says its version): update Olo on this host");
            return 1;
        }
        Request::PinSet { look, .. } | Request::PinData { look, .. } if older && *look => {
            *look = false;
            eprintln!("(olo-armadad here is older than a pin’s picture: none is drawn. Update Olo on this host to see your pins as the person does.)");
        }
        _ => {}
    }
    if let Request::PinSet { name, pictures, .. } = &mut req
        && !read.is_empty()
    {
        let mut set = Vec::new();
        for (key, picture) in read {
            let size = picture.bytes.len() as u64;
            let ask = FileAsk::Send { name: picture.name.clone(), size, note: String::new(), pin: Some(name.clone()), file: false };
            match crate::file_cmd::sent(sock, ask, &mut picture.bytes.as_slice(), size) {
                Ok(item) => set.push(PinPictureSet { key, item_id: item.item_id }),
                Err(why) => {
                    eprintln!("error: {}: {why}", picture.name);
                    return 1;
                }
            }
        }
        *pictures = Some(set);
    }
    let asked = match &req {
        Request::PinSet { tree_id, name, .. } | Request::PinData { tree_id, name, .. } => {
            attention.map(|why| Request::PinAttention { tree_id: tree_id.clone(), name: name.clone(), why: (why != "off").then_some(why) })
        }
        _ => None,
    };
    let setting = match &req {
        Request::PinSet { name, .. } => Some(name.clone()),
        _ => None,
    };
    let result = call(sock, req);
    // A set without a look returns the saved pins. Keep JSON on stdout intact.
    if let (Some(name), Ok(reply)) = (setting, &result)
        && reply.ok
        && let Some(ResponseData::Pins(pins)) = &reply.data
        && let Some(pin) = pins.iter().find(|pin| pin.name == name)
    {
        for warning in olo_armada_proto::pin_view::field_warnings(pin) {
            eprintln!("{warning}");
        }
    }
    let code = match result {
        Ok(reply) if json => {
            println!("{}", serde_json::to_string_pretty(&reply).unwrap_or_default());
            i32::from(!reply.ok)
        }
        Ok(reply) if !reply.ok => {
            eprintln!("error ({}): {}", reply.error_code.as_deref().unwrap_or("error"), reply.error.as_deref().unwrap_or("unknown error"));
            1
        }
        Ok(reply) => match &reply.data {
            Some(ResponseData::Pins(pins)) => {
                print(pins);
                0
            }
            Some(ResponseData::PinLooked(looked)) => looked_out(looked, out.as_deref()),
            _ => 0,
        },
        Err(why) => {
            eprintln!("error: {why}");
            1
        }
    };
    match asked {
        Some(ask) if code == 0 => attention_out(sock, ask, json),
        _ => code,
    }
}

/// A pin's ask for the person sent (`--attention`, after its pin was set), and what it
/// became said: the exit code.
fn attention_out(sock: &Path, ask: Request, json: bool) -> i32 {
    let (asking, name) = match &ask {
        Request::PinAttention { why, name, .. } => (why.is_some(), name.clone()),
        _ => (false, String::new()),
    };
    match call(sock, ask) {
        Ok(reply) if !reply.ok => {
            eprintln!("error ({}): {}", reply.error_code.as_deref().unwrap_or("error"), reply.error.as_deref().unwrap_or("unknown error"));
            1
        }
        Ok(_) if json => 0,
        Ok(reply) => {
            let attention = match &reply.data {
                Some(ResponseData::Pins(pins)) => pins.iter().find(|p| p.name == name).and_then(|p| p.attention.clone()).filter(|_| asking),
                _ => None,
            };
            match attention {
                Some(a) => println!("  asking for the person: {}", a.why),
                None if asking => println!("  asking for the person"),
                None => println!("  no longer asking for the person"),
            }
            0
        }
        Err(why) => {
            eprintln!("error: {why}");
            1
        }
    }
}

/// What a pin looks like, said ([`ResponseData::PinLooked`]): each picture (where it is, or
/// written at `out`), and what was cut. The exit code: 1 where `out` couldn't be written.
fn looked_out(looked: &olo_armada_proto::PinLooked, out: Option<&str>) -> i32 {
    use base64::Engine as _;
    let mut code = 0;
    println!("pin {} of {}", looked.name, looked.tree_id);
    if let Some(taken_off) = &looked.source_taken_off {
        println!("  {taken_off}");
    }
    for (i, picture) in looked.pictures.iter().enumerate() {
        let size = format!("{:.0} × {:.0} points at {}×{}", picture.width, picture.height, picture.scale, if picture.dark { ", dark" } else { "" });
        let at = match (out, &picture.png) {
            // (The first, the narrowest, at OUT; another beside it, its width in its name.)
            (Some(out), Some(png)) => {
                let path = if i == 0 { out.to_owned() } else { format!("{}-{:.0}.png", out.trim_end_matches(".png"), picture.width) };
                match base64::engine::general_purpose::STANDARD.decode(png).map_err(|e| e.to_string()).and_then(|bytes| std::fs::write(&path, bytes).map_err(|e| e.to_string())) {
                    Ok(()) => path,
                    Err(why) => {
                        eprintln!("error: {path}: {why}");
                        code = 1;
                        continue;
                    }
                }
            }
            _ => picture.path.clone().unwrap_or_else(|| "(not kept: ask with --out FILE)".into()),
        };
        println!("  picture {}: {at} ({size})", i + 1);
        if let Some(taller) = picture.taller {
            println!("    only its top: the pin is {taller:.0} points tall");
        }
        for said in picture.decided.iter().chain(&picture.findings) {
            println!("    {said}");
        }
    }
    if let Some(why) = &looked.no_picture {
        println!("  no picture: {why}");
    }
    for said in looked.caps.iter().chain(&looked.warnings) {
        println!("  {said}");
    }
    if looked.pictures.iter().all(|p| p.decided.is_empty() && p.findings.is_empty()) && looked.caps.is_empty() && looked.no_picture.is_none() {
        println!("  nothing of it is cut");
    }
    code
}

/// `oa pin list`'s lines: each pin, where it sits, its pictures and its files.
pub fn print(pins: &[PinInfo]) {
    if pins.is_empty() {
        println!("no pins (make one with: oa pin set TREE NAME --view JSON --data JSON)");
    }
    for pin in pins {
        let place = match (pin.is_wide(), pin.wide_by_person.is_some()) {
            (true, false) => "  wide",
            (true, true) => "  wide (a person’s choice)",
            (false, true) if pin.wide => "  in the columns (a person’s choice)",
            (false, _) => "",
        };
        println!("{:<20} {:<28} owner={}{place}", pin.name, pin.title, pin.owner);
        if let Some(update) = &pin.updating {
            let percent = update.percent.map(|n| format!(" {n}%")).unwrap_or_default();
            let note = update.note.as_ref().map(|s| format!(" · {s}")).unwrap_or_default();
            println!("  {} is updating this pin{percent}{note}", update.by);
        }
        // (Its source, in a line: `oa pin source` says it whole. Or, in an answer alone, why
        // the source it had was taken off as it was asked.)
        match (&pin.source, pin.source_state.as_ref().and_then(|s| s.taken_off.as_deref())) {
            (Some(source), _) => {
                let paused = source.paused_by.as_deref().map(|by| format!(", paused by {by}")).unwrap_or_default();
                println!("    updates itself every {} s{paused}: {}", source.every_secs, source.command_said());
            }
            (None, Some(why)) => println!("    {why}"),
            (None, None) => {}
        }
        for p in &pin.pictures {
            println!("    picture {}: {}, {} × {} pixels, {}, SHA-256 {}… (item {})", p.key, p.name, p.width, p.height, size_said(p.size), p.sha256.get(..12).unwrap_or(&p.sha256), p.item_id);
        }
        for f in &pin.files {
            println!("    file {}: {}", f.key, crate::pin_file_cmd::file_said(f));
        }
        if let Some(a) = &pin.attention {
            println!("    asking for the person ({}, {}): {}", a.by, crate::cli::ago(a.since), a.why);
        }
        // (What it waits on the person for, by its kind's data: counted on their tab until
        // it is answered, and whether they were told of all of it.)
        if let Some(w) = &pin.waits {
            let what = match (w.on, w.open) {
                (olo_armada_proto::PinWaitsOn::Approval, _) => "waits for the person’s approval".to_owned(),
                (_, 1) => "waits for the person’s answer to 1 question".to_owned(),
                (_, n) => format!("waits for the person’s answers to {n} questions"),
            };
            let untold = usize::try_from(w.open).unwrap_or(usize::MAX).saturating_sub(w.told.len());
            // (When the daemon tells them, by its clock; a daemon from before says nothing.)
            let when = match w.tell_at.map(|at| (at - olo_armada_proto::now_ms() + 59_999) / 60_000) {
                Some(min) if min <= 0 => " now".to_owned(),
                Some(min) => format!(" in {min} min"),
                None => String::new(),
            };
            let told = match untold {
                0 => String::new(),
                1 => format!(" (1 not told yet: the daemon tells the person{when}, once the pin and its agent may ask again)"),
                n => format!(" ({n} not told yet: the daemon tells the person{when}, once the pin and its agent may ask again)"),
            };
            println!("    {what}{told}");
        }
        // (Each press, the newest first: who, what, when, what became of it, and its answer.)
        for p in pin.presses.iter().rev() {
            let fate = match (&p.failed, &p.receipt) {
                (Some(why), _) => format!("not sent: {why}"),
                (None, Some(r)) => serde_json::to_value(&r.status).ok().and_then(|v| v.get("status")?.as_str().map(|s| s.replace('_', " "))).unwrap_or_default(),
                // (Kept as it is given its agent, what became of it put on it once known.)
                (None, None) => "sending".to_owned(),
            };
            let files = match p.files {
                0 => String::new(),
                1 => ", with 1 file".to_owned(),
                n => format!(", with {n} files"),
            };
            println!("    press {}: “{}” by {}, {}{files}: {fate}", p.id, p.action, p.by, crate::cli::ago(p.at));
            if let Some(answer) = &p.answer {
                println!("      answered by {}, {}: {}", answer.by, crate::cli::ago(answer.at), answer.text);
            }
        }
    }
}

/// `oa pin press … --attach [BLOCK=]PATH…`'s local paths, by the block each is for ("" where
/// none is named: the pin's one block); none without. `BLOCK=` is read only where what is
/// before the `=` is an id a block may have: a path with one in it is given as `./NAME`.
pub fn press_attached(args: &[String]) -> Result<Option<PinAttached>, String> {
    let mut files: std::collections::BTreeMap<String, Vec<String>> = std::collections::BTreeMap::new();
    let mut at = args.iter();
    while let Some(arg) = at.next() {
        if arg != "--attach" {
            continue;
        }
        let given = at.next().filter(|p| !p.starts_with("--")).ok_or("--attach takes [BLOCK=]PATH: a file to send with the press")?;
        let (block, path) = match given.split_once('=') {
            Some((block, path)) if olo_armada_proto::pin_picture_key_ok(block) && !path.is_empty() => (block.to_owned(), path.to_owned()),
            _ => (String::new(), given.clone()),
        };
        files.entry(block).or_default().push(path);
    }
    Ok((!files.is_empty()).then(|| PinAttached { owner: String::new(), files }))
}

/// `oa pin press … --attach`'s files (`asked`: local paths by block, "" for the pin's one),
/// put for a press of pin `name` as a message's are (`oa send --attach`): its daemon asked
/// first whether a press takes files (one older would send it alone, and nothing is put),
/// then the pin as it is now, for its owner and its attach blocks; each file put in the
/// owner's own folder and named by what the host answered, by the block it is for. One
/// that can't be put: those put before it taken away again. A person's alone: an agent's
/// `oa` puts nothing in another's folder.
pub fn put_for_press(sock: &Path, user: Option<&olo_armada_proto::UserIdentity>, tree_id: &str, name: &str, asked: PinAttached) -> Result<PinAttached, String> {
    if std::env::var(olo_armada_proto::ENV_AGENT).is_ok_and(|a| !a.is_empty()) {
        return Err("a pin is pressed by a person, in the app or their own `oa`: an agent presses none".into());
    }
    if status_at(sock)?.pin_attach < 1 {
        return Err("olo-armadad here is older than files sent with a pin’s press (`oa status` says its version): update Olo on this host. Nothing was sent (asked, it would have sent the press without them).".into());
    }
    let pin = match call(sock, Request::PinList { tree_id: tree_id.to_owned() })? {
        reply if !reply.ok => return Err(reply.error.unwrap_or_default()),
        reply => match reply.data {
            Some(ResponseData::Pins(pins)) => pins.into_iter().find(|p| p.name == name),
            _ => None,
        },
    };
    let Some(pin) = pin else { return Err(format!("project `{tree_id}` has no pin `{name}`")) };
    let blocks = olo_armada_proto::pin_view::attach_blocks(&pin.view);
    let mut by_block: std::collections::BTreeMap<String, Vec<String>> = std::collections::BTreeMap::new();
    for (block, paths) in asked.files {
        let id = match (block.as_str(), blocks.as_slice()) {
            ("", []) => return Err(format!("pin `{name}` asks for no files: it has no attach block")),
            ("", [one]) => one.id.clone(),
            ("", more) => return Err(format!("pin `{name}` has {} attach blocks ({}): name the one each file is for, --attach BLOCK=PATH", more.len(), more.iter().map(|b| b.id.as_str()).collect::<Vec<_>>().join(", "))),
            (id, _) if blocks.iter().any(|b| b.id == id) => id.to_owned(),
            (id, _) => return Err(format!("pin `{name}` has no attach block “{id}”")),
        };
        by_block.entry(id).or_default().extend(paths);
    }
    let mut put = PinAttached { owner: pin.owner.clone(), files: std::collections::BTreeMap::new() };
    for (block, paths) in by_block {
        match crate::file_cmd::put_for_message(sock, user, tree_id, &pin.owner, &paths) {
            Ok(names) => {
                put.files.insert(block, names);
            }
            Err(why) => {
                let names: Vec<String> = put.files.into_values().flatten().collect();
                if !names.is_empty() {
                    let _ = call(sock, Request::PastedRemove { tree_id: tree_id.to_owned(), handle: pin.owner.clone(), names, all: false });
                }
                return Err(why);
            }
        }
    }
    Ok(put)
}

/// The words of `args` left, and its `--picture KEY=PATH`s (each KEY and PATH).
type Asked = (Vec<String>, Vec<(String, String)>);

/// The `--picture KEY=PATH`s of `args`, and the words left.
fn pictures_asked(args: &[String]) -> Result<Asked, String> {
    let mut rest = Vec::new();
    let mut asked: Vec<(String, String)> = Vec::new();
    let mut words = args.iter();
    while let Some(word) = words.next() {
        if word != "--picture" {
            rest.push(word.clone());
            continue;
        }
        let given = words.next().ok_or("--picture wants KEY=PATH after it")?;
        let Some((key, path)) = given.split_once('=').filter(|(_, path)| !path.is_empty()) else {
            return Err(format!("--picture {given}: say KEY=PATH, the key the pin’s view names it by"));
        };
        if !olo_armada_proto::pin_picture_key_ok(key) {
            return Err(format!("“{key}” can’t name a picture: letters, digits, '-', '_' and '.', at most 64 of them"));
        }
        if asked.iter().any(|(k, _)| k == key) {
            return Err(format!("two pictures are named “{key}”"));
        }
        asked.push((key.to_owned(), path.to_owned()));
    }
    if asked.len() > PIN_PICTURES_MOST {
        return Err(format!("a pin shows {PIN_PICTURES_MOST} pictures at most, and this is {}", asked.len()));
    }
    Ok((rest, asked))
}

/// A picture read for a pin: its file's name, its bytes, and its pixels.
pub struct Picture {
    pub name: String,
    pub bytes: Vec<u8>,
    pub width: u32,
    pub height: u32,
}

/// The picture at `path`, read and checked for a pin: a PNG or a JPEG, named so, within the
/// pins' limits, and decoded whole, as the format its first bytes say (the workspace's
/// `image` has every format's decoder: none is guessed); or why not, in words.
pub fn picture_at(path: &Path) -> Result<Picture, String> {
    // (Opened without waiting, then looked at: a pipe's open waits for a writer, forever.)
    let file = std::fs::OpenOptions::new().read(true).custom_flags(libc::O_NONBLOCK).open(path).map_err(|e| e.to_string())?;
    let meta = file.metadata().map_err(|e| e.to_string())?;
    if !meta.is_file() {
        return Err("not a file".into());
    }
    let too_big = |size: u64| format!("a pin’s picture is {} at most, and this one is {}", size_said(PIN_PICTURE_MAX_BYTES), size_said(size));
    if meta.len() > PIN_PICTURE_MAX_BYTES {
        return Err(too_big(meta.len()));
    }
    let mut bytes = Vec::new();
    (&file).take(PIN_PICTURE_MAX_BYTES + 1).read_to_end(&mut bytes).map_err(|e| e.to_string())?;
    if bytes.len() as u64 > PIN_PICTURE_MAX_BYTES {
        return Err(too_big(bytes.len() as u64));
    }
    let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let (kind, width, height) = olo_armada_proto::picture_header(&name, &bytes)?;
    let (format, is) = match kind {
        PictureKind::Png => (image::ImageFormat::Png, "PNG"),
        PictureKind::Jpeg => (image::ImageFormat::Jpeg, "JPEG"),
    };
    let mut reader = image::ImageReader::with_format(std::io::Cursor::new(&bytes), format);
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(PIN_PICTURE_MAX_SIDE);
    limits.max_image_height = Some(PIN_PICTURE_MAX_SIDE);
    // (Sixteen-bit RGBA, the most a pixel takes decoded.)
    limits.max_alloc = Some(PIN_PICTURE_MAX_PIXELS * 8);
    reader.limits(limits);
    let decoded = reader.decode().map_err(|e| format!("it can’t be read as the {is} its first bytes say it is: {e}"))?;
    if (decoded.width(), decoded.height()) != (width, height) {
        return Err(format!("its header says {width} × {height} pixels, and its picture is {} × {}", decoded.width(), decoded.height()));
    }
    Ok(Picture { name, bytes, width, height })
}

/// `oa pin source TREE NAME …` (the words after `source`), run: the exit code. With
/// `--every S … -- COMMAND…`, the pin's source set (its owner alone); with `--pause`,
/// `--resume`, `--run` or `--off`, that done; with none, its source said. The words after
/// `--` are the command's own, a `--json` among them; before it, `--json` asks for JSON.
pub fn source(args: &[String]) -> i32 {
    let (asked, json) = match source_asked(args) {
        Ok(asked) => asked,
        Err(why) => {
            eprintln!("error: {why}");
            eprintln!("usage: oa pin source TREE NAME --every SECONDS [--cwd DIR] [--merge] [--always] -- COMMAND… | oa pin source TREE NAME [--pause|--resume|--run|--off]");
            return 2;
        }
    };
    match crate::server::client_socket_path() {
        Ok(sock) => source_at(&sock, asked, json),
        Err(why) => {
            eprintln!("error: {why}");
            2
        }
    }
}

/// What `oa pin source` was asked: the pin (project and name), and what of its source (none:
/// to be said); and whether as JSON.
type SourceAsked = ((String, String, Option<SourceAsk>), bool);

fn source_asked(args: &[String]) -> Result<SourceAsked, String> {
    let (opts, command) = match args.iter().position(|a| a == "--") {
        Some(at) => (&args[..at], Some(args[at + 1..].to_vec())),
        None => (args, None),
    };
    let mut words = Vec::new();
    let (mut every, mut cwd, mut merge, mut always, mut json, mut did) = (None, None, false, false, false, Vec::new());
    let mut it = opts.iter();
    while let Some(word) = it.next() {
        match word.as_str() {
            "--every" => {
                let said = it.next().ok_or("--every wants a number of seconds after it")?;
                every = Some(said.parse::<u32>().map_err(|_| format!("--every {said}: a whole number of seconds"))?);
            }
            "--cwd" => cwd = Some(it.next().ok_or("--cwd wants a folder after it")?.clone()),
            "--merge" => merge = true,
            "--always" => always = true,
            "--json" => json = true,
            "--pause" => did.push(SourceAsk::Pause),
            "--resume" => did.push(SourceAsk::Resume),
            "--run" => did.push(SourceAsk::Run),
            "--off" => did.push(SourceAsk::Off),
            flag if flag.starts_with("--") => return Err(format!("{flag}: not a word of `oa pin source`")),
            _ => words.push(word.clone()),
        }
    }
    let [tree, name] = <[String; 2]>::try_from(words).map_err(|words| format!("a pin is said by its project and its name (TREE NAME), not {}", words.len()))?;
    let setting = every.is_some() || cwd.is_some() || merge || always;
    let ask = match (command, did.len()) {
        (Some(command), 0) => {
            if command.is_empty() {
                return Err("the command goes after `--`: its program and its arguments".into());
            }
            let every_secs = every.ok_or("a source runs every so many seconds: --every SECONDS")?;
            Some(SourceAsk::Set { command, cwd, every_secs, merge, always })
        }
        (None, 0) if setting => return Err("a source's command goes after `--` (… -- COMMAND ARGS…)".into()),
        (None, 0) => None,
        (None, 1) if !setting => did.pop(),
        _ => return Err("one at a time: set a source (--every … -- COMMAND), or --pause, --resume, --run or --off".into()),
    };
    Ok(((tree, name, ask), json))
}

/// [`source`], of the daemon at `sock`.
fn source_at(sock: &Path, (tree_id, name, ask): (String, String, Option<SourceAsk>), json: bool) -> i32 {
    // (A daemon older than sources would refuse the request without saying why: asked first.)
    match status_at(sock) {
        Ok(status) if status.pin_sources >= 1 => {}
        Ok(_) => {
            eprintln!("error: olo-armadad here is older than pins that update themselves (`oa status` says its version): update Olo on this host");
            return 1;
        }
        Err(why) => {
            eprintln!("error: {why}");
            return 1;
        }
    }
    let req = match ask {
        Some(ask) => Request::PinSource { tree_id: tree_id.clone(), name: name.clone(), ask },
        None => Request::PinList { tree_id: tree_id.clone() },
    };
    match call(sock, req) {
        Ok(reply) if !reply.ok && !json => {
            eprintln!("error ({}): {}", reply.error_code.as_deref().unwrap_or("error"), reply.error.as_deref().unwrap_or("unknown error"));
            1
        }
        Ok(reply) => {
            let pin = match &reply.data {
                Some(ResponseData::Pins(pins)) => pins.iter().find(|p| p.name == name).cloned(),
                _ => None,
            };
            // (As JSON, the reply whole, as every `oa … --json` gives it: the project's pins.)
            match (json, pin) {
                (true, _) => println!("{}", serde_json::to_string_pretty(&reply).unwrap_or_default()),
                (false, Some(pin)) => print!("{}", source_said(&pin)),
                (false, None) => {
                    eprintln!("error (no_such_pin): project `{tree_id}` has no pin `{name}`");
                    return 1;
                }
            }
            i32::from(!reply.ok)
        }
        Err(why) => {
            eprintln!("error: {why}");
            1
        }
    }
}

/// A pin's source in lines a person reads: the command that runs as its owner, in full,
/// where, how often and how often now, and how its runs have gone.
pub fn source_said(pin: &PinInfo) -> String {
    let mut out = format!("{} “{}”, {}'s\n", pin.name, pin.title, pin.owner);
    let Some(source) = &pin.source else {
        out.push_str(&format!("  no source: its owner sets one (oa pin source {} {} --every SECONDS -- COMMAND…)\n", pin.tree_id, pin.name));
        return out;
    };
    out.push_str(&format!("  runs as {}: {}\n", source.set_by, source.command_said()));
    out.push_str(&format!("  in {}\n", source.cwd));
    let when = if source.always { "whether or not anyone has the project's pins in front of them" } else { "while someone has the project's pins in front of them" };
    let what = if source.merge { "the keys it prints set in its data" } else { "what it prints its data" };
    out.push_str(&format!("  every {} s {when}, {what}\n", source.every_secs));
    out.push_str(&format!("  set by {}, {}\n", source.set_by, crate::cli::ago(source.set_at)));
    let state = pin.source_state.clone().unwrap_or_default();
    match (&source.paused_by, state.every_now_secs, &state.why_now) {
        (Some(by), ..) => out.push_str(&format!("  paused by {by}: it doesn't run until it is resumed, by them or one above them (a person, then the project's lead, then its owner)\n")),
        (None, Some(0), why) => out.push_str(&format!("  not running now: {}\n", why.as_deref().unwrap_or("nobody has the project's pins in front of them"))),
        (None, Some(every), why) => out.push_str(&format!("  every {every} s now: {}\n", why.as_deref().unwrap_or("for now"))),
        (None, None, _) => {}
    }
    match state.last_run_at {
        Some(at) => out.push_str(&format!("  last run {}\n", crate::cli::ago(at))),
        None => out.push_str("  not run yet\n"),
    }
    if let (Some(since), Some(why)) = (state.failing_since, &state.failed) {
        out.push_str(&format!("  failing since {}: {why} (its data is as its last good run left it)\n", crate::cli::ago(since)));
    }
    out
}

/// `req` asked of the daemon at `sock` as this `oa`'s caller.
fn call(sock: &Path, req: Request) -> Result<RpcReply, String> {
    crate::server::unix_rpc(sock, &RpcEnvelope { id: 1, caller: crate::cli::local_caller(), request: req })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What `oa` can't show as a pin's picture is refused in words before anything is sent:
    /// a GIF named .png, a PNG named .jpg, and a PNG cut short after its header (which the
    /// daemon, reading headers alone, would take); a whole PNG is read, its size said.
    #[test]
    fn a_picture_oa_cant_read_is_refused_in_words() {
        let dir = crate::test_dir::TestDir::new("pin");
        let mut png = Vec::new();
        image::RgbaImage::from_fn(3, 2, |x, y| image::Rgba([x as u8 * 80, y as u8 * 120, 200, 255])).write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png).unwrap();
        let cases: [(&str, &[u8], Option<&str>); 4] = [
            ("shot.png", &png, None),
            ("anim.png", b"GIF89a\x03\x00\x02\x00\x80\x00\x00\x00\x00\x00\xff\xff\xff!\xf9\x04", Some("not a PNG or a JPEG")),
            ("shot.jpg", &png, Some("name it .png")),
            ("cut.png", &png[..png.len() - 20], Some("can’t be read as the PNG")),
        ];
        for (name, bytes, refused) in cases {
            let path = dir.join(name);
            std::fs::write(&path, bytes).unwrap();
            match (picture_at(&path), refused) {
                (Ok(p), None) => assert_eq!((p.width, p.height, p.bytes.len()), (3, 2, png.len()), "{name}"),
                (Err(why), Some(said)) => assert!(why.contains(said), "{name}: {why}"),
                (got, _) => panic!("{name}: {:?}", got.map(|p| (p.width, p.height))),
            }
        }
    }

    /// A daemon older than pins' pictures is never sent one: it would keep it among the
    /// files sent to the people, as an agent's file. `oa` asks its status first and refuses.
    #[test]
    fn an_older_daemon_is_sent_no_picture() {
        let dir = crate::test_dir::TestDir::new("pin-older");
        let shot = dir.join("shot.png");
        image::RgbaImage::from_pixel(3, 2, image::Rgba([10, 20, 30, 255])).save_with_format(&shot, image::ImageFormat::Png).unwrap();
        let sock = dir.join("d.sock");
        let heard = older_daemon(&sock, 0);
        let args: Vec<String> = ["pin", "set", "t", "shots", "--title", "Shots", "--picture", &format!("s={}", shot.display())].iter().map(|a| a.to_string()).collect();
        assert_eq!(set_at(&sock, &args, false), 1, "refused");
        let asked: Vec<String> = heard.try_iter().collect();
        assert_eq!(asked.len(), 1, "only its status asked: {asked:?}");
        assert!(asked[0].starts_with("answered: ") && asked[0].contains("daemon_status"), "{asked:?}");
    }

    /// A daemon older than a section's fold (pins at level 2, folds of whole pins) is never
    /// sent one: it would read it as a fold of the whole pin. `oa pin collapse --section`
    /// asks its status first and refuses in words.
    #[test]
    fn an_older_daemon_is_sent_no_sections_fold() {
        let dir = crate::test_dir::TestDir::new("pin-older-section");
        let sock = dir.join("d.sock");
        let heard = older_daemon(&sock, olo_armada_proto::PINS_FOLD);
        let args: Vec<String> = ["pin", "collapse", "t", "release", "--section", "tests"].iter().map(|a| a.to_string()).collect();
        assert!(asks_more(&args), "a section's fold went straight to the daemon");
        assert_eq!(set_at(&sock, &args, false), 1, "refused");
        let asked: Vec<String> = heard.try_iter().collect();
        assert_eq!(asked.len(), 1, "only its status asked: {asked:?}");
        assert!(asked[0].contains("daemon_status"), "{asked:?}");
    }

    /// A daemon older than kinds of pin (`DaemonStatus::pin_kinds` 0, as v2026.12.08.2) is
    /// never sent a kind: it would take the pin's data with no view made of it, or refuse a
    /// new one for want of a view. `oa pin set --kind` and `oa pin kinds` ask its status
    /// first and refuse in words. (Fault: a kind's pin set half on an older host.)
    #[test]
    fn an_older_daemon_is_sent_no_kind() {
        let dir = crate::test_dir::TestDir::new("pin-older-kind");
        let sock = dir.join("d.sock");
        let heard = older_daemon(&sock, olo_armada_proto::PINS_SECTION_FOLDS);
        for asked in [&["pin", "set", "t", "release", "--kind", "progress", "--data", r#"{"steps":[]}"#][..], &["pin", "kinds"][..], &["pin", "kind", "progress"][..]] {
            let args: Vec<String> = asked.iter().map(|a| a.to_string()).collect();
            assert!(asks_more(&args), "{asked:?} went straight to the daemon");
            assert_eq!(set_at(&sock, &args, false), 1, "{asked:?} not refused");
            let told: Vec<String> = heard.try_iter().collect();
            assert!(told.len() == 1 && told[0].contains("daemon_status"), "{asked:?}: more than its status asked: {told:?}");
        }
    }

    #[test]
    fn pin_updates_stop_at_the_status_check_on_older_hosts() {
        let dir = crate::test_dir::TestDir::new("pin-older-update");
        let sock = dir.join("d.sock");
        let heard = older_daemon(&sock, olo_armada_proto::PINS_FEEDBACK);
        let args = ["pin", "updating", "site", "release", "--note", "Running tests", "--percent", "43"].map(String::from);
        assert!(asks_more(&args));
        assert!(matches!(crate::cli::parse_request(&args), Ok(Request::PinUpdating { percent: Some(43), note: Some(s), clear: false, .. }) if s == "Running tests"));
        assert_eq!(set_at(&sock, &args, false), 1);
        let requests: Vec<_> = heard.try_iter().collect();
        assert!(requests.len() == 1 && requests[0].contains("daemon_status"));
        for tail in [["--percent", "101"], ["--clear", "--percent"]] {
            let mut invalid = args[..4].to_vec();
            invalid.extend(tail.map(String::from));
            assert!(crate::cli::parse_request(&invalid).is_err());
        }
    }

    /// A daemon older than files sent with a press (its `DaemonStatus::pin_attach` 0) is
    /// put none and sent no press: it would give the owner the press alone, the person's
    /// files left in its folder unnamed. `oa pin press --attach` asks its status first and
    /// refuses in words.
    #[test]
    fn an_older_daemon_is_put_no_files_for_a_press() {
        let dir = crate::test_dir::TestDir::new("pin-older-attach");
        std::fs::write(dir.join("shot.png"), b"png").unwrap();
        let sock = dir.join("d.sock");
        let heard = older_daemon(&sock, olo_armada_proto::PINS_LEVEL);
        let args: Vec<String> = ["pin", "press", "t", "bug", "send", "--attach", &format!("shot={}", dir.join("shot.png").display())].iter().map(|a| a.to_string()).collect();
        let Ok(Request::PinAction { tree_id, name, attached: Some(asked), .. }) = crate::cli::parse_request(&args) else { panic!("not a press with files") };
        assert_eq!(asked.files.keys().collect::<Vec<_>>(), ["shot"], "its block named");
        let said = put_for_press(&sock, None, &tree_id, &name, asked).expect_err("refused");
        assert!(said.contains("older than files sent with a pin’s press") && said.contains("Nothing was sent"), "{said}");
        let asked: Vec<String> = heard.try_iter().collect();
        assert_eq!(asked.len(), 1, "only its status asked: {asked:?}");
        assert!(asked[0].contains("daemon_status"), "{asked:?}");
    }

    /// A daemon at `sock` of before `pins` (its `DaemonStatus::pins`), that answers its
    /// status to everything and tells each request it is asked.
    fn older_daemon(sock: &Path, pins: u32) -> std::sync::mpsc::Receiver<String> {
        use std::io::{BufRead as _, Write as _};
        let listener = std::os::unix::net::UnixListener::bind(sock).unwrap();
        let (told, heard) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let mut line = String::new();
                if std::io::BufReader::new(&stream).read_line(&mut line).is_err() {
                    continue;
                }
                let Ok(env) = serde_json::from_str::<RpcEnvelope>(&line) else {
                    let _ = told.send(format!("not understood: {line}"));
                    continue;
                };
                // (As a daemon of before pins' pictures says it: no `pins`.)
                let status = olo_armada_proto::DaemonStatus {
                    wire: 0,
                    version: "0.9".into(),
                    protocol_version: 1,
                    pid: 1,
                    user: "u".into(),
                    home: "/var/tmp".into(),
                    uptime_secs: 1,
                    build_sha256: None,
                    arch: None,
                    system_elevation: false,
                    elevation_holder: None,
                    upgrade_hold_until: None,
                    upgrade_hold_reason: None,
                    trees: 1,
                    live_agents: 1,
                    connected_users: 0,
                    monitor_heartbeat_ms: 0,
                    monitor_at_rest: false,
                    account_pool_revision: None,
                    account_holds: Vec::new(),
                    ordered_views: true,
                    helm: 0,
                    helm_preview: 0,
                    change_harness: false,
                    files: true,
                    path_limits_unkept: Vec::new(),
                    old_ssh_folders: Vec::new(),
                    account_secrets: Vec::new(),
                    old_sandboxes: Vec::new(),
                    temp_dir: None,
                    temp_refused: None,
                    temp_agents_refused: None,
                    temp_clean_days: None,
                    activity: false,
                    activity_sort: false,
                    activity_detail: false,
                    message_files: false,
                    sent_about: false,
                    message_history: false,
                    native_goals: false,
                    waits_held: None,
                    sockets_in_logins: 0,
                    lingers: None,
                    cut_off: 0,
                    presence_channel: false,
                    projects: false,
                    pins,
                    pin_sources: 0,
                    home_files: false,
                    ports: 0,
                    home_upload: false,
                    containers: None,
                    pin_files: 0,
                    pin_kinds: 0,
                    pin_attach: 0,
                    job_archive: false,
                    is_release: false,
                    release_tag: None,
                    release_version: None,
                    release_repo: None,
                    host_pieces: None,
                    token_pool: None,
                };
                let reply = RpcReply::ok(env.id, ResponseData::DaemonStatus(status));
                // (Told before it is answered: `oa` goes on once it is.)
                let _ = told.send(format!("answered: {line}"));
                let _ = (&stream).write_all(format!("{}\n", serde_json::to_string(&reply).unwrap()).as_bytes());
            }
        });
        heard
    }
}
