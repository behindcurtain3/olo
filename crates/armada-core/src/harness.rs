//! Harness adapters (`claude`, `codex`, `agy`, `pi`, `command`), two-stage
//! verified resume, session import, deterministic allow rules, honest cross-CLI
//! verbs, and rich typed state classification.

use std::fs;
use std::path::{Path, PathBuf};

use olo_armada_proto::{AgentManifest, AgentState, AllowRule, ApprovalBox, ApprovalChoice, CliKind, Effort, QuestionBox, UsageStats, new_id, now_ms};
use rusqlite::Connection;

use crate::conversations::Store;

pub(crate) mod codex_last;

/// Snapshot of a harness conversation inspected directly from its on-disk store.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ConversationProbe {
    pub found: bool,
    pub conversation_id: String,
    pub transcript_path: Option<PathBuf>,
    /// Its record's size, as the file system says it (one look, nothing read): what grows
    /// as the harness writes it. (Antigravity: its database and its log together.)
    pub bytes: u64,
    pub mtime_ms: i64,
}

/// The shell the daemon's account signs in to (its passwd entry's), `/bin/sh` when it has none
/// or it isn't there to run.
pub(crate) fn login_shell() -> String {
    #[cfg(test)]
    if let Ok(shell) = std::env::var("OLO_ARMADA_TEST_SHELL") {
        return shell;
    }
    // (Its own copy of the record: `accounts` says why never `getpwuid`'s.)
    // SAFETY: getuid has no preconditions.
    let named = crate::accounts::record(unsafe { libc::getuid() }).map(|record| record.shell);
    named.filter(|shell| std::path::Path::new(shell).is_file() && !shell.ends_with("nologin") && !shell.ends_with("/false")).unwrap_or_else(|| "/bin/sh".into())
}

/// Each harness's auto mode, which an agent starts in (Ben, 2026-12-08: "every agent ... runs
/// in auto mode so the lead can approve anything it flags"): Claude Code's classifier
/// (`--permission-mode auto`), Codex's own reviewer with no sandbox ([`CODEX_AUTO_MODE`]),
/// Antigravity's (`--mode auto`). Pi has none. What each does with what it flags differs, as
/// each was seen to do (HACKING, "Every agent starts in its harness's auto mode"): Claude
/// Code's refuses it, and the agent stops and asks; a person's own message naming the action
/// is its permission, an agent's is not, its lead's included. Codex's refuses it too; a
/// person's message lets it go on, and whether a lead's does is unseen. Antigravity's waits
/// as an approval, which the daemon raises for a person or the agent's lead to answer. Not
/// where a person chose Full Permissions, nor where the manifest's own flags (or, Codex's,
/// its sandbox) name a mode: a person's `--permission-mode plan`, Codex's `-a` or `-s`, stand
/// as they are.
pub fn auto_mode(manifest: &AgentManifest) -> Option<&'static [&'static str]> {
    if manifest.policy.full_permissions || manifest.policy.program_mode || manifest.policy.ask_person {
        return None;
    }
    if manifest.cli == CliKind::Codex && manifest.policy.keep_reviewer && !flags_name_a_mode(manifest.cli, &manifest.flags) {
        return Some(&["-c", "approvals_reviewer=\"auto_review\"", "-c", CODEX_AUTO_POLICY]);
    }
    if names_a_mode(manifest) {
        return None;
    }
    match manifest.cli {
        CliKind::Claude => Some(&["--permission-mode", "auto"]),
        CliKind::Codex => Some(CODEX_AUTO_MODE),
        CliKind::Antigravity => Some(&["--mode", "auto"]),
        CliKind::Pi | CliKind::Command => None,
    }
}

/// Codex's auto mode, its three settings at every start, a resume's too (codex-no-sandbox;
/// Ben, 2026-12-08: "codex agents shouldn't be sandboxed in the first place, no
/// sandboxes!!"): its own reviewer (`auto_review`, a second model at the same provider, as
/// C1 has it), [`CODEX_AUTO_POLICY`], and no sandbox. Never `--approve-for-me`, which gives
/// the same reviewer with a `workspace-write` sandbox of its own, set after every `-c` a
/// start gives, at a resume too: under it, with `-c sandbox_mode="danger-full-access"`
/// beside it, a `touch` outside the agent's folder failed, "Read-only file system" (seen,
/// 0.174, on the mock).
pub const CODEX_AUTO_MODE: &[&str] = &["-c", "approvals_reviewer=\"auto_review\"", "-c", CODEX_AUTO_POLICY, "-c", "sandbox_mode=\"danger-full-access\""];

/// Codex's approval policy in its auto mode: `on-request`. With no sandbox, a command or an
/// edit runs unasked, and its reviewer is asked about what Codex itself sends it: seen on the
/// mock (0.174), a forced `rm` (`rm -f`) and nothing else of `ls`, `cat`, a `touch` outside
/// the folder, `oa whoami`, `oa tell` and two edits, inside the folder and out; read in its
/// source besides, an MCP tool not marked read-only and a command a rules file of Codex's
/// says to ask about. Not `untrusted`, which would send every command no rule allows to the
/// reviewer: Codex 0.174 refuses it as it loads its settings, and exits ("approval_policy =
/// "untrusted" is no longer supported; remove this setting", seen), and its `-a` offers
/// `on-request` and `never` alone.
pub const CODEX_AUTO_POLICY: &str = "approval_policy=\"on-request\"";

/// Codex with no sandbox, as its `sandbox_mode` names it.
pub const CODEX_NO_SANDBOX: &str = "danger-full-access";

/// The sandbox a Codex agent runs in: a person's choice ([`codex_sandbox_named`]), and none
/// where it has none (codex-no-sandbox), or where Full Permissions or Codex's bypass flag
/// among its flags (`--dangerously-bypass-approvals-and-sandbox`, `--yolo`) sets it aside, as
/// its start does.
pub fn codex_sandbox_of(manifest: &AgentManifest) -> Option<String> {
    let bypass = manifest.policy.full_permissions
        || manifest.flags.iter().take_while(|f| *f != "--").any(|f| f == "--dangerously-bypass-approvals-and-sandbox" || f == "--yolo");
    if bypass { None } else { codex_sandbox_named(manifest) }
}

/// The sandbox a Codex agent's manifest names, whether or not Full Permissions or a bypass
/// flag sets it aside: a person's choice wherever it stands (its policy's, or its own
/// flags': `-s` and `--sandbox`, `-c sandbox_mode=…`, and `--full-auto` and
/// `--approve-for-me`, whose own is `workspace-write`), its flags' over its policy's, as they
/// are passed. None where it names none, or `danger-full-access`. Another harness's: none,
/// Codex's alone taking one.
pub fn codex_sandbox_named(manifest: &AgentManifest) -> Option<String> {
    let named = |value: &str| {
        let value = value.trim().trim_matches(|c| c == '"' || c == '\'');
        (!value.is_empty()).then(|| value.to_owned())
    };
    if manifest.cli != CliKind::Codex {
        return None;
    }
    let policy = manifest.policy.sandbox.as_deref().and_then(named);
    let setting = |s: &str| s.split_once('=').filter(|(key, _)| key.trim() == "sandbox_mode").and_then(|(_, value)| named(value));
    let mut flags_say = None;
    let mut it = manifest.flags.iter().take_while(|f| *f != "--");
    while let Some(f) = it.next() {
        let said = match f.as_str() {
            "-s" | "--sandbox" => it.next().and_then(|v| named(v)),
            "--full-auto" | "--approve-for-me" => Some("workspace-write".to_owned()),
            "-c" | "--config" => it.next().and_then(|s| setting(s)),
            _ => f
                .strip_prefix("--sandbox=")
                .and_then(named)
                .or_else(|| f.strip_prefix("--config=").or_else(|| f.strip_prefix("-c").filter(|_| !f.starts_with("--"))).and_then(setting)),
        };
        if said.is_some() {
            flags_say = said;
        }
    }
    flags_say.or(policy).filter(|s| s != CODEX_NO_SANDBOX)
}

/// Whether `manifest`'s own flags (or Codex's sandbox) say how its harness asks, or doesn't.
fn names_a_mode(manifest: &AgentManifest) -> bool {
    (manifest.cli == CliKind::Codex && manifest.policy.sandbox.is_some()) || flags_name_a_mode(manifest.cli, &manifest.flags)
}

/// Whether `flags`, a `cli` agent's own, say how its harness asks for permission, or that
/// it doesn't ask: a permission mode, Codex's approval or sandbox, a bypass. Its auto mode is
/// then not given ([`auto_mode`]), and they stand as they are, so an agent without Full
/// Permissions names none for another (`access`).
pub fn flags_name_a_mode(cli: CliKind, flags: &[String]) -> bool {
    let named = |names: &[&str]| flags.iter().any(|f| names.iter().any(|n| f == n || f.strip_prefix(n).is_some_and(|rest| rest.starts_with('='))));
    match cli {
        CliKind::Claude => named(&["--permission-mode", "--dangerously-skip-permissions"]),
        CliKind::Codex => {
            named(&["-a", "--ask-for-approval", "-s", "--sandbox", "--approve-for-me", "--full-auto", "--dangerously-bypass-approvals-and-sandbox", "--yolo"])
                // (A setting given with `-c`, `-cKEY=` or `--config=`, read as [`codex_sandbox_named`]
                // reads it: `approval_policy`, `sandbox_mode`, `approvals_reviewer`.)
                || flags.iter().any(|f| {
                    let f = f.trim_start();
                    let setting = f.strip_prefix("--config=").or_else(|| f.strip_prefix("-c").filter(|_| !f.starts_with("--"))).unwrap_or(f);
                    ["approval_policy", "sandbox_mode", "approvals_reviewer"].iter().any(|k| setting.trim_start().starts_with(k))
                })
        }
        CliKind::Antigravity => named(&["--mode", "--dangerously-skip-permissions"]),
        CliKind::Pi | CliKind::Command => false,
    }
}

/// Why an entry may not set environment variable `name` (`--env` on `oa agent add` and `oa
/// agent set`, an agent's `AgentUpsert` and anyone's `AgentSetEntry`), in words: a name that
/// isn't one, or one that is the daemon's to give each run: its sockets and ids and its
/// home, set over whatever an entry says; its temporary folder and containers' socket; and
/// the Token Pool's address, proxies and certificate, which `--token-pool` gives or takes
/// away (named by an agent, a child's provider key could go where it said). A person's tree
/// file may still name the temporary folder or containers' socket, as before. None where it
/// may.
pub fn env_name_refused(name: &str) -> Option<String> {
    let mut letters = name.chars();
    if !letters.next().is_some_and(|c| c == '_' || c.is_ascii_alphabetic()) || !letters.all(|c| c == '_' || c.is_ascii_alphanumeric()) {
        return Some(format!("`{name}` isn’t a variable’s name: letters, digits and `_`, beginning with no digit"));
    }
    let what = if name.starts_with("OLO_ARMADA_") {
        "its socket and the ids of its project, agent and session"
    } else if crate::temp::TEMP_VARS.contains(&name) {
        "its temporary folder, the agent’s own in ~/tmp"
    } else if name.starts_with("OLO_POOL_") || olo_armada_pty::pty::TOKEN_POOL_ENV_VARS.contains(&name) {
        "the Token Pool’s, given or taken away with `--token-pool on|off`"
    } else {
        match name {
            "HOME" => "the account’s home",
            "XDG_RUNTIME_DIR" => "its own folder of sockets",
            "SSH_AUTH_SOCK" => "its SSH agent, the daemon’s",
            olo_armada_proto::CONTAINER_HOST_ENV => "its containers’ socket",
            _ => return None,
        }
    };
    Some(format!("`{name}` is the daemon’s to give each run ({what}), not an entry’s"))
}

/// What a harness that ended as it started said, where it is too old for the auto mode it
/// was started in ([`auto_mode`]): in words a person acts on. (Its own words, which only name
/// an option, are on its screen.)
pub fn too_old_for_auto(cli: CliKind, screen: &str) -> Option<String> {
    let (name, flag, refused, update): (&str, &str, &[&str], &str) = match cli {
        CliKind::Claude => ("Claude Code", "--permission-mode auto", &["argument 'auto' is invalid"], "claude update"),
        // (A Codex from before its reviewer: unproven, no such build having been run here.)
        CliKind::Codex => ("Codex", "-c approvals_reviewer=\"auto_review\"", &["unknown variant `auto_review`"], "codex update, or its installer"),
        CliKind::Antigravity => ("Antigravity", "--mode auto", &["unknown flag: --mode", "flag provided but not defined: -mode"], "agy update"),
        CliKind::Pi | CliKind::Command => return None,
    };
    refused.iter().any(|r| screen.contains(r)).then(|| {
        format!("{name} on this host is too old for its auto mode (`{flag}`), which agents start in: update it ({update}), then start the agent again; or start it with Full Permissions.")
    })
}

/// Build the launch command argv for an agent manifest.
///
/// Safety rule: NEVER passes `--continue` / "continue last" (which picks another
/// project in a shared home). Always passes explicit `--resume <conversation_id>`
/// when resuming a recorded session.
pub fn build_spawn_argv(manifest: &AgentManifest, resume_id: Option<&str>) -> Vec<String> {
    build_spawn_argv_with_fresh(manifest, resume_id, None)
}

/// The model a launch names: none when its manifest's is blank (one kept from before
/// blank was taken as none reached the harness as `--model ""`).
fn given_model(manifest: &AgentManifest) -> Option<&str> {
    manifest.model.as_deref().map(str::trim).filter(|m| !m.is_empty())
}

/// Codex 0.174's words under "Trust this folder?" in its "Folder access" dialog, as one
/// line, up to its choices ("Codex can read, edit, and run files here … Folder settings
/// can run code automatically, even without a model request. …"); none for another.
fn codex_trust_words(screen: &str) -> Option<String> {
    let lines: Vec<&str> = screen.lines().map(str::trim).collect();
    let head = lines.iter().rposition(|l| l.eq_ignore_ascii_case("folder access"))?;
    let asked = head + lines[head..].iter().position(|l| l.starts_with("Trust this folder?"))?;
    let words: Vec<&str> = lines[asked..].iter().take_while(|l| !l.is_empty() && !l.starts_with('›') && !l.starts_with("1.")).copied().collect();
    let said = words.join(" ");
    let said = said.strip_prefix("Trust this folder?").unwrap_or(&said).trim();
    (!said.is_empty()).then(|| said.split_whitespace().collect::<Vec<_>>().join(" ").chars().take(400).collect())
}

/// What a harness's own record of its conversation (a JSON line an entry) says of its
/// turns, read on from where the last look left it: a look reads only what was added since,
/// whole lines alone. Each turn is there whole however short, and its screen's look may
/// fall on neither its start nor its end: a turn shorter than a look was never told, and a
/// long answer drawn with its prompt under it was read as at rest (the mock's findings 1
/// and 3).
/// - Codex's rollout: `task_started`, then `task_complete` with its `last_agent_message`
///   (a 71 ms turn among them), or `turn_aborted`. Seen, 0.174.
/// - Antigravity's `transcript.jsonl`, a line a step written when done: `USER_INPUT`
///   begins a turn, and the first `PLANNER_RESPONSE` with no `tool_calls` after it ends it,
///   its `content` the last message. Seen, 1.5.26.
#[derive(Clone, Debug, Default)]
pub struct TurnRecord {
    pub path: PathBuf,
    agy: bool,
    last: codex_last::Last,
    file_id: Option<(u64, u64)>,
    missing: bool,
    // One bounded read can include both our message and a later user
    // steer. Hand all the fingerprints from that read to the watcher.
    pub(crate) accepted: Vec<([u8; 32], i64)>,
    /// Antigravity's turns, counted (it names none).
    begun: u64,
    read_to: u64,
    /// Within a line longer than a look reads: what is left of it is passed over.
    passing: bool,
    /// The turn under way: begun, not ended.
    pub under_way: Option<String>,
    /// The watcher saw it start in this run, outside resumed history.
    begun_seen: bool,
    /// The last turn ended: its id, and its last message where it said one, whole (up to
    /// [`olo_armada_proto::WORDS_MAX`]).
    pub ended: Option<(String, Option<String>)>,
    /// The last ended turn whose end was told, by its screen or by this record.
    told: Option<String>,
    /// What one look reads at most ([`RECORD_LOOK_BYTES`]).
    pub(crate) look_bytes: u64,
    /// This run made the record. Its first read can already hold an open turn.
    pub first_is_news: bool,
    /// A screen end already woke a caller. Skip completed turns on the
    /// first read, but keep a task_started that still has no matching end.
    pub(crate) first_end_told: bool,
    /// End of the first snapshot if the screen already reported it.
    /// A later task_complete can arrive while we read that snapshot.
    told_through: u64,
    /// Another chunk of the rollout is already on disk. Its events
    /// can supersede a question or a completed turn in this chunk.
    catching_up: bool,
    /// Read with the turn, outside the engine lock. The screen alone
    /// decides whether a question is still pending.
    questions: Vec<CodexQuestion>,
    // A new completed question can have the same words and queue length.
    // Keep this identity in the reader, including for legacy events without IDs.
    question_batch: Option<String>,
    pub(crate) asked: quick_record::Questions,
    question_file: Option<quick_record::Stamp>,
}

#[path = "quick_record.rs"]
pub(crate) mod quick_record;

/// Only Codex's structured async items describe questions. A tool call
/// can be rejected, and a transcript can quote a complete question.
#[derive(Clone, Debug, PartialEq, Eq, serde::Deserialize)]
pub(crate) struct CodexQuestion {
    pub title: String,
    #[serde(default, deserialize_with = "optional_labels")]
    pub options: Vec<String>,
}

fn optional_labels<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Vec<String>, D::Error> {
    use serde::Deserialize;
    Ok(Option::<Vec<_>>::deserialize(d)?.unwrap_or_default())
}

impl CodexQuestion {
    fn from_event(payload: &serde_json::Value) -> Option<Vec<Self>> {
        // Legacy rollouts save an agent_message. Paginated rollouts
        // save the completed AgentMessage item itself.
        let message = match payload["type"].as_str()? {
            "agent_message" => payload,
            "item_completed" if payload["item"]["type"] == "AgentMessage" => &payload["item"],
            _ => return None,
        };
        if message["delivery"] != "async" {
            return None;
        }
        let mut questions: Vec<Self> = serde_json::from_value(message.get("questions")?.clone()).ok()?;
        for q in &mut questions {
            // The same limits as Codex's question editor.
            q.options.truncate(32);
            q.options.retain(|label| label.len() <= 512);
            // The wait command prints these in a terminal. Never
            // copy control sequences or a forged sender line into it.
            for text in std::iter::once(&mut q.title).chain(&mut q.options) {
                *text = text.replace(char::is_control, " ").split_whitespace().collect::<Vec<_>>().join(" ");
                if text.is_empty() {
                    return None;
                }
            }
        }
        Some(questions)
    }
}

/// What one look reads of a harness's record at most, its first look too: a resumed
/// conversation's record can be hundreds of MB, and the first look read the whole of it
/// into memory and parsed every line, at every start.
pub const RECORD_LOOK_BYTES: u64 = 4 << 20;

/// Where the watcher left an open turn at exec. No transcript
/// text is needed. A long line may still be passing under the reader.
#[derive(serde::Serialize, serde::Deserialize)]
pub struct OpenTurn {
    path: PathBuf,
    turn: String,
    read_to: u64,
    passing: bool,
    /// The screen already reported ends up to this byte.
    #[serde(default, skip_serializing_if = "nothing_reported")]
    told_through: u64,
}

fn nothing_reported(bytes: &u64) -> bool {
    *bytes == 0
}

impl OpenTurn {
    /// The saved path is a check. Read only the current conversation's file.
    pub(crate) fn resume(self, cli: CliKind, path: PathBuf) -> Option<TurnRecord> {
        if path != self.path {
            return None;
        }
        let mut record = TurnRecord::of(cli, path)?;
        if record.agy {
            // Antigravity names no turns. Its next answer needs a new
            // number or the watcher can mistake it for one already told.
            record.begun = self.turn.parse().ok()?;
            if record.begun > self.read_to {
                return None;
            }
        }
        record.under_way = Some(self.turn);
        record.begun_seen = true;
        record.read_to = self.read_to;
        record.passing = self.passing;
        record.told_through = self.told_through;
        Some(record)
    }
}

impl TurnRecord {
    /// `cli`'s record at `path`; none for a harness whose record isn't read so.
    pub fn of(cli: CliKind, path: PathBuf) -> Option<TurnRecord> {
        matches!(cli, CliKind::Codex | CliKind::Antigravity).then(|| TurnRecord { path, agy: cli == CliKind::Antigravity, look_bytes: RECORD_LOOK_BYTES, ..TurnRecord::default() })
    }

    /// An unfinished turn from the history of an earlier run stays history.
    pub(crate) fn open_turn(&self) -> Option<(CliKind, OpenTurn)> {
        if !self.begun_seen {
            return None;
        }
        let cli = if self.agy { CliKind::Antigravity } else { CliKind::Codex };
        Some((cli, OpenTurn { turn: self.under_way.clone()?, path: self.path.clone(), read_to: self.read_to, passing: self.passing, told_through: self.told_through }))
    }

    /// Read at most [`Self::look_bytes`] and return the byte count.
    /// On the first read, take the tail as history unless this run
    /// made the record ([`Self::first_is_news`]). Even then, skip an
    /// end the screen already reported. Wait for a partial line to
    /// finish. For a longer line than one read can hold, read its
    /// head and skip the rest. Parse only lines naming events we use.
    pub fn read_on(&mut self) -> u64 {
        self.read_observed(fs::metadata(&self.path))
    }

    fn unavailable(&mut self) -> u64 {
        if self.question_file.is_some() {
            self.asked.invalidate();
        }
        // Keep the file identity with the cursor, and the task ID
        // until its end. Neither vouches for the cached words.
        if !self.agy && self.file_id.is_some() && !self.missing {
            self.missing = true;
            self.boundary(true);
            self.catching_up = false;
        }
        0
    }

    pub(crate) fn read_observed(&mut self, observed: std::io::Result<fs::Metadata>) -> u64 {
        use std::io::{Read as _, Seek as _};
        use std::os::unix::fs::MetadataExt;
        self.accepted.clear();
        let Ok(mut file) = observed else { return self.unavailable() };
        let id = |m: &fs::Metadata| (m.dev(), m.ino());
        let mut replaced = !self.agy && self.file_id.is_some_and(|old| old != id(&file));
        // A quiet pass only needs the path's metadata. Before using
        // the cursor, check the file we actually opened.
        let mut input = None;
        if file.len() != self.read_to || replaced {
            let Ok(opened) = crate::conversations::open_quietly(&self.path) else { return self.unavailable() };
            if !self.agy {
                let Ok(actual) = opened.metadata() else { return self.unavailable() };
                replaced |= id(&actual) != id(&file);
                file = actual;
            }
            input = Some(opened);
        }
        let len = file.len();
        let stamp = quick_record::Stamp::of(&file);
        if let Some(old) = &self.question_file
            && !old.can_append(&stamp)
        {
            if old.same_file_and_size(&stamp) && self.read_to == len && !self.catching_up && !self.passing {
                self.asked.changed_in_place();
            } else {
                self.asked.invalidate();
            }
            if !self.agy {
                self.boundary(true);
            }
        }
        if len < self.read_to || replaced {
            self.asked.invalidate();
            *self = TurnRecord { path: std::mem::take(&mut self.path), agy: self.agy, look_bytes: self.look_bytes, ..TurnRecord::default() };
        }
        self.missing = false;
        self.file_id = Some(id(&file));
        self.question_file = Some(stamp);
        // A truncated rollout no longer contains the original snapshot.
        if len < self.told_through {
            self.told_through = 0;
        }
        if len == self.read_to {
            self.catching_up = false;
            return 0;
        }
        let first = self.read_to == 0;
        let history = first && !self.first_is_news;
        let bound = self.look_bytes.max(1);
        // A fresh rollout can already hold megabytes of tool output
        // after task_started. Read from the start, one chunk per look.
        // Keep the single tail read for history and Antigravity.
        let from = if history || (first && self.agy) { len.saturating_sub(bound) } else { self.read_to };
        if first && self.first_end_told {
            self.told_through = len;
        }
        let already_told = from < self.told_through;
        let end = if already_told { self.told_through } else { len };
        let upto = end.min(from + bound);
        let Some(mut file) = input else { return 0 };
        let mut added = Vec::new();
        if file.seek(std::io::SeekFrom::Start(from)).is_err() || file.take(upto - from).read_to_end(&mut added).is_err() {
            return self.unavailable();
        }
        let read = added.len() as u64;
        self.catching_up = !self.agy && upto < len;
        if upto == end {
            self.told_through = 0;
        }
        let mut start = 0;
        if self.passing || (first && from > 0) {
            let Some(nl) = added.iter().position(|&b| b == b'\n') else {
                self.read_to = from + read;
                self.passing = true;
                return read;
            };
            start = nl + 1;
            self.passing = false;
        }
        match added[start..].iter().rposition(|&b| b == b'\n') {
            Some(end) => {
                for line in added[start..start + end].split(|&b| b == b'\n') {
                    self.line(line, history);
                }
                self.read_to = from + (start + end + 1) as u64;
            }
            // (A whole look within one line: known by its head, the rest passed over.)
            None if read == bound && start == 0 => {
                self.line_head(&added[start..], history);
                self.read_to = from + read;
                self.passing = true;
            }
            // (A line still being written, or one begun after the end of a line passed over,
            // which this look's end cut: read whole from its start at the next look. Taken for
            // a line longer than a look, a turn's start across the look's end was passed over
            // and lost: the lead's review of C2.)
            None => self.read_to = from + start as u64,
        }
        if history || already_told {
            self.told = self.ended.as_ref().map(|(turn, _)| turn.clone());
            if !self.agy {
                self.boundary(false);
            }
        }
        read
    }

    pub(crate) fn input_id(text: &str) -> [u8; 32] {
        use sha2::Digest as _;
        sha2::Sha256::digest(text.trim().as_bytes()).into()
    }

    /// The words a line of this record must hold to be one of its events read here.
    fn events(&self) -> &'static [&'static [u8]] {
        if self.agy {
            &[b"USER_INPUT", b"PLANNER_RESPONSE"]
        } else {
            &[b"task_started", b"task_complete", b"turn_aborted", br#""assistant""#, br#""user""#, br#""user_message""#, br#""agent_message""#, br#""UserMessage""#, br#""AgentMessage""#, br#""questions""#]
        }
    }

    fn line(&mut self, line: &[u8], first: bool) {
        let interesting = self.events().iter().any(|event| holds(line, event));
        let interesting = interesting || (!self.agy && (holds(line, b"request_user_input_async") || holds(line, b"\"compacted\"")));
        if !interesting {
            return;
        }
        let Ok(entry) = serde_json::from_slice::<serde_json::Value>(line) else {
            self.asked.invalidate();
            return;
        };
        if self.agy {
            self.agy_step(&entry, first);
            return;
        }
        if !first && self.under_way_now() {
            if entry["type"] == "compacted" {
                self.asked.invalidate();
            } else if entry["type"] == "response_item" {
                self.asked.request(self.under_way.as_deref().unwrap_or_default(), &entry["payload"]);
            }
        }
        self.codex_line(&entry, first, false);
    }

    fn codex_line(&mut self, entry: &serde_json::Value, first: bool, prefix: bool) {
        if self.under_way_now() && codex_last::foreign(entry, self.under_way.as_deref().unwrap_or_default()) {
            return;
        }
        if prefix {
            self.asked.invalidate();
        }
        if let Some(line) = codex_last::line(entry, prefix) {
            self.observe(line);
        }
        if entry.get("type").and_then(|t| t.as_str()) != Some("event_msg") {
            return;
        }
        let Some(payload) = entry.get("payload") else { return };
        let turn = payload.get("turn_id").and_then(|t| t.as_str()).unwrap_or_default().to_owned();
        match payload.get("type").and_then(|t| t.as_str()) {
            Some("task_started") => {
                if !prefix {
                    self.asked.invalidate();
                    self.asked = Default::default();
                }
                self.questions.clear();
                self.under_way = Some(turn);
                self.begun_seen = !first;
            }
            Some("item_completed") if !first && !prefix && !turn.is_empty() && self.under_way.as_ref() == Some(&turn) && payload["item"]["type"] == "UserMessage" => {
                if let Some([part]) = payload["item"]["content"].as_array().map(Vec::as_slice)
                    && part["type"] == "text"
                    && let Some(text) = part["text"].as_str()
                {
                    let at = entry["timestamp"].as_str().and_then(|s| s.parse::<jiff::Timestamp>().ok()).map_or(0, |t| t.as_millisecond());
                    self.asked.message(&turn, text);
                    self.accepted.push((Self::input_id(text), at));
                } else {
                    self.asked.invalidate();
                }
            }
            Some("task_complete" | "turn_aborted") => {
                self.asked.invalidate();
                self.questions.clear();
                self.under_way = None;
            }
            _ if !prefix && self.under_way.as_ref().is_some_and(|current| turn.is_empty() || current == &turn) => {
                if payload["item"]["questions"].is_array() || payload["questions"].is_array() {
                    self.asked.completed(payload);
                }
                if let Some(batch) = CodexQuestion::from_event(payload) {
                    self.question_batch = Some(olo_armada_proto::new_id());
                    self.questions = batch;
                }
            }
            _ => {}
        }
    }

    /// A line longer than a look, by its head (`head`): Codex names its event first
    /// (`{"timestamp":…,"type":"event_msg","payload":{"type":"task_complete"…`), its end
    /// then told with no words of its own; Antigravity's step is a turn's start, or a
    /// response whose tool calls can't be read, whose end is left to its screen.
    fn line_head(&mut self, head: &[u8], first: bool) {
        if self.agy {
            if holds(head, b"\"USER_INPUT\"") {
                self.begun += 1;
                self.under_way = Some(self.begun.to_string());
                self.begun_seen = !first;
            } else if holds(head, b"\"PLANNER_RESPONSE\"") {
                self.under_way = None;
            }
            return;
        }
        // A prefix can identify a turn, but cannot prove a choice,
        // a submitted message or the words of an answer.
        if let Some(entry) = codex_last::envelope(head) {
            self.codex_line(&entry, first, true);
        } else {
            self.asked.invalidate();
        }
    }

    fn agy_step(&mut self, step: &serde_json::Value, first: bool) {
        match step.get("type").and_then(|t| t.as_str()) {
            Some("USER_INPUT") => {
                self.begun += 1;
                self.under_way = Some(self.begun.to_string());
                self.begun_seen = !first;
            }
            Some("PLANNER_RESPONSE") if self.under_way.is_some() && step.get("tool_calls").and_then(|c| c.as_array()).is_none_or(|c| c.is_empty()) => {
                let failed = step.get("status").and_then(|s| s.as_str()).is_some_and(|s| s.eq_ignore_ascii_case("error") || s.eq_ignore_ascii_case("failed"));
                let said = ["modified_response", "response", "content"]
                    .iter()
                    .find_map(|k| step.get(*k).and_then(|t| t.as_str()).map(str::trim).filter(|t| !t.is_empty()))
                    .filter(|_| !failed)
                    .map(|t| truncate_chars(t, olo_armada_proto::WORDS_MAX));
                self.ended = self.under_way.take().map(|turn| (turn, said));
            }
            _ => {}
        }
    }

    /// A turn this run saw begin. A previous run might have stopped
    /// midway through a turn whose end will never arrive.
    pub fn under_way_now(&self) -> bool {
        self.under_way.is_some() && self.begun_seen
    }

    pub(crate) fn catching_up(&self) -> bool {
        self.catching_up
    }

    /// A missing transcript still allows the old terminal-only check.
    /// A reader partway through a transcript cannot vouch for a page.
    pub(crate) fn question_read_complete(&self) -> bool {
        if self.catching_up || self.passing {
            return false;
        }
        match fs::metadata(&self.path) {
            Ok(file) => file.len() == self.read_to,
            Err(e) => self.read_to == 0 && e.kind() == std::io::ErrorKind::NotFound,
        }
    }

    pub(crate) fn quick_record_is_current(&self) -> bool {
        if !self.under_way_now() || self.catching_up || self.passing || self.read_to == 0 {
            return false;
        }
        self.question_file.as_ref().is_some_and(|stamp| fs::metadata(&self.path).is_ok_and(|m| m.len() == self.read_to && quick_record::Stamp::of(&m) == *stamp))
    }

    pub(crate) fn question_batch(&self) -> Option<&str> {
        if self.current_questions().is_empty() { None } else { self.question_batch.as_deref() }
    }

    pub(crate) fn current_questions(&self) -> &[CodexQuestion] {
        if self.catching_up { &[] } else { &self.questions }
    }

    /// The last turn's end, where it hasn't been told: told now.
    pub fn untold_end(&mut self) -> Option<Option<String>> {
        if self.catching_up {
            return None;
        }
        let (turn, said) = self.ended.as_ref()?;
        if self.told.as_ref() == Some(turn) {
            return None;
        }
        self.told = Some(turn.clone());
        Some(said.clone())
    }
}

/// Whether `hay` holds `needle`.
fn holds(hay: &[u8], needle: &[u8]) -> bool {
    !needle.is_empty() && hay.windows(needle.len()).any(|w| w == needle)
}

/// The settings an Antigravity agent's run is given (`--settings FILE`), where its flags
/// give none of their own: its own folder trusted for that run alone. Antigravity takes
/// them key by key over the account's, so the run's trusted folders are the agent's own
/// alone, and nothing is saved (proven, 1.5.26). Where its flags give settings of their
/// own, none are added, and Antigravity asks as it would.
pub fn agy_run_settings(flags: &[String], cwd: &str) -> Option<String> {
    let end = flags.iter().position(|f| f == "--").unwrap_or(flags.len());
    let own = flags[..end].iter().any(|f| f == "--settings" || f.starts_with("--settings="));
    (!own).then(|| serde_json::json!({ "trustedWorkspaces": [cwd] }).to_string())
}

/// Codex's last message where it is an error ("■ …", its rows wrapped under it joined),
/// while nothing newer stands under it above its field: a prompt (`›`), an answer or a
/// tool's call (`•`, `└`), a turn's line (`─`). One a later turn left above is history.
pub(crate) fn codex_last_error(lines: &[&str]) -> Option<String> {
    let rule = |l: &&str| l.trim_start().starts_with("────");
    let bottom = lines.iter().rposition(&rule)?;
    let top = lines[..bottom].iter().rposition(rule)?;
    let at = lines[..top].iter().rposition(|l| l.starts_with('■'))?;
    let after = &lines[at + 1..top];
    if after.iter().any(|l| l.trim_start().starts_with(['›', '»', '•', '└', '─', '▸', '■'])) {
        return None;
    }
    let words: Vec<&str> = std::iter::once(lines[at].trim_start_matches('■')).chain(after.iter().copied().take_while(|l| !l.trim().is_empty())).map(str::trim).collect();
    Some(words.join(" "))
}

/// The moment "try again at 2:23 PM" names (`words`, lower case), the next such time from
/// `now_ms` in this host's zone, the one its harness reads its clock in; none where it
/// names none. (Codex says the hour alone. Where an agent's own environment names another
/// zone, its daemon gives none: see the engine's look.)
pub(crate) fn try_again_at(words: &str, now_ms: i64) -> Option<i64> {
    let rest = &words[words.find("try again at ")? + "try again at ".len()..];
    let (clock, after) = rest.split_once(' ')?;
    let (h, m) = clock.split_once(':')?;
    let (h, m): (i64, i64) = (h.parse().ok()?, m.trim_end_matches('.').parse().ok()?);
    let pm = match after.get(..2)? {
        "am" => false,
        "pm" => true,
        _ => return None,
    };
    if !(1..=12).contains(&h) || !(0..60).contains(&m) {
        return None;
    }
    let minute_of_day = (h % 12 + if pm { 12 } else { 0 }) * 60 + m;
    let now_secs = now_ms.div_euclid(1000);
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    let t = now_secs as libc::time_t;
    // SAFETY: localtime_r fills the zeroed `tm` we own from a time of ours.
    if unsafe { libc::localtime_r(&t, &mut tm) }.is_null() {
        return None;
    }
    let now_minute = i64::from(tm.tm_hour) * 60 + i64::from(tm.tm_min);
    let ahead = (minute_of_day - now_minute).rem_euclid(24 * 60);
    Some((now_secs - i64::from(tm.tm_sec) + ahead * 60) * 1000)
}

/// The moment Antigravity's "Resets in 148h13m48s." names (`words`), counted from
/// `now_ms`: its days, hours, minutes and seconds. None where it names none. (Counted from
/// when its line was drawn, which is the first look's moment within a look's time.)
pub(crate) fn resets_in(words: &str, now_ms: i64) -> Option<i64> {
    let lower = words.to_ascii_lowercase();
    let rest = &lower[lower.find("resets in ")? + "resets in ".len()..];
    let (mut secs, mut n, mut any) = (0i64, None::<i64>, false);
    for c in rest.chars() {
        match c {
            '0'..='9' => n = Some(n.unwrap_or(0).checked_mul(10)?.checked_add(i64::from(c as u8 - b'0'))?),
            'd' | 'h' | 'm' | 's' => {
                let unit = match c {
                    'd' => 86_400,
                    'h' => 3_600,
                    'm' => 60,
                    _ => 1,
                };
                secs = secs.checked_add(n.take()?.checked_mul(unit)?)?;
                any = true;
            }
            ' ' if n.is_none() => {}
            _ => break,
        }
    }
    (any && secs > 0).then(|| now_ms.saturating_add(secs.saturating_mul(1000)))
}

/// Claude Code out of quota, in its own words (`said`: its limit's line, or its menu's
/// question where the line isn't shown), its menu standing or not (`menu`). The words and
/// the reset it had are kept where its menu is read with its line out of sight; the same
/// words keep the reset they were first read with (the engine's look: a reset by the hour
/// alone would move on a day once passed).
fn out_of_quota(cli: CliKind, said: &str, prev: &AgentState, menu: bool) -> AgentState {
    let dialog = menu.then(|| olo_armada_proto::CLAUDE_LIMIT_MENU_DIALOG.to_owned());
    let lined = said.to_ascii_lowercase().replace(['’', '‘'], "'").starts_with("you've hit your ");
    if let AgentState::QuotaExhausted { reset_at, detail, .. } = prev
        && !lined
    {
        return AgentState::QuotaExhausted { provider: cli.provider_name().into(), account: None, reset_at: *reset_at, detail: detail.clone(), dialog };
    }
    AgentState::QuotaExhausted { provider: cli.provider_name().into(), account: None, reset_at: claude_resets_at(said, now_ms()), detail: said.to_owned(), dialog }
}

/// When Claude Code's limit resets, by its line's words ("… · resets Dec 14, 12am (UTC)",
/// "… · resets 3:30pm (Europe/London)"), in the zone they name: the time so written nearest
/// `now_ms` (a day's hour alone within a day of it, a date within half a year), so that one
/// read after it has passed is past. None where the words aren't so, or name no zone this
/// host knows.
pub(crate) fn claude_resets_at(said: &str, now_ms: i64) -> Option<i64> {
    let rest = &said[said.find("resets ")? + "resets ".len()..];
    let (when, zone) = rest.split_once('(')?;
    let zone = zone.split_once(')')?.0.trim();
    // (A zone's name, never a path to read.)
    if zone.is_empty() || zone.starts_with('/') || zone.contains("..") || !zone.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '/' | '_' | '-' | '+')) {
        return None;
    }
    // (UTC needs no zone files: a host with none, the static daemon's bare one, finds no
    // zone by name, and reads that line as giving no time.)
    let tz = if zone.eq_ignore_ascii_case("utc") { jiff::tz::TimeZone::UTC } else { jiff::tz::TimeZone::get(zone).ok()? };
    let (day, clock) = match when.trim().rsplit_once(", ") {
        Some((day, clock)) => (Some(day.trim()), clock.trim()),
        None => (None, when.trim()),
    };
    let lower = clock.to_ascii_lowercase();
    let (clock, pm) = match (lower.strip_suffix("am"), lower.strip_suffix("pm")) {
        (Some(c), _) => (c.trim().to_owned(), false),
        (_, Some(c)) => (c.trim().to_owned(), true),
        _ => return None,
    };
    let (h, m) = clock.split_once(':').unwrap_or((clock.as_str(), "0"));
    let (h, m): (i8, i8) = (h.parse().ok()?, m.parse().ok()?);
    if !(1..=12).contains(&h) || !(0..60).contains(&m) {
        return None;
    }
    let hour = h % 12 + if pm { 12 } else { 0 };
    let now = jiff::Timestamp::from_millisecond(now_ms).ok()?.to_zoned(tz.clone());
    let at = |date: jiff::civil::Date| date.at(hour, m, 0, 0).to_zoned(tz.clone()).ok().map(|z| z.timestamp().as_millisecond());
    let candidates: Vec<i64> = match day {
        Some(day) => {
            let (month, d) = day.split_once(' ')?;
            const MONTHS: [&str; 12] = ["jan", "feb", "mar", "apr", "may", "jun", "jul", "aug", "sep", "oct", "nov", "dec"];
            let month = MONTHS.iter().position(|mo| month.to_ascii_lowercase().starts_with(mo))? as i8 + 1;
            let d: i8 = d.trim().parse().ok()?;
            (now.year() - 1..=now.year() + 1).filter_map(|y| jiff::civil::Date::new(y, month, d).ok().and_then(at)).collect()
        }
        None => [-1i64, 0, 1].iter().filter_map(|k| now.date().checked_add(jiff::Span::new().days(*k)).ok().and_then(at)).collect(),
    };
    candidates.into_iter().min_by_key(|t| (t - now_ms).abs())
}

/// Whether `manifest`'s own flags set Codex's trust of folders themselves (`-c projects…`):
/// then they stand, and the daemon trusts nothing for it ([`codex_settings`] leaves its own
/// out); the folder's settings are loaded or not as they say.
pub fn codex_flags_trust(manifest: &AgentManifest) -> bool {
    codex_own_keys(&manifest.flags).iter().any(|k| k == "projects" || k.starts_with("projects."))
}

/// The agent's own permissions, as every Codex start but one with Full Permissions passes
/// them: a folder's settings (once it is trusted, by the daemon or a person) can't change
/// them, nor let a secret-named variable reach a command. Its sandbox is none
/// (codex-no-sandbox), or a person's own ([`codex_sandbox_of`]); never the account's
/// settings', which are no longer read for it. Under a person's, its network and the folders
/// it writes are the account's (no network and none, where it says nothing). Its approval
/// policy, outside auto mode, is the account's own (its profile's first, then its
/// config's), else Codex's own default:
/// passed as it stands, whatever its kind (an `approval_policy` of the account's that is a
/// table, not words, is the account's all the same: the lead's review of C2).
#[derive(Clone, Debug, PartialEq)]
pub struct CodexPermissions {
    /// `sandbox_mode`: none passed in auto mode, whose own says it ([`CODEX_AUTO_MODE`]).
    pub sandbox: Option<toml::Value>,
    /// `approval_policy`: none passed in auto mode, whose own stands ([`CODEX_AUTO_POLICY`]).
    pub approval: Option<toml::Value>,
    /// `sandbox_workspace_write.network_access` and `.writable_roots`, where a person's
    /// sandbox stands: pinned, so a trusted folder's own settings can't turn its network on
    /// or add a folder it writes (the lead's review of C2). None with no sandbox, where they
    /// mean nothing.
    pub network_access: Option<toml::Value>,
    pub writable_roots: Option<toml::Value>,
    pub ignore_default_excludes: toml::Value,
}

/// The account's Codex `config.toml` as a start reads it ([`codex_permissions`]): for the
/// keys of its permissions alone (`profile`, `approval_policy`,
/// `sandbox_workspace_write.network_access` and `.writable_roots`,
/// `shell_environment_policy.ignore_default_excludes`; and whether `developer_instructions`
/// is there, [`codex_account_instructs`]), never written, and nothing else of
/// it kept, logged or put in an event (a provider's key can be in it). A TOML error is never
/// quoted: it quotes the file's line.
#[derive(Clone, Debug)]
pub enum CodexAccount {
    /// There is none: Codex's own defaults are the account's.
    NoFile,
    Read(toml::Table),
    /// It couldn't be read, in these words (none of the file's).
    Unreadable(&'static str),
}

impl CodexAccount {
    /// The account's Codex `config.toml` in `codex_home`.
    pub fn of(codex_home: &Path) -> CodexAccount {
        Self::from_file(std::fs::read_to_string(codex_home.join("config.toml")))
    }

    fn from_file(contents: std::io::Result<String>) -> Self {
        match contents {
            Ok(text) => text.parse::<toml::Table>().map_or(CodexAccount::Unreadable("couldn’t be read as TOML"), CodexAccount::Read),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => CodexAccount::NoFile,
            Err(_) => CodexAccount::Unreadable("couldn’t be read"),
        }
    }

    pub fn table(&self) -> Option<&toml::Table> {
        match self {
            CodexAccount::Read(table) => Some(table),
            _ => None,
        }
    }
}

/// A custom keymap can bind `2` to Accept before the picker sees the digit.
pub(crate) fn codex_has_default_picker_keys(manifest: &AgentManifest, codex_home: &Path, account: Option<&CodexAccount>) -> bool {
    codex_picker_keys_in(manifest, codex_home, account, Path::new("/etc/codex/config.toml"), |p| std::fs::read_to_string(p))
}

fn codex_picker_keys_in(
    manifest: &AgentManifest,
    codex_home: &Path,
    account: Option<&CodexAccount>,
    system_config: &Path,
    mut read_config: impl FnMut(&Path) -> std::io::Result<String>,
) -> bool {
    fn rebinds(table: &toml::Table) -> bool {
        table.get("tui").is_some_and(|tui| tui.get("keymap").is_some())
            || table.contains_key("project_root_markers")
            || table.get("profiles").and_then(toml::Value::as_table).is_some_and(|profiles| profiles.values().filter_map(toml::Value::as_table).any(rebinds))
    }
    let loaded;
    let account = match account {
        Some(account) => account,
        None => {
            loaded = CodexAccount::from_file(read_config(&codex_home.join("config.toml")));
            &loaded
        }
    };
    let mut file_allows = |path: &Path| {
        match read_config(path) {
            Ok(text) => text.parse::<toml::Table>().is_ok_and(|table| !rebinds(&table)),
            Err(err) => err.kind() == std::io::ErrorKind::NotFound,
        }
    };

    let profile_keys_are_default = codex_profile_name(&manifest.flags, account.table())
        .is_none_or(|name| name.bytes().all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_')) && file_allows(&codex_home.join(format!("{name}.config.toml"))));
    if matches!(account, CodexAccount::Unreadable(_))
        || account.table().is_some_and(rebinds)
        || !profile_keys_are_default
        || codex_own_keys(&manifest.flags).iter().map(String::as_str)
            .chain(manifest.flags.iter().take_while(|flag| *flag != "--").filter_map(|flag| flag.strip_prefix("-c=")?.split_once('=').map(|(name, _)| name.trim())))
            .any(|key| key.starts_with("profiles") || key.starts_with("tui") || key == "project_root_markers")
        || manifest.flags.iter().take_while(|flag| *flag != "--").any(|flag| flag.starts_with("-C") || flag == "--cd" || flag.starts_with("--cd=") || flag == "--remote" || flag.starts_with("--remote="))
        || !file_allows(system_config)
    {
        return false;
    }
    // Codex loads project settings from its nearest project root through its cwd.
    let cwd = Path::new(&manifest.cwd);
    let root = cwd.ancestors().find(|dir| {
        let git = dir.join(".git");
        git.is_file() || git.join("HEAD").is_file()
    }).unwrap_or(cwd);
    cwd.ancestors().take_while(|dir| dir.starts_with(root)).all(|dir| file_allows(&dir.join(".codex/config.toml")))
}

/// Codex's own approval policy where nothing says otherwise, outside its auto mode.
pub const CODEX_DEFAULT_APPROVAL: &str = "on-request";

/// The profile Codex runs under: the one `flags` name (`-p`, `--profile`), else the
/// account's `profile`.
fn codex_profile_name<'a>(flags: &'a [String], account: Option<&'a toml::Table>) -> Option<&'a str> {
    let mut given = None;
    let mut it = flags.iter().take_while(|f| *f != "--");
    while let Some(flag) = it.next() {
        if flag == "-p" || flag == "--profile" {
            given = it.next().map(String::as_str);
        } else if let Some(name) = flag.strip_prefix("--profile=") {
            given = Some(name);
        }
    }
    given.or_else(|| account?.get("profile")?.as_str())
}

/// [`CodexPermissions`] of `manifest`: no sandbox, or a person's; and what the account's
/// settings say of the rest (its profile's, then its own), Codex's own defaults where they
/// say nothing; with the words for a start's notice where the account's settings couldn't be
/// read, or name a profile they don't hold, and its defaults were passed instead. None with
/// Full Permissions (Codex's bypass, which has no sandbox to pass).
pub fn codex_permissions(manifest: &AgentManifest, account: &CodexAccount) -> Option<(CodexPermissions, Option<String>)> {
    if manifest.policy.full_permissions {
        return None;
    }
    let profile_name = codex_profile_name(&manifest.flags, account.table());
    let profile = profile_name.and_then(|name| account.table()?.get("profiles")?.get(name)?.as_table());
    let why = match account {
        CodexAccount::Unreadable(how) => Some(format!("the account’s Codex settings {how}")),
        _ if profile_name.is_some() && profile.is_none() => Some("the account’s Codex settings hold no profile of the name it runs under".to_owned()),
        _ => None,
    };
    // (Where they can't be read whole, or its profile isn't there, none of them: Codex's own
    // defaults alone, never half of what they might have said.)
    let account = if why.is_some() { None } else { account.table() };
    let at = |path: &[&str]| -> Option<&toml::Value> {
        profile.into_iter().chain(account).find_map(|table| {
            let (last, ahead) = path.split_last()?;
            let mut t = table;
            for key in ahead {
                t = t.get(*key)?.as_table()?;
            }
            t.get(*last)
        })
    };
    let given = |path: &[&str], default: toml::Value| at(path).cloned().unwrap_or(default);
    // (In auto mode its own three settings say its sandbox and its approvals, and nothing
    // here is passed beside them.)
    let auto = auto_mode(manifest).is_some();
    let stands = codex_sandbox_of(manifest);
    Some((
        CodexPermissions {
            sandbox: (!auto || manifest.policy.keep_reviewer).then(|| stands.clone().unwrap_or_else(|| CODEX_NO_SANDBOX.to_owned()).into()),
            approval: (!auto).then(|| given(&["approval_policy"], CODEX_DEFAULT_APPROVAL.into())),
            network_access: stands.is_some().then(|| given(&["sandbox_workspace_write", "network_access"], false.into())),
            writable_roots: stands.is_some().then(|| given(&["sandbox_workspace_write", "writable_roots"], toml::Value::Array(Vec::new()))),
            ignore_default_excludes: given(&["shell_environment_policy", "ignore_default_excludes"], false.into()),
        },
        why,
    ))
}

/// The names of the account's own MCP servers, in its Codex `config.toml`.
pub fn codex_account_servers(account: Option<&toml::Table>) -> Vec<String> {
    account.and_then(|t| t.get("mcp_servers")).and_then(toml::Value::as_table).map(|t| t.keys().cloned().collect()).unwrap_or_default()
}

/// What a Codex start gives Codex of its own by `-c` ([`codex_settings`]).
#[derive(Clone, Debug, Default)]
pub struct CodexStart<'a> {
    pub effort: Option<Effort>,
    /// The agent's rules, as its developer instructions, where [`codex_rules`] says they are
    /// passed (`hooks::agent_rules`).
    pub rules: Option<&'a str>,
    /// The agent's own folder, trusted for this run alone, whatever its settings bring: its
    /// start's line says what they run (ARMADA-HOST-21, R1).
    pub trust: Option<&'a str>,
    /// Its permissions ([`codex_permissions`]).
    pub permissions: Option<CodexPermissions>,
    /// The account's MCP servers, its apps and its plugins turned off (the agent's
    /// connectors off, item 36): the servers' names.
    pub servers_off: Option<Vec<String>>,
    /// Olo Agent Armada's hooks, run as this command with the event's name after it: given
    /// where its program takes `--dangerously-bypass-hook-trust`, which the start passes
    /// with them (H1, `codex_flag`), so Codex runs them from its first start unreviewed.
    pub hooks: Option<&'a str>,
}

/// Codex's hooks as Olo Agent Armada would give them, each event's command's time in
/// seconds: a person's answer to a box ([`PermissionRequest`]) takes minutes (one held
/// 105 s, seen, 0.174), the rest are reports.
pub const CODEX_HOOK_EVENTS: &[(&str, u32)] = &[("SessionStart", 5), ("UserPromptSubmit", 5), ("PermissionRequest", 600), ("Stop", 5), ("PostCompact", 5)];

/// Key Codex reads for its startup update check.
const CODEX_UPDATE_CHECK: &str = "check_for_update_on_startup";

/// Codex's `-c` settings for a start, each a `KEY=VALUE` to follow a `-c`, to go after its
/// manifest's flags (`own`): the one list of what the daemon gives Codex by `-c`. A key its
/// manifest's flags set themselves (`-c KEY=…`, or `--sandbox`, `--ask-for-approval` and
/// the like for its sandbox and approvals) is theirs, and the daemon's is left out; but
/// the account's servers, apps and plugins are turned off after them whatever they say
/// (`features.apps=false`, `features.plugins=false`, and each server by name as a table:
/// an empty `mcp_servers={}` merges into the account's and turns none off. Proven, 0.174).
///
/// Any `-c` runs Codex "embedded", without its shared background server ("command-line
/// configuration overrides (-c, --enable, --disable, or --search) requires embedded mode",
/// its warning); every start passes `--no-daemon` besides. Seen, 0.174.
pub fn codex_settings(start: &CodexStart<'_>, own: &[String]) -> Vec<String> {
    let own_keys = codex_own_keys(own);
    let own_flag = |flags: &[&str]| own.iter().take_while(|f| *f != "--").any(|f| flags.iter().any(|g| f == g || f.starts_with(&format!("{g}="))));
    let theirs = |key: &str| own_keys.iter().any(|k| k == key || k.starts_with(&format!("{key}.")) || key.starts_with(&format!("{k}.")));
    let mut ours: Vec<(String, String)> = Vec::new();
    if let Some(eff) = start.effort {
        ours.push(("model_reasoning_effort".into(), toml_string(eff.as_str())));
    }
    if let Some(rules) = start.rules {
        ours.push(("developer_instructions".into(), toml_string(rules)));
    }
    if let Some(p) = &start.permissions {
        // (A person's flag that names both, `--approve-for-me`'s by a preset of its own.)
        const BOTH: [&str; 4] = ["--full-auto", "--dangerously-bypass-approvals-and-sandbox", "--yolo", "--approve-for-me"];
        if let Some(sandbox) = &p.sandbox
            && !own_flag(&[&["-s", "--sandbox"][..], &BOTH[..]].concat())
        {
            ours.push(("sandbox_mode".into(), toml_value(sandbox)));
        }
        if let Some(approval) = &p.approval
            && !own_flag(&[&["-a", "--ask-for-approval"][..], &BOTH[..]].concat())
        {
            ours.push(("approval_policy".into(), toml_value(approval)));
        }
        // (A person's sandbox pinned: its network and the folders it writes.)
        for (key, value) in [("sandbox_workspace_write.network_access", &p.network_access), ("sandbox_workspace_write.writable_roots", &p.writable_roots)] {
            if let Some(value) = value {
                ours.push((key.into(), toml_value(value)));
            }
        }
        ours.push(("shell_environment_policy.ignore_default_excludes".into(), toml_value(&p.ignore_default_excludes)));
    }
    // (Its folder trusted by a table, the one form that names a path holding a dot: the
    // dotted key splits it at each. Nothing about trust is written. Seen, 0.174.)
    if let Some(cwd) = start.trust {
        ours.push(("projects".into(), format!("{{{}={{trust_level=\"trusted\"}}}}", toml_string(cwd))));
    }
    if let Some(cmd) = start.hooks {
        for (event, secs) in CODEX_HOOK_EVENTS {
            ours.push((format!("hooks.{event}"), format!("[{{hooks=[{{type=\"command\",command={},timeout={secs}}}]}}]", toml_string(&format!("{cmd} {event}")))));
        }
    }
    let mut out: Vec<String> = ours.into_iter().filter(|(key, _)| !theirs(key)).map(|(key, value)| format!("{key}={value}")).collect();
    if let Some(names) = &start.servers_off {
        out.extend(["features.apps=false".to_owned(), "features.plugins=false".to_owned()]);
        let off: Vec<String> = names.iter().map(|name| format!("{}={{enabled=false}}", toml_string(name))).collect();
        if !off.is_empty() {
            out.push(format!("mcp_servers={{{}}}", off.join(",")));
        }
    }
    // An update would replace the program every project uses. Put this
    // last even when the manifest asks Codex to check for updates.
    out.push(format!("{CODEX_UPDATE_CHECK}=false"));
    out
}

pub fn codex_flags_set_update_check(flags: &[String]) -> bool {
    // Codex also accepts an equals sign after the short option. Recognize
    // that spelling here without changing which permission flags win.
    codex_own_keys(flags).iter().any(|key| key == CODEX_UPDATE_CHECK)
        || flags.iter().take_while(|f| *f != "--").any(|f| {
            f.strip_prefix("-c=").and_then(|s| s.split_once('=')).is_some_and(|(key, _)| key.trim() == CODEX_UPDATE_CHECK)
        })
}

/// The keys a Codex manifest's own flags set by `-c` (`-c KEY=…`, `-cKEY=…`, `--config
/// KEY=…`, `--config=KEY=…`), up to a `--`.
fn codex_own_keys(flags: &[String]) -> Vec<String> {
    let mut keys = Vec::new();
    let mut it = flags.iter();
    while let Some(f) = it.next() {
        if f == "--" {
            break;
        }
        let setting = if f == "-c" || f == "--config" {
            it.next().map(String::as_str)
        } else {
            f.strip_prefix("--config=").or_else(|| f.strip_prefix("-c").filter(|_| !f.starts_with("--")))
        };
        if let Some((key, _)) = setting.and_then(|s| s.split_once('=')) {
            keys.push(key.trim().to_owned());
        }
    }
    keys
}

/// `value` as Codex reads a `-c` value, as it stands whatever its kind: words, and lists of
/// them, as [`toml_string`] writes them; a table inline.
fn toml_value(value: &toml::Value) -> String {
    match value {
        toml::Value::String(text) => toml_string(text),
        toml::Value::Array(items) => format!("[{}]", items.iter().map(toml_value).collect::<Vec<_>>().join(",")),
        other => other.to_string(),
    }
}

/// `text` as a TOML basic string, as Codex reads a `-c` value: quotes, backslashes and
/// control characters escaped, the rest as it is.
fn toml_string(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 2);
    out.push('"');
    for c in text.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\t' => out.push_str("\\t"),
            '\r' => out.push_str("\\r"),
            c if c.is_control() => out.push_str(&format!("\\u{:04X}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// Build the launch command argv for an agent manifest, optionally assigning a
/// daemon-chosen `fresh_session_id` (for Claude `--session-id`) when starting fresh.
pub fn build_spawn_argv_with_fresh(manifest: &AgentManifest, resume_id: Option<&str>, fresh_session_id: Option<&str>) -> Vec<String> {
    build_spawn_argv_given(manifest, resume_id, fresh_session_id, RulesArg::None)
}

/// What a start gives its harness of the agent's rules (`hooks::agent_rules`) on its
/// command line. Each harness has its own way, and none spends a turn on them: Claude
/// Code's `SessionStart` hook says them, and nothing goes on its command line; Pi has no
/// way, and is given them with the first message the daemon types (as a harness is whose
/// way can't be used: a Claude Code with no hooks, a Codex conversation begun otherwise).
/// Codex's go as its developer instructions among its settings ([`CodexStart::rules`]),
/// which come after its manifest's flags.
#[derive(Clone, Copy, Debug)]
pub enum RulesArg<'a> {
    None,
    /// Antigravity: the daemon's rules folder of the agent's, holding them as `AGENTS.md`,
    /// added to its workspace (`--add-dir`), whose `AGENTS.md` it reads at every start, a
    /// resume's too. (It asks nothing of a folder added so, and doesn't trust it for good:
    /// it is workspace for this run alone. Seen, 1.5.26.)
    Folder(&'a Path),
}

/// How a Codex start gives the agent its rules ([`codex_rules`]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CodexRules {
    /// Its rules passed as its developer instructions.
    pub passed: bool,
    /// What its record keeps after it ([`SessionLineage::begun_with_rules`]).
    pub mark: Option<String>,
    /// Its rules go with the first message the daemon types in this run.
    pub by_message: bool,
}

/// How a Codex start gives the agent `rules`, by whether it resumes a conversation and how
/// that began (`mark`, its record's). One rule for the whole of a conversation's life:
/// - begun now: its rules passed as developer instructions, in its first request, and the
///   SHA-256 of that setting as passed kept as its mark;
/// - begun so (marked): resumed with them passed again, as it began (Codex rebuilds a
///   resumed conversation's first context from its record, and gives it no new
///   instructions: seen, 0.174, on the mock). Where its mark isn't the rules' of now (they
///   changed in an update since), these go with its first message too;
/// - begun otherwise (before ARMADA-HOST-15 C, by a person, imported, or named by its
///   manifest): resumed without them, which it would take nothing of, and given them with
///   its first message.
///
/// Where its own flags set its developer instructions (`own`, [`codex_flags_instruct`]),
/// which are theirs ([`codex_settings`] gives none for a key its flags set), or the account's
/// settings do ([`codex_account_instructs`]), which a `-c` of the daemon's would replace:
/// none passed, none marked, and its rules with its first message, whatever its
/// conversation.
pub fn codex_rules(rules: &str, resuming: bool, mark: Option<&str>, own: bool) -> CodexRules {
    if own {
        return CodexRules { passed: false, mark: None, by_message: true };
    }
    let now = codex_rules_mark(rules);
    match (resuming, mark) {
        (false, _) => CodexRules { passed: true, mark: Some(now), by_message: false },
        (true, Some(began)) => CodexRules { passed: true, mark: Some(began.to_owned()), by_message: began != now },
        (true, None) => CodexRules { passed: false, mark: None, by_message: true },
    }
}

/// Whether a Codex manifest's own flags set its developer instructions (`-c
/// developer_instructions=…`, `--config=…`, `-cdeveloper_instructions=…`): a person's own,
/// which the daemon's settings leave as theirs.
pub fn codex_flags_instruct(manifest: &AgentManifest) -> bool {
    manifest.cli == CliKind::Codex
        && manifest.flags.iter().any(|f| {
            let setting = f.strip_prefix("--config=").or_else(|| f.strip_prefix("-c")).unwrap_or(f).trim_start();
            setting.strip_prefix("developer_instructions").is_some_and(|rest| rest.trim_start().starts_with('='))
        })
}

/// Whether the account's Codex settings give its developer instructions: its `config.toml`,
/// or the profile it runs under (`-p`, else its `profile`), sets `developer_instructions`.
/// Codex takes a `-c` over its file, so the daemon's would stand in place of the person's
/// own; the agent's rules go with its first message instead (the lead's review of C2). Only
/// whether the key is there is read, never its value. Settings that can't be read say
/// nothing (Codex can't start on them either).
pub fn codex_account_instructs(manifest: &AgentManifest, account: &CodexAccount) -> bool {
    let Some(table) = account.table() else { return false };
    let profile = codex_profile_name(&manifest.flags, Some(table)).and_then(|name| table.get("profiles")?.get(name)?.as_table());
    profile.into_iter().chain([table]).any(|t| t.contains_key("developer_instructions"))
}

/// The mark of `rules` passed to Codex: the SHA-256 of their setting exactly as passed.
fn codex_rules_mark(rules: &str) -> String {
    use sha2::Digest as _;
    let setting = format!("developer_instructions={}", toml_string(rules));
    sha2::Sha256::digest(setting.as_bytes()).iter().map(|b| format!("{b:02x}")).collect()
}

/// [`build_spawn_argv_with_fresh`], with the agent's rules given on its command line as
/// `rules` says.
pub fn build_spawn_argv_given(manifest: &AgentManifest, resume_id: Option<&str>, fresh_session_id: Option<&str>, rules: RulesArg<'_>) -> Vec<String> {
    let mut argv = Vec::new();
    match manifest.cli {
        CliKind::Claude => {
            argv.push("claude".into());
            if manifest.policy.full_permissions {
                argv.push("--dangerously-skip-permissions".into());
            }
            argv.extend(auto_mode(manifest).unwrap_or_default().iter().map(|f| (*f).to_owned()));
            if let Some(m) = given_model(manifest) {
                argv.extend(["--model".into(), m.to_owned()]);
            }
            if let Some(eff) = manifest.effort {
                argv.extend(["--effort".into(), eff.as_str().to_owned()]);
            }
            if let Some(id) = resume_id {
                argv.extend(["--resume".into(), id.to_owned()]);
            } else if let Some(sid) = fresh_session_id {
                argv.extend(["--session-id".into(), sid.to_owned()]);
            }
            if !manifest.policy.deny_tools.is_empty() {
                argv.extend(["--disallowedTools".into(), manifest.policy.deny_tools.join(",")]);
            }
            argv.extend(manifest.flags.iter().cloned());
        }
        CliKind::Codex => {
            argv.push("codex".into());
            if let Some(id) = resume_id {
                argv.extend(["resume".into(), id.to_owned()]);
            }
            // (Never on the account's shared background server: one of its own, ending
            // with its screen. Its settings, its sandbox and its effort among them, are
            // [`codex_settings`]'s, after its manifest's flags.)
            argv.push("--no-daemon".into());
            if manifest.policy.ask_person && !manifest.policy.full_permissions && !flags_name_a_mode(manifest.cli, &manifest.flags) {
                argv.extend(["-c".into(), "approvals_reviewer=\"user\"".into(), "-a".into(), "on-request".into()]);
            }
            if manifest.policy.full_permissions {
                argv.push("--dangerously-bypass-approvals-and-sandbox".into());
            }
            argv.extend(auto_mode(manifest).unwrap_or_default().iter().map(|f| (*f).to_owned()));
            if let Some(m) = given_model(manifest) {
                argv.extend(["-m".into(), m.to_owned()]);
            }
            argv.extend(manifest.flags.iter().cloned());
        }
        CliKind::Antigravity => {
            argv.push("agy".into());
            if manifest.policy.full_permissions {
                argv.push("--dangerously-skip-permissions".into());
            }
            argv.extend(auto_mode(manifest).unwrap_or_default().iter().map(|f| (*f).to_owned()));
            if let Some(id) = resume_id {
                argv.extend(["--resume".into(), id.to_owned()]);
            }
            if let Some(m) = given_model(manifest) {
                argv.extend(["--model".into(), m.to_owned()]);
            }
            if let Some(eff) = manifest.effort {
                argv.extend(["--effort".into(), eff.as_str().to_owned()]);
            }
            if let RulesArg::Folder(folder) = rules {
                argv.extend(["--add-dir".into(), folder.to_string_lossy().into_owned()]);
            }
            argv.extend(manifest.flags.iter().cloned());
        }
        CliKind::Pi => {
            argv.push("pi".into());
            if (manifest.policy.full_permissions || manifest.policy.trust_project) && !manifest.flags.iter().any(|flag| flag == "--approve") {
                argv.push("--approve".into());
            }
            if let Some(id) = resume_id.or(fresh_session_id) {
                argv.extend(["--session-id".into(), id.to_owned()]);
            }
            if let Some(m) = given_model(manifest) {
                argv.extend(["--model".into(), m.to_owned()]);
            }
            if let Some(eff) = manifest.effort {
                argv.extend(["--thinking".into(), eff.as_str().to_owned()]);
            }
            if !manifest.policy.deny_tools.is_empty() {
                argv.extend(["--exclude-tools".into(), manifest.policy.deny_tools.join(",")]);
            }
            argv.extend(manifest.flags.iter().cloned());
        }
        CliKind::Command => {
            if manifest.flags.is_empty() {
                // (No command given is a terminal: the account's own shell, as a login has it.)
                argv.extend([login_shell(), "-l".into()]);
            } else {
                argv.extend(manifest.flags.iter().cloned());
            }
        }
    }
    argv
}

/// Encode a project working folder path the way Claude Code names `~/.claude/projects/<dir>`.
pub fn claude_project_key(cwd: &str) -> String {
    cwd.chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '-' }).collect()
}

/// Inspect a harness's real on-disk store for `conversation_id`, where the agent's harness
/// keeps it (`store`: Codex's in its own `CODEX_HOME` where the agent has one). Nothing of
/// the record is read: where it is, its size and when it was written (a conversation of
/// 485 MB was read whole two or three times at each start and turn's end to count its
/// lines, 2026-12-08).
pub fn probe_conversation(cli: CliKind, store: &Store, cwd: &str, conversation_id: &str) -> ConversationProbe {
    let mut probe = ConversationProbe { conversation_id: conversation_id.to_owned(), ..Default::default() };
    let take = |probe: &mut ConversationProbe, p: PathBuf| {
        probe.found = true;
        probe.mtime_ms = file_mtime_ms(&p);
        probe.bytes = fs::metadata(&p).map(|m| m.len()).unwrap_or(0);
        probe.transcript_path = Some(p);
    };
    match cli {
        CliKind::Claude => {
            let p = store.claude_transcript(cwd, conversation_id);
            if p.is_file() {
                take(&mut probe, p);
            }
        }
        CliKind::Codex => {
            if let Some(p) = find_file_containing(&store.codex_sessions(), conversation_id, "jsonl") {
                take(&mut probe, p);
            }
        }
        CliKind::Antigravity => {
            let db_path = store.agy_db(conversation_id);
            let log_path = store.agy_log(conversation_id);
            let log_bytes = fs::metadata(&log_path).map(|m| m.len()).unwrap_or(0);
            if db_path.is_file() {
                let log = log_path.is_file();
                take(&mut probe, if log { log_path.clone() } else { db_path.clone() });
                probe.mtime_ms = file_mtime_ms(&db_path).max(file_mtime_ms(&log_path));
                probe.bytes = fs::metadata(&db_path).map(|m| m.len()).unwrap_or(0) + log_bytes;
            } else if log_path.is_file() {
                take(&mut probe, log_path);
            }
        }
        CliKind::Pi => {
            if let Some(path) = crate::conversations::pi_record(store, conversation_id) {
                take(&mut probe, path);
            }
        }
        CliKind::Command => {}
    }
    probe
}

/// Where Claude Code keeps conversation `id` of an agent working in `cwd`, under `home`.
pub fn claude_transcript(home: &Path, cwd: &str, id: &str) -> PathBuf {
    home.join(".claude/projects").join(claude_project_key(cwd)).join(format!("{id}.jsonl"))
}

/// Stage 1 of two-stage verified resume: check that the harness actually loaded the
/// recorded conversation (either screen/banner confirms it or the store file exists
/// and no newer unintended conversation replaced it).
pub fn verify_resume_stage1_loaded(cli: CliKind, store: &Store, cwd: &str, expected_id: &str, screen_text: &str) -> Result<ConversationProbe, String> {
    let probe = probe_conversation(cli, store, cwd, expected_id);
    if !probe.found && cli != CliKind::Command {
        let under = if cli == CliKind::Codex { &store.codex } else { &store.home };
        return Err(format!("recorded conversation `{expected_id}` not found in {} store under {}", cli.as_str(), under.display()));
    }
    // Antigravity/Claude startup banners that explicitly signal a brand-new empty conversation.
    let lower = screen_text.to_ascii_lowercase();
    if lower.contains("conversation not found") || lower.contains("starting new conversation") {
        return Err(format!("harness failed to load `{expected_id}` and opened a new conversation"));
    }
    Ok(probe)
}

/// What a resume of `expected_id` is proven by where its harness says nothing of the
/// conversation it is in (Pi; Claude Code without the daemon's hooks): after its first turn,
/// that record is there and has grown past `before_bytes` (one look at its size). A
/// harness with a word of its own is proven by that word alone (ARMADA-HOST-20): Claude
/// Code's `SessionStart`, the conversation Codex's or Antigravity's run holds open.
#[allow(clippy::result_large_err)]
pub fn verify_resume_wrote(cli: CliKind, store: &Store, cwd: &str, expected_id: &str, before_bytes: u64) -> Result<ConversationProbe, AgentState> {
    let after = probe_conversation(cli, store, cwd, expected_id);
    if !after.found {
        return Err(AgentState::ResumeMismatch { expected: expected_id.to_owned(), actual: "missing_after_turn".into() });
    }
    if after.bytes <= before_bytes {
        return Err(AgentState::ResumeMismatch { expected: format!("{expected_id} (written past {before_bytes} bytes)"), actual: format!("not written by its first turn ({} bytes)", after.bytes) });
    }
    Ok(after)
}

/// What became of a conversation's backup as a start resumed it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Backup {
    /// Nothing to back up: its record isn't there.
    Nothing,
    /// A copy that shares its blocks (the file system's clone): made at no cost.
    Cloned(PathBuf),
    /// A copy, byte for byte: it was small enough.
    Copied(PathBuf),
    /// None made: its file system can't clone it, and it is larger than [`BACKUP_COPY_MAX`].
    TooLarge(u64),
}

/// The largest record copied byte for byte where its file system can't clone it.
pub const BACKUP_COPY_MAX: u64 = 64 << 20;

/// How many backups of a conversation are kept: the newest.
pub const BACKUPS_KEPT: usize = 2;

/// Backs up a harness conversation's record into `backup_dir/CLI-ID/` before it is resumed:
/// a clone where its file system makes one (btrfs, XFS), else a copy up to
/// [`BACKUP_COPY_MAX`], else none (said). The newest [`BACKUPS_KEPT`] of it are kept there;
/// what was kept before (`backup_dir`'s own files, from older builds) is left as it is.
pub fn backup_conversation(cli: CliKind, store: &Store, cwd: &str, conversation_id: &str, backup_dir: &Path) -> std::io::Result<Backup> {
    let probe = probe_conversation(cli, store, cwd, conversation_id);
    let Some(src) = probe.transcript_path else { return Ok(Backup::Nothing) };
    let folder = backup_dir.join(format!("{}-{}", cli.as_str(), conversation_id));
    fs::create_dir_all(&folder)?;
    let mut at = now_ms();
    while folder.join(format!("{at}.bak")).exists() {
        at += 1;
    }
    let dst = folder.join(format!("{at}.bak"));
    let made = match clone_file(&src, &dst) {
        Ok(()) => Backup::Cloned(dst),
        Err(_) => {
            let _ = fs::remove_file(&dst);
            let size = fs::metadata(&src)?.len();
            if size > BACKUP_COPY_MAX {
                return Ok(Backup::TooLarge(size));
            }
            fs::copy(&src, &dst)?;
            Backup::Copied(dst)
        }
    };
    let mut kept: Vec<PathBuf> = fs::read_dir(&folder)?.flatten().map(|e| e.path()).filter(|p| p.extension().is_some_and(|x| x == "bak")).collect();
    // (By the time in their names: the newest last.)
    kept.sort_by_key(|p| p.file_stem().and_then(|n| n.to_str()).and_then(|n| n.parse::<i64>().ok()).unwrap_or(0));
    for old in kept.iter().take(kept.len().saturating_sub(BACKUPS_KEPT)) {
        let _ = fs::remove_file(old);
    }
    Ok(made)
}

/// `dst` made as a clone of `src` (`FICLONE`): its blocks shared, nothing copied. Fails
/// where the file system has no clones, or `src` and `dst` are on two.
fn clone_file(src: &Path, dst: &Path) -> std::io::Result<()> {
    use std::os::fd::AsRawFd;
    use std::os::unix::fs::OpenOptionsExt;
    // (`_IOW(0x94, 9, int)`.)
    const FICLONE: libc::c_ulong = 0x4004_9409;
    let from = crate::conversations::open_quietly(src)?;
    let to = fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(dst)?;
    // SAFETY: both descriptors are open files of ours for the length of the call.
    if unsafe { libc::ioctl(to.as_raw_fd(), FICLONE as _, from.as_raw_fd()) } != 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(())
}

/// A conversation imported ([`import_session`]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Imported {
    pub conversation_id: String,
    /// Its record where the agent's harness finds it.
    pub transcript_path: PathBuf,
    /// The record was already where the agent's harness finds it, the same file: nothing
    /// was read or written, only the agent's record is pointed at it.
    pub same_file: bool,
}

/// Brings a conversation of `cli`'s from `source_home` (begun in `source_cwd`) to where an
/// agent of `target` working in `target_cwd` finds it, its home and folder rewritten in it.
///
/// No conversation file of a harness is changed: where the source is already where the
/// agent finds it (the same file, by its path or its device and inode) nothing is read or
/// written (a record of 478 MB was read into memory whole and written back over itself,
/// 2026-12-08), and that is refused where its folder would have to be rewritten. Where it
/// isn't, its record is written line by line beside where it goes and put there whole, by a
/// name of its own made only if still free: a record of that id already there, another
/// file, is refused and left as it is, never replaced.
pub fn import_session(cli: CliKind, source_home: &Path, target: &Store, conversation_id: &str, source_cwd: &str, target_cwd: &str) -> Result<Imported, String> {
    let src_home_s = source_home.to_string_lossy().to_string();
    let dst_home_s = target.home.to_string_lossy().to_string();
    let rewrite = |line: &str| line.replace(source_cwd, target_cwd).replace(&src_home_s, &dst_home_s);
    let moved = source_cwd != target_cwd || src_home_s != dst_home_s;
    let imported = |path: PathBuf, same_file: bool| Imported { conversation_id: conversation_id.to_owned(), transcript_path: path, same_file };
    match cli {
        CliKind::Claude => {
            let src_file = claude_transcript(source_home, source_cwd, conversation_id);
            if !src_file.is_file() {
                return Err(format!("source Claude transcript not found: {}", src_file.display()));
            }
            let dst_file = target.claude_transcript(target_cwd, conversation_id);
            if same_file(&src_file, &dst_file) {
                return if moved { Err(same_file_moved(&src_file)) } else { Ok(imported(dst_file, true)) };
            }
            copy_rewritten(&src_file, &dst_file, rewrite)?;
            Ok(imported(dst_file, false))
        }
        CliKind::Codex => {
            let src_root = source_home.join(".codex/sessions");
            let src_file = find_file_containing(&src_root, conversation_id, "jsonl").ok_or_else(|| format!("source Codex session `{conversation_id}` not found under {}", source_home.display()))?;
            let rel = src_file.strip_prefix(&src_root).map_err(|e| e.to_string())?;
            let dst_file = target.codex_sessions().join(rel);
            if same_file(&src_file, &dst_file) {
                return if moved { Err(same_file_moved(&src_file)) } else { Ok(imported(dst_file, true)) };
            }
            copy_rewritten(&src_file, &dst_file, rewrite)?;
            Ok(imported(dst_file, false))
        }
        CliKind::Antigravity => {
            let src_db = source_home.join(".gemini/antigravity-cli/conversations").join(format!("{conversation_id}.db"));
            if !src_db.is_file() {
                return Err(format!("source Antigravity DB not found: {}", src_db.display()));
            }
            let dst_db = target.agy_db(conversation_id);
            if same_file(&src_db, &dst_db) {
                // (Its database names its folder within it: never rewritten in place.)
                return if moved { Err(same_file_moved(&src_db)) } else { Ok(imported(dst_db, true)) };
            }
            if dst_db.exists() {
                return Err(already_there(&dst_db));
            }
            let dst_dir = dst_db.parent().ok_or("no folder for its database")?;
            fs::create_dir_all(dst_dir).map_err(|e| e.to_string())?;
            let part = beside(&dst_db);
            // (A clean copy of the database, its WAL's pages in it, from a copy of the
            // source's: nothing of theirs is written, `read_agy_db`.)
            let copied = crate::conversations::read_agy_db(&src_db, &target.scratch, |src_conn| {
                let mut dst_conn = Connection::open(&part)?;
                rusqlite::backup::Backup::new(src_conn, &mut dst_conn)?.run_to_completion(100, std::time::Duration::from_millis(5), None)
            });
            if let Err(why) = copied.and_then(|()| put_in_place(&part, &dst_db)) {
                let _ = fs::remove_file(&part);
                return Err(why);
            }
            let src_log = source_home.join(".gemini/antigravity-cli/brain").join(conversation_id).join(".system_generated/logs/transcript.jsonl");
            if src_log.is_file() {
                let _ = copy_rewritten(&src_log, &target.agy_log(conversation_id), |line: &str| line.to_owned());
            }
            Ok(imported(dst_db, false))
        }
        CliKind::Pi => {
            let src_roots = [source_home.join(".pi/agent/sessions"), source_home.join(".pi/sessions")];
            let src_file = src_roots
                .iter()
                .find_map(|r| find_file_containing(r, conversation_id, "jsonl"))
                .ok_or_else(|| format!("source Pi session `{conversation_id}` not found under {}", source_home.display()))?;
            let fname = src_file.file_name().ok_or("invalid Pi session filename")?;
            let dst_file = target.home.join(".pi/agent/sessions").join(fname);
            if same_file(&src_file, &dst_file) {
                return if moved { Err(same_file_moved(&src_file)) } else { Ok(imported(dst_file, true)) };
            }
            copy_rewritten(&src_file, &dst_file, rewrite)?;
            Ok(imported(dst_file, false))
        }
        CliKind::Command => Err("session import not applicable to plain command".into()),
    }
}

/// Whether `a` and `b` are one file: the same path, or the same device and inode.
fn same_file(a: &Path, b: &Path) -> bool {
    use std::os::unix::fs::MetadataExt;
    a == b || matches!((fs::metadata(a), fs::metadata(b)), (Ok(x), Ok(y)) if x.dev() == y.dev() && x.ino() == y.ino())
}

fn same_file_moved(record: &Path) -> String {
    format!(
        "{} is already where the agent's harness finds it, and its home or folder would have to be rewritten in it: the harness's own record is never changed. Start the agent in the folder the conversation was begun in, or import it from another home",
        record.display()
    )
}

fn already_there(record: &Path) -> String {
    format!("{} is there already, another file: it is left as it is, never replaced. Choose it with `oa session use` where it is the one meant", record.display())
}

/// A name beside `dst` for what is written before it is put in place, made only by this.
fn beside(dst: &Path) -> PathBuf {
    let name = dst.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    dst.with_file_name(format!(".{name}.olo-import-{}", new_id()))
}

/// `part` put at `dst` only where nothing is there (a link made only if `dst` is free), and
/// its name beside it taken away.
fn put_in_place(part: &Path, dst: &Path) -> Result<(), String> {
    let linked = fs::hard_link(part, dst).map_err(|e| if e.kind() == std::io::ErrorKind::AlreadyExists { already_there(dst) } else { e.to_string() });
    let _ = fs::remove_file(part);
    linked
}

/// `src` written to `dst` line by line, each line as `rewrite` makes it (memory for one line
/// at a time, whatever the record's size), synced, and put in place whole: never over a
/// file there ([`put_in_place`]).
fn copy_rewritten(src: &Path, dst: &Path, rewrite: impl Fn(&str) -> String) -> Result<(), String> {
    use std::io::{BufRead, Write};
    use std::os::unix::fs::OpenOptionsExt;
    if dst.exists() {
        return Err(already_there(dst));
    }
    if let Some(dir) = dst.parent() {
        fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    }
    let part = beside(dst);
    let written = (|| -> std::io::Result<()> {
        let mut from = std::io::BufReader::new(crate::conversations::open_quietly(src)?);
        let mut to = std::io::BufWriter::new(fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(&part)?);
        let mut line = Vec::new();
        loop {
            line.clear();
            if from.read_until(b'\n', &mut line)? == 0 {
                break;
            }
            match std::str::from_utf8(&line) {
                Ok(text) => to.write_all(rewrite(text).as_bytes())?,
                Err(_) => to.write_all(&line)?,
            }
        }
        to.into_inner().map_err(|e| e.into_error())?.sync_all()
    })();
    if let Err(e) = written {
        let _ = fs::remove_file(&part);
        return Err(e.to_string());
    }
    put_in_place(&part, dst)
}

/// Where a turn's words were read from: its harness's record of its turns.
pub const FROM_RECORD: &str = "record";
/// Where a turn's words were read from: its screen's last lines (a harness whose record
/// isn't read, or one whose record had no words of the turn when it was told).
pub const FROM_SCREEN: &str = "screen";

/// Extracted assistant text along with whether the transcript marks the turn
/// complete (`end_turn` / no pending `tool_use` block) versus a mid-turn
/// `tool_use` progress message whose final `end_turn` line may flush moments later.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExtractedMessage {
    pub text: String,
    pub is_final_turn: bool,
    /// Read from its harness's record of its turns; else from the screen's last lines.
    pub from_record: bool,
}

impl ExtractedMessage {
    /// Where the words were read from, as a wait says it.
    pub fn from(&self) -> &'static str {
        if self.from_record { FROM_RECORD } else { FROM_SCREEN }
    }
}

/// How many characters of a turn's last words an agent's record and its events keep, and
/// every push and list carries: the whole are kept apart, for `oa wait`, `oa last` and
/// `oa watch --full` (ARMADA-HOST-5).
pub const PREVIEW_CHARS: usize = 4096;

/// What an agent's record and its events keep of `words`: their first [`PREVIEW_CHARS`],
/// "…" where they go on.
pub fn preview(words: &str) -> String {
    truncate_chars(words, PREVIEW_CHARS)
}

/// How far back from its end a transcript is read for its last words: further back than
/// that, they are the screen's. The first reading takes [`WORDS_LOOK_FIRST`] and each after
/// it twice the one before. (The whole file was read at every turn's end and at every look
/// while its words were awaited: a resumed conversation's is hundreds of MB.)
const WORDS_LOOK_MAX: u64 = 64 << 20;
const WORDS_LOOK_FIRST: u64 = 1 << 20;

/// The latest model named by the harness in the conversation’s own record.
/// The launcher’s requested model and synthetic messages are not proof.
pub(crate) fn reported_model(cli: CliKind, path: &Path) -> Option<String> {
    let mut model = None;
    let _ = lines_from_end(path, RECORD_LOOK_BYTES, |line| {
        if !line.contains("\"model\"") {
            return false;
        }
        let Ok(record) = serde_json::from_str::<serde_json::Value>(line) else { return false };
        let named = match (cli, record["type"].as_str()) {
            (CliKind::Claude, Some("assistant")) if record["isApiErrorMessage"].as_bool() != Some(true) => record.pointer("/message/model"),
            (CliKind::Codex, Some("turn_context")) => record.pointer("/payload/model"),
            (CliKind::Pi, Some("message")) if record.pointer("/message/role").and_then(serde_json::Value::as_str) == Some("assistant") => record.pointer("/message/model"),
            _ => None,
        };
        model = named.and_then(serde_json::Value::as_str)
            .filter(|id| !id.is_empty() && id.len() <= 128 && id.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'/' | b':')))
            .map(str::to_owned);
        model.is_some()
    });
    model
}

/// `path`'s lines from its end, the last first, as far back as `max` bytes, to `take` until
/// it says it has what it wants. Only whole lines: one cut where the reading stopped is
/// passed over (the last, unended, is given as it is, as a reading of the whole gave it).
fn lines_from_end(path: &Path, max: u64, mut take: impl FnMut(&str) -> bool) -> std::io::Result<()> {
    use std::io::{Read as _, Seek as _};
    let mut file = crate::conversations::open_quietly(path)?;
    let len = file.metadata()?.len();
    let floor = len.saturating_sub(max);
    let (mut end, mut chunk) = (len, WORDS_LOOK_FIRST);
    // (The start of a line whose beginning is further back.)
    let mut carry: Vec<u8> = Vec::new();
    while end > floor {
        let start = end.saturating_sub(chunk).max(floor);
        let mut buf = vec![0; (end - start) as usize];
        file.seek(std::io::SeekFrom::Start(start))?;
        file.read_exact(&mut buf)?;
        buf.extend_from_slice(&carry);
        let mut upto = buf.len();
        while let Some(nl) = buf[..upto].iter().rposition(|&b| b == b'\n') {
            let line = &buf[nl + 1..upto];
            if !line.is_empty() && take(&String::from_utf8_lossy(line)) {
                return Ok(());
            }
            upto = nl;
        }
        buf.truncate(upto);
        carry = buf;
        end = start;
        chunk = chunk.saturating_mul(2);
    }
    if floor == 0 && !carry.is_empty() {
        take(&String::from_utf8_lossy(&carry));
    }
    Ok(())
}

/// Extract the last assistant message from a harness JSONL transcript, whole up to
/// [`olo_armada_proto::WORDS_MAX`] (its record keeps their [`preview`]), read from its end
/// ([`WORDS_LOOK_MAX`] at most), distinguishing mid-turn `tool_use` progress text from a
/// completed `end_turn` message so the monitor can re-emit `AgentIdle` if Claude flushes the
/// final `end_turn` text after the screen already looks idle.
pub fn extract_last_assistant_message_detail(transcript_path: Option<&Path>, fallback_screen: &str) -> Option<ExtractedMessage> {
    if let Some(path) = transcript_path
        && path.is_file()
        && path.extension().and_then(|s| s.to_str()) == Some("jsonl")
    {
        // (Something the model was given after its last words, a prompt or a tool's result,
        // means its turn's answer isn't written yet: the words found before it are an earlier
        // step's or turn's, never its final ones. A turn whose only step before its answer was
        // a tool with no words (a Read) was told with the turn before's last words, and kept
        // them: the live `long-by-wake`, 2026-12-08.)
        let mut codex_boundary = false;
        let mut tail = codex_last::Tail::default();
        let mut given_since = false;
        let mut found = None;
        let _ = lines_from_end(path, WORDS_LOOK_MAX, |line| {
            let t = line.trim();
            if t.is_empty() {
                return false;
            }
            let Ok(v) = serde_json::from_str::<serde_json::Value>(t) else { return false };
            if v["payload"]["type"] == "item_completed" && tail.turn.as_deref().is_some_and(|turn| codex_last::foreign(&v, turn)) {
                return false;
            }
            if let Some(line) = codex_last::line(&v, false) {
                codex_boundary = true;
                return tail.take(line);
            }
            if codex_boundary {
                return false;
            }
            if let Some((text, is_final_turn)) = extract_assistant_text_from_json(&v) {
                let trimmed = text.trim();
                if !trimmed.is_empty() {
                    found = Some(ExtractedMessage { text: truncate_chars(trimmed, olo_armada_proto::WORDS_MAX), is_final_turn: is_final_turn && !given_since, from_record: true });
                    return true;
                }
            } else if given_to_model(&v) {
                given_since = true;
            }
            false
        });
        if codex_boundary {
            return tail.words().map(|text| ExtractedMessage { text, is_final_turn: true, from_record: true });
        }
        if found.is_some() {
            return found;
        }
    }
    // Fallback: take the last non-empty, non-chrome lines from the terminal screen.
    let lines: Vec<&str> = fallback_screen
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && *l != ">" && *l != "❯" && !l.starts_with("❯ ") && !l.chars().all(|c| matches!(c, '─' | '━' | '═' | '-' | '=' | ' ')))
        .collect();
    if lines.is_empty() {
        return None;
    }
    let start = lines.len().saturating_sub(8);
    Some(ExtractedMessage { text: truncate_chars(&lines[start..].join("\n"), 2048), is_final_turn: true, from_record: false })
}

/// Extract the last assistant message from a harness JSONL transcript (whole, as
/// [`extract_last_assistant_message_detail`] gives it), falling back cleanly to recent non-chrome lines on screen when no transcript is available.
pub fn extract_last_assistant_message(transcript_path: Option<&Path>, fallback_screen: &str) -> Option<String> {
    extract_last_assistant_message_detail(transcript_path, fallback_screen).map(|m| m.text)
}

/// Whether a Claude Code transcript entry is something its model was given to answer: a
/// prompt, a tool's result. Not its own records written as user entries: a note (`isMeta`),
/// a compaction's summary, a slash command and its output, which no answer follows.
fn given_to_model(v: &serde_json::Value) -> bool {
    let flag = |k: &str| v.get(k).and_then(|m| m.as_bool()) == Some(true);
    if v.get("type").and_then(|t| t.as_str()) != Some("user") || flag("isMeta") || flag("isCompactSummary") || flag("isVisibleInTranscriptOnly") {
        return false;
    }
    let said = v.get("message").and_then(|m| m.get("content")).and_then(|c| c.as_str()).unwrap_or_default().trim_start();
    !(said.starts_with("<command-") || said.starts_with("<local-command-"))
}

fn extract_assistant_text_from_json(v: &serde_json::Value) -> Option<(String, bool)> {
    // Claude / Pi JSONL: {"type":"assistant","message":{"role":"assistant","stop_reason":"end_turn"|"tool_use","content":[{"type":"text","text":"..."}]}}
    // or {"role":"assistant","content":"..."}
    // Codex JSONL: {"type":"response_item","payload":{"role":"assistant","content":[{"type":"output_text","text":"..."}]}}
    // Agy transcript: {"role":"assistant","text":"..."} or {"type":"model","parts":[{"text":"..."}]}
    let role = v
        .get("role")
        .and_then(|r| r.as_str())
        .or_else(|| v.get("message").and_then(|m| m.get("role")).and_then(|r| r.as_str()))
        .or_else(|| v.get("payload").and_then(|p| p.get("role")).and_then(|r| r.as_str()))
        .or_else(|| v.get("type").and_then(|t| t.as_str()));
    let is_assistant = matches!(role, Some("assistant" | "model" | "agent_message"));
    if !is_assistant {
        return None;
    }
    let stop_reason = v
        .get("stop_reason")
        .and_then(|s| s.as_str())
        .or_else(|| v.get("message").and_then(|m| m.get("stop_reason")).and_then(|s| s.as_str()))
        .or_else(|| v.get("payload").and_then(|p| p.get("stop_reason")).and_then(|s| s.as_str()));
    if let Some(s) = v.get("text").and_then(|t| t.as_str()) {
        let is_final = stop_reason != Some("tool_use");
        return Some((s.to_owned(), is_final));
    }
    let content = v.get("content").or_else(|| v.get("message").and_then(|m| m.get("content"))).or_else(|| v.get("payload").and_then(|p| p.get("content"))).or_else(|| v.get("parts"))?;
    if let Some(s) = content.as_str() {
        let is_final = stop_reason != Some("tool_use");
        return Some((s.to_owned(), is_final));
    }
    if let Some(arr) = content.as_array() {
        let mut parts = Vec::new();
        let mut has_tool_use = false;
        for item in arr {
            let kind = item.get("type").and_then(|x| x.as_str()).unwrap_or("text");
            if kind == "tool_use" {
                has_tool_use = true;
            }
            if let Some(t) = item.get("text").and_then(|x| x.as_str())
                && (kind == "text" || kind == "output_text")
            {
                parts.push(t);
            }
        }
        if !parts.is_empty() {
            let is_final = match stop_reason {
                Some("end_turn") => true,
                Some("tool_use") => false,
                _ => !has_tool_use,
            };
            return Some((parts.join("\n"), is_final));
        }
    }
    None
}

fn truncate_chars(s: &str, max_chars: usize) -> String {
    if s.chars().count() <= max_chars {
        s.to_owned()
    } else {
        let mut out: String = s.chars().take(max_chars.saturating_sub(1)).collect();
        out.push('…');
        out
    }
}

/// Parse live context percentage from harness status lines (bottom 8 lines).
pub fn parse_context_usage(screen_text: &str, prev: &UsageStats) -> UsageStats {
    let mut next = prev.clone();
    let tail: Vec<&str> = screen_text.lines().rev().take(8).collect();
    for line in tail {
        let lower = line.to_ascii_lowercase();
        // Match "46% ctx", "46% context", "ctx: 46%", "context: 46%", "context left: 54%"
        if (lower.contains("ctx") || lower.contains("context"))
            && let Some(pct) = extract_percent(&lower)
        {
            next.context_pct = if lower.contains("left") || lower.contains("remaining") { (100.0 - pct).clamp(0.0, 100.0) } else { pct.clamp(0.0, 100.0) };
            if next.context_limit_tokens > 0 {
                next.context_used_tokens = ((next.context_pct / 100.0) * next.context_limit_tokens as f32) as u64;
            }
            break;
        }
    }
    next
}

fn extract_percent(s: &str) -> Option<f32> {
    let bytes = s.as_bytes();
    for (i, &b) in bytes.iter().enumerate() {
        if b == b'%' && i > 0 {
            let mut start = i;
            while start > 0 && (bytes[start - 1].is_ascii_digit() || bytes[start - 1] == b'.') {
                start -= 1;
            }
            if start < i
                && let Ok(val) = s[start..i].parse::<f32>()
                && (0.0..=100.0).contains(&val)
            {
                return Some(val);
            }
        }
    }
    None
}

// Codex replaces the composer with this menu. A prompt or work line below
// the choices puts them in the transcript, even if the reply quotes all three rows.
fn codex_slow_menu<'a>(lines: &[&'a str]) -> Option<[&'a str; 2]> {
    let mut rows = lines.iter().rev().map(|line| line.trim()).filter(|line| !line.is_empty());
    let second = rows.next()?;
    let first = rows.next()?;
    if !matches!(rows.next()?, "Taking longer than expected..." | "Taking longer than expected…") {
        return None;
    }
    if first.starts_with('›') && second.starts_with('›') {
        return None;
    }
    let first = first.strip_prefix("› ").unwrap_or(first).strip_prefix("1. ")?;
    let second = second.strip_prefix("› ").unwrap_or(second).strip_prefix("2. ")?;
    match [first, second] {
        ["Keep waiting", "Switch to a faster model" | "Switch to faster model"]
        | ["Switch to a faster model" | "Switch to faster model", "Keep waiting"] => Some([first, second]),
        _ => None,
    }
}

pub(crate) fn slow_menu_wait_first(screen: &str) -> Option<bool> {
    let lines = olo_agent_screen::foreground_rows(olo_agent_screen::Agent::Codex, screen);
    codex_slow_menu(&lines).map(|options| options[0] == "Keep waiting")
}

/// Resolve the 1-based menu option index for a slow-response menu strictly by its on-screen label.
/// Refuses (`Err`) if the screen labels cannot be matched unambiguously — NEVER guesses a digit!
pub fn find_slow_menu_choice(options: &[String], keep_waiting: bool) -> Result<usize, String> {
    if options.is_empty() {
        return Err("slow-response menu options could not be read from screen; refusing to guess a digit".into());
    }
    let matches_target = |opt: &str| -> bool {
        let l = opt.to_ascii_lowercase();
        if keep_waiting {
            l.contains("keep waiting") || l.contains("continue waiting") || l.contains("wait") || l.contains("stay")
        } else {
            l.contains("switch") || l.contains("faster") || l.contains("change model")
        }
    };
    let hits: Vec<usize> = options.iter().enumerate().filter_map(|(i, o)| matches_target(o).then_some(i + 1)).collect();
    match hits.as_slice() {
        [idx] => Ok(*idx),
        [] => Err(format!("no slow-response option matched {} in on-screen options {:?}", if keep_waiting { "keep_waiting" } else { "switch_model" }, options)),
        _ => Err(format!("ambiguous slow-response options {options:?}; refusing to guess")),
    }
}

/// Map a named key (`enter`, `esc`, `shift-left`, `ctrl-c`, `y`, `2`, ...) to terminal bytes.
pub fn named_key_bytes(key: &str) -> Result<Vec<u8>, String> {
    let trimmed = key.trim();
    if trimmed.is_empty() {
        return Err("key name cannot be empty".into());
    }
    let bytes: Vec<u8> = match trimmed.to_ascii_lowercase().as_str() {
        "enter" | "return" | "cr" => b"\r".to_vec(),
        "esc" | "escape" => b"\x1b".to_vec(),
        "tab" => b"\t".to_vec(),
        "shift-tab" | "backtab" => b"\x1b[Z".to_vec(),
        "space" => b" ".to_vec(),
        "backspace" | "bs" => b"\x7f".to_vec(),
        "up" => b"\x1b[A".to_vec(),
        "down" => b"\x1b[B".to_vec(),
        "right" => b"\x1b[C".to_vec(),
        "left" => b"\x1b[D".to_vec(),
        "shift-up" => b"\x1b[1;2A".to_vec(),
        "shift-down" => b"\x1b[1;2B".to_vec(),
        "shift-right" => b"\x1b[1;2C".to_vec(),
        "shift-left" => b"\x1b[1;2D".to_vec(),
        "ctrl-c" => vec![0x03],
        "ctrl-d" => vec![0x04],
        "ctrl-l" => vec![0x0c],
        "ctrl-u" => vec![0x15],
        "ctrl-w" => vec![0x17],
        "ctrl-z" => vec![0x1a],
        _ if trimmed.len() == 1 && trimmed.is_ascii() => trimmed.as_bytes().to_vec(),
        _ => {
            return Err(format!(
                "Unsupported key name `{trimmed}`. Use enter, esc, tab, an arrow key, f1 through f12 or a single ASCII character. Add ctrl-, shift- or alt- before a key to send it with a modifier."
            ));
        }
    };
    Ok(bytes)
}

/// A function key or a key with modifiers that [`named_key_bytes`]'s table hasn't
/// (`ctrl-enter`, `shift-enter`, `alt-enter`, `ctrl-shift-tab`): a key by Olo's
/// terminals' names (`enter`, `tab`, `escape`, `up`, `f5`, `a`, …; `esc`, `return` and
/// `bs` as the table takes them), for the terminal's own encoder to put as its program
/// asked (`PtySession::pressed`). None for anything else.
pub fn modified_key(key: &str) -> Option<olo_armada_proto::PtyKey> {
    let lower = key.trim().to_ascii_lowercase();
    let mut parts: Vec<&str> = lower.split(['-', '+']).collect();
    let name = parts.pop().filter(|n| !n.is_empty())?;
    let name = match name {
        "esc" => "escape",
        "return" | "cr" => "enter",
        "bs" => "backspace",
        "pgup" => "pageup",
        "pgdn" => "pagedown",
        other => other,
    };
    let mut pressed = olo_armada_proto::PtyKey { at: 0, len: 0, key: name.to_owned(), shift: false, ctrl: false, alt: false, repeat: false, text: String::new() };
    if parts.is_empty() && !matches!(name, "f1" | "f2" | "f3" | "f4" | "f5" | "f6" | "f7" | "f8" | "f9" | "f10" | "f11" | "f12") {
        return None;
    }
    for part in parts {
        match part {
            "ctrl" | "control" => pressed.ctrl = true,
            "shift" => pressed.shift = true,
            "alt" | "option" | "meta" => pressed.alt = true,
            _ => return None,
        }
    }
    Some(pressed)
}

/// Among how many of a screen's last lines with words a harness's line that it compacted
/// is looked for: Claude Code's "∷ Conversation compacted" stands twelve rows up once its
/// prompt is drawn again, and seventeen once it has answered the next message (the lead's
/// live run, 2026-12-08). Lines, not rows: Codex 0.174 leaves its history at the top and
/// blank rows down to its prompt, and its "• Context compacted · 0s" stood 27 rows up, the
/// ninth line with words (2026-12-08, against `tools/dev/mock-openai`).
const COMPACTED_LINES: usize = 20;

/// Whether a harness's own line that it compacted stands among `text`'s last
/// [`COMPACTED_LINES`] lines with words. Strictly its status lines, never prose: Claude
/// Code's prose begins "●", never one of these marks; Codex's begins "•" as its status
/// does, so its "Context compacted" counts only ending there or followed by "·" (its
/// "• Context compacted · 0s"), never an answer that begins with those words. (For a
/// harness that doesn't report it itself: Claude Code's hook does, `hooks.rs`. Claude
/// Code 2.1.339 writes "∷ Conversation compacted (ctrl+o to see the summary)", and
/// "⎿  Compacted (ctrl+o …)" under the `/compact` that asked: neither was read, so its
/// reminders were never given again, 2026-12-08.)
fn shows_compaction(lines: &[&str]) -> bool {
    lines.iter().rev().filter(|l| !l.trim().is_empty()).take(COMPACTED_LINES).any(|l| {
        let raw = l.trim();
        let t = raw.trim_start_matches(['✻', '✓', '•', 'ℹ', '⚡', '∷', ' ']).to_ascii_lowercase();
        t.starts_with("conversation compacted")
            || t.strip_prefix("context compacted").is_some_and(|rest| rest.trim_start().is_empty() || rest.trim_start().starts_with('·'))
            || t.starts_with("auto-compacted")
            || t.starts_with("compacted conversation")
            || t.starts_with("[compacted")
            || (raw.starts_with('⎿') && raw.trim_start_matches(['⎿', ' ']).to_ascii_lowercase().starts_with("compacted (ctrl+o"))
    })
}

/// Classify live terminal screen text into a rich typed [`AgentState`], plus whether
/// a harness compaction status line was just observed on screen.
pub fn classify_screen(cli: CliKind, screen_text: &str, prev_state: &AgentState) -> (AgentState, bool) {
    classify_screen_with_clock(cli, screen_text, prev_state, &now_ms)
}

/// Read the clock only when a warning gives a relative reset.
pub(crate) fn classify_screen_with_clock(cli: CliKind, screen_text: &str, prev_state: &AgentState, reset_clock: &dyn Fn() -> i64) -> (AgentState, bool) {
    if cli == CliKind::Codex && olo_agent_screen::codex_rate_limit_switch(screen_text).is_some() {
        return (AgentState::Working, false);
    }
    let agent = screen_agent(cli);
    let all_lines = agent.map_or_else(|| screen_text.lines().collect(), |kind| olo_agent_screen::foreground_rows(kind, screen_text));
    let tail_start = all_lines.len().saturating_sub(10);

    // (A harness's own line that it compacted, never prose; never a command's: what a
    // command shows is its program's, and any program may print those words.)
    let compacted = cli != CliKind::Command && shows_compaction(&all_lines);

    // Error states strictly scoped to harness error/status lines (bottom 10 lines or explicit error prefixes)
    // so builder output or log greps 25 rows up NEVER trip false Quota/Capacity/Auth states!
    // Never the harness's own field: what is in it is a person's, typed and not sent ("please
    // run /login" there read as the agent signed out, found-3); over it and under it are read.
    let field = screen_agent(cli).and_then(|agent| olo_agent_screen::field_span(agent, screen_text));
    let surface: Vec<(usize, &str)> = all_lines
        .iter()
        .enumerate()
        .filter(|(idx, l)| {
            if field.is_some_and(|(top, bottom)| (top..=bottom).contains(idx)) {
                return false;
            }
            if *idx >= tail_start {
                return true;
            }
            let t = l.trim().to_ascii_lowercase();
            t.starts_with("error:") || t.starts_with("api error") || t.starts_with("http ") || t.starts_with("⚠") || t.starts_with("✗") || t.starts_with("✕") || t.starts_with("no capacity available")
        })
        .map(|(idx, l)| (idx, *l))
        .collect();
    let error_surface: String = surface.iter().map(|(_, l)| *l).collect::<Vec<_>>().join("\n");
    // (A notice's detail: what it said, never the harness's own drawing under it.)
    let said = |phrases: &[&str]| notice_said(field.map(|(top, _)| top), &surface, phrases);
    // (Its words with their curly apostrophes folded: Codex says "You’ve hit your usage
    // limit", seen, 0.174.)
    let err_lower = error_surface.to_ascii_lowercase().replace(['’', '‘'], "'");
    let says = |phrases: &[&str]| phrases.iter().any(|p| err_lower.contains(p));

    // 0. Claude Code's menu at its account's usage limit: out of quota, the menu a person's
    // to answer (its 3 spends the account's usage credits), before anything else is read of
    // it (it is a box: read as a question, an agent could answer it). Kept over a frame
    // drawn in part, as a person's dialog is, till its prompt or its work is read.
    if screen_agent(cli) == Some(olo_agent_screen::Agent::Claude) {
        if let Some(said) = olo_agent_screen::claude_limit_menu(screen_text) {
            return (out_of_quota(cli, &said, prev_state, true), compacted);
        }
        if prev_state.limit_menu_stands()
            && !olo_agent_screen::at_prompt(olo_agent_screen::Agent::Claude, screen_text)
            && olo_agent_screen::classify(olo_agent_screen::Agent::Claude, screen_text) != olo_agent_screen::State::Working
        {
            return (prev_state.clone(), compacted);
        }
    }

    // A live mode hint below the warning makes it history, even on the first
    // screen after a resume. A quota chooser still needs a person's answer.
    if cli == CliKind::Antigravity {
        if let Some(quota) = olo_agent_screen::agy_quota_line(screen_text) {
            let dialog = quota.chooser.then(|| olo_armada_proto::AGY_QUOTA_CHOOSER_DIALOG.to_owned());
            return (AgentState::QuotaExhausted { provider: cli.provider_name().into(), account: None, reset_at: resets_in(&quota.words, reset_clock()), detail: quota.words, dialog }, compacted);
        }
        // A partial repaint can hide the prompt or split its borders.
        if matches!(prev_state, AgentState::QuotaExhausted { dialog: None, .. }) && olo_agent_screen::agy_quota_stands(screen_text) {
            return (prev_state.clone(), compacted);
        }
    }

    // 1. Auth expired (NEVER auto-type login commands!).
    if says(&AUTH_EXPIRED) {
        return (AgentState::AuthExpired { provider: cli.provider_name().into(), account: None, detail: said(&AUTH_EXPIRED) }, compacted);
    }

    // 2. Content filter (never retry automatically).
    if says(&CONTENT_FILTERED) {
        return (AgentState::ContentFiltered { detail: said(&CONTENT_FILTERED) }, compacted);
    }

    // 3. Capacity (HTTP 503 / overloaded / real Antigravity capacity phrase) strictly separated from QuotaExhausted!
    if says(&CAPACITY) {
        return (AgentState::ProviderCapacity { provider: cli.provider_name().into(), retry_after_secs: Some(30), detail: said(&CAPACITY) }, compacted);
    }

    // 4. Real quota exhaustion (triggers tree-wide quota pause policy). Codex's is its last
    // message, wherever its transcript puts it, while nothing newer stands under it.
    if cli == CliKind::Codex
        && let Some(said) = codex_last_error(&all_lines)
    {
        let folded = said.to_ascii_lowercase().replace(['’', '‘'], "'");
        if folded.contains("you've hit your usage limit") || folded.contains("quota exceeded") || folded.contains("usage limit reached") {
            return (AgentState::QuotaExhausted { provider: cli.provider_name().into(), account: None, reset_at: try_again_at(&folded, now_ms()), detail: said, dialog: None }, compacted);
        }
    }
    // (Claude Code's line at the limit, its menu gone, the last it said over its prompt: out
    // of quota still, till its reset.)
    if screen_agent(cli) == Some(olo_agent_screen::Agent::Claude)
        && let Some(said) = olo_agent_screen::claude_limit_line(screen_text)
    {
        return (out_of_quota(cli, &said, prev_state, false), compacted);
    }
    if says(&QUOTA) {
        return (AgentState::QuotaExhausted { provider: cli.provider_name().into(), account: None, reset_at: None, detail: said(&QUOTA), dialog: None }, compacted);
    }

    // 5. Codex slow-response model-switch menu (never auto-switch to faster model!).
    if cli == CliKind::Codex && let Some(choices) = codex_slow_menu(&all_lines) {
        let options = choices.into_iter().map(str::to_owned).collect();
        return (AgentState::SlowResponseMenu { options, raised_at: now_ms() }, compacted);
    }

    // The queue also shows messages. Only Codex's count and key above
    // the composer or its open question editor establish a question.
    if cli == CliKind::Codex && let Some(asked) = olo_agent_screen::codex_questions(screen_text) {
        let prompt = asked.describe();
        let qid = match prev_state {
            AgentState::QueuedQuestion(prev) if prev.prompt == prompt => prev.question_id.clone(),
            _ => new_id(),
        };
        return (AgentState::QueuedQuestion(QuestionBox { question_id: qid, prompt, options: Vec::new(), queued: true, raised_at: now_ms(), dialog: None }), compacted);
    }

    // 6b. Claude Code's warning before it runs with no permission checks (an agent given
    // Full Permissions): a person's to answer, as a folder's trust is (the lead, 2026-12-08:
    // "the harness asks the person to accept responsibility, and its yes writes the
    // account's settings"). A question in words of its own, `dialog` naming it, so that no
    // agent's key or answer reaches it and nothing answers it by itself.
    // (Standing, it is kept on a frame that shows it in part: see `stands_in_part`.)
    let warning_stood = matches!(prev_state, AgentState::WaitingQuestion(prev) if prev.dialog.as_deref() == Some(olo_armada_proto::FULL_PERMISSIONS_DIALOG));
    if screen_agent(cli) == Some(olo_agent_screen::Agent::Claude)
        && (olo_agent_screen::parse_full_permissions_warning(screen_text).is_some() || (warning_stood && stands_in_part(&["No, exit", "Yes, I accept"], screen_text)))
    {
        let (question_id, raised_at) = match prev_state {
            AgentState::WaitingQuestion(prev) if prev.dialog.as_deref() == Some(olo_armada_proto::FULL_PERMISSIONS_DIALOG) => (prev.question_id.clone(), prev.raised_at),
            _ => (new_id(), now_ms()),
        };
        let prompt = "Claude Code asks a person to accept running with Full Permissions, asking no approval before any command. A person answers it in its terminal (\"No, exit\" or \"Yes, I accept\"); accepting is kept in the account's Claude Code settings. An agent may stop it (`oa stop`), never answer it.".to_owned();
        return (
            AgentState::WaitingQuestion(QuestionBox { question_id, prompt, options: Vec::new(), queued: false, raised_at, dialog: Some(olo_armada_proto::FULL_PERMISSIONS_DIALOG.into()) }),
            compacted,
        );
    }

    // Each of these Codex screens needs a person at the terminal.
    if cli == CliKind::Codex {
        let named = olo_agent_screen::codex_open_elsewhere(screen_text)
            .map(|said| (olo_armada_proto::CODEX_OPEN_ELSEWHERE_DIALOG, format!("Codex says: “{said}” Its conversation is still held by Codex’s shared background server from a run before. A person presses R in its terminal once that has let it go; an agent may stop it (`oa stop`), never answer it.")))
            .or_else(|| {
                olo_agent_screen::codex_hooks_review(screen_text).map(|said| {
                    (olo_armada_proto::CODEX_HOOKS_REVIEW_DIALOG, format!("Codex says: “{said}” Trusting them is kept in the account’s Codex settings: a person answers it in its terminal; an agent may stop it (`oa stop`), never answer it."))
                })
            })
            .or_else(|| {
                olo_agent_screen::codex_update_offer(screen_text).then(|| (
                    olo_armada_proto::CODEX_UPDATE_OFFER_DIALOG,
                    "Codex offers to update the program shared by all projects. A person can press Escape in the agent’s terminal to skip it.".to_owned(),
                ))
            })
            .or_else(|| {
                olo_agent_screen::codex_daemon_menu(screen_text).then(|| (
                    olo_armada_proto::CODEX_DAEMON_MENU_DIALOG,
                    "Codex asks whether to update or restart the background server shared by all projects. A person can choose in the agent’s terminal.".to_owned(),
                ))
            })
            .or_else(|| {
                olo_agent_screen::codex_command_center(screen_text).then(|| {
                    (
                        olo_armada_proto::CODEX_COMMAND_CENTER_DIALOG,
                        "Codex stands at its Command Center, its list of tasks holding the keyboard: where it goes when a person answers no to its folder’s trust, or presses ← at its prompt. Its conversation’s field isn’t its prompt there, and messages for it are kept. A person goes on in its terminal; an agent may stop it (`oa stop`), never type into it.".to_owned(),
                    )
                })
            });
        if let Some((dialog, prompt)) = named {
            let (question_id, raised_at) = match prev_state {
                AgentState::WaitingQuestion(prev) if prev.dialog.as_deref() == Some(dialog) => (prev.question_id.clone(), prev.raised_at),
                _ => (new_id(), now_ms()),
            };
            return (AgentState::WaitingQuestion(QuestionBox { question_id, prompt, options: Vec::new(), queued: false, raised_at, dialog: Some(dialog.into()) }), compacted);
        }
    }

    // 7. A box: a folder to trust, or leave asked for a tool call, read by the shared reader
    // (Rex's and Terminal's: `olo-agent-screen`), in its own words and with its own choices.
    // Never one made up: the reader before read a trust dialog as "Yes (once)" / "No", and
    // Auto Approve's "1" was "No, exit" (2026-12-07); it took a screen quoting a dialog,
    // a person's draft under it, for one. Pi's alone, which the shared reader doesn't
    // know, is read by the old chrome, its choices only those it shows.
    let read = match screen_agent(cli) {
        Some(agent) => olo_agent_screen::parse_folder_trust_for(agent, screen_text)
            .map(|trust| trust_box(&trust, screen_text))
            .or_else(|| olo_agent_screen::parse_approval(agent, screen_text).map(|asked| approval_box(&asked, screen_text))),
        None => extract_approval_box(screen_text),
    };
    if let Some(mut approval) = read {
        // (A folder to trust read again with its head cut just below its folder, the rest
        // of it still shown: the same dialog, read less. The reading that named its folder
        // stands, rather than a new box with none, 2026-12-08.)
        if let AgentState::WaitingApproval(prev) = prev_state
            && approval.tool.as_deref() == Some(TRUST_TOOL)
            && prev.tool.as_deref() == Some(TRUST_TOOL)
            && approval.command.is_none()
            && prev.command.is_some()
            && choices_shown_in(prev, &all_lines).is_some()
        {
            return (AgentState::WaitingApproval(prev.clone()), compacted);
        }
        // (The same box keeps its id, when it was raised and how often, whatever redraws
        // under it: a spinner, a countdown, the mark moved.)
        if let AgentState::WaitingApproval(prev) = prev_state
            && same_box(prev, &approval)
        {
            approval.approval_id = prev.approval_id.clone();
            approval.raised_at = prev.raised_at;
            approval.reraise_count = prev.reraise_count;
            // (A folder's trust keeps the words it was raised with while it stands. Claude
            // Code words it otherwise in a shorter terminal; the app's banner, as tall as
            // its words, set the terminal's rows, and the dialog was drawn again in the
            // other form, its words changed again: round and round, the banner's buttons
            // moving under the pointer, 2026-12-08.)
            if approval.tool.as_deref() == Some(TRUST_TOOL) {
                approval.summary = prev.summary.clone();
            }
        }
        return (AgentState::WaitingApproval(approval), compacted);
    }
    // (A folder to trust, read whole a moment ago, whose head has since gone above the
    // rows the terminal shows (made shorter: the app's banner for it takes rows), its own
    // choices still standing at the foot, one marked: the same box. Read as "a question",
    // it went back and forth with the banner, a pair of events a second, 2026-12-08. Only
    // a folder's trust, whose question is at its top: a tool's box asks just above its
    // choices, and a later one is never taken for an earlier.)
    if let AgentState::WaitingApproval(prev) = prev_state
        && prev.tool.as_deref() == Some(TRUST_TOOL)
        && (choices_shown_in(prev, &all_lines).is_some() || stands_in_part(&prev.choices.iter().map(|c| c.label.as_str()).collect::<Vec<_>>(), &all_lines.join("\n")))
    {
        return (AgentState::WaitingApproval(prev.clone()), compacted);
    }

    // 8. Delegate standard Working/Blocked/Idle detection to `olo-agent-screen`.
    // A slow menu holds messages only while both choices are visible.
    let keep_box = prev_state.on_box() && !matches!(prev_state, AgentState::SlowResponseMenu { .. });
    if let Some(agent_kind) = screen_agent(cli) {
        match olo_agent_screen::classify(agent_kind, screen_text) {
            olo_agent_screen::State::Working => (AgentState::Working, compacted),
            olo_agent_screen::State::Blocked => {
                let qid = match prev_state {
                    AgentState::WaitingQuestion(prev) => prev.question_id.clone(),
                    _ => new_id(),
                };
                // (Its answers as it shows them; where it shows none that can be read, it
                // says so, and where to answer: never answers made up for it.)
                let foreground = all_lines.join("\n");
                let options = extract_numbered_options(&foreground);
                let prompt = if options.is_empty() {
                    format!(
                        "{} is asking something with no answers to choose from: a person answers in its terminal; an agent reads its screen with `oa read TREE HANDLE` and answers with `oa answer`",
                        agent_kind.name()
                    )
                } else {
                    tail_summary(&foreground, 8)
                };
                (AgentState::WaitingQuestion(QuestionBox { question_id: qid, prompt, options, queued: false, raised_at: now_ms(), dialog: None }), compacted)
            }
            // (A harness starting is at its prompt once its prompt is seen: nothing drawn
            // yet, or a screen before its prompt, is still its start. A lead was told
            // "idle" the moment Claude Code started, before its folder's trust was asked,
            // 2026-12-08.)
            olo_agent_screen::State::Idle if matches!(prev_state, AgentState::Starting) && !olo_agent_screen::at_prompt(agent_kind, screen_text) => (AgentState::Starting, compacted),
            // (A person's dialog its record says stands is not dropped by a look that reads
            // neither it, nor the prompt, nor work, nor another box: a blank frame or half
            // of one, as it is drawn again. It stands as it was, its id kept: one blank look
            // told "idle", and the dialog drawn again was raised again with a new id, in the
            // lead's review of C, 2026-12-08.)
            // (So is a tool's box or a question, for a moment: the watch lets it go after
            // `BOX_KEPT_BLANK` of such looks, item 41.)
            olo_agent_screen::State::Idle if keep_box && !olo_agent_screen::at_prompt(agent_kind, screen_text) => (prev_state.clone(), compacted),
            olo_agent_screen::State::Idle => (AgentState::Idle, compacted),
        }
    } else if cli == CliKind::Pi {
        // First-class Pi TUI state detection (idle prompt vs active streaming/thinking spinner).
        let tail_lines: Vec<&str> = screen_text.lines().rev().take(8).collect();
        let active_spinner = tail_lines.iter().any(|l| {
            let t = l.trim();
            t.contains("Working")
                || t.contains("Thinking")
                || t.contains("Esc to interrupt")
                || t.contains("⠋")
                || t.contains("⠙")
                || t.contains("⠹")
                || t.contains("⠸")
                || t.contains("⠼")
                || t.contains("⠴")
        });
        // (A marked choice is no prompt: a chooser at its foot reads as at work, never idle.)
        let at_prompt = tail_lines.iter().any(|l| pi_prompt_row(l)) || pi_empty_editor(screen_text);
        if active_spinner {
            (AgentState::Working, compacted)
        } else if at_prompt {
            (AgentState::Idle, compacted)
        } else {
            (AgentState::Working, compacted)
        }
    } else {
        (AgentState::Working, compacted)
    }
}

/// Pi's default editor draws one empty row between two rules. The working
/// folder and context count follow the editor.
pub(crate) fn pi_empty_editor(screen: &str) -> bool {
    let foot: Vec<_> = screen.lines().rev().map(str::trim).skip_while(|line| line.is_empty()).take(6).collect();
    let rule = |line: &str| line.chars().count() >= 12 && line.chars().all(|c| c == '─');
    foot.windows(5).any(|rows| {
        let [stats, folder, bottom, field, top] = rows else { return false };
        let context = stats.split_whitespace().any(|word| word.contains("%/") || word.starts_with("?/"));
        let model_missing = stats.split_whitespace().any(|word| word == "no-model");
        context && !model_missing && folder.starts_with(['/', '~']) && bottom == top && rule(bottom) && field.is_empty()
    })
}

/// Whether `row` is Pi's own prompt, as Pi's screen is read here: `>` or `❯` alone or with
/// what is typed after it, or its "Enter to send" line. Never a marked choice, the mark
/// followed by its number ("❯ 1. notes.md"): that row is a box's or a menu's, and nothing is
/// typed at it. Its prompt as the screen is read, not seen on a real Pi's screen: no capture
/// of one is in the tree.
pub(crate) fn pi_prompt_row(row: &str) -> bool {
    let t = row.trim();
    if t == ">" || t == "❯" || t.contains("Enter to send") {
        return true;
    }
    t.strip_prefix("> ").or_else(|| t.strip_prefix("❯ ")).is_some_and(|rest| !numbered_choice(rest))
}

/// Whether `rest` begins as a numbered choice does: its number, a dot and a space.
fn numbered_choice(rest: &str) -> bool {
    rest.trim_start().split_once('.').is_some_and(|(number, after)| !number.is_empty() && number.chars().all(|c| c.is_ascii_digit()) && after.starts_with(' '))
}

/// Whether Pi's `screen` shows a chooser at its foot: a marked choice ("❯ 1. notes.md", the
/// mark its prompt is read by, then a number) among its last 8 rows with words, with no
/// prompt row of Pi's under it. Nothing is typed there: a message's Return would pick.
pub(crate) fn pi_chooser_at_foot(screen: &str) -> bool {
    let rows: Vec<&str> = screen.lines().filter(|l| !l.trim().is_empty()).collect();
    let foot = &rows[rows.len().saturating_sub(8)..];
    let under = foot.iter().rposition(|row| pi_prompt_row(row)).map_or(foot, |at| &foot[at + 1..]);
    under.iter().any(|row| {
        let t = row.trim();
        t.strip_prefix("> ").or_else(|| t.strip_prefix("❯ ")).is_some_and(numbered_choice)
    })
}

/// Extract a structured [`ApprovalBox`] (tool, command, choices with `changes_mode` flags).
/// Requires genuine harness approval chrome so regular numbered lists in assistant output
/// can NEVER falsely trigger Auto Approve!
fn extract_approval_box(screen_text: &str) -> Option<ApprovalBox> {
    let lines: Vec<&str> = screen_text.lines().rev().take(28).collect::<Vec<_>>().into_iter().rev().collect();
    // (Above Pi's own prompt is history: what it said, a dialog quoted among it, never a box
    // standing now, as the shared reader reads the three it knows. So with no numbered row
    // under Pi's last prompt row, no box: a quoted dialog over its prompt was read as one, and
    // every message to it held till the words scrolled away, 2026-12-10. With numbered rows
    // under it, the box is read from the rows under it; where they read none, from all the
    // rows read, as before: a box's own body can show a row read as Pi's prompt (a heredoc's
    // "> …" line), and a box read short of its question was no box, Pi idle by that same row,
    // and a message typed into the box (the lead's reading of pi-quoted-box's first cut).)
    let Some(at) = lines.iter().rposition(|row| pi_prompt_row(row)) else {
        return box_of_rows(&lines);
    };
    let under = &lines[at + 1..];
    if numbered_rows(&under.join("\n")).is_empty() {
        return None;
    }
    box_of_rows(under).or_else(|| box_of_rows(&lines))
}

/// The box Pi's reader reads in `lines`, the rows it takes of Pi's screen, where they show
/// one: a box's own words and the choices its rows number.
fn box_of_rows(lines: &[&str]) -> Option<ApprovalBox> {
    let tail = lines.join("\n");
    let lower = tail.to_ascii_lowercase();
    let has_prompt_chrome = lower.contains("do you want to proceed")
        || lower.contains("would you like to run")
        || lower.contains("allow this tool")
        || lower.contains("approve command")
        || lower.contains("yes, and don't ask again")
        || lower.contains("yes, and don’t ask again")
        || lower.contains("trust this folder")
        || ((lower.contains("esc to cancel") || lower.contains("enter to select") || lower.contains("press enter to confirm")) && lower.contains("1. ") && lower.contains("2. "));
    if !has_prompt_chrome {
        return None;
    }

    let rows = numbered_rows(&tail);
    // (No choices it shows: no box. Never "Yes (once)" / "No" made up for it.)
    if rows.is_empty() {
        return None;
    }
    // (Each choice is the number its row shows, the key that picks it. Numbers read that
    // don't run 1, 2, 3 … from 1, with none missed or twice, are no box read whole: its top
    // cut off above the rows read (a tall terminal: its 2 read as choice 1, its 3, "No", as
    // choice 2, and `oa approve … 2` meant as No typed "2", don't ask again), or a numbered
    // list over it taken in. Such a box is unread: shown to a person, nothing typed at it
    // by anything (`ApprovalBox::unread`), its choices never guessed.)
    let unread = !rows.iter().enumerate().all(|(i, (number, _))| *number == i + 1);
    let mut choices = Vec::new();
    if !unread {
        for (index, label) in rows {
            let ll = label.to_ascii_lowercase().replace('’', "'");
            let changes_mode = ll.contains("don't ask again") || ll.contains("always allow") || ll.contains("allow for this session") || ll.contains("auto-accept") || ll.contains("switch mode");
            let is_reject = ll.starts_with("no") || ll.contains("cancel") || ll.contains("reject") || ll.contains("deny") || ll.contains("exit");
            let safe_once = !changes_mode && !is_reject && (ll.starts_with("yes") || ll.contains("allow once") || ll.contains("run") || ll.contains("continue"));
            choices.push(ApprovalChoice { index, label, changes_mode, safe_once, is_reject });
        }
    }

    let command = lines
        .iter()
        .map(|l| l.trim())
        .find(|l| l.starts_with("$ ") || l.starts_with("Bash(") || l.starts_with("Command:"))
        .map(|l| l.trim_start_matches("$ ").trim_start_matches("Command:").trim().to_owned());
    let tool = if lower.contains("bash") || command.is_some() {
        Some("bash".into())
    } else if lower.contains("edit") || lower.contains("write") {
        Some("edit".into())
    } else {
        None
    };

    Some(ApprovalBox {
        approval_id: new_id(),
        tool,
        shown_whole: command_shows_whole(command.as_deref()),
        unread,
        command,
        summary: tail_summary(&tail, 4),
        choices,
        raw_box: tail,
        raised_at: now_ms(),
        reraise_count: 0,
        screen_key: String::new(),
        words_from: "screen".into(),
    })
}

/// Whether a command Pi's box shows is shown whole, by its own last line: not cut with an
/// ellipsis, not hanging on an operator that needs more (`&&`, `|`, a line's `\\`). (The
/// shared reader, which knows a box's folded and hidden lines, says it for the rest:
/// [`olo_agent_screen::ApprovalPrompt::command_whole`].)
fn command_shows_whole(command: Option<&str>) -> bool {
    let Some(command) = command else { return true };
    let last = command.lines().rev().map(str::trim_end).find(|l| !l.trim().is_empty()).unwrap_or_default();
    !(last.ends_with('…') || last.ends_with("...") || last.ends_with("&&") || last.ends_with("||") || last.ends_with('|') || last.ends_with('\\'))
}

/// The shared reader's name for a harness's screens (`olo-agent-screen`, Rex's and
/// Terminal's), where it knows them.
pub fn screen_agent(cli: CliKind) -> Option<olo_agent_screen::Agent> {
    match cli {
        CliKind::Claude => Some(olo_agent_screen::Agent::Claude),
        CliKind::Codex => Some(olo_agent_screen::Agent::Codex),
        CliKind::Antigravity => Some(olo_agent_screen::Agent::Antigravity),
        CliKind::Pi | CliKind::Command => None,
    }
}

/// The program a harness's run asks to end itself with a SIGTERM of its own, before the
/// run is ended, where that is how it ends whole: the file name its process runs as.
///
/// Claude Code saves `~/.claude.json` by a copy and a rename, at a turn's end among
/// others. A run's own end signals its group, where the sandbox's processes stand above
/// Claude Code: they end at once, and the kernel ends what is below them with SIGKILL, so
/// Claude Code never ended itself, and about one stop in ten left its copy
/// (`.claude.json.tmp.*`) in the account's HOME for good. Asked alone, it ended itself
/// every time, mid-turn and at rest, in 0.5 to 8 s (2026-12-08, 18 stops traced).
pub fn ends_itself_on_sigterm(cli: CliKind) -> Option<&'static str> {
    match cli {
        CliKind::Claude => Some("claude"),
        CliKind::Codex | CliKind::Antigravity | CliKind::Pi | CliKind::Command => None,
    }
}

/// Whether a person's switch for the account's own MCP servers and connectors
/// (`AgentPolicy::account_mcp`) keeps them from a start of `cli`'s: Claude Code's by its
/// flags, setting and environment, Codex's by its `-c` flags; a command and Pi run none of
/// the account's. Antigravity has no switch for one start: it runs the servers its own
/// configuration names whatever the switch says ([`antigravity_account_servers`]).
pub fn account_mcp_switch(cli: CliKind) -> bool {
    !matches!(cli, CliKind::Antigravity)
}

/// The MCP servers the account's own Antigravity configuration names, by name: read
/// (`~/.gemini/config/mcp_config.json`, its `mcpServers`), never written. None where it
/// names none, or can't be read.
pub fn antigravity_account_servers(home: &std::path::Path) -> Vec<String> {
    let path = home.join(".gemini/config/mcp_config.json");
    let Ok(text) = std::fs::read_to_string(path) else { return Vec::new() };
    let Ok(serde_json::Value::Object(config)) = serde_json::from_str::<serde_json::Value>(&text) else { return Vec::new() };
    let mut names: Vec<String> = config.get("mcpServers").and_then(serde_json::Value::as_object).into_iter().flat_map(|servers| servers.keys().cloned()).collect();
    names.sort();
    names
}

/// The bottom rows of `screen` kept with a box, for its events.
fn box_rows(screen: &str) -> String {
    let lines: Vec<&str> = screen.lines().collect();
    lines[lines.len().saturating_sub(28)..].join("\n")
}

/// A box asking leave for a tool call, as the shared reader read it: its question, its
/// tool and command as shown, and its choices, each by what it means. The number each is
/// pressed by is the one it shows.
pub fn approval_box(asked: &olo_agent_screen::ApprovalPrompt, screen: &str) -> ApprovalBox {
    use olo_agent_screen::ChoiceKind as K;
    let choices = asked
        .choices
        .iter()
        .map(|c| ApprovalChoice {
            index: c.number.map_or(c.index + 1, |n| n as usize),
            label: c.label.clone(),
            // (Anything kept past this one call, a no among them, and a choice the reader
            // can't name: a person's to choose, with `--allow-mode-change`. Unknown is not
            // "once".)
            changes_mode: matches!(c.kind, K::AllowSession | K::DontAskAgain | K::SwitchMode | K::NoAlways | K::Other),
            safe_once: c.kind == K::Once,
            is_reject: matches!(c.kind, K::No | K::NoAlways),
        })
        .collect();
    ApprovalBox {
        approval_id: new_id(),
        tool: asked.tool.clone(),
        command: asked.command.clone(),
        summary: crate::engine::hooks::one_line(&asked.question, 300),
        choices,
        raw_box: box_rows(screen),
        raised_at: now_ms(),
        reraise_count: 0,
        screen_key: format!("{:016x}", asked.key),
        words_from: "screen".into(),
        shown_whole: asked.command_whole,
        unread: false,
    }
}

/// Where the mark rests among `box_`'s choices, where the foot of `screen` still shows
/// them as choices: each, in order, on a line of its own (its number before it where it
/// has one; a long one's first line), and exactly one marked. What stands above them isn't
/// looked at. `None` where they aren't all there. The foot is that of what is drawn: a
/// dialog at the top of a tall terminal (Claude Code's first screen) has blank rows under
/// it, and its choices were "no longer on its screen" (2026-12-08).
pub fn choices_shown(box_: &ApprovalBox, screen: &str) -> Option<usize> {
    choices_shown_in(box_, &screen.lines().collect::<Vec<_>>())
}

pub(crate) fn choices_shown_in(box_: &ApprovalBox, lines: &[&str]) -> Option<usize> {
    if box_.choices.is_empty() {
        return None;
    }
    let end = lines.iter().rposition(|l| !l.trim().is_empty())? + 1;
    let lines = &lines[..end];
    let foot = &lines[lines.len().saturating_sub(box_.choices.len() * 3 + 8)..];
    let mut from = 0;
    let mut marked = Vec::new();
    for (at, choice) in box_.choices.iter().enumerate() {
        let number = format!("{}. ", choice.index);
        let found = (from..foot.len()).find(|&n| {
            let t = foot[n].trim();
            let t = t.strip_prefix(['❯', '›', '>']).map_or(t, str::trim_start);
            let t = t.strip_prefix(number.as_str()).unwrap_or(t).trim_end();
            !t.is_empty() && (t == choice.label || (t.chars().count() >= 12 && choice.label.starts_with(t)))
        })?;
        // (Its choices together: a wrapped label's rest at most between two.)
        if at > 0 && found > from + 2 {
            return None;
        }
        if foot[found].trim_start().starts_with(['❯', '›', '>']) {
            marked.push(at);
        }
        from = found + 1;
    }
    (marked.len() == 1).then(|| marked[0])
}

/// The tool of a box asking to trust a folder ([`trust_box`]).
pub const TRUST_TOOL: &str = olo_armada_proto::FOLDER_TRUST_TOOL;

/// A folder its harness asks to trust before it begins, as a box: its question ("Trust
/// /var/tmp/new?"), the folder as its command, and the dialog's own choices. Its yes is
/// kept by the harness for the folder (Claude Code remembers it), so a person's yes is one
/// that changes what is kept; the daemon answers it itself for the agent's own folder
/// (`ArmadaEngine`'s watch).
pub fn trust_box(trust: &olo_agent_screen::FolderTrustPrompt, screen: &str) -> ApprovalBox {
    use std::hash::{Hash, Hasher};
    let choices = trust
        .choices
        .iter()
        .enumerate()
        .map(|(i, label)| {
            let no = i != trust.trust_index && olo_agent_screen::trust_says_no(label);
            ApprovalChoice { index: i + 1, label: label.clone(), changes_mode: i == trust.trust_index, safe_once: false, is_reject: no }
        })
        .collect();
    let mut h = std::collections::hash_map::DefaultHasher::new();
    ("trust", &trust.folder, trust.is_add_dir, &trust.choices).hash(&mut h);
    ApprovalBox {
        approval_id: new_id(),
        tool: Some(TRUST_TOOL.into()),
        command: trust.folder.clone(),
        // (What else its yes trusts, in its own words, where it names a repository: the
        // person reads it before saying yes. Read in part, in a terminal too short for its
        // head, it says so.)
        summary: match (&trust.repository_said, codex_trust_words(screen)) {
            _ if !trust.whole => format!("{} Its terminal is too short to show the whole question: read it there, taller, before answering.", trust.question),
            (Some(said), _) => format!("{} {said}", trust.question),
            // (Codex's own words of what trusting a folder lets in.)
            (None, Some(said)) => format!("{} {said}", trust.question),
            (None, None) => trust.question.clone(),
        },
        choices,
        raw_box: box_rows(screen),
        raised_at: now_ms(),
        reraise_count: 0,
        screen_key: format!("{:016x}", h.finish()),
        words_from: "screen".into(),
        // (A folder, no call: nothing of it hidden, unless its head is cut off.)
        shown_whole: trust.whole,
        unread: false,
    }
}

/// Whether a person's dialog read a moment ago stands on `screen` still, shown in part: its
/// foot that says Enter confirms is the last row with anything on it, and one of its own
/// choices (`labels`) is in the rows just over that. Claude Code drawing a dialog again in
/// a terminal shorter than it leaves frames with a row of it missing: a repository's trust
/// with no "Yes, I trust this folder and its repository" between "❯ No, exit" and its foot
/// was read as a nameless question, the app's banner for that changed the terminal's rows,
/// Claude Code drew it again, and the two went round twice a second for minutes
/// (2026-12-08, the builder's pictures). Only for one that stood: never a first reading.
fn stands_in_part(labels: &[&str], screen: &str) -> bool {
    let rows: Vec<&str> = screen.lines().map(str::trim).filter(|l| !l.is_empty()).collect();
    let Some((foot, over)) = rows.split_last() else { return false };
    if !foot.to_ascii_lowercase().starts_with("enter to confirm") {
        return false;
    }
    over.iter().rev().take(4).any(|row| {
        let t = row.strip_prefix(['❯', '›', '>']).map_or(*row, str::trim_start);
        let t = t.split_once(". ").filter(|(n, _)| !n.is_empty() && n.chars().all(|c| c.is_ascii_digit())).map_or(t, |(_, rest)| rest);
        labels.contains(&t)
    })
}

/// Whether `now` is the box `prev` was: by what the shared reader keys it by, where both
/// have it; else (Pi's, or one from before 2026-12-07) by its tool, command and choices.
fn same_box(prev: &ApprovalBox, now: &ApprovalBox) -> bool {
    if !prev.screen_key.is_empty() || !now.screen_key.is_empty() {
        return prev.screen_key == now.screen_key;
    }
    let labels = |b: &ApprovalBox| b.choices.iter().map(|c| c.label.clone()).collect::<Vec<_>>();
    prev.tool == now.tool && prev.command == now.command && labels(prev) == labels(now)
}

/// Whether two states are one standing moment of the agent's, so nothing is raised again:
/// the same box (its words may be redrawn under a spinner, and come whole from a hook), the
/// same question, the same menu; else whether they are equal. (2026-12-07: one box was
/// raised as `approval_needed` 59 times, about once a second, as its spinner turned.)
pub fn same_standing(a: &AgentState, b: &AgentState) -> bool {
    match (a, b) {
        (AgentState::WaitingApproval(x), AgentState::WaitingApproval(y)) => x.approval_id == y.approval_id,
        (AgentState::WaitingQuestion(x), AgentState::WaitingQuestion(y)) | (AgentState::QueuedQuestion(x), AgentState::QueuedQuestion(y)) => x.question_id == y.question_id,
        (AgentState::SlowResponseMenu { options: x, .. }, AgentState::SlowResponseMenu { options: y, .. }) => x == y,
        _ => a == b,
    }
}

/// Evaluate deterministic per-agent allow rules against an [`ApprovalBox`].
/// Returns the safe `--once` choice index if a rule explicitly matches (never a mode-changing choice!).
pub fn matches_allow_rule(rules: &[AllowRule], box_: &ApprovalBox) -> Option<usize> {
    if rules.is_empty() {
        return None;
    }
    let once_idx = box_.choices.iter().find(|c| c.safe_once && !c.changes_mode)?.index;
    let cmd = box_.command.as_deref().unwrap_or("");
    let tool = box_.tool.as_deref().unwrap_or("");
    for rule in rules {
        if let Some(ref rt) = rule.tool
            && !tool.eq_ignore_ascii_case(rt)
        {
            continue;
        }
        if let Some(ref prefix) = rule.command_prefix
            && !cmd.starts_with(prefix)
        {
            continue;
        }
        if let Some(ref path_prefix) = rule.path_prefix
            && !box_.raw_box.contains(path_prefix)
        {
            continue;
        }
        if rule.tool.is_some() || rule.command_prefix.is_some() || rule.path_prefix.is_some() {
            return Some(once_idx);
        }
    }
    None
}

/// Honest cross-CLI slash command for `compact` (None if unsupported by CLI).
pub fn compact_command(cli: CliKind) -> Option<&'static str> {
    match cli {
        CliKind::Claude => Some("/compact\r"),
        CliKind::Codex => Some("/compact\r"),
        CliKind::Antigravity => Some("/compact\r"),
        CliKind::Pi => Some("/compact\r"),
        CliKind::Command => None,
    }
}

/// Honest cross-CLI slash command for `set-effort` (None if unsupported live by CLI).
pub fn set_effort_command(cli: CliKind, effort: Effort) -> Option<String> {
    match cli {
        CliKind::Claude => Some(format!("/effort {}\r", effort.as_str())),
        CliKind::Codex => None, // The daemon checks each redraw as it steps through Codex’s effort levels.
        CliKind::Antigravity => Some(format!("/effort {}\r", effort.as_str())),
        CliKind::Pi => Some(format!("/thinking {}\r", effort.as_str())),
        CliKind::Command => None,
    }
}

pub(crate) fn extract_numbered_options(text: &str) -> Vec<String> {
    numbered_rows(text).into_iter().map(|(_, option)| option).collect()
}

/// Each numbered row of `text`, top first: the number it shows (0 for one too long to be a
/// choice's) and its words.
fn numbered_rows(text: &str) -> Vec<(usize, String)> {
    let mut rows = Vec::new();
    for line in text.lines() {
        let t = line.trim().trim_start_matches(['❯', '›', '>', '*', '•', ' ']);
        if let Some((num, rest)) = t.split_once('.')
            && num.trim().chars().all(|c| c.is_ascii_digit())
            && !num.trim().is_empty()
            && !rest.trim().is_empty()
        {
            rows.push((num.trim().parse().unwrap_or(0), rest.trim().to_owned()));
        }
    }
    rows
}

/// What a screen says of an account signed out, of words the provider's filter held, of a
/// provider short of capacity, and of an account's quota spent (each folded to lower case,
/// its curly apostrophes straight).
const AUTH_EXPIRED: [&str; 5] = ["oauth token has expired", "please run /login", "authentication expired", "session expired. please log in", "401 unauthorized"];
const CONTENT_FILTERED: [&str; 3] = ["content_filter", "blocked by safety", "output blocked by content filtering"];
const CAPACITY: [&str; 6] = ["503 service unavailable", "overloaded_error", "model is currently overloaded", "no capacity available for model", "high demand", "capacity_exhausted"];
const QUOTA: [&str; 4] = ["usage limit reached", "quota exceeded", "you've hit your limit", "rate limit exceeded for account"];

/// A notice's detail (signed out, filtered, capacity, quota): its own words, never the
/// harness's drawing. Of the error surface (`surface`: each row's place on the screen and
/// its text, the harness's field left out, whose first row is `field`), each row without a
/// box's edges, and none a border alone: the last row that says what was matched
/// (`phrases`); over the field, with its lines wrapped under it (3 rows at most); under it
/// (the harness's own line there), that row alone. Where no row says it, the last 3 over
/// the field. Before, the bottom rows were the detail: "Transient anthropic capacity
/// (retrying in 30s) — │ > │ | ╰──╯ | ? for shortcuts", Claude Code's field and its hint
/// (builder-2's pictures, found-3).
fn notice_said(field: Option<usize>, surface: &[(usize, &str)], phrases: &[&str]) -> String {
    let field = field.unwrap_or(usize::MAX);
    let edge = |c: char| c.is_whitespace() || ('\u{2500}'..='\u{257F}').contains(&c);
    let rows: Vec<(usize, &str)> = surface.iter().map(|(idx, l)| (*idx, l.trim_matches(edge))).filter(|(_, l)| !l.is_empty()).collect();
    let folded = |l: &str| l.to_ascii_lowercase().replace(['’', '‘'], "'");
    let said: Vec<&str> = match rows.iter().rposition(|(_, l)| phrases.iter().any(|p| folded(l).contains(p))) {
        Some(at) if rows[at].0 > field => vec![rows[at].1],
        // (Its row, and those straight under it over the field: a long line wrapped.)
        Some(at) => rows[at..].iter().enumerate().take_while(|(n, (idx, _))| *idx == rows[at].0 + n && *idx < field).take(3).map(|(_, (_, l))| *l).collect(),
        None => {
            let over: Vec<&str> = rows.iter().filter(|(idx, _)| *idx < field).map(|(_, l)| *l).collect();
            over[over.len().saturating_sub(3)..].to_vec()
        }
    };
    said.join(" | ")
}

fn tail_summary(text: &str, max_lines: usize) -> String {
    let non_empty: Vec<&str> = text.lines().map(str::trim).filter(|l| !l.is_empty()).collect();
    let start = non_empty.len().saturating_sub(max_lines);
    non_empty[start..].join(" | ")
}

fn file_mtime_ms(p: &Path) -> i64 {
    fs::metadata(p).and_then(|m| m.modified()).ok().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map(|d| d.as_millis() as i64).unwrap_or(0)
}

pub(crate) fn find_file_containing(root: &Path, needle: &str, ext: &str) -> Option<PathBuf> {
    collect_files_with_ext(root, ext).into_iter().find(|p| p.file_name().and_then(|s| s.to_str()).is_some_and(|n| n.contains(needle)))
}

pub(crate) fn collect_files_with_ext(root: &Path, ext: &str) -> Vec<PathBuf> {
    let mut out = Vec::new();
    if !root.is_dir() {
        return out;
    }
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = fs::read_dir(dir) else { continue };
        for e in entries.flatten() {
            let p = e.path();
            if p.is_dir() {
                stack.push(p);
            } else if p.extension().and_then(|s| s.to_str()) == Some(ext) {
                out.push(p);
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn codex_faster_model_guard_opens_only_its_config() {
        let id = new_id();
        let dir = crate::engine::tests::TestDir(std::env::temp_dir().join(format!("codex-keys-{}", &id[id.len() - 8..])));
        let home = dir.join("dana");
        let cwd = home.join("projects/studio");
        let local = cwd.join(".codex/config.toml");
        let fallback = home.join(".codex");
        let explicit = dir.join("codex");
        let system = dir.join("etc/codex/config.toml");
        let write = |path: &Path, text| {
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, text).unwrap();
        };
        write(&system, "");
        write(&local, "");
        write(&fallback.join("config.toml"), "model = \"test\"");
        write(&explicit.join("config.toml"), "model = \"test\"");
        let mut manifest = AgentManifest::minimal("site", "builder", CliKind::Codex, cwd.to_string_lossy());
        for codex_home in [&fallback, &explicit] {
            if codex_home == &explicit {
                manifest.env.insert("CODEX_HOME".into(), explicit.to_string_lossy().into_owned());
                write(&fallback.join("config.toml"), "[tui.keymap.list]\naccept = [\"2\"]\n");
            }
            let store = Store::of(&home, &manifest.cwd, &manifest.env, &dir.join("reads"));
            assert_eq!(&store.codex, codex_home);
            let mut opened = Vec::new();
            assert!(codex_picker_keys_in(&manifest, &store.codex, None, &system, |path| {
                assert!(path.starts_with(dir.as_path()), "attempted to open {}", path.display());
                opened.push(path.to_owned());
                fs::read_to_string(path)
            }));
            assert_eq!(opened, [codex_home.join("config.toml"), system.clone(), local.clone()]);
            manifest.flags.push(r#"-c=tui.keymap.list.accept=["2"]"#.into());
            assert!(!codex_picker_keys_in(&manifest, &store.codex, None, &system, |path| fs::read_to_string(path)));
            manifest.flags.clear();
        }
    }

    /// Every agent starts in its harness's auto mode, so that what the harness flags is refused
    /// or put to its lead (Ben, 2026-12-08), save where a person chose otherwise: Full
    /// Permissions, or a mode the manifest's own flags (or Codex's sandbox) name, which stands as
    /// it is. Pi has none. A harness too old for its auto mode fails its start in words a person
    /// acts on, from what it says (the words below are each program's own, from this host).
    #[test]
    fn agents_start_in_auto_mode_unless_a_person_chose_otherwise() {
        let argv = |cli: CliKind, flags: &[&str], change: fn(&mut AgentManifest)| {
            let mut m = AgentManifest::minimal("t1", "b-1", cli, "/var/tmp/repo");
            m.flags = flags.iter().map(|f| (*f).to_owned()).collect();
            change(&mut m);
            build_spawn_argv(&m, None).join(" ")
        };
        let none: fn(&mut AgentManifest) = |_| {};
        assert!(argv(CliKind::Claude, &[], none).contains("--permission-mode auto"));
        // (Codex's: its reviewer, with no sandbox, by its three settings and never the flag
        // whose own sandbox comes after them; the same at a resume.)
        let codex_auto = "-c approvals_reviewer=\"auto_review\" -c approval_policy=\"on-request\" -c sandbox_mode=\"danger-full-access\"";
        let codex = argv(CliKind::Codex, &[], none);
        assert!(codex.contains(codex_auto) && !codex.contains("--approve-for-me"), "{codex}");
        let resumed = build_spawn_argv(&AgentManifest::minimal("t1", "b-1", CliKind::Codex, "/var/tmp/repo"), Some("conv-1")).join(" ");
        assert!(resumed.contains("resume conv-1") && resumed.contains(codex_auto) && !resumed.contains("--approve-for-me"), "{resumed}");
        assert!(argv(CliKind::Antigravity, &[], none).contains("--mode auto"));
        assert!(!argv(CliKind::Pi, &[], none).contains("auto"));
        // (A person's choice stands, and auto mode isn't added beside it.)
        let claude_plan = argv(CliKind::Claude, &["--permission-mode", "plan"], none);
        assert!(claude_plan.ends_with("--permission-mode plan") && claude_plan.matches("--permission-mode").count() == 1, "{claude_plan}");
        assert!(!argv(CliKind::Claude, &["--permission-mode=acceptEdits"], none).contains("auto"));
        assert!(!argv(CliKind::Codex, &["-a", "on-request"], none).contains("approvals_reviewer"));
        assert!(!argv(CliKind::Codex, &["-c", "approval_policy=\"never\""], none).contains("approvals_reviewer"));
        assert!(!argv(CliKind::Codex, &[], |m| m.policy.sandbox = Some("read-only".into())).contains("approvals_reviewer"));
        assert!(!argv(CliKind::Codex, &["--config=sandbox_mode=\"read-only\""], none).contains("approvals_reviewer"));
        assert!(!argv(CliKind::Codex, &["--yolo"], none).contains("approvals_reviewer"));
        assert!(!argv(CliKind::Antigravity, &["--mode", "plan"], none).contains("--mode auto"));
        for cli in [CliKind::Claude, CliKind::Codex, CliKind::Antigravity] {
            let full = argv(cli, &[], |m| m.policy.full_permissions = true);
            assert!(!full.contains("auto") && !full.contains("approve-for-me"), "{full}");
        }
        // (What each says, on this host, of an option it doesn't take.)
        let claude = "error: option '--permission-mode <mode>' argument 'auto' is invalid. Allowed choices are acceptEdits, bypassPermissions, default, plan.";
        // (Codex's, from before its reviewer, as serde says of a word it doesn't know: not seen,
        // no such build having been run here.)
        let codex = "Error loading config.toml: unknown variant `auto_review`, expected `user`";
        assert!(too_old_for_auto(CliKind::Claude, claude).is_some_and(|said| said.starts_with("Claude Code on this host is too old for its auto mode") && said.contains("claude update")));
        assert!(too_old_for_auto(CliKind::Codex, codex).is_some_and(|said| said.contains("Full Permissions")));
        assert_eq!(too_old_for_auto(CliKind::Claude, "error: option '--model <model>' argument 'x' is invalid."), None);
    }

    #[test]
    fn codex_slow_menu_leaves_on_the_first_read_without_its_choices() {
        let menu = "Taking longer than expected...\n1. Keep waiting\n2. Switch to a faster model";
        let (open, _) = classify_screen(CliKind::Codex, menu, &AgentState::Working);
        assert!(matches!(open, AgentState::SlowResponseMenu { .. }));
        for screen in [
            "",
            "• We can SWITCH TO A FASTER MODEL.",
            "Taking longer than expected...\n1. Keep waiting",
            &format!("{menu}\n\n› Ask Codex to do anything\n  GPT-5.5 default · ~/work"),
        ] {
            let (state, _) = classify_screen(CliKind::Codex, screen, &open);
            assert!(!matches!(state, AgentState::SlowResponseMenu { .. }), "{screen:?} kept the menu open");
        }
    }

    #[test]
    fn never_uses_continue_and_classifies_typed_states() {
        let m = AgentManifest::minimal("t1", "b-1", CliKind::Antigravity, "/var/tmp/repo");
        let argv = build_spawn_argv(&m, Some("conv-123"));
        assert!(argv.contains(&"--resume".to_owned()) && argv.contains(&"conv-123".to_owned()));
        assert!(!argv.iter().any(|a| a == "--continue" || a == "-c"));

        // Capacity 503 vs QuotaExhausted strictly separated!
        let (st_cap, _) = classify_screen(CliKind::Antigravity, "HTTP 503 Service Unavailable - overloaded", &AgentState::Working);
        assert!(matches!(st_cap, AgentState::ProviderCapacity { .. }));

        let (st_quota, _) = classify_screen(CliKind::Claude, "You've hit your limit - usage limit reached", &AgentState::Working);
        assert!(matches!(st_quota, AgentState::QuotaExhausted { .. }));

        // Codex slow-response menu detected distinctly.
        let (st_slow, _) = classify_screen(CliKind::Codex, "Taking longer than expected...\n1. Keep waiting\n2. Switch to a faster model", &AgentState::Working);
        assert!(matches!(st_slow, AgentState::SlowResponseMenu { .. }));

        // Structured approval box flags mode-changing choice and matches deterministic allow rule only on safe_once.
        // (A box shows its mark on one choice: without one, a screen only quotes a box.)
        let (st_app, _) = classify_screen(CliKind::Claude, "Do you want to proceed?\n$ git status --short\n❯ 1. Yes\n  2. Yes, and don't ask again for git commands\n  3. No", &AgentState::Working);
        let AgentState::WaitingApproval(box_) = st_app else { panic!("expected WaitingApproval") };
        assert!(box_.choices[0].safe_once && !box_.choices[0].changes_mode);
        assert!(box_.choices[1].changes_mode && !box_.choices[1].safe_once);
        let rules = vec![AllowRule { tool: Some("bash".into()), command_prefix: Some("git status".into()), path_prefix: None, note: None }];
        assert_eq!(matches_allow_rule(&rules, &box_), Some(1));
    }

    /// An import never changes a harness's record: from another home it is written whole,
    /// its home and folder rewritten, beside where it goes and put there; a record of that
    /// id already there is left as it is; onto itself, nothing is read or written (the
    /// lead's 478 MB conversation was read whole and written back over itself, 2026-12-08),
    /// and where its folder would have to be rewritten in it, refused. A resume of a harness
    /// that says nothing of its conversation is proven by its record written past its size.
    #[test]
    fn an_import_never_changes_a_harness_record() {
        use std::os::unix::fs::{MetadataExt, PermissionsExt};
        let base = crate::engine::tests::short_test_dir("resume-test");
        let src_home = base.join("src_home");
        let dst_home = base.join("dst_home");
        let src_cwd = "/home/sam/src/project";
        let dst_cwd = "/home/kim/src/project";
        let conv_id = "conv-abc-999";
        let dst = Store::of(&dst_home, dst_cwd, &Default::default(), &base.join("reads"));

        let src_file = claude_transcript(&src_home, src_cwd, conv_id);
        fs::create_dir_all(src_file.parent().unwrap()).unwrap();
        let lines = format!("{{\"cwd\":\"{src_cwd}\",\"step\":1}}\n{{\"cwd\":\"{src_cwd}/sub\",\"home\":\"{}\"}}\n", src_home.display());
        fs::write(&src_file, &lines).unwrap();
        let imported = import_session(CliKind::Claude, &src_home, &dst, conv_id, src_cwd, dst_cwd).unwrap();
        let dst_file = claude_transcript(&dst_home, dst_cwd, conv_id);
        assert_eq!((imported.transcript_path.as_path(), imported.same_file), (dst_file.as_path(), false));
        assert_eq!(fs::read_to_string(&dst_file).unwrap(), lines.replace(src_cwd, dst_cwd).replace(&src_home.to_string_lossy().to_string(), &dst_home.to_string_lossy()));
        assert_eq!(fs::read_to_string(&src_file).unwrap(), lines, "the source was changed");
        assert_eq!(fs::read_dir(dst_file.parent().unwrap()).unwrap().count(), 1, "something was left beside it");

        // (Again: there already, never replaced.)
        fs::write(&dst_file, "theirs\n").unwrap();
        assert!(import_session(CliKind::Claude, &src_home, &dst, conv_id, src_cwd, dst_cwd).unwrap_err().contains("never replaced"));
        assert_eq!(fs::read_to_string(&dst_file).unwrap(), "theirs\n");

        // (Onto itself: made unreadable, it is still pointed at, and left as it was.)
        let own = Store::of(&src_home, src_cwd, &Default::default(), &base.join("reads"));
        let before = fs::metadata(&src_file).unwrap();
        fs::set_permissions(&src_file, fs::Permissions::from_mode(0o000)).unwrap();
        let same = import_session(CliKind::Claude, &src_home, &own, conv_id, src_cwd, src_cwd);
        fs::set_permissions(&src_file, fs::Permissions::from_mode(0o600)).unwrap();
        let same = same.unwrap();
        assert!(same.same_file && same.transcript_path == src_file);
        let after = fs::metadata(&src_file).unwrap();
        assert_eq!((after.dev(), after.ino(), after.len(), after.mtime_nsec()), (before.dev(), before.ino(), before.len(), before.mtime_nsec()));
        // (Two folders Claude Code keeps under one name: the one file, its folder to be
        // rewritten in it. Refused, and left as it was.)
        let collides = "/home/sam/src-project";
        assert_eq!(claude_project_key(collides), claude_project_key(src_cwd));
        assert!(import_session(CliKind::Claude, &src_home, &own, conv_id, src_cwd, collides).unwrap_err().contains("never changed"));
        assert_eq!(fs::read_to_string(&src_file).unwrap(), lines);

        // A harness that says nothing of its conversation: its resume proven by its record
        // written past its size by its first turn, and not where it wasn't.
        let size = fs::metadata(&dst_file).unwrap().len();
        assert!(verify_resume_stage1_loaded(CliKind::Claude, &dst, dst_cwd, conv_id, "Ready").is_ok());
        assert!(matches!(verify_resume_wrote(CliKind::Claude, &dst, dst_cwd, conv_id, size), Err(AgentState::ResumeMismatch { .. })));
        fs::write(&dst_file, "theirs\n{\"step\":3}\n").unwrap();
        assert!(verify_resume_wrote(CliKind::Claude, &dst, dst_cwd, conv_id, size).is_ok());
    }

    /// A backup before each resume keeps the newest two of a conversation, whole, however
    /// many starts there are (a host's backups grew by a whole conversation a start, 478 MB
    /// for the lead's); what was kept before, flat beside them, is the host's retention's to
    /// remove, never this.
    #[test]
    fn a_backup_keeps_the_newest_two_of_a_conversation_and_leaves_what_was_there() {
        let base = crate::engine::tests::short_test_dir("backup-test");
        let (home, cwd) = (base.join("home"), "/home/sam/src/project");
        let store = Store::of(&home, cwd, &Default::default(), &base.join("reads"));
        let record = claude_transcript(&home, cwd, "conv-1");
        fs::create_dir_all(record.parent().unwrap()).unwrap();
        let backups = base.join("backups");
        fs::create_dir_all(&backups).unwrap();
        let before = backups.join("claude-conv-1-1700000000000.bak");
        fs::write(&before, "kept before\n").unwrap();
        for turn in 1..=3 {
            fs::write(&record, format!("{{\"cwd\":\"{cwd}\",\"turn\":{turn}}}\n")).unwrap();
            assert!(matches!(backup_conversation(CliKind::Claude, &store, cwd, "conv-1", &backups).unwrap(), Backup::Cloned(_) | Backup::Copied(_)));
        }
        let mut kept: Vec<String> = fs::read_dir(backups.join("claude-conv-1")).unwrap().flatten().map(|e| fs::read_to_string(e.path()).unwrap()).collect();
        kept.sort();
        assert_eq!(kept, [format!("{{\"cwd\":\"{cwd}\",\"turn\":2}}\n"), format!("{{\"cwd\":\"{cwd}\",\"turn\":3}}\n")]);
        assert_eq!(fs::read_to_string(&before).unwrap(), "kept before\n");
    }

    #[test]
    fn pi_is_a_harness_of_its_own() {
        let base = crate::engine::tests::short_test_dir("pi-test");
        let src_home = base.join("src_home");
        let dst_home = base.join("dst_home");
        let src_cwd = "/home/sam/src/project";
        let dst_cwd = "/home/kim/src/project";
        // First-class Pi harness: spawn flags, thinking/compact verbs, session import & state detection.
        let mut pi_m = AgentManifest::minimal("t1", "b-pi", CliKind::Pi, dst_cwd);
        pi_m.model = Some("ep/model-x".into());
        pi_m.effort = Some(Effort::Max);
        pi_m.policy.deny_tools = vec!["edit".into(), "write".into()];
        let pi_argv = build_spawn_argv(&pi_m, Some("pi-sess-42"));
        assert!(pi_argv.contains(&"--session-id".to_owned()) && pi_argv.contains(&"pi-sess-42".to_owned()));
        assert!(pi_argv.contains(&"--thinking".to_owned()) && pi_argv.contains(&"max".to_owned()));
        assert!(pi_argv.contains(&"--exclude-tools".to_owned()) && pi_argv.contains(&"edit,write".to_owned()));
        assert_eq!(compact_command(CliKind::Pi), Some("/compact\r"));
        assert_eq!(set_effort_command(CliKind::Pi, Effort::XHigh).as_deref(), Some("/thinking xhigh\r"));
        assert_eq!(classify_screen(CliKind::Pi, "Done.\n❯ ", &AgentState::Working).0, AgentState::Idle);
        assert_eq!(classify_screen(CliKind::Pi, "⠋ Thinking...", &AgentState::Idle).0, AgentState::Working);

        let pi_src = src_home.join(".pi/agent/sessions");
        fs::create_dir_all(&pi_src).unwrap();
        fs::write(pi_src.join("2026-12-03_pi-sess-42.jsonl"), format!("{{\"cwd\":\"{src_cwd}\"}}\n{{\"step\":2}}\n")).unwrap();
        let dst = Store::of(&dst_home, dst_cwd, &Default::default(), &base.join("reads"));
        let pi = import_session(CliKind::Pi, &src_home, &dst, "pi-sess-42", src_cwd, dst_cwd).unwrap();
        assert_eq!(fs::read_to_string(pi.transcript_path).unwrap(), format!("{{\"cwd\":\"{dst_cwd}\"}}\n{{\"step\":2}}\n"));

        // A blank model is none: no harness is given `--model ""` (a manifest kept from
        // before blank was taken as none), and one named is given as named.
        for cli in [CliKind::Claude, CliKind::Codex, CliKind::Antigravity, CliKind::Pi] {
            let mut m = AgentManifest::minimal("t1", "lead", cli, dst_cwd);
            for blank in ["", "  "] {
                m.model = Some(blank.into());
                let argv = build_spawn_argv(&m, None);
                assert!(!argv.iter().any(|a| a == "--model" || a == "-m"), "{cli:?} given a blank model: {argv:?}");
            }
            m.model = Some("opus".into());
            let argv = build_spawn_argv(&m, None);
            assert!(argv.windows(2).any(|w| (w[0] == "--model" || w[0] == "-m") && w[1] == "opus"), "{cli:?}: {argv:?}");
        }

        // Full-permissions launch flags verified across all 4 harnesses.
        for (cli, expected_flag) in [
            (CliKind::Claude, "--dangerously-skip-permissions"),
            (CliKind::Codex, "--dangerously-bypass-approvals-and-sandbox"),
            (CliKind::Antigravity, "--dangerously-skip-permissions"),
            (CliKind::Pi, "--approve"),
        ] {
            let mut m = AgentManifest::minimal("t1", "lead", cli, dst_cwd);
            m.policy.full_permissions = true;
            m.policy.sandbox = Some("workspace-write".into());
            let argv = build_spawn_argv(&m, None);
            assert!(argv.contains(&expected_flag.to_owned()), "{cli:?}: missing {expected_flag} in {argv:?}");
            if cli == CliKind::Codex {
                assert!(!argv.contains(&"-s".to_owned()), "Codex full_permissions must not also pass -s sandbox");
            }
        }

    }

    /// Pi's box, read by Pi's own reader from its last 28 rows (the shared reader doesn't know
    /// Pi's screens): each choice is the number its row shows, the key `oa approve` types. A
    /// box whose numbers don't run 1, 2, 3 … from 1 is unread, its choices never guessed: one
    /// whose first choice is above the rows read (a tall terminal's rows under it), where its
    /// 2 was read as choice 1 and its 3, No, as choice 2, so `oa approve … 2` meant as No
    /// typed "2", don't ask again; and one under a numbered list taken in with it.
    /// (box-mends, found by builder-3 in aa-rules.)
    #[test]
    fn pis_box_choices_are_the_numbers_it_shows_and_one_read_short_or_under_a_list_is_unread() {
        let codex_box = |command: &str| {
            format!("  Would you like to run the following command?\n\n  $ {command}\n\n› 1. Yes, proceed (y)\n  2. Yes, and don't ask again for commands that start with `{command}` (p)\n  3. No, and tell Codex what to do differently (esc)\n\n  Press enter to confirm or esc to cancel")
        };
        let read = |screen: &str| match classify_screen(CliKind::Pi, screen, &AgentState::Working).0 {
            AgentState::WaitingApproval(b) => b,
            other => panic!("no box read: {other:?}\n{screen}"),
        };
        let choices = |b: &ApprovalBox| b.choices.iter().map(|c| (c.index, c.safe_once, c.changes_mode, c.is_reject)).collect::<Vec<_>>();

        // The plain box, as before: its three choices by their numbers.
        let plain = read(&codex_box("make deploy"));
        assert!(!plain.unread);
        assert_eq!(plain.command.as_deref(), Some("make deploy"));
        assert_eq!(choices(&plain), [(1, true, false, false), (2, false, true, false), (3, false, false, true)]);
        assert_eq!(plain.choices[2].label, "No, and tell Codex what to do differently (esc)");

        // Its first choice above the 28 rows read: the rows of a tall terminal under it, its
        // own footer at the foot.
        let mut rows: Vec<String> = codex_box("make deploy").lines().map(str::to_owned).collect();
        rows.extend(std::iter::repeat_n(String::new(), 23));
        rows.push("  ~/src/site (main)".into());
        let tall = read(&rows.join("\n"));
        assert!(!tall.raw_box.contains("1. Yes, proceed") && tall.raw_box.contains("2. Yes, and don't ask again"), "{}", tall.raw_box);
        assert!(tall.unread && tall.choices.is_empty(), "{:?}", choices(&tall));

        // A numbered list over it, in what the agent said, taken in with it.
        let listed = read(&format!("● Here is the plan:\n  1. Build the site\n  2. Deploy it\n\n{}", codex_box("make deploy")));
        assert!(listed.unread && listed.choices.is_empty(), "{:?}", choices(&listed));
        assert_eq!(listed.command.as_deref(), Some("make deploy"));
    }

    #[test]
    fn claude_tool_use_progress_marks_non_final_until_end_turn_appended() {
        let base = crate::engine::tests::short_test_dir("harness-endturn");
        fs::create_dir_all(&base).unwrap();
        let transcript = base.join("conv-ready.jsonl");

        // Screen already looks idle, while Claude's transcript currently ends with a mid-turn `tool_use` progress text.
        let tool_use_line = r#"{"type":"assistant","message":{"role":"assistant","stop_reason":"tool_use","content":[{"type":"text","text":"Before sending, a final read of the READY report."},{"type":"tool_use","id":"t1","name":"Read","input":{}}]}}"#;
        fs::write(&transcript, format!("{tool_use_line}\n")).unwrap();

        let d1 = extract_last_assistant_message_detail(Some(&transcript), "❯ ").unwrap();
        assert_eq!(d1.text, "Before sending, a final read of the READY report.");
        assert!(!d1.is_final_turn, "tool_use progress message must be marked non-final");

        // Moments later, Claude flushes the real `end_turn` line carrying READY.
        let end_turn_line = r#"{"type":"assistant","message":{"role":"assistant","stop_reason":"end_turn","content":[{"type":"text","text":"READY FRM-fix ff7cda7ab\nAll checks passed."}]}}"#;
        fs::write(&transcript, format!("{tool_use_line}\n{end_turn_line}\n")).unwrap();

        let d2 = extract_last_assistant_message_detail(Some(&transcript), "❯ ").unwrap();
        assert_eq!(d2.text, "READY FRM-fix ff7cda7ab\nAll checks passed.");
        assert!(d2.is_final_turn, "end_turn message must be marked final");

        // The next turn under way, its first step a tool with no words (a Read) and its result
        // given: the turn before's final words aren't this turn's, as Claude Code 2.1.339
        // writes them (a prompt, a tool_use alone, its tool_result).
        let prompt = r#"{"type":"user","message":{"role":"user","content":"Read the file and reply with its two code words."}}"#;
        let read = r#"{"type":"assistant","message":{"role":"assistant","stop_reason":"tool_use","content":[{"type":"tool_use","id":"t2","name":"Read","input":{"file_path":"/x"}}]}}"#;
        let result = r#"{"type":"user","message":{"role":"user","content":[{"type":"tool_result","tool_use_id":"t2","content":"WAKE-MID WAKE-LAST"}]}}"#;
        fs::write(&transcript, format!("{tool_use_line}\n{end_turn_line}\n{prompt}\n{read}\n{result}\n")).unwrap();
        let d3 = extract_last_assistant_message_detail(Some(&transcript), "❯ ").unwrap();
        assert!(!d3.is_final_turn, "the turn before's words taken for this turn's: {}", d3.text);
        // (Its answer written, with Claude Code's own records after it: final.)
        let answer = r#"{"type":"assistant","message":{"role":"assistant","stop_reason":"end_turn","content":[{"type":"text","text":"WAKE-MID WAKE-LAST"}]}}"#;
        let after = r#"{"type":"system","subtype":"stop_hook_summary"}"#;
        fs::write(&transcript, format!("{tool_use_line}\n{end_turn_line}\n{prompt}\n{read}\n{result}\n{answer}\n{after}\n")).unwrap();
        let d4 = extract_last_assistant_message_detail(Some(&transcript), "❯ ").unwrap();
        assert!(d4.is_final_turn && d4.text == "WAKE-MID WAKE-LAST", "{d4:?}");
        // (A slash command's own entries after it are no turn under way: still final.)
        let command = r#"{"type":"user","message":{"role":"user","content":"<command-name>/cost</command-name>"}}"#;
        let output = r#"{"type":"user","message":{"role":"user","content":"<local-command-stdout>Total cost: $0.01</local-command-stdout>"}}"#;
        fs::write(&transcript, format!("{answer}\n{command}\n{output}\n")).unwrap();
        assert!(extract_last_assistant_message_detail(Some(&transcript), "❯ ").unwrap().is_final_turn, "a slash command taken for a turn under way");

    }

    /// Claude Code's first start, its folder to trust, as it really draws it: a box of its
    /// own words, the two choices it shows in order, none a yes "once" that Auto Approve or
    /// an allow rule would press; and where it trusts a repository too, the box says so in
    /// its own words. (The reader before made up "Yes (once)" / "No", and pressed "1": "No,
    /// exit".)
    #[test]
    fn a_folder_to_trust_is_a_box_of_its_own_words_that_nothing_presses_a_digit_on() {
        let fixtures = concat!(env!("CARGO_MANIFEST_DIR"), "/../agent-screen/tests/fixtures/");
        let read = |name: &str| fs::read_to_string(format!("{fixtures}{name}")).unwrap();
        let (state, _) = classify_screen(CliKind::Claude, &read("claude-2.1.339-first-start-no-repository-120x40.txt"), &AgentState::Starting);
        let AgentState::WaitingApproval(asked) = state else { panic!("not a box: {state:?}") };
        assert_eq!(asked.tool.as_deref(), Some(TRUST_TOOL));
        assert_eq!(asked.choices.iter().map(|c| c.label.as_str()).collect::<Vec<_>>(), ["No, exit", "Yes, I trust this folder"]);
        assert!(asked.choices.iter().all(|c| !c.safe_once), "nothing presses a yes of its own on it");
        assert!(asked.choices[0].is_reject && asked.choices[1].changes_mode);
        assert_eq!(matches_allow_rule(&[AllowRule { tool: None, command_prefix: Some(String::new()), path_prefix: None, note: None }], &asked), None);

        let (state, _) = classify_screen(CliKind::Claude, &read("claude-2.1.339-first-start-in-repository-80x24.txt"), &AgentState::Starting);
        let AgentState::WaitingApproval(asked) = state else { panic!("not a box: {state:?}") };
        assert!(asked.summary.contains("part of the repository at: /var/tmp") && asked.summary.contains("its settings can run commands"), "{}", asked.summary);
    }

    /// A notice's detail is its own words: no row of the harness's field, its box's border,
    /// or the hints under it, on screens as Claude Code (its ruled field, and its older boxed
    /// one), Codex and Antigravity draw them, each with a notice over its field. (Fault: the
    /// bottom rows were the detail: "Transient anthropic capacity (retrying in 30s) — │ > │ |
    /// ╰──╯ | ? for shortcuts", builder-2's pictures, found-3.)
    #[test]
    fn a_notices_detail_is_its_own_words_never_the_harnesss_field() {
        let fixtures = concat!(env!("CARGO_MANIFEST_DIR"), "/../agent-screen/tests/fixtures/");
        let read = |name: &str| fs::read_to_string(format!("{fixtures}{name}")).unwrap();
        let detail = |cli: CliKind, screen: &str| match classify_screen(cli, screen, &AgentState::Working).0 {
            AgentState::ProviderCapacity { detail, .. } | AgentState::AuthExpired { detail, .. } => detail,
            other => panic!("{cli:?}: not a notice: {other:?}\n{screen}"),
        };
        // (Claude Code's: the API's answer under its last message, its field ruled; then the
        // same over its older boxed field, with its hint under it.)
        let overloaded = "  ⎿  API Error (529 {\"type\":\"error\",\"error\":{\"type\":\"overloaded_error\",\"message\":\"Overloaded\"}}) · Retrying in 30 seconds… (attempt 2/10)";
        let ruled = read("claude-2.1.339-after-compact.txt").replacen("Compacted (ctrl+o to see full summary)", &format!("Compacted (ctrl+o to see full summary)\n{overloaded}"), 1);
        assert_eq!(detail(CliKind::Claude, &ruled), overloaded.trim());
        let rows: Vec<&str> = ruled.lines().collect();
        let upper = rows.iter().rposition(|l| l.trim_start().starts_with('❯')).unwrap() - 1;
        let width = rows[upper].chars().count() - 2;
        let boxed = format!("{}\n╭{}╮\n│ >{}│\n╰{}╯\n  ? for shortcuts\n", rows[..upper].join("\n"), "─".repeat(width), " ".repeat(width - 2), "─".repeat(width));
        assert_eq!(detail(CliKind::Claude, &boxed), overloaded.trim());
        // (A notice the harness draws under its field, in its hint's place: that row alone,
        // never the rows over the field that don't say it.)
        let plain = read("claude-2.1.339-after-compact.txt");
        let unavailable = "API Error: 503 Service Unavailable · Retrying in 30s";
        let under = plain.replacen("⏵⏵ auto mode on (shift+tab to cycle)", unavailable, 1);
        assert_ne!(under, plain);
        assert_eq!(detail(CliKind::Claude, &under), unavailable);
        // (Codex's, its transcript down to its field; and a sign-in run out, said on two rows.)
        let codex = read("codex-0.174.0-at-prompt.txt");
        let field = codex.find("────").unwrap();
        let unavailable = "■ stream disconnected before completion: 503 Service Unavailable; retrying 2/5 in 30s…";
        let full = format!("{}\n{unavailable}\n\n{}", codex[..field].trim_end(), &codex[field..]);
        assert_eq!(detail(CliKind::Codex, &full), unavailable);
        let signed_out = format!("{}\n■ Your access token could not be refreshed: authentication expired.\n  Run codex login, then try again.\n\n{}", codex[..field].trim_end(), &codex[field..]);
        assert_eq!(detail(CliKind::Codex, &signed_out), "■ Your access token could not be refreshed: authentication expired. | Run codex login, then try again.");
        // (Antigravity's, over its own notice in its box and its field.)
        let agy = read("agy-1.5.26-auto-notice-at-prompt.txt");
        let none = "Error: No capacity available for model gemini-4-hydrogen on the server. Retrying in 30s.";
        let at = agy.find("  ok\n").unwrap() + "  ok\n".len();
        let screen = format!("{}\n  {none}\n{}", &agy[..at], &agy[at..]);
        assert_eq!(detail(CliKind::Antigravity, &screen), none);
    }

    /// Words a person has typed in a harness's field and not sent are theirs, never the
    /// harness's notice: a draft saying "quota exceeded", "503 Service Unavailable" and
    /// "please run /login", in the fields of Claude Code (ruled, on two rows, and its older
    /// box), Codex and Antigravity, with nothing else said, reads as the field empty does.
    /// (Fault: the screen's bottom 10 rows were read for notices, the field's among them.)
    #[test]
    fn words_typed_in_a_harnesss_field_are_never_its_notice() {
        let fixtures = concat!(env!("CARGO_MANIFEST_DIR"), "/../agent-screen/tests/fixtures/");
        let read = |name: &str| fs::read_to_string(format!("{fixtures}{name}")).unwrap();
        let draft = "if it says quota exceeded or 503 Service Unavailable, please run /login";
        let notice = |state: &AgentState| {
            matches!(state, AgentState::AuthExpired { .. } | AgentState::ContentFiltered { .. } | AgentState::ProviderCapacity { .. } | AgentState::QuotaExhausted { .. })
        };
        let same = |cli: CliKind, empty: &str, typed: &str| {
            assert_ne!(empty, typed, "{cli:?}: the draft wasn't put in its field");
            let (was, _) = classify_screen(cli, empty, &AgentState::Idle);
            let (is, _) = classify_screen(cli, typed, &AgentState::Idle);
            assert!(!notice(&was), "{cli:?}: its field empty read as a notice: {was:?}");
            assert!(!notice(&is) && std::mem::discriminant(&is) == std::mem::discriminant(&was), "{cli:?}: a draft in its field read as {is:?} (empty, {was:?})\n{typed}");
        };
        let claude = read("claude-2.1.339-after-compact.txt");
        same(CliKind::Claude, &claude, &claude.replacen("❯\u{a0}\n", &format!("❯\u{a0}{draft}\n"), 1));
        let (first, rest) = draft.split_at(draft.find(", please").unwrap());
        same(CliKind::Claude, &claude, &claude.replacen("❯\u{a0}\n", &format!("❯\u{a0}{first}\n  {}\n", rest.trim_start_matches(", ")), 1));
        let rows: Vec<&str> = claude.lines().collect();
        let upper = rows.iter().rposition(|l| l.trim_start().starts_with('❯')).unwrap() - 1;
        let width = rows[upper].chars().count() - 2;
        let boxed = |said: &str| format!("{}\n╭{}╮\n│ > {said}{}│\n╰{}╯\n  ? for shortcuts\n", rows[..upper].join("\n"), "─".repeat(width), " ".repeat(width - 3 - said.chars().count()), "─".repeat(width));
        same(CliKind::Claude, &boxed(""), &boxed(draft));
        let codex = read("codex-0.174.0-at-prompt.txt");
        same(CliKind::Codex, &codex, &codex.replacen("› Ask Codex to do anything", &format!("› {draft}"), 1));
        let agy = read("agy-1.5.26-auto-notice-at-prompt.txt");
        same(CliKind::Antigravity, &agy, &agy.replacen("> Auto mode: edits & safe commands auto-approved (shift+tab to cycle)", &format!("> {draft}"), 1));
    }

    /// A folder's trust drawn again in its other form (compact, in a shorter terminal) is
    /// the same box in the same words: the app's banner, as tall as its words, sets that
    /// terminal's rows, and words that followed the form went round and round with it.
    #[test]
    fn a_folders_trust_keeps_its_words_while_it_stands() {
        let compact = fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/../agent-screen/tests/fixtures/claude-2.1.339-first-start-repository-compact.txt")).unwrap();
        let root = "/home/sam/projects/a-site-with-a-longer-name/outer";
        let long = compact.replace(
            &format!(" Trust the whole repository:\n {root}\n"),
            &format!(" This folder is part of the repository at:\n {root}\n Saying yes trusts that whole repository, including anything added there later, and its settings can run commands.\n"),
        );
        assert_ne!(long, compact);
        let (first, _) = classify_screen(CliKind::Claude, &long, &AgentState::Starting);
        let AgentState::WaitingApproval(ref asked) = first else { panic!("not a box: {first:?}") };
        let (again, _) = classify_screen(CliKind::Claude, &compact, &first);
        let AgentState::WaitingApproval(again) = again else { panic!("not a box: {again:?}") };
        assert_eq!((again.approval_id.as_str(), again.summary.as_str()), (asked.approval_id.as_str(), asked.summary.as_str()));
    }

    /// Codex 0.174's screen once it has compacted (`/compact`: "• Context compacted · 0s",
    /// its prompt below), as the real Codex drew it against `tools/dev/mock-openai`: read as
    /// a compaction, at its prompt. Codex has no report of its own to say so.
    #[test]
    fn codexs_compacted_screen_is_read_at_its_prompt() {
        let screen = fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/../agent-screen/tests/fixtures/codex-0.174.0-after-compact.txt")).unwrap();
        let (state, compacted) = classify_screen(CliKind::Codex, &screen, &AgentState::Idle);
        assert!(compacted && matches!(state, AgentState::Idle), "{state:?}, compacted {compacted}");
        // (Its answers begin "•" as that line does: one beginning with the same words is
        // prose, and gives the reminders nothing.)
        let answer = screen.replace("• Context compacted · 0s", "• Context compacted into one summary file, as you asked.");
        assert!(!classify_screen(CliKind::Codex, &answer, &AgentState::Idle).1, "an answer read as a compaction");
    }

    /// A folder's trust stands as one box while its choices do, when a shorter terminal
    /// (the app's banner for it takes rows) shows only its foot; and a person's answer
    /// finds the mark by its choices there. Read as "a question" without its head, it went
    /// back and forth with the banner, two events a second. Gone from the screen, it is gone.
    #[test]
    fn a_folders_trust_stands_while_its_choices_do_when_its_head_goes_up() {
        let whole = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/../agent-screen/tests/fixtures/claude-2.1.339-first-start-in-repository-80x24.txt")).unwrap();
        let (first, _) = classify_screen(CliKind::Claude, &whole, &AgentState::Starting);
        let AgentState::WaitingApproval(ref asked) = first else { panic!("not a box: {first:?}") };
        let lines: Vec<&str> = whole.lines().collect();
        let foot = lines[lines.len() - 9..].join("\n");
        let (cut, _) = classify_screen(CliKind::Claude, &foot, &first);
        assert!(matches!(cut, AgentState::WaitingApproval(ref b) if b.approval_id == asked.approval_id), "{cut:?}");
        assert_eq!(choices_shown(asked, &foot), Some(0), "the mark on \"No, exit\"");
        // (Cut just below its folder, its repository still shown: still the box that named it.)
        let below_folder = lines[5..].join("\n");
        let (less, _) = classify_screen(CliKind::Claude, &below_folder, &first);
        assert!(matches!(less, AgentState::WaitingApproval(ref b) if b.approval_id == asked.approval_id && b.command.as_deref() == Some("/var/tmp/olo-armada-lead/never-seen-OXx1bS")), "{less:?}");
        assert_eq!(choices_shown(asked, &foot.replace("❯ No, exit", "  No, exit").replace("   Yes, I trust", " ❯ Yes, I trust")), Some(1));
        // (Drawn again in a terminal shorter than it, a frame with its yes's row missing, as
        // Claude Code left one under the app's banner: the same box still. As a nameless
        // question it went round with the banner twice a second.)
        let broken = foot.replace("   Yes, I trust this folder and its repository\n", "");
        assert_ne!(broken, foot);
        let (still, _) = classify_screen(CliKind::Claude, &broken, &first);
        assert!(matches!(still, AgentState::WaitingApproval(ref b) if b.approval_id == asked.approval_id), "{still:?}");
        // (A frame that reads neither its prompt nor work, blank as it is drawn again: still
        // the same box. Gone, its field drawn as 2.1.339 draws it: gone.)
        let (blank, _) = classify_screen(CliKind::Claude, "", &first);
        assert!(matches!(blank, AgentState::WaitingApproval(ref b) if b.approval_id == asked.approval_id), "{blank:?}");
        let (after, _) = classify_screen(CliKind::Claude, "✻ Thinking…\n\n────\n❯ \n────", &first);
        assert!(!matches!(after, AgentState::WaitingApproval(_)), "{after:?}");
    }

    /// Claude Code's Full Permissions warning stands as one question, named as the
    /// person's, while any of it is shown: whole, its head gone above a shorter terminal's
    /// rows, or a frame of it missing a row. The app at 1.5x made it a nameless question
    /// (2026-12-08), which no rule kept from an agent's keys.
    #[test]
    fn the_full_permissions_warning_stands_while_any_of_it_is_shown() {
        let whole = fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/../agent-screen/tests/fixtures/claude-2.1.339-full-permissions-warning.txt")).unwrap();
        let (first, _) = classify_screen(CliKind::Claude, &whole, &AgentState::Starting);
        let AgentState::WaitingQuestion(ref asked) = first else { panic!("not a question: {first:?}") };
        assert_eq!(asked.dialog.as_deref(), Some(olo_armada_proto::FULL_PERMISSIONS_DIALOG));
        let lines: Vec<&str> = whole.lines().collect();
        let foot = |rows: usize| lines[lines.len() - rows..].join("\n");
        for screen in [foot(9), foot(5), foot(5).replace("    Yes, I accept\n", "")] {
            let (now, _) = classify_screen(CliKind::Claude, &screen, &first);
            assert!(matches!(now, AgentState::WaitingQuestion(ref q) if q.question_id == asked.question_id && q.dialog == asked.dialog), "{screen}\n{now:?}");
        }
        let (blank, _) = classify_screen(CliKind::Claude, "", &first);
        assert!(matches!(blank, AgentState::WaitingQuestion(ref q) if q.question_id == asked.question_id), "{blank:?}");
        let (after, _) = classify_screen(CliKind::Claude, "✻ Thinking…\n\n────\n❯ \n────", &first);
        assert!(!matches!(after, AgentState::WaitingQuestion(_)), "{after:?}");
    }

    /// What the screen's road may say yes to, read from the box itself: a choice the reader
    /// can't name is no "once" (a lead agent's `oa approve` presses it only with
    /// `--allow-mode-change`, as a person's own press does), and a call the box shows only
    /// in part is said to be, in the reader's own word, which travels with the box.
    #[test]
    fn a_box_says_what_its_reader_couldnt_name_and_what_it_shows_in_part() {
        let screen =
            |command: &str, second: &str| format!("✶ Running…\n\n Bash command\n\n   {command}\n\n Do you want to proceed?\n ❯ 1. Yes\n   2. {second}\n   3. No\n\n Esc to cancel · Tab to amend\n");
        let (state, _) = classify_screen(CliKind::Claude, &screen("cargo test\n   Run the tests", "Open it in the editor first"), &AgentState::Working);
        let AgentState::WaitingApproval(asked) = state else { panic!("not a box: {state:?}") };
        let other = asked.choices.iter().find(|c| c.label.starts_with("Open")).expect("its own choice");
        assert!(other.changes_mode && !other.safe_once && !other.is_reject, "{other:?}");
        assert!(asked.shown_whole, "a call shown whole");
        let (state, _) = classify_screen(
            CliKind::Claude,
            &screen("cargo test -p olo-armada-core -- --nocapture --test-threads 1 && cargo build -p olo-armada-core --rel…", "Yes, and don't ask again for cargo test commands in /home/a"),
            &AgentState::Working,
        );
        let AgentState::WaitingApproval(asked) = state else { panic!("not a box: {state:?}") };
        assert!(!asked.shown_whole, "a call cut short on the screen");
        let old: ApprovalBox = serde_json::from_value(serde_json::json!({ "approval_id": "a", "summary": "s", "choices": [], "raw_box": "", "raised_at": 0 })).unwrap();
        assert!(!old.shown_whole, "an older daemon's box says nothing: not whole");
    }

    /// Screens that only show a box's words (a lead quoting a dialog in a message it has
    /// queued, a command that greps for one) are no box, for an agent with no hooks as for
    /// one with them: by the reader alone, from the moment the daemon runs it. (Both were
    /// raised to the lead as approvals, tonight's seq 49 and 69, with "Yes (once)" / "No".)
    #[test]
    fn screens_that_only_quote_a_box_raise_none() {
        for screen in [include_str!("../tests/fixtures/lead-quotes-a-trust-dialog-while-a-message-waits.txt"), include_str!("../tests/fixtures/lead-runs-a-command-that-names-a-dialogs-words.txt")] {
            let (state, _) = classify_screen(CliKind::Claude, screen, &AgentState::Working);
            assert!(!matches!(state, AgentState::WaitingApproval(_) | AgentState::WaitingQuestion(_)), "{state:?}\n{screen}");
        }
    }

    /// A box that stands is one box, whatever is redrawn around it (its countdown, the
    /// spinner above it, the mark moved): it keeps its id and is the same standing moment,
    /// so it is raised once. The next box, even one asking the same command again after an
    /// answer, is another. (One box was raised 59 times, about once a second.)
    #[test]
    fn a_standing_box_redrawn_is_one_box_and_the_next_is_another() {
        let screen = |spinner: &str, left: &str, mark: usize, command: &str| {
            let marks: Vec<&str> = (0..3).map(|i| if i == mark { "❯" } else { " " }).collect();
            format!(
                "{spinner} Running…\n\n Bash command\n\n   {command}\n   Run the core tests\n\n ⚠ Claude Code will automatically block this request in {left}, to avoid holding up an unattended session\n\n Do you want to proceed?\n {} 1. Yes\n {} 2. Yes, and don't ask again for cargo test commands in /home/a/src/olo\n {} 3. No\n\n Esc to cancel · Tab to amend\n",
                marks[0], marks[1], marks[2]
            )
        };
        let (first, _) = classify_screen(CliKind::Claude, &screen("✶", "1:50", 0, "cargo test -p olo-armada-core"), &AgentState::Working);
        let AgentState::WaitingApproval(ref asked) = first else { panic!("not a box: {first:?}") };
        // (Its description too, which the screen can't tell from a command's second line:
        // the reader keeps every line, so that none of a command slips past an allow rule.)
        assert_eq!(asked.command.as_deref(), Some("cargo test -p olo-armada-core\nRun the core tests"));
        assert_eq!(asked.choices.iter().map(|c| (c.index, c.safe_once, c.changes_mode, c.is_reject)).collect::<Vec<_>>(), [(1, true, false, false), (2, false, true, false), (3, false, false, true)]);
        let mut now = first.clone();
        for (spinner, left, mark) in [("✻", "1:49", 0), ("✶", "1:12", 1), ("·", "0:03", 2)] {
            let (next, _) = classify_screen(CliKind::Claude, &screen(spinner, left, mark, "cargo test -p olo-armada-core"), &now);
            assert!(same_standing(&now, &next), "a redraw was taken for a new box");
            now = next;
        }
        let (other, _) = classify_screen(CliKind::Claude, &screen("✶", "1:50", 0, "cargo clippy"), &now);
        assert!(!same_standing(&now, &other), "another command is another box");
        let (again, _) = classify_screen(CliKind::Claude, &screen("✶", "1:50", 0, "cargo test -p olo-armada-core"), &AgentState::Working);
        assert!(!same_standing(&first, &again), "the same asked again after an answer is another box");
    }

    #[test]
    fn a_queued_key_in_a_command_and_the_shortcuts_hint_are_not_a_codex_question() {
        let screen = "› [Message from orchard/lea]
  Please count the parcels for today.

• Ran jq '{queued: .parcels}' manifest.json
  └ 17
• Edited list.txt (+2 -0)
    21 +six boxes
    22 +five baskets
  + Show details
◦ Working (7h 32m 19s • esc to interrupt) · 2 background terminals running · /ps to view · /stop to close
  Tip: Try /voice to dictate a message.

──────────────────────────────────────────────────
› Ask Codex to do anything
──────────────────────────────────────────────────
  GPT-6.3-Astra high · ~/orchard · Count parcels
  ← for agents · ? for shortcuts               Pursuing goal (12h 16m)   ⚠ 2 warnings · f2 to view";
        assert_eq!(classify_screen(CliKind::Codex, screen, &AgentState::Working).0, AgentState::Working);
    }

    #[test]
    fn codexs_queue_edit_hint_never_asks_for_an_answer() {
        let rule = "─".repeat(64);
        let screen = format!(
            "• Working (12s • esc to interrupt)
• Queued follow-up inputs
  ↳ Check Amber for sam
    shift+← edit last queued message
{rule}
› Show ana Blue
{rule}
  model high · Amber · 62% left
  ← back · ? for shortcuts"
        );
        // The status, heading and queued message scroll away in that order.
        for skipped in 0..=3 {
            let visible = screen.lines().skip(skipped).collect::<Vec<_>>().join("\n");
            let (state, _) = classify_screen(CliKind::Codex, &visible, &AgentState::Working);
            assert!(matches!(state, AgentState::Idle | AgentState::Working), "{visible}\n{state:?}");
        }
    }

    /// Codex 0.174 out of quota, as its screens were seen on the mock: its last message,
    /// read with its curly apostrophe, the time it names given in this host's zone; and its
    /// screens that are a person's each a question named so, in its own words, never
    /// quota or an ordinary question.
    #[test]
    fn codex_0174_quota_and_its_persons_screens_are_read_as_codex_shows_them() {
        let fixture = |name: &str| fs::read_to_string(format!("{}/../agent-screen/tests/fixtures/codex-0.174.0-{name}.txt", env!("CARGO_MANIFEST_DIR"))).unwrap();
        let (limit, _) = classify_screen(CliKind::Codex, &fixture("usage-limit"), &AgentState::Working);
        let AgentState::QuotaExhausted { reset_at: Some(at), detail, .. } = &limit else { panic!("{limit:?}") };
        assert!(detail.starts_with("You’ve hit your usage limit.") && detail.ends_with("try again at 2:23 PM."), "{detail}");
        let mut tm: libc::tm = unsafe { std::mem::zeroed() };
        // SAFETY: localtime_r fills the zeroed `tm` we own.
        assert!(!unsafe { libc::localtime_r(&((at / 1000) as libc::time_t), &mut tm) }.is_null());
        assert_eq!((tm.tm_hour, tm.tm_min), (14, 23), "the next 2:23 PM here");
        assert!(*at > now_ms() - 60_000 && *at <= now_ms() + 24 * 3_600_000);
        let (exceeded, _) = classify_screen(CliKind::Codex, &fixture("quota-exceeded"), &AgentState::Working);
        assert!(matches!(&exceeded, AgentState::QuotaExhausted { reset_at: None, detail, .. } if detail == "Quota exceeded. Check your plan and billing details."), "{exceeded:?}");
        // (A turn since, under it: history, not its state.)
        let later = fixture("quota-exceeded").replacen("────", "› Say two\n\n• two\n\n────", 1);
        assert!(!matches!(classify_screen(CliKind::Codex, &later, &AgentState::Working).0, AgentState::QuotaExhausted { .. }), "{later}");

        for (name, dialog, words) in [
            ("open-elsewhere", olo_armada_proto::CODEX_OPEN_ELSEWHERE_DIALOG, "This conversation is open in another app"),
            ("hooks-review", olo_armada_proto::CODEX_HOOKS_REVIEW_DIALOG, "5 hooks are new or changed"),
            ("hooks-review-page", olo_armada_proto::CODEX_HOOKS_REVIEW_DIALOG, "5 hooks need review before they can run"),
            ("command-center", olo_armada_proto::CODEX_COMMAND_CENTER_DIALOG, "Command Center"),
        ] {
            let (state, _) = classify_screen(CliKind::Codex, &fixture(name), &AgentState::Idle);
            let AgentState::WaitingQuestion(q) = &state else { panic!("{name}: {state:?}") };
            assert_eq!(q.dialog.as_deref(), Some(dialog), "{name}");
            assert!(q.prompt.contains(words) && q.options.is_empty(), "{name}: {}", q.prompt);
            let (again, _) = classify_screen(CliKind::Codex, &fixture(name), &state);
            assert!(matches!(&again, AgentState::WaitingQuestion(r) if r.question_id == q.question_id), "{name}: raised again");
        }
        assert_eq!(classify_screen(CliKind::Codex, &fixture("at-prompt"), &AgentState::Working).0, AgentState::Idle);
    }

    /// Claude Code's menu at its account's usage limit (2.1.339) is out of quota, its menu a
    /// person's, never a question an agent could answer; with its reset in the zone it names,
    /// one read after it passed being past. Over a frame drawn in part it stands; at its
    /// prompt, the menu gone, its line still says out of quota, without the menu. The screen
    /// quoted by a turn, its prompt under it, is idle. A zone that is a path names nothing.
    #[test]
    fn claude_codes_limit_menu_is_out_of_quota_and_a_persons() {
        let menu = fs::read_to_string(format!("{}/../agent-screen/tests/fixtures/claude-2.1.339-rate-limit-options.txt", env!("CARGO_MANIFEST_DIR"))).unwrap();
        let (state, _) = classify_screen(CliKind::Claude, &menu, &AgentState::Working);
        let AgentState::QuotaExhausted { detail, dialog, .. } = &state else { panic!("{state:?}") };
        assert_eq!((detail.as_str(), dialog.as_deref()), ("You've hit your weekly limit · resets Dec 14, 12am (UTC)", Some(olo_armada_proto::CLAUDE_LIMIT_MENU_DIALOG)));
        assert_eq!(state.resets_said(), Some("Dec 14, 12am (UTC)"));
        // (Half of it drawn: it stands. Its prompt drawn, the menu gone: its line, no menu.)
        let half: String = menu.lines().take(14).map(|l| format!("{l}\n")).collect();
        assert_eq!(classify_screen(CliKind::Claude, &half, &state).0, state);
        let field = "\n────────────────────────────────────────\n❯ \n────────────────────────────────────────\n  ? for shortcuts\n";
        let left: String = menu.lines().take(7).map(|l| format!("{l}\n")).collect::<String>() + field;
        let (after, _) = classify_screen(CliKind::Claude, &left, &state);
        assert!(matches!(&after, AgentState::QuotaExhausted { dialog: None, detail: d, .. } if d == detail), "{after:?}");
        let quoted = format!("● It showed:\n{}{field}", menu.lines().skip(4).map(|l| format!("  {l}\n")).collect::<String>());
        assert_eq!(classify_screen(CliKind::Claude, &quoted, &AgentState::Working).0, AgentState::Idle);

        // (Its reset: a date's nearest year, an hour's nearest day, in the zone named. UTC is
        // read on any host; a named zone only where the host has zone files, and on one with
        // none it is no reset, never a fault: `at` is None there too.)
        let at = |y: i16, mo: i8, d: i8, h: i8, m: i8, zone: &str| {
            let tz = if zone == "UTC" { Some(jiff::tz::TimeZone::UTC) } else { jiff::tz::TimeZone::get(zone).ok() };
            tz.map(|tz| jiff::civil::date(y, mo, d).at(h, m, 0, 0).to_zoned(tz).unwrap().timestamp().as_millisecond())
        };
        let dec8 = at(2026, 12, 8, 18, 0, "UTC").unwrap();
        assert_eq!(claude_resets_at("You've hit your weekly limit · resets Dec 14, 12am (UTC)", dec8), at(2026, 12, 14, 0, 0, "UTC"));
        assert_eq!(claude_resets_at("You've hit your weekly limit · resets Dec 14, 12am (UTC)", at(2026, 12, 15, 9, 0, "UTC").unwrap()), at(2026, 12, 14, 0, 0, "UTC"), "passed, read as next year's");
        assert_eq!(claude_resets_at("You've hit your weekly limit · resets Jan 2, 3:30pm (UTC)", dec8), at(2027, 1, 2, 15, 30, "UTC"));
        assert_eq!(claude_resets_at("You've hit your 5-hour limit · resets 9pm (Europe/London)", dec8), at(2026, 12, 8, 21, 0, "Europe/London"));
        assert_eq!(claude_resets_at("You've hit your 5-hour limit · resets 5pm (America/Los_Angeles)", at(2026, 12, 9, 1, 30, "UTC").unwrap()), at(2026, 12, 8, 17, 0, "America/Los_Angeles"), "passed an hour ago");
        for words in ["… · resets Dec 14, 12am (../../etc/passwd)", "… · resets Dec 14, 12am (/etc/localtime)", "… · resets Dec 14, 12am (Mars/Base)", "… · resets soon", "… · resets 13pm (UTC)"] {
            assert_eq!(claude_resets_at(words, dec8), None, "{words}");
        }
    }

    #[test]
    fn a_quota_redraw_counts_only_while_the_warning_is_current() {
        let rule = "─".repeat(80);
        let words = "Individual quota reached. Resets in 42h32m42s.";
        let warning = format!("⚠ {words}\nError ID: 00000000-0000-4000-8000-000000000042\n\n");
        let survey = " How's the CLI experience so far? Help us improve:\n [1] Good  [2] Fine  [3] Bad  [0] Skip";
        let footer = "? for shortcuts     auto · Gemini 4 Neon · low";
        let read = |text: &str, prev: &AgentState| classify_screen(CliKind::Antigravity, &format!("{text}\n{footer}\n"), prev).0;
        let stopped = read(&format!("{warning}{survey}"), &AgentState::Working);
        assert!(matches!(&stopped, AgentState::QuotaExhausted { detail, dialog: None, .. } if detail == words), "{stopped:?}");

        // A partial redraw can show the warning before the prompt arrives.
        for tail in [
            format!("{rule}\n> Auto mode: edits & safe commands auto-approved (shift+tab to cycle)\n{rule}"),
            format!("{rule}\n> Accept-edits mode: file edits auto-approved (shift+tab to cycle)\n{rule}"),
            format!("● Done.\n{rule}\n>\n{rule}"),
            format!("● Done.\n{survey}"),
            format!("{rule}\n>\n{rule}\n● Done."),
        ] {
            for prev in [&AgentState::Starting, &stopped] {
                assert!(!matches!(read(&format!("{warning}{tail}"), prev), AgentState::QuotaExhausted { .. }), "{tail}");
            }
        }
        let later = format!("⚠ {words}\n● Done.\n{rule}\n>\n{rule}");
        assert_eq!(read(&later, &stopped), AgentState::Idle);
    }

    /// Antigravity out of quota as 1.5.26 drew it at 20:33 (run 1208-203322, the account
    /// taken out): its line over its empty field is out of quota, its reset counted from the
    /// look, nothing a person's dialog. Wrapped by a narrow pane or without its Error ID, the
    /// same. Never the model's words, a later turn's, a turn at work under it, nor the
    /// header's plan. A chooser drawn under it (none seen) is a person's dialog, never its
    /// prompt.
    #[test]
    fn antigravitys_line_at_its_limit_is_out_of_quota_and_nothing_else_is() {
        let screen = fs::read_to_string(format!("{}/../agent-screen/tests/fixtures/agy-1.5.26-quota-reached.txt", env!("CARGO_MANIFEST_DIR"))).unwrap();
        let words = "Individual quota reached. Please upgrade your subscription to increase your limits. Resets in 148h15m52s.";
        let quota = |screen: &str| match classify_screen(CliKind::Antigravity, screen, &AgentState::Working).0 {
            AgentState::QuotaExhausted { provider, account, reset_at, detail, dialog } => {
                assert_eq!((provider.as_str(), account), ("google", None));
                Some((detail, dialog, reset_at))
            }
            _ => None,
        };
        let before = now_ms();
        let (detail, dialog, reset_at) = quota(&screen).expect("its line at its limit, not read");
        let left = ((148 * 60 + 15) * 60 + 52) * 1000;
        assert_eq!((detail.as_str(), dialog), (words, None));
        assert!(reset_at.is_some_and(|at| at >= before + left && at <= now_ms() + left), "{reset_at:?}");
        let state = classify_screen(CliKind::Antigravity, &screen, &AgentState::Working).0;
        assert_eq!((state.resets_said(), state.limit_menu_stands()), (None, false), "a count from the look said as a time, or its line as a menu");

        // (The same, wrapped in a pane 80 columns wide: by its words, or cut at the edge
        // mid-word by the terminal; and with no Error ID.)
        let line = format!("⚠ {words}");
        let narrow = screen.replace(&"─".repeat(120), &"─".repeat(80));
        let cut = line.char_indices().nth(80).unwrap().0;
        let by_words = line[..cut].rfind(' ').unwrap();
        for (at, gap) in [(by_words, 1), (cut, 0)] {
            let wrapped = narrow.replace(&line, &format!("{}\n{}", &line[..at], &line[at + gap..]));
            assert_eq!(quota(&wrapped).map(|q| q.0).as_deref(), Some(words), "{wrapped}");
        }
        let error_id = screen.lines().find(|l| l.starts_with("Error ID:")).unwrap();
        assert_eq!(quota(&screen.replace(&format!("{error_id}\n"), "")).map(|q| q.0).as_deref(), Some(words));

        // (Not its: the model's words, two columns in; a later turn's message under it; a
        // turn at work under it; its plan's name, the line gone.)
        assert_eq!(quota(&screen.replace(&line, &format!("  {line}"))), None, "the model's words");
        let rule = "─".repeat(120);
        let later = screen.replace(&format!("{error_id}\n\n{rule}"), &format!("{error_id}\n\n> Go on with the docs.\n\n● Done.\n\n{rule}"));
        assert_eq!(quota(&later), None, "a later turn's");
        let working = screen.replace("? for shortcuts", "esc to cancel  ");
        assert_eq!(quota(&working), None, "a turn at work under it");
        let header = screen.replace("(Example Plan)", "(Antigravity Starter Quota)").replace(&line, "● Done.");
        assert_eq!(quota(&header), None, "its plan's name");

        // (Its screen as a terminal 78 columns wide reflows it when a person's view narrows
        // it (its rules and footer on two rows each, its line cut where the row ends), seen
        // in the lint's picture: held once read, never read idle and typed at; a later
        // message or its work under it moves it on, and nothing holds what was never read.)
        let reflowed: String = screen
            .lines()
            .flat_map(|l| {
                let chars: Vec<char> = l.chars().collect();
                if chars.is_empty() { vec![String::new()] } else { chars.chunks(78).map(|c| c.iter().collect::<String>()).collect() }
            })
            .map(|l| l + "\n")
            .collect();
        let read = classify_screen(CliKind::Antigravity, &screen, &AgentState::Working).0;
        assert_eq!(classify_screen(CliKind::Antigravity, &reflowed, &read).0, read, "{reflowed}");
        assert!(!matches!(classify_screen(CliKind::Antigravity, &reflowed, &AgentState::Idle).0, AgentState::QuotaExhausted { .. }), "held what was never read");
        let after = reflowed.replace("\n>\n", "\n> Go on with the docs.\n\n● Done.\n\n>\n");
        assert!(!matches!(classify_screen(CliKind::Antigravity, &after, &read).0, AgentState::QuotaExhausted { .. }), "held under a later message: {after}");
        let busy = reflowed.replace("? for shortcuts", "⣷  Generating...\nesc to cancel  ");
        assert!(!matches!(classify_screen(CliKind::Antigravity, &busy, &read).0, AgentState::QuotaExhausted { .. }), "held at work");

        // (A chooser under its line where its field was, with no message since: a person's,
        // its dialog said; never the field typed at.)
        let field = screen.find(&format!("\n{rule}\n>")).unwrap();
        let chooser = format!("{}\n > 1. Upgrade your plan\n   2. Wait for the reset\n\n↑/↓ Navigate · enter Select\n", &screen[..field]);
        let (said, dialog, _) = quota(&chooser).expect("its chooser at its limit");
        assert_eq!((said.as_str(), dialog.as_deref()), (words, Some(olo_armada_proto::AGY_QUOTA_CHOOSER_DIALOG)));
        assert!(classify_screen(CliKind::Antigravity, &chooser, &AgentState::Working).0.limit_menu_stands());
        let asked_since = format!("{}\n> Go on.\n\nWhich file?\n > 1. a.md\n   2. b.md\n\n↑/↓ Navigate · enter Select\n", &screen[..field]);
        assert_eq!(quota(&asked_since), None, "a later turn's chooser");

        // (Its count: days, hours, minutes, seconds; none where it names none.)
        assert_eq!(resets_in("Resets in 2d3h4m5s.", 1_000), Some(1_000 + (((2 * 24 + 3) * 60 + 4) * 60 + 5) * 1000));
        assert_eq!(resets_in("resets in 45m", 0), Some(45 * 60 * 1000));
        for none in ["Resets soon.", "Resets in 0s.", "Resets in h.", "Please upgrade."] {
            assert_eq!(resets_in(none, 0), None, "{none}");
        }
    }

    /// A harness's own record of its turns, read on look by look: a turn under way, and one
    /// begun and ended between two looks told once, with its own words; what was there at
    /// the first look is history; a line still being written waits.
    #[test]
    fn a_harness_record_tells_each_turn_once_however_short() {
        use std::io::Write as _;
        let dir = crate::engine::tests::short_test_dir("turn-record");
        fs::create_dir_all(&dir).unwrap();
        let add = |path: &Path, text: &str| fs::OpenOptions::new().create(true).append(true).open(path).unwrap().write_all(text.as_bytes()).unwrap();
        let codex = |kind: &str, turn: &str, said: Option<&str>| {
            let mut payload = serde_json::json!({ "type": kind, "turn_id": turn });
            if let Some(said) = said {
                payload["last_agent_message"] = said.into();
            }
            format!("{}\n", serde_json::json!({ "type": "event_msg", "payload": payload }))
        };

        // (A run before ended in the middle of a turn: never under way now.)
        let rollout = dir.join("rollout.jsonl");
        add(&rollout, &format!("{}{}{}", codex("task_started", "t0", None), codex("task_complete", "t0", Some("before")), codex("task_started", "killed", None)));
        let mut record = TurnRecord::of(CliKind::Codex, rollout.clone()).unwrap();
        record.read_on();
        assert!(!record.under_way_now(), "a run before's turn, under way for ever");
        assert_eq!(record.untold_end(), None, "history told as new");
        add(&rollout, &codex("task_started", "t1", None));
        record.read_on();
        assert!(record.under_way_now());
        // (Its end's line half written at a look: the turn still under way.)
        let end = codex("task_complete", "t1", Some("the whole answer"));
        add(&rollout, &end[..10]);
        record.read_on();
        assert!(record.under_way_now());
        assert_eq!(record.untold_end(), None);
        add(&rollout, &end[10..]);
        record.read_on();
        assert_eq!((record.under_way.clone(), record.untold_end()), (None, Some(Some("the whole answer".to_owned()))));
        assert_eq!(record.untold_end(), None, "told twice");
        // (Begun and ended between two looks.)
        add(&rollout, &format!("{}{}", codex("task_started", "t2", None), codex("task_complete", "t2", Some("short"))));
        record.read_on();
        assert_eq!((record.under_way.clone(), record.untold_end()), (None, Some(Some("short".to_owned()))));

        let transcript = dir.join("transcript.jsonl");
        let step = |v: serde_json::Value| format!("{v}\n");
        add(&transcript, &step(serde_json::json!({ "type": "USER_INPUT", "content": "Go" })));
        let mut agy = TurnRecord::of(CliKind::Antigravity, transcript.clone()).unwrap();
        agy.read_on();
        add(&transcript, &step(serde_json::json!({ "type": "USER_INPUT", "content": "Go on" })));
        agy.read_on();
        assert!(agy.under_way_now());
        add(&transcript, &step(serde_json::json!({ "type": "PLANNER_RESPONSE", "content": "", "tool_calls": [{ "name": "run_command", "args": { "CommandLine": "ls" } }] })));
        add(&transcript, &step(serde_json::json!({ "type": "GENERIC", "content": "a.txt" })));
        agy.read_on();
        assert!(agy.under_way_now(), "a tool's call ended its turn");
        let (cli, open) = agy.open_turn().unwrap();
        assert!(open.resume(cli, rollout).is_none(), "carried the turn into a different file");
        let (_, open) = agy.open_turn().unwrap();
        add(&transcript, &step(serde_json::json!({ "type": "PLANNER_RESPONSE", "status": "DONE", "content": "done" })));
        agy.read_on();
        assert_eq!((agy.under_way.clone(), agy.untold_end()), (None, Some(Some("done".to_owned()))));
        // A shorter transcript after exec belongs to the history the new
        // watcher finds. Its unfinished turn may belong to an earlier run.
        fs::write(&transcript, step(serde_json::json!({ "type": "USER_INPUT", "content": "Old" }))).unwrap();
        let mut resumed = open.resume(cli, transcript.clone()).unwrap();
        resumed.read_on();
        assert!(!resumed.under_way_now());
        assert!(TurnRecord::of(CliKind::Claude, transcript).is_none());
    }

    /// A record larger than a look reads (a resumed conversation's can be hundreds of MB,
    /// and its first look read the whole of it, parsing every line, under the lock every
    /// agent's hooks wait on): its first look reads no more than a look's worth, from its
    /// end, its history still history; what comes after is read a look at a time, a line
    /// longer than a look known by its head; each turn told once.
    #[test]
    fn a_record_larger_than_a_look_is_read_a_look_at_a_time() {
        use std::io::Write as _;
        let dir = crate::engine::tests::short_test_dir("turn-record");
        fs::create_dir_all(&dir).unwrap();
        let rollout = dir.join("rollout.jsonl");
        let add = |text: &str| fs::OpenOptions::new().create(true).append(true).open(&rollout).unwrap().write_all(text.as_bytes()).unwrap();
        // (In Codex's own order, its event named at the head of its line, as 0.174 writes it.)
        let codex = |kind: &str, turn: &str, said: Option<&str>| {
            let said = said.map(|said| format!(",\"last_agent_message\":{}", serde_json::Value::from(said))).unwrap_or_default();
            format!("{{\"timestamp\":\"2026-12-08T14:00:00.000Z\",\"ordinal\":1,\"type\":\"event_msg\",\"payload\":{{\"type\":\"{kind}\",\"turn_id\":\"{turn}\"{said}}}}}\n")
        };
        let said_and_done = |bytes: usize| format!("{}\n", serde_json::json!({ "type": "response_item", "payload": { "type": "message", "content": "x".repeat(bytes) } }));
        let look = 4096;
        let drain = |record: &mut TurnRecord| {
            let mut told = Vec::new();
            for looks in 0.. {
                assert!(looks < 200, "never caught up");
                let read = record.read_on();
                assert!(read <= look, "a look read {read} bytes");
                told.extend(record.untold_end());
                if read == 0 {
                    return (looks, told);
                }
            }
            unreachable!()
        };

        add(&format!("{}{}{}{}{}", codex("task_started", "h1", None), codex("task_complete", "h1", Some("old")), said_and_done(1000).repeat(64), codex("task_started", "h2", None), codex("task_complete", "h2", Some("last before"))));
        let mut record = TurnRecord::of(CliKind::Codex, rollout.clone()).unwrap();
        record.look_bytes = look;
        assert!(record.read_on() <= look);
        assert!(!record.under_way_now());
        assert_eq!(record.untold_end(), None, "history told as new");

        // (A turn with more said in it than a look reads, one line of it longer than a look.)
        add(&format!("{}{}{}{}", codex("task_started", "n1", None), said_and_done(3000).repeat(4), said_and_done(10_000), codex("task_complete", "n1", Some("new"))));
        let (looks, told) = drain(&mut record);
        assert!(looks > 4, "{looks} looks");
        assert_eq!(told, [Some("new".to_owned())]);
        assert!(!record.under_way_now());
        // (A turn whose end's own line is longer than a look: ended, its words left to its
        // screen.)
        add(&format!("{}{}", codex("task_started", "n2", None), codex("task_complete", "n2", Some(&"y".repeat(10_000)))));
        assert_eq!(drain(&mut record).1, [None]);
        assert!(!record.under_way_now());
        add(&codex("task_started", "n3", None));
        record.read_on();
        assert!(record.under_way_now(), "the turn after a long line");

        // (A turn's start across a look's end, just after the end of a line passed over: read
        // whole at the next look. The lead's model in its review of C2: a look of 4,096, 197
        // bytes of history, a line ending at 8,339, and `task_started` (here 121 bytes, as
        // 0.174 writes it) across 8,389, where the third look ends.)
        let straddled = dir.join("straddled.jsonl");
        fs::write(&straddled, said_and_done(197 - said_and_done(0).len())).unwrap();
        let mut record = TurnRecord::of(CliKind::Codex, straddled.clone()).unwrap();
        record.look_bytes = look;
        assert_eq!(record.read_on(), 197);
        let long = said_and_done(8339 - 197 - said_and_done(0).len());
        let started = codex("task_started", "s1", None);
        assert!(197 + long.len() == 8339 && 8339 + started.len() > 197 + 2 * look as usize, "the model's bytes");
        fs::OpenOptions::new().append(true).open(&straddled).unwrap().write_all(format!("{long}{started}").as_bytes()).unwrap();
        drain(&mut record);
        assert!(record.under_way_now(), "a turn's start across a look's end, after a line passed over, was lost");

        // A late first read of a fresh run can span several looks.
        // Its previous answer was on screen. A later turn is still open.
        let path = dir.join("fresh.jsonl");
        let first = codex("task_started", "one", None);
        let question = r#"{"type":"event_msg","payload":{"type":"agent_message","delivery":"async","turn_id":"one","questions":[{"title":"Old question?"}]}}"#;
        let output = said_and_done(1000).repeat(6);
        let old = codex("task_complete", "one", Some("already shown"));
        let start = codex("task_started", "two", None);
        fs::write(&path, format!("{first}{question}\n{output}{old}{start}{output}")).unwrap();
        let mut fresh = TurnRecord::of(CliKind::Codex, path.clone()).unwrap();
        fresh.first_is_news = true;
        fresh.first_end_told = true;
        fresh.look_bytes = look;
        assert!(fresh.read_on() <= look);
        assert!(fresh.under_way_now(), "the first look missed a turn before long output");
        assert!(fresh.current_questions().is_empty(), "an earlier question surfaced while catching up");
        let mut behind = fresh.clone();
        let (_, reported) = drain(&mut fresh);
        assert!(reported.is_empty(), "repeated the screen end");
        assert!(fresh.under_way_now(), "tool output ended the new turn");
        let finish = codex("task_complete", "two", Some("four"));
        let (head, tail) = finish.split_at(finish.len() - 5);
        let mut append = fs::OpenOptions::new().append(true).open(&path).unwrap();
        append.write_all(head.as_bytes()).unwrap();
        for _ in 0..10 {
            assert!(behind.read_on() <= look);
            assert_eq!(behind.untold_end(), None, "partial end reported");
            if !behind.catching_up() {
                break;
            }
        }
        assert!(!behind.catching_up());
        assert!(behind.under_way_now());
        append.write_all(tail.as_bytes()).unwrap();
        assert_eq!(drain(&mut fresh).1, [Some("four".to_owned())]);
        assert_eq!(drain(&mut behind).1, [Some("four".to_owned())], "lost a split end appended while catching up");

        // The screen already announced turn one. Adopt the reader in
        // the middle of the tool output, before it reaches that end.
        let snapshot = dir.join("snapshot.jsonl");
        fs::write(&snapshot, format!("{first}{output}{old}")).unwrap();
        let mut reader = TurnRecord::of(CliKind::Codex, snapshot.clone()).unwrap();
        reader.first_is_news = true;
        reader.first_end_told = true;
        reader.look_bytes = look;
        assert!(reader.read_on() <= look);
        let (cli, open) = reader.open_turn().unwrap();
        let mut saved = serde_json::to_value(&open).unwrap();
        let adopt = |value| {
            let mut record = serde_json::from_value::<OpenTurn>(value).unwrap().resume(cli, snapshot.clone()).unwrap();
            record.look_bytes = look;
            record
        };
        assert!(drain(&mut adopt(saved.clone())).1.is_empty(), "handoff replayed an end the screen already reported");

        // The file now ends where the previous reader stopped. The
        // next answer belongs to the new contents, even if it fits
        // inside the old snapshot. Older daemons saved no cutoff.
        fs::OpenOptions::new().write(true).open(&snapshot).unwrap().set_len(open.read_to).unwrap();
        let mut shorter = adopt(saved.clone());
        shorter.read_on();
        saved.as_object_mut().unwrap().remove("told_through");
        let older = adopt(saved);
        fs::OpenOptions::new().append(true).open(&snapshot).unwrap().write_all(codex("task_complete", "one", Some("new")).as_bytes()).unwrap();
        for mut record in [shorter, older] {
            assert_eq!(drain(&mut record).1, [Some("new".to_owned())]);
        }
    }
}
