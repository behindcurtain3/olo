//! The status command sends one typed observation. Nothing from its
//! input can name an account or invoke a hook on the run's behalf.
use super::{ArmadaEngine, follow::asker_pid};
use crate::db::quota::{Period, Source, reader::Run};
#[cfg(test)]
use crate::db::quota::{Account, Clock};
use olo_armada_proto::{Asker, CallerContext, CliKind, Principal, ResponseData};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    fs::File,
    os::unix::fs::MetadataExt,
    path::Path,
    sync::{Arc, atomic::Ordering},
};

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Reading {
    period: Period,
    remaining: f64,
    reset: Option<i64>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Report {
    quota_v1: CliKind,
    bucket: String,
    readings: Vec<Reading>,
}

/// Read only the measured windows. The native JSON stays in this process.
pub fn measure(cli: CliKind, bucket: &str, bytes: &[u8], now: i64, unavailable: &str) -> (String, Value) {
    let bucket = if bucket.len() <= 128 && !bucket.chars().any(char::is_control) { bucket } else { "" };
    let run = Run { program: cli, bucket, session: "", cwd: Path::new(""), started: now };
    let samples = run.status(bytes, now);
    let mut line = unavailable.to_owned();
    if let Some(low) = samples.iter().min_by(|a, b| a.remaining.total_cmp(&b.remaining)) {
        let percent = low.remaining;
        let amount = if percent > 0.0 && percent < 0.1 { "<0.1".into() } else { format!("{percent:.1}").trim_end_matches(".0").to_owned() };
        let label = match low.period {
            Period::FiveHours => " 5h",
            Period::Week => " 7d",
            _ => "",
        };
        line = format!("{amount}%{label}");
        if let Some(ms) = low.reset.and_then(|at| at.checked_sub(now)) {
            let minutes = ms.saturating_add(59_999) / 60_000;
            line.push_str(&format!(" ↻ {}:{:02}", minutes / 60, minutes % 60));
        }
    }
    let readings = samples.into_iter().map(|s| Reading { period: s.period, remaining: s.remaining, reset: s.reset }).collect();
    (line, serde_json::json!(Report { quota_v1: cli, bucket: digest(bucket.as_bytes()), readings }))
}

pub fn fit(prefix: &str, custom: &str, columns: usize) -> String {
    use unicode_segmentation::UnicodeSegmentation;
    use unicode_width::UnicodeWidthStr;
    let mut line = String::new();
    let mut left = columns.min(512);
    let (quota, reset) = prefix.split_once(" ↻ ").map_or((prefix, None), |(quota, reset)| (quota, Some(reset)));
    for item in quota.split_whitespace() {
        let size = item.width() + usize::from(!line.is_empty());
        if size > left {
            if line.is_empty() {
                return if columns > 0 { "…".to_owned() } else { line };
            }
            return line;
        }
        if !line.is_empty() {
            line.push(' ');
        }
        line.push_str(item);
        left -= size;
    }
    if let Some(reset) = reset {
        let size = 3 + reset.width();
        if size > left {
            return line;
        }
        line.push_str(" ↻ ");
        line.push_str(reset);
        left -= size;
    }
    // Keep joiners inside emoji. Remove terminal and bidi controls.
    let text = custom
        .split(|c: char| {
            c.is_whitespace()
                || c.is_control()
                || matches!(c, '\u{061c}' | '\u{200b}' | '\u{200e}' | '\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2060}'..='\u{206f}' | '\u{feff}')
        })
        .filter(|word| !word.is_empty())
        .collect::<Vec<_>>()
        .join(" ");
    let tail = text.strip_prefix(prefix).unwrap_or(&text).trim_start_matches([' ', '·']);
    let mut shown = String::new();
    for g in tail.graphemes(true) {
        let width = g.width();
        if width + 3 > left {
            break;
        }
        shown.push_str(g);
        left -= width;
    }
    if !shown.trim().is_empty() {
        line.push_str(" · ");
        line.push_str(shown.trim_end());
    }
    line
}

#[derive(Debug)]
pub(crate) struct Binding {
    pub agent: String,
    pub spawn: u64,
    pub program: CliKind,
    pub process: std::sync::OnceLock<Asker>,
    pub executable: File,
    pub helper: File,
    pub account: String,
    pub generation: u64,
    pub sign_in: u64,
    pub bucket: String,
    pub trusted: Option<Trusted>,
    #[cfg(test)]
    pub decisions: Option<std::sync::mpsc::Sender<crate::db::quota::Decision>>,
}

fn same_program(pid: i32, expected: &File) -> bool {
    let Ok(actual) = std::fs::metadata(format!("/proc/{pid}/exe")) else { return false };
    expected.metadata().is_ok_and(|m| m.dev() == actual.dev() && m.ino() == actual.ino())
}

impl Binding {
    pub(super) fn accepts(&self, caller: &CallerContext, root: i32, hook: bool) -> Option<()> {
        use olo_armada_pty::tree::{Below, below, parent_of};
        let Principal::Agent { agent_id, spawn } = &caller.principal else { return None };
        if !caller.verified_from_socket || *spawn != self.spawn || *agent_id != self.agent {
            return None;
        }
        let peer = caller.asker.as_ref()?;
        let helper = asker_pid(peer)?;
        let direct = parent_of(helper)?;
        // quota-v1 uses exec. Claude's StopFailure command can leave
        // one shell waiting for the helper. Pin that shell as well.
        let shell = if hook && self.program == CliKind::Claude && !same_program(direct, &self.executable) {
            let pin = Asker(Arc::new(crate::pool::managed::process(direct).ok()?));
            if !["/bin/sh", "/bin/bash"].iter().any(|path| File::open(path).is_ok_and(|f| same_program(direct, &f))) {
                return None;
            }
            Some(pin)
        } else { None };
        let parent = if shell.is_some() { parent_of(direct)? } else { direct };
        if parent != root && !matches!(below(parent, root), Below::At(_)) {
            return None;
        }
        if !same_program(helper, &self.helper) || parent_of(helper) != Some(direct) || !same_program(parent, &self.executable) {
            return None;
        }
        // The program can start after registration. Pin its first
        // verified process, never an arbitrary descendant running a copy.
        if self.process.get().is_none() {
            let name = match self.program {
                CliKind::Claude => "claude",
                CliKind::Antigravity => "agy",
                _ => return None,
            };
            let process = Asker(Arc::new(crate::pool::managed::process(parent).ok()?));
            if super::process_below(root.try_into().ok()?, name)? != parent as u32
                || !same_program(parent, &self.executable) || parent_of(helper) != Some(direct)
            {
                return None;
            }
            let _ = self.process.set(process);
        }
        if let Some(pin) = shell && (asker_pid(&pin) != Some(direct) || parent_of(direct) != Some(parent)) {
            return None;
        }
        (asker_pid(self.process.get()?) == Some(parent) && asker_pid(peer) == Some(helper)
            && parent_of(helper) == Some(direct)).then_some(())
    }
}

impl ArmadaEngine {
    // A retired run can lose its socket before a report reaches hook_answer.
    pub(crate) fn count_refused_status(&self, request: &olo_armada_proto::Request) {
        if matches!(request, olo_armada_proto::Request::AgentHook { harness: CliKind::Command, .. }) {
            self.status_dropped.fetch_add(1, Ordering::Relaxed);
        }
    }

    pub(super) fn status_answer(&self, caller: &CallerContext, report: &Value) -> ResponseData {
        let answer = self.accept_status(caller, report);
        if answer.is_none() {
            self.status_dropped.fetch_add(1, Ordering::Relaxed);
        }
        ResponseData::HookAnswer { stdout: answer }
    }

    fn accept_status(&self, caller: &CallerContext, report: &Value) -> Option<String> {
        let me = self.resolve_caller_agent(caller).ok()??;
        let key = (me.manifest.tree_id, me.manifest.handle);
        let binding = || self.runs.lock().unwrap_or_else(|e| e.into_inner()).get(&key)?.status.clone();
        let run = binding()?;
        let session = self.ptys.get(&key.0, &key.1)?;
        if run.program != me.manifest.cli || session.run != run.spawn || !session.is_alive() {
            return None;
        }
        run.accepts(caller, i32::try_from(session.pid).ok()?, false)?;
        let report = Report::deserialize(report).ok()?;
        if report.quota_v1 != run.program || report.bucket != digest(run.bucket.as_bytes()) || report.readings.len() > 2 {
            return None;
        }
        let now = self.clock_ms();
        let reader = Run { program: run.program, bucket: &run.bucket, session: "", cwd: Path::new(""), started: now };
        let mut samples = Vec::new();
        for entry in report.readings {
            if !matches!((run.program, entry.period), (CliKind::Claude, Period::FiveHours | Period::Week) | (CliKind::Antigravity, Period::Model)) {
                return None;
            }
            let sample = reader.sample(entry.period, Source::Status, entry.remaining, now, entry.reset)?;
            if samples.iter().any(|s: &crate::db::quota::Sample| s.period == entry.period) {
                return None;
            }
            samples.push(sample);
        }
        if !session.is_alive() || !Arc::ptr_eq(&run, &binding()?) {
            return None;
        }
        #[cfg(test)]
        if let Some(decisions) = &run.decisions {
            let account = Account { program: run.program, id: &run.account, generation: run.generation, sign_in: run.sign_in };
            let decision = account.observe(&self.db, Clock { now, since: now.saturating_sub(60_000) }, &[&run.bucket], samples, false).ok()?;
            decisions.send(decision).ok()?;
            return Some(String::new());
        }
        self.account_samples(&run, samples)?;
        Some(run.trusted.as_ref().map_or_else(String::new, |t| t.0.clone()))
    }
}

// The trusted command, if a person has approved one, is already in
// the private receipt. Return only the two digests, never the command.
#[derive(Debug)]
pub(crate) struct Trusted(pub(crate) String);

fn digest(data: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    olo_armada_proto::files::digest_hex(&Sha256::digest(data))
}

impl Trusted {
    // Setup records the two digests only after the operator approves
    // this exact command. A settings receipt cannot approve itself.
    fn key(program: CliKind, root: &Path, sign_in: u64) -> String {
        format!("quota-tail/{}/{}/{}", program.as_str(), digest(root.as_os_str().as_encoded_bytes()), sign_in)
    }

    pub(super) fn load(db: &crate::Db, program: CliKind, root: &Path, sign_in: u64) -> Option<Self> {
        let value = db.get_meta(&Self::key(program, root, sign_in)).ok()??;
        let command = crate::pool::managed::settings::original(program, root)?;
        let expected = Self::new(root, &command);
        (value == expected.0).then_some(expected)
    }

    #[cfg_attr(not(test), expect(dead_code, reason = "The operator confirms the original command during setup."))]
    pub(crate) fn remember(&self, db: &crate::Db, program: CliKind, root: &Path, sign_in: u64) -> Result<(), crate::DbError> {
        db.set_meta(&Self::key(program, root, sign_in), Some(&self.0))
    }

    pub(crate) fn new(root: &Path, command: &str) -> Self {
        Self(format!("{}:{}", digest(root.as_os_str().as_encoded_bytes()), digest(command.as_bytes())))
    }
}

/// Only a matching daemon can approve the custom part. An unrelated
/// socket at the inherited path cannot grant permission.
pub fn daemon(stream: &std::os::unix::net::UnixStream) -> Option<Asker> {
    let peer = crate::endpoints::peer_pidfd(stream)?;
    let pid = asker_pid(&peer)?;
    same_program(pid, &File::open("/proc/self/exe").ok()?).then_some(peer)
}

pub fn approved(peer: &Asker, cli: CliKind, root: &Path, reply: &str) -> Option<String> {
    let (folder, tag) = reply.split_once(':')?;
    if asker_pid(peer).is_none() || digest(root.as_os_str().as_encoded_bytes()) != folder {
        return None;
    }
    let original = crate::pool::managed::settings::original(cli, root)?;
    (original.len() <= 4096 && !original.contains("hook quota-v1") && digest(original.as_bytes()) == tag).then_some(original)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::quota::Action;
    use crate::engine::{
        RunMarks,
        tests::{agent_caller, project},
    };
    use olo_armada_proto::{AgentManifest, Request, RpcEnvelope, RpcReply};
    use std::{
        collections::BTreeMap,
        io::{BufRead, BufReader, Write},
        os::unix::net::UnixListener,
        time::Duration,
    };

    #[test]
    #[ignore = "live: a private agent endpoint, a stand-in and its helper"]
    fn only_the_helper_of_this_run_can_report_and_it_cannot_stop_work() {
        const GUARD: Duration = Duration::from_secs(75);
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path();
        let runtime = dir.join("r");
        std::os::unix::fs::DirBuilderExt::mode(&mut std::fs::DirBuilder::new(), 0o700).create(&runtime).unwrap();
        let engine = ArmadaEngine::open_in(dir.join("state"), dir.join("daemon"), dir.join("home"), "sam".into(), runtime).unwrap();
        project(&engine, "t");
        engine.hold_clock();
        let manifest = AgentManifest::minimal("t", "sam", CliKind::Antigravity, dir.to_str().unwrap());
        assert!(engine.handle(RpcEnvelope { id: 1, caller: CallerContext::operator(), request: Request::AgentUpsert { manifest, start_now: false } }).ok);
        let caller = agent_caller(&engine, "t", "sam");
        let ep = engine.endpoints.get("t", "sam").unwrap();
        let marker = "FICTIONAL_STUDIO_NOTE";
        let input = format!(r#"{{"note":"{marker}","quota":{{"studio":{{"remaining_fraction":0.009}}}}}}"#);
        let report = measure(CliKind::Antigravity, "studio", input.as_bytes(), engine.clock_ms(), "").1;
        let envelope = |value| RpcEnvelope { id: 1, caller: CallerContext::default(), request: Request::AgentHook { harness: CliKind::Command, report: value } };
        assert!(!serde_json::to_string(&envelope(report.clone())).unwrap().contains(marker));
        let control = dir.join("control");
        let listener = UnixListener::bind(&control).unwrap();
        let standin = r#"
import os, socket, sys
s = socket.socket(socket.AF_UNIX)
s.connect(sys.argv[1])
for line in s.makefile("rb"):
    pid = os.fork()
    if pid:
        os.waitpid(pid, 0)
        continue
    if line.startswith(b"nested "):
        child = os.fork()
        if child:
            os.waitpid(child, 0)
            os._exit(0)
    local = socket.socket(socket.AF_UNIX)
    local.connect(sys.argv[2])
    local.sendall(line.split(b" ",1)[1])
    s.sendall(local.makefile("rb").readline())
    os._exit(0)
"#;
        let python = "/usr/bin/python3";
        let config = olo_armada_pty::PtySpawnConfig {
            argv: vec![python.into(), "-I".into(), "-c".into(), standin.into(), control.to_string_lossy().into_owned(), ep.daemon_socket().to_string_lossy().into_owned()],
            cwd: dir.to_path_buf(),
            cols: 80,
            rows: 24,
            env: BTreeMap::from([
                ("HOME".into(), dir.join("home").to_str().unwrap().into()),
                ("CODEX_HOME".into(), dir.join("home/codex").to_str().unwrap().into()),
                ("CLAUDE_CONFIG_DIR".into(), dir.join("home/claude").to_str().unwrap().into()),
                ("OLO_ARMADA_SOCK".into(), ep.daemon_socket().to_str().unwrap().into()),
                ("OLO_ARMADA_STATE_DIR".into(), dir.join("state").to_str().unwrap().into()),
                ("XDG_RUNTIME_DIR".into(), dir.join("r").to_str().unwrap().into()),
            ]),
            env_strip: vec![],
            allow_token_pool: false,
            init: None,
            supervise: None,
            run: ep.spawn,
            personal: false,
            inherit: olo_armada_pty::Inherit::Nothing,
            job: None,
            gate: None,
        };
        let session = engine.ptys.spawn("t".into(), "sam".into(), &config, None).unwrap();
        struct Finish(Arc<olo_armada_pty::PtySession>);
        impl Drop for Finish {
            fn drop(&mut self) {
                self.0.terminate(Duration::ZERO);
            }
        }
        let _done = Finish(session.clone());
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let _ = tx.send(listener.accept());
        });
        let (control, _) = rx.recv_timeout(GUARD).expect("status stand-in did not connect").unwrap();
        control.set_read_timeout(Some(GUARD)).unwrap();
        let pinned = crate::endpoints::peer_pidfd(&control).unwrap();
        let mut input = BufReader::new(&control);
        let mut send = |kind: &str, payload: &Value| {
            writeln!(&control, "{kind} {}", serde_json::to_string(&envelope(payload.clone())).unwrap()).unwrap();
            let mut line = String::new();
            input.read_line(&mut line).expect("status reply hang guard");
            let reply: RpcReply = serde_json::from_str(&line).unwrap();
            if kind == "retired" {
                assert_eq!(reply.error_code.as_deref(), Some("not_yours"));
                return reply.ok;
            }
            assert!(reply.ok, "{kind} {:?}", reply.error);
            matches!(reply.data, Some(ResponseData::HookAnswer { stdout: Some(_) }))
        };
        let key = ("t".to_string(), "sam".to_string());
        let (decisions, seen) = std::sync::mpsc::channel();
        let bind = |helper: &str, spawn, generation| {
            let binding = Binding {
                agent: engine.db.get_agent("t", "sam").unwrap().agent_id,
                spawn,
                program: CliKind::Antigravity,
                process: pinned.clone().into(),
                executable: File::open(python).unwrap(),
                helper: File::open(helper).unwrap(),
                account: "000000000000000a".into(),
                generation,
                sign_in: 1,
                bucket: "studio".into(),
                trusted: None,
                decisions: Some(decisions.clone()),
            };
            engine.runs.lock().unwrap().insert(key.clone(), RunMarks { status: Some(Arc::new(binding)), ..RunMarks::new() });
        };
        assert!(!send("ordinary", &report));
        bind("/bin/sh", ep.spawn, 2);
        assert!(!send("wrong-helper", &report));
        bind(python, ep.spawn + 1, 2);
        assert!(!send("stale-run", &report));
        bind(python, ep.spawn, 2);
        assert!(!send("nested", &report));
        let mut wrong = report.clone();
        wrong["bucket"] = serde_json::json!("other");
        assert!(!send("wrong-model", &wrong));
        wrong = report.clone();
        wrong["quota_v1"] = serde_json::json!("claude");
        assert!(!send("wrong-program", &wrong));
        let mut future = report.clone();
        future["quota_v2"] = future.as_object_mut().unwrap().remove("quota_v1").unwrap();
        assert!(!send("unknown-version", &future));
        wrong = report.clone();
        wrong["other"] = serde_json::json!(marker);
        assert!(!send("malformed", &wrong));
        let mut direct = envelope(report.clone());
        direct.caller = caller;
        assert!(matches!(engine.handle(direct).data, Some(ResponseData::HookAnswer { stdout: None })));
        assert!(seen.try_recv().is_err());
        assert!(send("helper", &report));
        let decision = seen.recv_timeout(GUARD).expect("no status decision");
        assert_eq!(decision.action, Action::None);
        assert!(decision.recheck);
        assert_eq!(decision.lowest.unwrap().source, Source::Status);
        bind(python, ep.spawn, 1);
        assert!(!send("old-account", &report));
        assert_eq!(engine.status_dropped.load(Ordering::Relaxed), 10);
        let events = engine.db.list_events_since("t", 0, &[], 100).unwrap();
        assert!(!serde_json::to_string(&events).unwrap().contains(marker));
        for file in std::fs::read_dir(dir.join("state")).unwrap().flatten().filter(|f| f.file_type().unwrap().is_file()) {
            let data = std::fs::read(file.path()).unwrap();
            assert!(!data.windows(marker.len()).any(|w| w == marker.as_bytes()));
        }
        assert!(session.is_alive());
        assert!(engine.hooks.lock().unwrap().get(&key).is_none_or(|h| h.last_report.is_none()));
        engine.ptys.remove("t", "sam").unwrap();
        bind(python, ep.spawn, 2);
        assert!(!send("retired", &report));
        assert_eq!(engine.status_dropped.load(Ordering::Relaxed), 11);
    }
}
