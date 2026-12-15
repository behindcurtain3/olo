//! Read the managed rollout on the worker. The caller supplies the file
//! from the verified conversation, never a path supplied by the agent.
use super::{Run, Result};
use crate::db::quota::reader::{anchor, matches_session};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{
    fs::{File, OpenOptions},
    io::{BufRead, BufReader, Read, Seek, SeekFrom},
    os::unix::fs::{MetadataExt, OpenOptionsExt},
    path::Path,
};

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Proof {
    dev: u64,
    ino: u64,
    offset: u64,
    anchor: [u8; 32],
    turn: Option<String>,
    skipping: bool,
    accepted: bool,
    nonfinal: Option<Progress>,
    final_item: Option<Message>,
    ended: bool,
    answer: Option<[u8; 32]>,
}

// Codex can record the same message twice, with the phase on only
// one record. Compare IDs when both have one, otherwise the exact text.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Message {
    id: [u8; 32],
    text: [u8; 32],
}

fn digest(text: &str) -> [u8; 32] {
    Sha256::digest(text.as_bytes()).into()
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
enum Progress {
    Id([u8; 32]),
    Text([u8; 32]),
}

impl Progress {
    fn from_response(item: &Value) -> Option<Self> {
        if let Some(id) = item["id"].as_str().filter(|id| !id.is_empty()) {
            return Some(Self::Id(digest(id)));
        }
        let [part] = item["content"].as_array()?.as_slice() else { return None };
        if part["type"] != "output_text" {
            return None;
        }
        let text = part["text"].as_str()?;
        (!text.is_empty()).then(|| Self::Text(digest(text)))
    }

    fn matches(&self, item: &Message) -> bool {
        match self {
            Self::Id(id) => *id == item.id,
            Self::Text(text) => *text == item.text,
        }
    }
}

fn open(path: &Path) -> Result<File> {
    let file = OpenOptions::new().read(true).custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK).open(path)?;
    if !file.metadata()?.is_file() {
        return Err(super::stale());
    }
    Ok(file)
}

impl Proof {
    pub fn before(run: &Run, path: &Path, running: Option<&str>) -> Result<Self> {
        let mut file = open(path)?;
        let meta = file.metadata()?;
        let offset = meta.len();
        if !matches_session(&mut file, &run.session, Path::new(&run.cwd))? || offset == 0 {
            return Err(super::stale());
        }
        file.seek(SeekFrom::Start(offset - 1))?;
        let mut last = [0];
        file.read_exact(&mut last)?;
        if &last != b"\n" {
            return Err(super::stale());
        }
        Ok(Self {
            dev: meta.dev(), ino: meta.ino(), offset, anchor: anchor(&mut file, offset)?,
            turn: running.map(str::to_owned), skipping: false, accepted: false,
            nonfinal: None, final_item: None, ended: false, answer: None,
        })
    }

    pub fn complete(&self) -> bool {
        self.answer.is_some()
    }

    pub fn accepted(&self) -> bool {
        self.accepted
    }

    pub fn advance(&mut self, run: &Run, path: &Path, request: &str) -> Result<bool> {
        let mut file = open(path)?;
        let meta = file.metadata()?;
        if (meta.dev(), meta.ino()) != (self.dev, self.ino) || meta.len() < self.offset || anchor(&mut file, self.offset)? != self.anchor {
            self.ended = true;
            self.answer = None;
            return Ok(false);
        }
        if self.ended {
            return Ok(false);
        }
        file.seek(SeekFrom::Start(self.offset))?;
        let mut reader = BufReader::new(file.take(meta.len() - self.offset));
        let mut line = Vec::new();
        let start = self.offset;
        while self.offset < meta.len() && !self.ended {
            if self.offset - start >= 1 << 20 {
                self.anchor = anchor(&mut reader.into_inner().into_inner(), self.offset)?;
                return Ok(true);
            }
            line.clear();
            let n = (&mut reader).take(256 << 10).read_until(b'\n', &mut line)?;
            if !line.ends_with(b"\n") {
                if n < 256 << 10 {
                    break;
                }
                // Before our input a large tool result carries no proof.
                // After it, an unreadable row might be a new user input.
                self.ended = self.accepted;
                self.skipping = true;
                self.offset += n as u64;
                continue;
            }
            if std::mem::take(&mut self.skipping) {
                self.offset += n as u64;
                continue;
            }
            let Ok(event) = serde_json::from_slice::<Value>(&line) else {
                self.ended = true;
                break;
            };
            self.offset += n as u64;
            if event["type"] == "event_msg" {
                self.event(&event["payload"], &run.session, request);
            } else if self.accepted && event["type"] == "response_item" && event["payload"]["type"] == "message" {
                let message = &event["payload"];
                if message["role"] == "user" {
                    self.ended = !matches!(message["content"].as_array().map(Vec::as_slice),
                        Some([part]) if part["type"] == "input_text" && part["text"] == request);
                } else if message["role"] == "assistant" {
                    self.nonfinal = None;
                    if !message["phase"].is_null() && message["phase"] != "final_answer" {
                        let Some(progress) = Progress::from_response(message) else {
                            // We cannot rule out commentary on this handoff.
                            self.ended = true;
                            break;
                        };
                        if self.final_item.as_ref().is_some_and(|item| progress.matches(item)) {
                            self.final_item = None;
                        } else {
                            self.nonfinal = Some(progress);
                        }
                    }
                }
            }
        }
        let mut file = reader.into_inner().into_inner();
        self.anchor = anchor(&mut file, self.offset)?;
        // An in-place rewrite can keep both the inode and the last
        // 128 bytes while changing the conversation in the header.
        if self.complete() && !matches_session(&mut file, &run.session, Path::new(&run.cwd))? {
            self.answer = None;
        }
        Ok(false)
    }

    // A completion alone can echo an answer from before a follow-up.
    // Retain only the digest of a later completed assistant item.
    fn event(&mut self, p: &Value, session: &str, request: &str) {
        let turn = p["turn_id"].as_str().filter(|s| !s.is_empty());
        match p["type"].as_str() {
            Some("task_started") if !self.accepted => self.turn = turn.map(str::to_owned),
            Some("item_completed") if p["item"]["type"] == "UserMessage" => {
                // Ordinary input can reach an open turn before the
                // notice. Once accepted, another input supersedes it.
                let ours = turn.is_some() && turn == self.turn.as_deref()
                    && p.get("thread_id").is_none_or(|thread| thread == session)
                    && matches!(p["item"]["content"].as_array().map(Vec::as_slice),
                        Some([part]) if part["type"] == "text" && part["text"] == request);
                if self.accepted && !ours {
                    self.ended = true;
                }
                self.accepted |= ours;
            }
            Some("user_message") if self.accepted && p["message"] != request => self.ended = true,
            Some("item_completed") if self.accepted && p["item"]["type"] == "AgentMessage" => {
                self.final_item = None;
                let item = &p["item"];
                let nonfinal = self.nonfinal.take();
                if turn == self.turn.as_deref() && p["thread_id"] == session
                    && let Some(id) = item["id"].as_str().filter(|id| !id.is_empty())
                    && (item["phase"].is_null() || item["phase"] == "final_answer")
                    && item.get("role").is_none_or(|role| role == "assistant")
                    && item["delivery"] != "async"
                    && let Some([part]) = item["content"].as_array().map(Vec::as_slice)
                    && part["type"] == "Text"
                    && let Some(text) = part["text"].as_str()
                    && handoff(text)
                {
                    let answer = Message { id: digest(id), text: digest(text) };
                    if nonfinal.is_none_or(|progress| !progress.matches(&answer)) {
                        self.final_item = Some(answer);
                    }
                }
            }
            Some("task_complete") if self.accepted => {
                self.ended = true;
                if turn == self.turn.as_deref()
                    && p.get("thread_id").is_none_or(|thread| thread == session)
                    && let Some(text) = p["last_agent_message"].as_str()
                    && let Some(item) = self.final_item.take()
                    && item.text == digest(text)
                {
                    self.answer = Some(item.text);
                }
            }
            Some("task_complete" | "turn_aborted") if !self.accepted => self.turn = None,
            Some("task_started" | "turn_aborted") => self.ended = true,
            _ => (),
        }
    }
}

fn handoff(text: &str) -> bool {
    let mut lines = text.lines();
    let part = |line: Option<&str>, label: &str| line.and_then(|l| l.strip_prefix(label)).is_some_and(|s| !s.trim().is_empty());
    lines.next() == Some("Handoff") && part(lines.next(), "Work so far: ") && part(lines.next(), "Next steps: ") && lines.next().is_none()
}
