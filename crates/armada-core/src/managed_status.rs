//! Settings under the managed writer lease. Keep only the affected
//! fields in the receipt. A completed edit owns what it last wrote.
use super::{CliKind, Conflict, Override, Result, Retry, State::SettingsChanged};
use crate::engine::runs::HeldDir;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    fs::{self, File},
    io::{self, Read, Write},
    os::{fd::AsRawFd, unix::fs::MetadataExt},
    path::{Component, Path, PathBuf},
};

const RECEIPT: &str = ".armada-status";
const MAX: usize = 256 << 10;

pub(super) fn check(cli: CliKind, args: &[String], workspace: Option<&Path>) -> Result<()> {
    let mut seen = false;
    let mut flags = args.iter().skip(1).take_while(|s| *s != "--");
    while let Some(flag) = flags.next() {
        if matches!(flag.split('=').next().unwrap(), "--bare" | "--setting-sources") {
            return Err(Override);
        }
        if cli == CliKind::Codex {
            let config = match flag.as_str() {
                "--config" | "-c" => Some(flags.next().ok_or(Override)?.as_str()),
                _ => flag.strip_prefix("--config=").or_else(|| flag.strip_prefix("-c").map(|v| v.trim_start_matches('='))),
            };
            if let Some(value) = config {
                let (key, _) = value.split_once('=').ok_or(Override)?;
                let table = format!("{key}=true").parse::<toml::Table>().map_err(|_| Override)?;
                if table.contains_key("tui") {
                    return Err(Override);
                }
            }
        }
        let value = if flag == "--settings" {
            flags.next().ok_or(Override)?
        } else if let Some(value) = flag.strip_prefix("--settings=") {
            value
        } else {
            continue;
        };
        if seen {
            return Err(Override);
        }
        seen = true;
        match cli {
            CliKind::Claude => {
                let inline = serde_json::from_str::<Value>(value).map_err(|_| Override)?;
                if !inline.is_object() || inline.get("statusLine").is_some() {
                    return Err(Override);
                }
            }
            CliKind::Antigravity if workspace == Some(Path::new(value)) => {}
            _ => return Err(Override),
        }
    }
    Ok(())
}

fn at(dir: &HeldDir, name: &str) -> PathBuf {
    PathBuf::from(format!("/proc/self/fd/{}", dir.0.as_raw_fd())).join(name)
}

fn folder(cli: CliKind, root: &Path) -> Result<HeldDir> {
    if !root.is_absolute() {
        return Err(Override);
    }
    let mut dir = HeldDir::open(Path::new("/")).map_err(|_| Retry)?;
    // A configured home may have a symlinked ancestor. Resolve only
    // the pool folder. Open every managed component without following
    // links, including the program and the selected generation.
    let mut path = match root.ancestors().nth(3) {
        Some(parent) if root.parent().and_then(Path::parent) == Some(parent.join("managed").as_path()) => {
            parent.canonicalize().map_err(|_| Retry)?.join(root.strip_prefix(parent).map_err(|_| Override)?)
        }
        _ => root.to_owned(),
    };
    if cli == CliKind::Antigravity {
        path.push(".gemini/antigravity-cli");
    }
    for part in path.components().skip(1) {
        let Component::Normal(name) = part else { return Err(Override) };
        dir = HeldDir(dir.at(name.to_str().ok_or(Override)?, libc::O_DIRECTORY | libc::O_RDONLY, 0).map_err(|_| Override)?);
    }
    let meta = fs::metadata(at(&dir, ".")).map_err(|_| Retry)?;
    // SAFETY: geteuid takes no arguments.
    if meta.uid() != unsafe { libc::geteuid() } || meta.mode() & 0o022 != 0 {
        return Err(Override);
    }
    Ok(dir)
}

fn read(dir: &HeldDir, name: &str) -> Result<Option<Vec<u8>>> {
    let file = match dir.at(name, libc::O_RDONLY | libc::O_NONBLOCK, 0) {
        Ok(fd) => File::from(fd),
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(_) => return Err(Override),
    };
    let meta = file.metadata().map_err(|_| Retry)?;
    // SAFETY: geteuid takes no arguments.
    if !meta.is_file() || meta.nlink() != 1 || meta.uid() != unsafe { libc::geteuid() } || meta.mode() & 0o022 != 0 || (name == RECEIPT && meta.mode() & 0o077 != 0) {
        return Err(Override);
    }
    let mut bytes = Vec::new();
    file.take(MAX as u64 + 1).read_to_end(&mut bytes).map_err(|_| Retry)?;
    if bytes.len() > MAX {
        return Err(Override);
    }
    Ok(Some(bytes))
}

fn save(dir: &HeldDir, name: &str, content: Option<&[u8]>) -> Result<()> {
    let path = at(dir, name);
    if let Some(data) = content {
        if data.len() > MAX {
            return Err(Override);
        }
        let temp = format!(".status-{}", olo_armada_proto::new_id());
        let mut file = File::from(dir.at(&temp, libc::O_WRONLY | libc::O_CREAT | libc::O_EXCL, 0o600).map_err(|_| Retry)?);
        if file.write_all(data).and_then(|()| file.sync_all()).and_then(|()| fs::rename(at(dir, &temp), path)).is_err() {
            let _ = fs::remove_file(at(dir, &temp));
            return Err(Retry);
        }
    } else {
        fs::remove_file(path).map_err(|_| Retry)?;
    }
    File::from(dir.0.try_clone().map_err(|_| Retry)?).sync_all().map_err(|_| Retry)
}

#[derive(Default, Clone, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
struct Keys {
    items: Option<Vec<String>>,
    command: Option<String>,
    kind: Option<String>,
    indicators: Option<Vec<String>>,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Record {
    version: u8,
    program: String,
    made_file: bool,
    made_line: bool,
    original: Keys,
    applied: Keys,
    pending: Option<Keys>,
}

enum Document {
    Codex(String, Option<std::ops::Range<usize>>),
    Json(Value),
}

impl Document {
    fn parse(cli: CliKind, data: Option<&[u8]>) -> Result<(Self, Keys)> {
        let mut keys = Keys::default();
        if cli == CliKind::Codex {
            #[derive(Deserialize)]
            struct Config {
                tui: Option<Tui>,
            }
            #[derive(Deserialize)]
            struct Tui {
                status_line: Option<toml::Spanned<Vec<String>>>,
            }
            let text = std::str::from_utf8(data.unwrap_or_default()).map_err(|_| Override)?;
            let config: Config = toml::from_str(text).map_err(|_| Override)?;
            let span = config.tui.and_then(|t| t.status_line).map(|v| {
                let span = v.span();
                keys.items = Some(v.into_inner());
                span
            });
            return Ok((Self::Codex(text.to_owned(), span), keys));
        }
        let doc: Value = serde_json::from_slice(data.unwrap_or(b"{}")).map_err(|_| Override)?;
        if !doc.is_object() || doc.get("statusLine").is_some_and(|v| !v.is_object()) {
            return Err(Override);
        }
        let line = &doc["statusLine"];
        let string = |v: &Value| v.as_str().map(str::to_owned).ok_or(Override);
        keys.command = line.get("command").map(string).transpose()?;
        match cli {
            CliKind::Claude => keys.kind = line.get("type").map(string).transpose()?,
            CliKind::Antigravity => {
                if let Some(indicators) = doc.get("usageIndicators") {
                    keys.indicators = Some(indicators.as_array().ok_or(Override)?.iter().map(string).collect::<Result<_>>()?);
                }
            }
            _ => return Err(Override),
        }
        Ok((Self::Json(doc), keys))
    }

    fn render(self, record: &Record, keys: &Keys) -> Result<Option<Vec<u8>>> {
        match self {
            Self::Codex(mut text, Some(span)) => {
                let list = toml::Value::try_from(keys.items.as_ref().ok_or(Override)?).map_err(|_| Override)?;
                text.replace_range(span, &list.to_string());
                Ok(Some(text.into_bytes()))
            }
            Self::Codex(_, None) => Err(Conflict),
            Self::Json(mut doc) => {
                fn set(doc: &mut Value, key: &str, value: Option<&impl Serialize>) {
                    if let Some(item) = value {
                        doc[key] = json!(item);
                    } else if let Some(fields) = doc.as_object_mut() {
                        fields.remove(key);
                    }
                }
                let line = &mut doc["statusLine"];
                set(line, "command", keys.command.as_ref());
                if record.program == CliKind::Claude.as_str() {
                    set(line, "type", keys.kind.as_ref());
                } else {
                    set(&mut doc, "usageIndicators", keys.indicators.as_ref());
                }
                let fields = doc.as_object_mut().ok_or(Override)?;
                if record.made_line && fields.get("statusLine").is_some_and(|v| v.is_null() || v == &json!({})) {
                    fields.remove("statusLine");
                }
                if record.made_file && fields.is_empty() {
                    return Ok(None);
                }
                let mut bytes = serde_json::to_vec_pretty(&doc).map_err(|_| Override)?;
                bytes.push(b'\n');
                Ok(Some(bytes))
            }
        }
    }
}

impl Keys {
    fn install(&mut self, cli: CliKind, program: &Path) -> Result<()> {
        if cli == CliKind::Codex {
            if let Some(ids) = &mut self.items {
                let first = ["five-hour-limit", "weekly-limit"];
                ids.retain(|id| !first.contains(&id.as_str()));
                ids.splice(..0, first.map(str::to_owned));
            }
            return Ok(());
        }
        let exe = program.to_str().filter(|s| program.is_absolute() && !s.chars().any(char::is_control)).ok_or(Override)?;
        self.command = Some(format!("exec '{}' hook quota-v1 {}", exe.replace('\'', r"'\''"), cli.as_str()));
        if cli == CliKind::Claude {
            self.kind = Some("command".into());
        } else if let Some(ids) = &mut self.indicators {
            ids.retain(|id| id != "quota" && id != "reset");
        }
        Ok(())
    }

    fn restore(&mut self, record: &Record) {
        if self.items == record.applied.items {
            self.items.clone_from(&record.original.items);
        }
        if self.command == record.applied.command && self.kind == record.applied.kind {
            self.command.clone_from(&record.original.command);
            self.kind.clone_from(&record.original.kind);
        }
        if self.indicators == record.applied.indicators {
            self.indicators.clone_from(&record.original.indicators);
        }
    }
}

impl crate::ArmadaEngine {
    pub(crate) fn install_status(&self, cli: CliKind, root: &Path, program: &Path) -> Result<()> {
        let result = edit(cli, root, Some(program));
        match result {
            Err(SettingsChanged) => self.status_settings_changed(cli, true),
            Ok(()) => self.status_settings_changed(cli, false),
            _ => {}
        }
        result
    }
}

/// Called after the host grants the exclusive writer. None undoes an
/// installation while the writer still holds the root.
pub(super) fn edit(cli: CliKind, root: &Path, install: Option<&Path>) -> Result<()> {
    let dir = folder(cli, root)?;
    let name = if cli == CliKind::Codex { "config.toml" } else { "settings.json" };
    let old = read(&dir, name)?;
    let (doc, current) = Document::parse(cli, old.as_deref())?;
    let receipt = read(&dir, RECEIPT)?;
    let mut record = match &receipt {
        Some(bytes) => {
            let mut r: Record = serde_json::from_slice(bytes).map_err(|_| Conflict)?;
            if r.version != 1 || r.program != cli.as_str() {
                return Err(Conflict);
            }
            // The write may have reached disk before the final receipt.
            if let Some(target) = r.pending.take() {
                if target == current {
                    r.applied = target;
                } else if current != r.applied {
                    return Err(SettingsChanged);
                }
            }
            if install.is_some() && r.applied != current {
                return Err(SettingsChanged);
            }
            r
        }
        None if install.is_none() => return Ok(()),
        None => Record {
            version: 1,
            program: cli.as_str().into(),
            made_file: old.is_none(),
            made_line: matches!(&doc, Document::Json(v) if v.get("statusLine").is_none()),
            original: current.clone(),
            applied: current.clone(),
            pending: None,
        },
    };
    let mut next = current.clone();
    match install {
        Some(exe) => next.install(cli, exe)?,
        None => next.restore(&record),
    }
    let encode = |r: &Record| serde_json::to_vec(r).map_err(|_| Override);
    if current != next {
        let data = doc.render(&record, &next)?;
        if Document::parse(cli, data.as_deref())?.1 != next {
            return Err(Override);
        }
        record.applied = current;
        // Undo can leave a person's later edits in place. A retry
        // after a crash must preserve those same edits.
        if install.is_none() {
            record.original = next.clone();
        }
        record.pending = Some(next.clone());
        save(&dir, RECEIPT, Some(&encode(&record)?))?;
        if read(&dir, name)? != old {
            return Err(Conflict);
        }
        save(&dir, name, data.as_deref())?;
        if read(&dir, name)? != data {
            return Err(Conflict);
        }
        record.applied = next;
        record.pending = None;
    } else if receipt.is_none() {
        return Ok(());
    }
    if install.is_none() {
        save(&dir, RECEIPT, None)
    } else {
        let bytes = encode(&record)?;
        if receipt.as_ref() == Some(&bytes) {
            return Ok(());
        }
        save(&dir, RECEIPT, Some(&bytes))
    }
}

pub(crate) fn original(cli: CliKind, root: &Path) -> Option<String> {
    let dir = folder(cli, root).ok()?;
    let bytes = read(&dir, RECEIPT).ok()??;
    let record: Record = serde_json::from_slice(&bytes).ok()?;
    if record.version != 1 || record.program != cli.as_str() || record.pending.is_some() { return None; }
    record.original.command
}

// The writer is still held. A settings change between preparation and
// dispatch must fail the launch even if the replacement looks usable.
pub(crate) fn verify(cli: CliKind, root: &Path, program: &Path) -> Result<()> {
    let dir = folder(cli, root)?;
    let name = if cli == CliKind::Codex { "config.toml" } else { "settings.json" };
    let (_, keys) = Document::parse(cli, read(&dir, name)?.as_deref())?;
    let mut expected = keys.clone();
    expected.install(cli, program)?;
    if keys != expected {
        return Err(SettingsChanged);
    }
    if let Some(receipt) = read(&dir, RECEIPT)? {
        let record: Record = serde_json::from_slice(&receipt).map_err(|_| Conflict)?;
        if record.version != 1 || record.program != cli.as_str() || record.pending.is_some() || record.applied != keys {
            return Err(SettingsChanged);
        }
    }
    Ok(())
}
