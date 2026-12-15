//! Only the managed run supplies the bucket, session and transcript
//! path. A status command or a line of JSON cannot choose an account.
use super::{CliKind, Period, Sample, Source};
use crate::harness;
use serde::Deserialize;
use serde_json::Value;
use std::{
    fs::OpenOptions,
    io::{self, BufRead, BufReader, Read, Seek, SeekFrom},
    os::unix::fs::{MetadataExt, OpenOptionsExt},
    path::Path,
};

const MAX_INPUT: usize = 256 << 10;
const MAX_HEADER: u64 = 4 << 20;

fn seconds(v: &Value) -> Option<i64> {
    v.as_i64()?.checked_mul(1000)
}

fn timestamp(v: &Value) -> Option<i64> {
    v.as_str()?.parse::<jiff::Timestamp>().ok().map(|t| t.as_millisecond())
}

pub(crate) struct Run<'a> {
    pub program: CliKind,
    /// The known limit ID or model bucket. Skip unknown mappings.
    pub bucket: &'a str,
    pub session: &'a str,
    pub cwd: &'a Path,
    pub started: i64,
}

impl Run<'_> {
    pub(crate) fn sample(&self, period: Period, source: Source, remaining: f64, observed: i64, reset: Option<i64>) -> Option<Sample> {
        if !(0.0..=100.0).contains(&remaining)
            || observed < self.started
            || reset.is_some_and(|t| t <= observed)
            || self.bucket.is_empty()
            || self.bucket.len() > 128
            || self.bucket.chars().any(char::is_control)
        {
            return None;
        }
        Some(Sample { spawn: 0, bucket: self.bucket.into(), period, source, remaining, observed, reset })
    }

    /// The status command uses only these fields, before formatting the
    /// first line. Never forward the original input on the run socket.
    pub fn status(&self, input: &[u8], at: i64) -> Vec<Sample> {
        if input.len() > MAX_INPUT {
            return Vec::new();
        }
        let Ok(v) = serde_json::from_slice::<Value>(input) else { return Vec::new() };
        match self.program {
            CliKind::Claude => [("five_hour", Period::FiveHours), ("seven_day", Period::Week)]
                .into_iter()
                .filter_map(|(key, period)| {
                    let w = &v["rate_limits"][key];
                    let reset = optional_time(&w["resets_at"], seconds)?;
                    self.sample(period, Source::Status, 100.0 - w["used_percentage"].as_f64()?, at, reset)
                })
                .collect(),
            CliKind::Antigravity => self.agy(&v["quota"][self.bucket], at).into_iter().collect(),
            _ => Vec::new(),
        }
    }

    fn agy(&self, w: &Value, at: i64) -> Option<Sample> {
        if w.get("disabled").is_some_and(|v| v.as_bool() != Some(false)) {
            return None;
        }
        let reset = if !w["reset_time"].is_null() {
            Some(timestamp(&w["reset_time"]).or_else(|| seconds(&w["reset_time"]))?)
        } else if !w["reset_in_seconds"].is_null() {
            Some(at.checked_add(seconds(&w["reset_in_seconds"])?)?)
        } else {
            None
        };
        self.sample(Period::Model, Source::Status, 100.0 * w["remaining_fraction"].as_f64()?, at, reset)
    }

    pub fn screen(&self, screen: &str, at: i64) -> Vec<Sample> {
        if screen.len() > MAX_INPUT {
            return Vec::new();
        }
        match self.program {
            CliKind::Codex => {
                let lines = olo_agent_screen::foreground_rows(olo_agent_screen::Agent::Codex, screen);
                if let Some(error) = harness::codex_last_error(&lines) {
                    let words = error.to_ascii_lowercase().replace('’', "'");
                    if words.starts_with("you've hit your usage limit.") || words.starts_with("quota exceeded.") {
                        return self.sample(Period::Account, Source::Screen, 0., at, harness::try_again_at(&words, at)).into_iter().collect();
                    }
                }
                let Some((five, week)) = olo_agent_screen::codex_quota_footer(screen) else { return Vec::new() };
                [(Period::FiveHours, five), (Period::Week, week)].into_iter().filter_map(|(period, percent)| self.sample(period, Source::Footer, percent.into(), at, None)).collect()
            }
            CliKind::Antigravity => olo_agent_screen::agy_quota_line(screen).and_then(|q| self.sample(Period::Model, Source::Screen, 0., at, harness::resets_in(&q.words, at))).into_iter().collect(),
            _ => Vec::new(),
        }
    }

    fn claude_error(&self, message: &str, at: i64, source: Source) -> Option<Sample> {
        let folded = message.trim().to_ascii_lowercase().replace('’', "'");
        let (heading, _) = folded.split_once(" · resets ").unwrap_or((&folded, ""));
        let period = match heading.trim_end_matches('.') {
            "you've hit your weekly limit" => Period::Week,
            "you've hit your 5-hour limit" | "you've hit your session limit" => Period::FiveHours,
            "you've hit your usage limit" | "you've hit your limit" => Period::Account,
            _ => return None,
        };
        self.sample(period, source, 0., at, harness::claude_resets_at(message, at))
    }

    pub fn stop_failure(&self, event: &Value, at: i64) -> Option<Sample> {
        if self.program != CliKind::Claude || event["hook_event_name"] != "StopFailure" || event["error"] != "rate_limit" || !event["agent_id"].is_null() || event["session_id"] != self.session {
            return None;
        }
        self.claude_error(event["error_details"].as_str().filter(|s| s.len() <= 1024)?, at, Source::StopFailure)
    }

    fn event(&self, event: &Value, at: i64, out: &mut Vec<Sample>) {
        if self.program == CliKind::Claude {
            if event["type"] == "assistant"
                && event["isApiErrorMessage"] == true
                && event["error"] == "rate_limit"
                && event["sessionId"] == self.session
                && event["isSidechain"] != true
                && event["cwd"].as_str().map(Path::new) == Some(self.cwd)
                && let Some([part]) = event["message"]["content"].as_array().map(Vec::as_slice)
                && part["type"] == "text"
                && let Some(message) = part["text"].as_str()
            {
                out.extend(self.claude_error(message, at, Source::Transcript));
            }
            return;
        }
        let payload = &event["payload"];
        let limits = &payload["rate_limits"];
        if self.program != CliKind::Codex || event["type"] != "event_msg" || payload["type"] != "token_count" || limits["limit_id"] != self.bucket {
            return;
        }
        for w in [&limits["primary"], &limits["secondary"]] {
            let period = match w["window_minutes"].as_u64() {
                Some(300) => Period::FiveHours,
                Some(10080) => Period::Week,
                _ => continue,
            };
            if let Some(used) = w["used_percent"].as_f64()
                && let Some(reset) = optional_time(&w["resets_at"], seconds)
            {
                out.extend(self.sample(period, Source::Rollout, 100.0 - used, at, reset));
            }
        }
    }
}

// Missing reset times are useful. A malformed timestamp is a broken
// reading, not permission to use an expired percentage indefinitely.
fn optional_time(v: &Value, parse: fn(&Value) -> Option<i64>) -> Option<Option<i64>> {
    if v.is_null() { Some(None) } else { parse(v).map(Some) }
}

/// Codex can include the full instructions in session_meta. Scan for
/// the newline as bytes arrive, then deserialize only the identity fields.
#[derive(Default)]
struct Header {
    len: u64,
    matches: Option<bool>,
}

impl Header {
    fn read(&self, file: &mut std::fs::File, session: &str, cwd: &Path) -> io::Result<Self> {
        #[derive(Deserialize)]
        struct Meta {
            r#type: String,
            payload: Session,
        }
        #[derive(Deserialize)]
        struct Session {
            id: String,
            session_id: Option<String>,
            cwd: String,
        }

        file.seek(SeekFrom::Start(self.len))?;
        let mut reader = BufReader::new(file);
        let n = (&mut reader).take(MAX_HEADER - self.len).skip_until(b'\n')?;
        let len = self.len + n as u64;
        if n == 0 {
            return Ok(Self { len, matches: None });
        }
        reader.seek_relative(-1)?;
        if reader.fill_buf()?.first() != Some(&b'\n') {
            return Ok(Self { len, matches: None });
        }
        reader.rewind()?;
        let matches = match serde_json::from_reader::<_, Meta>(reader.take(len)) {
            Ok(Meta { r#type, payload: p }) => r#type == "session_meta" && p.id == session && p.session_id.is_none_or(|id| id == session) && Path::new(&p.cwd) == cwd,
            Err(error) if error.is_io() => return Err(error.into()),
            Err(_) => false,
        };
        Ok(Self { len, matches: Some(matches) })
    }
}

/// One cursor per verified run. The watcher supplies the record that
/// conversations found for the session. Never keep transcript text.
#[derive(Default)]
pub(crate) struct Transcript {
    file: Option<(u64, u64)>,
    header: Header,
    offset: u64,
    anchor: [u8; 32],
    skipping: bool,
}

pub(in crate::db) fn matches_session(file: &mut std::fs::File, session: &str, cwd: &Path) -> io::Result<bool> {
    Ok(Header::default().read(file, session, cwd)?.matches == Some(true))
}

pub(in crate::db) fn anchor(file: &mut std::fs::File, offset: u64) -> io::Result<[u8; 32]> {
    use sha2::{Digest, Sha256};
    let mut bytes = [0; 128];
    let n = offset.min(bytes.len() as u64);
    file.seek(SeekFrom::Start(offset - n))?;
    file.read_exact(&mut bytes[..n as usize])?;
    Ok(Sha256::digest(&bytes[..n as usize]).into())
}

impl Transcript {
    /// Drain a bounded batch on the worker. A true second result asks
    /// the worker for another batch without waiting for another append.
    pub fn appended(&mut self, run: &Run<'_>, path: &Path) -> io::Result<(Vec<Sample>, bool)> {
        let mut file = OpenOptions::new().read(true).custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK).open(path)?;
        let meta = file.metadata()?;
        if !meta.is_file() {
            return Err(io::ErrorKind::InvalidData.into());
        }
        let identity = Some((meta.dev(), meta.ino()));
        if identity != self.file || meta.len() < self.offset || anchor(&mut file, self.offset)? != self.anchor {
            *self = Self { file: identity, ..Self::default() };
        }
        if run.program == CliKind::Codex {
            if self.header.matches.is_none() && self.header.len < MAX_HEADER {
                let header = self.header.read(&mut file, run.session, run.cwd)?;
                self.anchor = anchor(&mut file, header.len)?;
                self.offset = header.len;
                self.header = header;
            }
            match self.header.matches {
                Some(true) => {}
                Some(false) => return Err(io::ErrorKind::InvalidData.into()),
                None => return Ok((Vec::new(), false)),
            }
        }
        let start = self.offset;
        file.seek(SeekFrom::Start(start))?;
        let mut reader = BufReader::new(file);
        let mut line = Vec::new();
        let mut offset = start;
        let mut skipping = self.skipping;
        let mut out = Vec::new();
        let mut more = false;
        while offset < meta.len() {
            if offset - start >= (1 << 20) || out.len() >= 256 {
                more = true;
                break;
            }
            line.clear();
            let n = (&mut reader).take(MAX_INPUT as u64).read_until(b'\n', &mut line)?;
            if !line.ends_with(b"\n") {
                if n < MAX_INPUT {
                    break;
                }
                skipping = true;
            } else if skipping {
                skipping = false;
            } else if let Ok(event) = serde_json::from_slice::<Value>(&line)
                && let Some(at) = timestamp(&event["timestamp"])
            {
                run.event(&event, at, &mut out);
            }
            offset += n as u64;
        }
        self.anchor = anchor(&mut reader.into_inner(), offset)?;
        self.offset = offset;
        self.skipping = skipping;
        Ok((out, more))
    }
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum UsageError {
    Shape,
    Missing,
}

/// Read only the printmode quota object from agy usage --json. Names
/// are display text. Only a known ID can identify a model's bucket.
pub(crate) fn usage(bytes: &[u8], required: &[String], at: i64) -> Result<Vec<Sample>, UsageError> {
    #[derive(Deserialize)]
    struct Quota {
        groups: Vec<Group>,
    }
    #[derive(Deserialize)]
    struct Group {
        buckets: Vec<Bucket>,
    }
    #[derive(Deserialize)]
    struct Bucket {
        id: Option<String>,
        #[serde(default)]
        disabled: bool,
        remaining_fraction: Option<f64>,
        reset_time: Option<String>,
    }

    let quota: Quota = serde_json::from_slice(bytes).map_err(|_| UsageError::Shape)?;
    let mut seen = std::collections::BTreeMap::new();
    for bucket in quota.groups.into_iter().flat_map(|group| group.buckets) {
        let Some(id) = bucket.id else { continue };
        if !required.contains(&id) {
            continue;
        }
        if bucket.disabled || seen.contains_key(&id) {
            return Err(UsageError::Missing);
        }
        let reset = match bucket.reset_time {
            None => None,
            Some(time) => Some(time.parse::<jiff::Timestamp>().map_err(|_| UsageError::Missing)?.as_millisecond()),
        };
        let fraction = bucket.remaining_fraction.ok_or(UsageError::Missing)?;
        if !(0.0..=1.0).contains(&fraction) || reset.is_some_and(|time| time <= at)
            || id.is_empty() || id.len() > 128 || id.chars().any(char::is_control)
        {
            return Err(UsageError::Missing);
        }
        seen.insert(id.clone(), Sample { spawn: 0, bucket: id, period: Period::Model, source: Source::Native, remaining: fraction * 100., observed: at, reset });
    }
    (!required.is_empty() && seen.len() == required.len()).then(|| seen.into_values().collect()).ok_or(UsageError::Missing)
}
