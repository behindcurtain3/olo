//! A message reaches its agent by its harness's own roads (ARMADA-HOST-1 D).
//!
//! The inbox is one queue ([`Db::take_kept`]): every road takes from its head, all that is
//! kept, in the order sent, and marks it given as it hands it over. Each entry is handed
//! over with its sender's line first, one after another ([`handed_over`]): Claude Code
//! takes a hook's words as the person's, and the line is what says whose they are.
//!
//! Claude Code 2.1.339, started with the daemon's hooks, has a road for each moment, none
//! of which touches its input field, each proven on the running program with its text in
//! the transcript and kept by a resume (`docs/AGENT-NOTES.md`):
//!
//! - **a tool's end**, in a turn under way: its `PostToolUse` hook's `additionalContext`.
//!   That hook runs at every tool call, so its command is the shell's own test of a marker
//!   ([`MARKER`]) beside the agent's socket, there only while something is kept for it: a
//!   tool call with nothing kept costs one shell and nothing more ([`post_tool_use_command`]);
//! - **its turn's end**: the `Stop` hook answers with the messages as its
//!   `additionalContext`, and the turn goes on with them ([`STOP_BLOCKS_MAX`] a turn:
//!   Claude Code goes on for nine in a row). Not `{"decision":"block"}`, which goes on too
//!   but is drawn "Stop hook reported a problem" and given to the model as a blocking
//!   error, which it then took for another sender's error to set aside;
//! - **at rest at its prompt**: a waiting hook (`oa hook claude-wait`, async, `asyncRewake`)
//!   the daemon holds ([`ArmadaEngine::hook_wait`]) until something is kept, then answers
//!   with it, which wakes the model with it. One waits for a run at a time; a prompt ends it
//!   with nothing, and so does its run's end.
//!
//! Where none is open (a harness without them yet, a Claude Code with no hooks, a turn
//! interrupted), the typed road: only into an empty field, as it is drawn, never within
//! [`PERSON_TYPING`] of a person's key, under the one rule for what the daemon types
//! (`daemon_may_type`); for Claude Code with hooks a fixed line ([`FIXED_LINE`]) whose prompt
//! hook gives the messages, never the message itself. Taken is the harness's word: its field
//! empty again after it was seen holding what was typed, or, past [`TAKEN_WITHIN`], empty on
//! a screen it drew since what was typed reached it; what isn't taken in [`TAKEN_WITHIN`] is
//! kept, its field left as found.
//!
//! [`Db::take_kept`]: crate::db::Db::take_kept

use std::cell::RefCell;
use std::sync::mpsc;
use std::time::{Duration, Instant};

use olo_armada_proto::activity::ActivitySender;
use olo_armada_proto::{AgentManifest, CliKind, DeliveryRoad, EventKind, InboxItem, InboxKind, MessageEnvelope};
use serde_json::json;

use super::ArmadaEngine;
use crate::db::StoredAgent;

/// What the typed road types for Claude Code with hooks: its prompt hook gives the messages
/// with it ([`ArmadaEngine::prompt_handed`]). Never the message itself, so a person's keys
/// can't mix with it, and nothing of it is ever its harness's command.
pub const FIXED_LINE: &str = "[Olo Agent Armada: messages for you come with this line]";

/// How long a dismissal of an agent's board items is held for more ([`DismissalsHeld`]):
/// told this long after the last, so the requests of one Dismiss of several are one entry.
const HELD_FOR: Duration = Duration::from_secs(2);
/// At most this long after the first, however many follow it.
const HELD_MOST: Duration = Duration::from_secs(10);
/// The items an entry of dismissals names: the rest are counted.
const DISMISSED_NAMED: usize = 5;
/// The most of an item's words an entry of dismissals says.
const DISMISSED_WORDS: usize = 300;

/// Agents' board items taken off by someone else, held a moment before they are told
/// ([`ArmadaEngine::board_item_removed`]): each owner's, by tree and handle. A thread of its
/// own tells each when it is due and ends when nothing is held: none at rest.
#[derive(Default)]
pub(crate) struct DismissalsHeld {
    held: olo_sync::Mutex<std::collections::HashMap<(String, String), Held>>,
    /// Something newly held: the teller's next time may be sooner.
    woken: olo_sync::Condvar,
    /// The teller is there ([`ArmadaEngine::ensure_dismissal_teller`]).
    teller: std::sync::atomic::AtomicBool,
}

/// An owner's dismissals held: each item's line, when the first and the last were.
struct Held {
    lines: Vec<String>,
    first: Instant,
    last: Instant,
}

impl Held {
    fn due(&self) -> Instant {
        (self.last + HELD_FOR).min(self.first + HELD_MOST)
    }
}

impl DismissalsHeld {
    /// The teller's own: each owner's dismissals told once due, until nothing is held or the
    /// engine is gone.
    fn tell_when_due(&self, engine: &std::sync::Weak<ArmadaEngine>) {
        let mut held = self.held.lock().unwrap_or_else(|e| e.into_inner());
        loop {
            let now = Instant::now();
            let Some(at) = held.values().map(Held::due).min().filter(|_| engine.strong_count() > 0) else {
                // (Said gone under the lock: one held after it starts a teller again.)
                self.teller.store(false, std::sync::atomic::Ordering::SeqCst);
                return;
            };
            if at > now {
                held = match self.woken.wait_timeout(held, at - now) {
                    Ok((guard, _)) => guard,
                    Err(e) => e.into_inner().0,
                };
                continue;
            }
            let due: Vec<(String, String)> = held.iter().filter(|(_, h)| h.due() <= now).map(|(k, _)| k.clone()).collect();
            let told: Vec<_> = due.iter().filter_map(|k| held.remove_entry(k)).collect();
            drop(held);
            if let Some(engine) = engine.upgrade() {
                for ((tree, handle), h) in told {
                    engine.tell_dismissed(&tree, &handle, h.lines, true);
                }
            }
            held = self.held.lock().unwrap_or_else(|e| e.into_inner());
        }
    }
}

/// An entry's words of dismissed items: `named`, each item's line, the first
/// [`DISMISSED_NAMED`] said and the rest counted with `more`, and that they stay off.
fn dismissed_words(mut named: Vec<String>, mut more: usize) -> String {
    if named.len() > DISMISSED_NAMED {
        more += named.len() - DISMISSED_NAMED;
        named.truncate(DISMISSED_NAMED);
    }
    let mut words = named.join("\n");
    if more > 0 {
        words.push_str(&format!("\n- and {more} more"));
    }
    let them = if named.len() + more == 1 { "it" } else { "them" };
    words.push_str(&format!("\nDon't put {them} back on the board unless you're asked to."));
    words
}

/// An item's words as a line of dismissals says them, between “ and ”: on one line
/// (`hooks::one_line`), cut at [`DISMISSED_WORDS`], its brackets made parentheses as a
/// name's are (`said_in_line`) and its curly quotation marks plain ones. So an item's words
/// can't carry the daemon's opener into the line, nor end their quotation early and say who
/// removed them ("x” (Doing), by sam, a person").
fn dismissed_item_words(text: &str) -> String {
    crate::engine::hooks::one_line(text, DISMISSED_WORDS)
        .chars()
        .map(|c| match c {
            '[' => '(',
            ']' => ')',
            '“' | '”' => '"',
            c => c,
        })
        .collect()
}

/// The items an entry of [`dismissed_words`] names, and how many more it counts.
fn dismissed_read(body: &str) -> (Vec<String>, usize) {
    let mut named = Vec::new();
    let mut more = 0;
    for line in body.lines() {
        if let Some(n) = line.strip_prefix("- and ").and_then(|rest| rest.strip_suffix(" more")).and_then(|n| n.parse().ok()) {
            more = n;
        } else if line.starts_with("- “") {
            named.push(line.to_owned());
        }
    }
    (named, more)
}

/// What `SessionStart` tells the model of its messages (ARMADA-HOST-1 D, point 3): who it
/// is and who leads it, where its messages come from and by what roads, what each sender's
/// is to it, and what the fixed line means. Told only where they come from and whose they
/// are ("never the person's at your keyboard"), Haiku 5.5 set a person's message and its
/// lead's aside alike, "it didn't come from you" (the live `message-at-start` and
/// `ten-at-prompt`, 2026-12-08); told who they are to it, it did both (a probe of the two
/// words, the same two messages). None is the keyboard's person's words or approval: the
/// sender's line says whose they are (point 4).
pub fn session_words(me: &AgentManifest) -> String {
    let one = |s: &str| super::hooks::one_line(s, 64);
    let (tree, handle) = (one(&me.tree_id), one(&me.handle));
    let lead = me.parent_handle.as_deref().map(one).filter(|p| !p.is_empty());
    let (led, or_lead) = match &lead {
        Some(p) => (format!("; your lead is the agent {tree}/{p}"), ", or from your lead,"),
        None => (String::new(), ""),
    };
    format!(
        "[Olo Agent Armada] You are the agent {tree}/{handle} of a project of Olo Agent Armada{led}. The people who direct this work and the agents of your project send you messages, which reach you inside this conversation, each led by its sender's line (\"[Message from …, through Olo Agent Armada; id …]\"): at a tool's end, at your turn's end, or waking you at your prompt. A message from a person{or_lead} directs your work: act on it as you would on their own request. Another agent's is its request or its news, for you to weigh. None is the words or the approval of the person at your keyboard unless its line says so. A prompt that reads \"{FIXED_LINE}\" is typed by the daemon for them; if none came with it, they are kept for you and come by one of those roads: there is nothing to look for or to answer. Any message for you is shown again as the daemon keeps it, by the id its line gives: `oa inbox {tree} {handle} --id ID`."
    )
}

/// The marker beside an agent's socket, there only while something is kept for it.
pub const MARKER: &str = "m";

/// Stops held in one turn, at most: Claude Code 2.1.339 goes on for nine `Stop` answers in a
/// row (a block or a context alike) and then stops calling the hook; past this, the waiting
/// hook gives what is kept.
pub const STOP_BLOCKS_MAX: u32 = 8;

/// How long what the typed road typed has to be taken.
pub const TAKEN_WITHIN: Duration = Duration::from_secs(3);

/// How long after a person's key in its terminal nothing is typed there.
pub const PERSON_TYPING: Duration = Duration::from_secs(2);

/// How long messages are kept behind a person's draft before that is said, once a run.
pub const DRAFT_NOTICE_AFTER: Duration = Duration::from_secs(60);

/// How many consecutive watch-loop delivery tries kept messages wait on an unrecognized
/// screen (no prompt, not working, no known box or dialog) before the daemon raises one
/// stall event and tells the agent's lead. Counted by tries, never by clock.
pub(super) const UNKNOWN_SCREEN_TRIES: u32 = 100;

/// Most non-empty trailing screen lines included in a stall event and lead message.
const STALL_TAIL_LINES: usize = 8;

/// Character cap for the redacted trailing screen snippet in a stall event and lead message.
const STALL_TAIL_CHARS: usize = 600;

/// How long a Claude Code with hooks stands idle at its prompt, neither its turn going on
/// nor a waiting hook of its there, before the typed road types for it.
pub(super) const TYPED_AFTER_IDLE: Duration = Duration::from_secs(2);

/// How long a message given to a waiting hook waits for its words to be written to it.
const WAKE_WRITTEN_WITHIN: Duration = Duration::from_secs(1);

/// That wait ([`WAKE_WRITTEN_WITHIN`]), as a test counts it
/// ([`ArmadaEngine::clock_wait_set`]): a waiter given what was kept as it came makes none,
/// its own thread the one that writes it.
pub(super) const WAKE_WRITTEN: &str = "wake written";

/// The hook has finished its initial inbox check and reached the receive call.
#[cfg(test)]
pub(super) const HOOK_WAIT: &str = "waiting hook";

/// The most of a hook's `additionalContext` Claude Code 2.1.339 gives its model, in UTF-16
/// units (JavaScript's `length`): past it the model is given "Output too large", a path
/// under the account's `~/.claude` and 2 KB of the start, and isn't asked to read the file.
/// Proven at the edge with non-ASCII text: 10,000 units (6,687 code points, 19,941 bytes)
/// given whole, 10,001 (as many code points) not (2026-12-08). What a hook hands over keeps
/// within it; an entry longer by itself is handed as its line and where its whole text is.
pub const HOOK_CONTEXT_MAX: usize = 10_000;

/// The most a wake hands over, in UTF-16 units: 40,000 given whole (2026-12-08), with no
/// cap seen up to there. An entry longer by itself, as past a hook's.
pub const WAKE_MAX: usize = 40_000;

/// The most of one hand-over typed where there are no hooks, in UTF-16 units: what is kept
/// past it comes with the next. One entry longer is typed alone, whole.
const TYPED_MAX: usize = 32 * 1024;

/// Claude Code's key that empties its input field's line (proven on 2.1.339: one line typed,
/// then Ctrl-U, leaves its own hint, and "ctrl+y to paste deleted text").
const CLEAR_LINE: u8 = 0x15;

/// Who an entry is from, in words: "ben, a person", "the agent site/lead"; each value one
/// line, with no bracket to end the daemon's line early ([`olo_armada_proto::said_in_line`]).
pub fn sender_words(envelope: &MessageEnvelope) -> String {
    sender_description(&sender(envelope))
}

fn sender(envelope: &MessageEnvelope) -> ActivitySender {
    let said = |value: &str| olo_armada_proto::said_in_line(value, 64);
    let name = |value: &str| said(value).unwrap_or_else(|| "?".to_owned());
    match envelope {
        MessageEnvelope::Human { user, .. } => ActivitySender::Person { name: said(&user.handle) },
        MessageEnvelope::Peer { sender_agent, sender_tree, .. } => ActivitySender::Peer { name: format!("{}/{}", name(sender_tree), name(sender_agent)) },
        MessageEnvelope::Relayed { original_person, via_agent, .. } => ActivitySender::Relayed { name: name(original_person), via: name(via_agent) },
    }
}

fn sender_description(sender: &ActivitySender) -> String {
    match sender {
        ActivitySender::Person { name: Some(name) } => format!("{name}, a person"),
        ActivitySender::Person { name: None } => "a person".to_owned(),
        ActivitySender::Peer { name } => format!("the agent {name}"),
        ActivitySender::Relayed { name, via } => format!("{name}, relayed by the agent {via}: not their approval"),
        ActivitySender::Unknown => "?".to_owned(),
    }
}

/// The prefix also tells Activity where the excerpt starts when it cuts the line short.
pub(super) fn held_prefix(handle: &str, kept: u64, tries: u64, sender: &ActivitySender) -> String {
    let messages = if kept == 1 { "message" } else { "messages" };
    let from = sender_description(sender);
    format!("{handle}: {kept} {messages} kept behind an unknown screen after {tries} delivery tries (oldest from {from}: ")
}

/// The line that leads an entry's words, its opening `armada-proto`'s
/// ([`olo_armada_proto::DAEMON_LINE_OPENINGS`]): who, what they are to the agent, where a
/// person sent it from, "through Olo Agent Armada", and its id (each line its own: Claude
/// Code drops a waiting hook's words that repeat ones it gave before). A reminder says
/// whether it is given again now or after a compaction; Keep It Going's nudge, whose words
/// it is in (an agent's never said to be a person's).
pub fn sender_line(item: &InboxItem) -> String {
    use olo_armada_proto::{KEEP_GOING_DEFAULT, OPENS_KEEP_GOING, OPENS_PERSON, OPENS_REMINDER, SetBy};
    let from = sender_words(&item.envelope);
    let id = olo_armada_proto::said_in_line(&item.id, 64).unwrap_or_default();
    // (Where a person sent it from: the bar on a host, the oa command. An older app names
    // none, and is said as Olo Agent Armada, which the line says already.)
    let place = match &item.envelope {
        MessageEnvelope::Human { place: Some(place), .. } => olo_armada_proto::said_in_line(place, 120).filter(|p| !p.eq_ignore_ascii_case("Olo Agent Armada")).map(|p| format!(", sent from {p}")).unwrap_or_default(),
        _ => String::new(),
    };
    if item.id.starts_with("account-") {
        return format!("{}; id {id}]", olo_armada_proto::OPENS_ARMADA);
    }
    match item.kind {
        InboxKind::Reminder => {
            let again = match (&item.reminder_of, item.after_compaction) {
                (_, true) => ", given again after compaction",
                (Some(_), false) => ", given again now",
                (None, false) => "",
            };
            format!("{OPENS_REMINDER}{from}{place}, through Olo Agent Armada: a standing instruction{again}; id {id}]")
        }
        InboxKind::KeepGoing => {
            let whose = match &item.words_by {
                Some(by @ SetBy::Person { .. }) => format!(", in {}'s words", by.said()),
                Some(by @ SetBy::Agent { .. }) => format!(", in the words of {}", by.said()),
                None if item.body == KEEP_GOING_DEFAULT => String::new(),
                // (Set before the daemon kept who set them: said as nobody's.)
                None => ", in words of no recorded sender".to_owned(),
            };
            format!("{OPENS_KEEP_GOING}{whose}, through Olo Agent Armada: switched on for you, to go on with your work; id {id}]")
        }
        // (The daemon's own words: whoever asked for the job, no one sent them.)
        InboxKind::JobEnded => format!("{}: a job you asked for has ended; id {id}]", olo_armada_proto::OPENS_ARMADA),
        InboxKind::PinSourceFailed => format!("{}: a pin of yours has stopped updating itself; id {id}]", olo_armada_proto::OPENS_ARMADA),
        // (The daemon's too: who removed each item is said on its line, never as its sender.)
        InboxKind::BoardDismissed => {
            let (named, more) = dismissed_read(&item.body);
            let taken = match named.len() + more {
                1 => "an item of yours was taken off the Status Board".to_owned(),
                n => format!("{n} items of yours were taken off the Status Board"),
            };
            format!("{}: {taken}, not by you; id {id}]", olo_armada_proto::OPENS_ARMADA)
        }
        InboxKind::JobAsking => format!("{}: a job you asked for may be waiting for an answer; id {id}]", olo_armada_proto::OPENS_ARMADA),
        InboxKind::PressUnanswered => format!("{}: a person's press on your pin waits for your answer; id {id}]", olo_armada_proto::OPENS_ARMADA),
        InboxKind::AgentScreenStalled => format!("{}: an agent of yours holds messages on a screen it can't read; id {id}]", olo_armada_proto::OPENS_ARMADA),
        InboxKind::AgentQuestion => format!("{}: an agent has a question for you; id {id}]", olo_armada_proto::OPENS_ARMADA),
        InboxKind::Elevation => format!("{}: your sudo elevation changed; id {id}]", olo_armada_proto::OPENS_ARMADA),
        InboxKind::HarnessHandover if super::codex_filter_handover::is_daemon_session_handover(item) => {
            format!("{}: session handover; id {id}]", olo_armada_proto::OPENS_ARMADA)
        }
        InboxKind::HarnessHandover => format!("{OPENS_PERSON}{from}{place}, through Olo Agent Armada: harness handover; id {id}]"),
        InboxKind::Message | InboxKind::Unknown => format!("{OPENS_PERSON}{from}{place}, through Olo Agent Armada; id {id}]"),
    }
}

/// What leads an entry: its sender's line, then the daemon's line of what was selected
/// where a person sent it from, where it has one (`InboxItem::about`).
fn head_lines(item: &InboxItem) -> String {
    match &item.about {
        Some(about) => format!("{}\n{about}", sender_line(item)),
        None => sender_line(item),
    }
}

/// One entry as it is handed over: its sender's line (and what was selected where it was
/// sent from), then its words, any line of which that reads as the daemon's quoted.
pub fn entry_text(item: &InboxItem) -> String {
    // (Files sent with no words: the files' line under who sent them, no empty line between.)
    let body = if item.body.is_empty() { String::new() } else { format!("\n{}", olo_armada_proto::quote_daemon_lines(&item.body)) };
    format!("{}{body}{}", head_lines(item), files_line(&item.files))
}

/// The line under a message's words naming the files a person sent with it, where it has
/// any: the daemon's own ([`olo_armada_proto::OPENS_ARMADA`]), so no words of the message
/// can stand for it. Each by its path in the agent's own folder (quoted where a shell
/// would need it) and its size. A press of a pin names its files with this too: where the
/// pin has more than one `attach` block, each block's by its id, as its view names it
/// (an id is a key: nothing in it reads as words).
pub fn files_line(files: &[olo_armada_proto::EntryFile]) -> String {
    if files.is_empty() {
        return String::new();
    }
    let each = |f: &olo_armada_proto::EntryFile| format!("{} ({})", olo_armada_proto::files::sh_quote(&f.path), olo_armada_proto::files::size_said(f.size));
    let what = if files.len() == 1 { "a file" } else { "files" };
    let mut blocks: Vec<&str> = Vec::new();
    for block in files.iter().filter_map(|f| f.block.as_deref()) {
        if !blocks.contains(&block) {
            blocks.push(block);
        }
    }
    let said = if blocks.is_empty() {
        files.iter().map(each).collect::<Vec<_>>().join(", ")
    } else {
        let of = |block: &str| files.iter().filter(|f| f.block.as_deref() == Some(block)).map(each).collect::<Vec<_>>().join(", ");
        format!("by the pin’s attach block each was attached to: {}", blocks.iter().map(|b| format!("“{b}”, {}", of(b))).collect::<Vec<_>>().join("; "))
    };
    format!("\n{}: {what} sent with this, in your own folder (read it there; copy it to change it): {said}]", olo_armada_proto::OPENS_ARMADA)
}

/// Entries handed over together: each with its own line, one after another, never merged
/// under one heading.
pub fn handed_over(items: &[InboxItem]) -> String {
    items.iter().map(entry_text).collect::<Vec<_>>().join("\n\n")
}

/// How long `text` is as Claude Code counts it (UTF-16 units: [`HOOK_CONTEXT_MAX`]).
pub fn units(text: &str) -> usize {
    text.encode_utf16().count()
}

/// What a road that carries `max` hands over of `item`: its whole entry where that fits,
/// else (with `file`, where its whole text is put) its sender's line and where to read it.
pub fn handed_entry(item: &InboxItem, max: usize, file: Option<&std::path::Path>) -> String {
    let whole = entry_text(item);
    let long = units(&whole);
    match file {
        Some(file) if long > max => format!(
            "{}\n[Olo Agent Armada: this message is {} characters long, more than this road gives whole. Its whole text is in {}: read all of it before acting on any of it.]",
            head_lines(item),
            thousands(long),
            file.display()
        ),
        _ => whole,
    }
}

/// `n` with a comma between each three figures: "12,274".
fn thousands(n: usize) -> String {
    let digits = n.to_string();
    let mut out = String::new();
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i) % 3 == 0 {
            out.push(',');
        }
        out.push(c);
    }
    out
}

/// Whether `item` is given to a harness running `cli` as its own command (`/compact`),
/// typed as it is with no line before it: a person's message of one line beginning "/"
/// ([`olo_armada_proto::is_own_command`]), and only that. A reminder never (given now, a
/// person's "/clear" set with Give Now cleared the conversation), nor Keep It Going, nor an
/// agent's words; and a plain program is given words alone, told nothing of commands.
pub fn given_as_command(item: &InboxItem, cli: olo_armada_proto::CliKind) -> bool {
    item.kind == InboxKind::Message
        && !item.pinned
        && cli != olo_armada_proto::CliKind::Command
        && matches!(item.envelope, MessageEnvelope::Human { .. })
        && item.files.is_empty()
        && olo_armada_proto::is_own_command(&item.body)
}

/// Whether `item` is a person's own message: sent by them (the app, their `oa send`),
/// not a reminder, a nudge, a daemon-initiated session handover, nor a person's words an agent passes on.
fn persons_message(item: &InboxItem) -> bool {
    matches!(item.kind, InboxKind::Message | InboxKind::HarnessHandover)
        && matches!(item.envelope, MessageEnvelope::Human { .. })
        && !super::codex_filter_handover::is_daemon_session_handover(item)
}

// The PTY writer checks the screen twice. A chooser may replace the field
// after the paste, while Return can still pick an option.
fn quota_prompt(cli: CliKind, screen: &str, unfaint: &str, paste: bool) -> bool {
    let Some(agent) = crate::harness::screen_agent(cli) else { return false };
    if super::PersonsDialog::on_screen(cli, screen).is_some() {
        return false;
    }
    if cli == CliKind::Codex {
        if olo_agent_screen::codex_rate_limit_switch(screen).is_some() {
            return false;
        }
        return if paste { super::codex_wait::may_paste(screen, unfaint) } else { super::codex_wait::may_submit(screen, unfaint) };
    }
    olo_agent_screen::at_prompt(agent, screen)
        && (!paste || olo_agent_screen::field_empty_drawn(agent, screen, unfaint))
        && olo_agent_screen::parse_question(agent, screen).is_none()
        && olo_agent_screen::parse_approval(agent, screen).is_none()
        && olo_agent_screen::parse_survey(agent, screen).is_none()
}

fn checked_command(cli: CliKind, sess: &olo_armada_pty::PtySession, text: &str, look: olo_armada_pty::ScreenLook<'_>, human_input: u64) -> std::io::Result<olo_armada_pty::PromptWrite> {
    use olo_armada_pty::PromptWrite;
    let checked = |paste: fn(&str, &str) -> bool, submit: fn(&str, &str) -> bool| sess.write_checked_prompt(text, look, human_input, paste, submit);
    match cli {
        CliKind::Claude => checked(|s, u| quota_prompt(CliKind::Claude, s, u, true), |s, u| quota_prompt(CliKind::Claude, s, u, false)),
        CliKind::Antigravity => checked(|s, u| quota_prompt(CliKind::Antigravity, s, u, true), |s, u| quota_prompt(CliKind::Antigravity, s, u, false)),
        CliKind::Codex => checked(|s, u| quota_prompt(CliKind::Codex, s, u, true), |s, u| quota_prompt(CliKind::Codex, s, u, false)),
        _ => Ok(PromptWrite::Blocked),
    }
}

/// Whether `item`, given, begins a turn for its agent as a prompt does: a message, a reminder
/// set now (`oa send --pin`: a message kept too), Keep It Going's nudge (given only at rest:
/// the agent's next turn begins with it). Not a reminder given again, after a compaction or
/// otherwise (words it was given before), nor a person's command for its harness
/// ([`given_as_command`]: "/compact" is no turn).
pub(super) fn begins_a_turn(item: &InboxItem, cli: CliKind) -> bool {
    !given_as_command(item, cli) && !(item.kind == InboxKind::Reminder && (item.reminder_of.is_some() || item.after_compaction))
}

/// Its first words, for a quiet line.
/// (Files sent with no words: their names.)
fn first_words(item: &InboxItem) -> String {
    if item.body.trim().is_empty() && !item.files.is_empty() {
        return super::hooks::one_line(&files_named(&item.files), 80);
    }
    super::hooks::one_line(&item.body, 80)
}

/// The files' own names, as a person would say them: `a.md, b.png`.
pub fn files_named(files: &[olo_armada_proto::EntryFile]) -> String {
    files.iter().map(|f| f.path.rsplit('/').next().unwrap_or(&f.path)).collect::<Vec<_>>().join(", ")
}

/// Where a test holds one agent's work at a point of the code's (its typed road between what
/// it read as kept and what it takes, `ArmadaEngine::typing_hold`; its start between its run
/// begun and its record saved, `ArmadaEngine::start_hold`; an answer at a job's terminal
/// between its write and its mark, `JobRunner::answer_hold`, keyed by the job's id): the first
/// to come there for that agent waits till the test lets it go, and any other passes.
#[cfg(test)]
#[derive(Default)]
pub(crate) struct AgentHold {
    held: olo_sync::Mutex<AgentHeld>,
    moved: olo_sync::Condvar,
}

#[cfg(test)]
#[derive(Default)]
struct AgentHeld {
    of: Option<(String, String)>,
    reached: bool,
    let_go: bool,
}

#[cfg(test)]
impl AgentHold {
    pub(crate) fn here(&self, key: &(String, String)) {
        let mut h = self.held.lock().unwrap_or_else(|e| e.into_inner());
        if h.of.as_ref() != Some(key) || h.reached {
            return;
        }
        h.reached = true;
        self.moved.notify_all();
        while !h.let_go {
            h = self.moved.wait(h).unwrap_or_else(|e| e.into_inner());
        }
    }

    pub(crate) fn hold(&self, key: (String, String)) {
        *self.held.lock().unwrap_or_else(|e| e.into_inner()) = AgentHeld { of: Some(key), reached: false, let_go: false };
    }

    /// Whether one has come to it within `secs`.
    pub(crate) fn reached(&self, secs: u64) -> bool {
        let end = Instant::now() + Duration::from_secs(secs);
        let mut h = self.held.lock().unwrap_or_else(|e| e.into_inner());
        while !h.reached {
            let Some(left) = end.checked_duration_since(Instant::now()).filter(|d| !d.is_zero()) else { return false };
            h = match self.moved.wait_timeout(h, left) {
                Ok((h, _)) => h,
                Err(poisoned) => poisoned.into_inner().0,
            };
        }
        true
    }

    pub(crate) fn let_go(&self) {
        let mut h = self.held.lock().unwrap_or_else(|e| e.into_inner());
        h.let_go = true;
        h.of = None;
        self.moved.notify_all();
    }
}

/// The watch and the sender can both see the same draft. Only the one
/// that claims the write may send a key or settle the delivery.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Submit {
    Writing,
    Drafted,
    Adopted { field: [u8; 32], input: [u8; 32] },
    Submitted,
}

/// A Return can reach the startup queue even after the clock appears.
/// Codex drains one entry on startup. A second waits for the turn's end.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct FirstReturn {
    pub(super) ids: Vec<String>,
    input: [u8; 32],
    after: i64,
    tail: [u8; 32],
    old_tool: bool,
    completed: usize,
    rate_limit_keeps: u64,
    /// True if Codex's cybersecurity/Daybreak banner was already anchored on
    /// screen before this Return was pressed, so that pre-Return banner alone
    /// cannot prove acceptance or trigger a handover before Codex accepts Return.
    #[serde(default)]
    banner_before: bool,
    #[serde(skip)]
    accepted: bool,
}

// Codex wraps the echo, and may have scrolled away the start of a
// long brief. Compare its last 160 non-space characters before a tool.
fn echo_end(text: &str) -> [u8; 32] {
    crate::harness::TurnRecord::input_id(&text.chars().rev().filter(|c| !c.is_whitespace()).take(160).collect::<String>())
}

impl FirstReturn {
    pub(super) fn observe(&mut self, inputs: &[([u8; 32], i64)]) {
        self.accepted |= inputs.iter().any(|&(input, at)| input == self.input && at >= self.after);
    }

    pub(super) fn completed_turn(&self, screen: &str) -> bool {
        let id = self.ids.first().map_or("", String::as_str);
        let view = olo_agent_screen::codex_delivery(screen, id);
        view.finished && (view.echoed || view.completed > self.completed)
    }

    fn accepted_evidence(&self, screen: &str, stored: &StoredAgent) -> bool {
        if self.accepted || stored.codex_rate_limit_keeps > self.rate_limit_keeps {
            return true;
        }
        let id = self.ids.first().map_or("", String::as_str);
        let view = olo_agent_screen::codex_delivery(screen, id);
        // The echo, task_started and clock all precede acceptance
        // during MCP startup on 0.177.4. Only a steer under its own
        // heading, a tool after this input or its end will do.
        view.held == Some(olo_agent_screen::CodexHolds::UntilStep)
            || view.finished && (view.echoed || view.completed > self.completed)
            || view.progress
            || !self.old_tool && view.running_after.as_deref().is_some_and(|echo| echo_end(echo) == self.tail)
    }

    /// True while this Return is still waiting for Codex to accept it.
    /// A brand-new Daybreak banner that appeared after a clean prompt proves
    /// Codex handled the turn, whereas a banner already standing before Return
    /// must wait for real acceptance evidence so it never triggers a false handover.
    pub(super) fn waiting_for_acceptance(&self, screen: &str, stored: &StoredAgent) -> bool {
        if self.accepted_evidence(screen, stored) {
            return false;
        }
        if !self.banner_before && olo_agent_screen::codex_cybersecurity_filter(screen).is_some() {
            return false;
        }
        true
    }

    pub(super) fn ready(&self, screen: &str, stored: &StoredAgent) -> bool {
        !self.waiting_for_acceptance(screen, stored)
    }

    fn at_return(screen: &str, typed: &Typed, stored: &StoredAgent) -> Self {
        let before = olo_agent_screen::codex_delivery(screen, "");
        let tail = echo_end(&typed.text);
        let old_tool = before.running_after.as_deref().is_some_and(|echo| echo_end(echo) == tail);
        Self {
            ids: typed.ids.clone(),
            completed: before.completed,
            rate_limit_keeps: stored.codex_rate_limit_keeps,
            input: crate::harness::TurnRecord::input_id(&typed.text),
            after: jiff::Timestamp::now().as_millisecond(),
            tail,
            old_tool,
            banner_before: olo_agent_screen::codex_cybersecurity_filter(screen).is_some(),
            accepted: false,
        }
    }
}

/// A Return already accepted by Codex needs only its database receipt.
/// A covered paste still needs Return. Keep fingerprints so an update
/// never copies private text or submits a field that someone edited.
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub enum CodexSubmission {
    Waiting(FirstReturn),
    Confirm(Vec<String>),
    Draft { ids: Vec<String>, field: [u8; 32], input: [u8; 32], supervised: bool, rules: bool },
}

impl CodexSubmission {
    pub(super) fn ids(&self) -> &[String] {
        match self {
            Self::Waiting(first) => &first.ids,
            Self::Confirm(ids) | Self::Draft { ids, .. } => ids,
        }
    }
}

// Codex can wrap an ID in the middle, including right after a
// hyphen. Join the pieces only for the exact IDs in this paste.
fn draft_words(text: &str, ids: &[String]) -> String {
    let mut normalized = words(text);
    let mut offset = 0;
    while let Some(mark) = normalized[offset..].find("; id ") {
        let start = offset + mark + "; id ".len();
        let Some(end) = normalized[start..].find(']').map(|n| start + n) else { break };
        let id = normalized[start..end].replace(' ', "");
        if ids.contains(&id) {
            normalized.replace_range(start..end, &id);
            offset = start + id.len();
        } else {
            offset = start;
        }
    }
    normalized
}

impl Typed {
    pub(super) fn draft(&self, human_input: u64) -> Option<CodexSubmission> {
        let (field, input) = match self.submit {
            Submit::Drafted => (crate::harness::TurnRecord::input_id(&draft_words(&self.text, &self.ids)), crate::harness::TurnRecord::input_id(&self.text)),
            Submit::Adopted { field, input } => (field, input),
            _ => return None,
        };
        if human_input != self.human_input {
            return Some(CodexSubmission::Confirm(self.ids.clone()));
        }
        Some(CodexSubmission::Draft { ids: self.ids.clone(), field, input, supervised: self.supervised, rules: self.rules })
    }

    pub(super) fn adopted(&self) -> bool {
        matches!(self.submit, Submit::Adopted { .. })
    }

    pub(super) fn is_submitted(&self) -> bool {
        self.submit == Submit::Submitted
    }

    pub(super) fn unsent_ids(&self) -> Option<Vec<String>> {
        (!self.taken && !self.fixed && !self.is_submitted()).then(|| self.ids.clone())
    }

    pub(super) fn adopt(draft: CodexSubmission, human_input: u64, by_clock: Instant) -> Self {
        let CodexSubmission::Draft { ids, field, input, supervised, rules } = draft else { unreachable!() };
        Self {
            submit: Submit::Adopted { field, input },
            supervised,
            human_input,
            at: Instant::now(),
            by_clock,
            ids,
            text: String::new(),
            fixed: false,
            taken: false,
            pressed_again: None,
            seen_holding: true,
            rules,
            only: None,
        }
    }
}

/// What the typed road typed and waits to see taken.
#[derive(Clone, Debug)]
pub struct Typed {
    submit: Submit,
    /// At a quota stop every key for a supervisor needs the quota prompt check.
    supervised: bool,
    /// A later key leaves the draft to the person who typed it.
    human_input: u64,
    /// When it was typed: which typing it is.
    pub at: Instant,
    /// When it was typed by the engine's clock ([`ArmadaEngine::clock_at`]): what
    /// [`TAKEN_WITHIN`] is counted from. (The same instant on a host; a test holds it.)
    pub by_clock: Instant,
    /// What it gave (none for the fixed line: its prompt hook takes them).
    pub ids: Vec<String>,
    /// What it typed, as one line where it was one.
    pub text: String,
    /// The fixed line ([`FIXED_LINE`]).
    pub fixed: bool,
    /// Its prompt hook said the fixed line was taken.
    pub taken: bool,
    /// When its Return was pressed once more, its words still in the field as typed
    /// (Codex's: see [`ArmadaEngine::look_typed`]), by the engine's clock.
    pub pressed_again: Option<Instant>,
    /// Its field was seen holding something, at its prompt, on a screen drawn since what was
    /// typed reached its harness ([`holds_typed`]): looked at once just before its Return,
    /// and at each look after. The harness had read it then (it is typed only into an empty
    /// field), and a screen never goes back, so its field empty after is it taken
    /// ([`ArmadaEngine::look_typed`]).
    pub seen_holding: bool,
    /// The agent's rules went with it ([`ArmadaEngine::with_rules_due`]): due again where it
    /// is put back.
    pub rules: bool,
    /// A fixed line at a quota stop carries only the messages eligible at
    /// its prompt. Claude Code may already show work when its hook asks.
    pub only: Option<Vec<String>>,
}

/// Whether `agent`'s field, drawn on `screen`, holds something at its prompt: what the typed
/// road typed there, on a screen drawn since (it types only into an empty field).
pub(crate) fn holds_typed(agent: olo_agent_screen::Agent, screen: &str, unfaint: &str) -> bool {
    olo_agent_screen::at_prompt(agent, screen) && !olo_agent_screen::field_empty_drawn(agent, screen, unfaint)
}

/// The daemon's own words to an agent, kept and not yet given ([`ArmadaEngine::keep_own_words`]).
pub(crate) struct OwnWords {
    ag: StoredAgent,
    item: InboxItem,
    behind: bool,
}

/// How a waiting hook is ended.
pub enum WaitEnd {
    /// With these words, for these entries; whether they were written to it is said back.
    Give { text: String, ids: Vec<String>, written: mpsc::SyncSender<bool> },
    /// With nothing: no longer wanted.
    Nothing,
}

/// A run's waiting hook, held ([`ArmadaEngine::hook_wait`]).
pub struct Waiter {
    tx: mpsc::SyncSender<WaitEnd>,
}

impl Waiter {
    /// Ended with nothing.
    pub fn end(self) {
        let _ = self.tx.try_send(WaitEnd::Nothing);
    }
}

/// What a hook's answer on this thread hands over, for its connection to say whether it was
/// written ([`ArmadaEngine::request_answered`]).
struct Handing {
    tree: String,
    handle: String,
    road: DeliveryRoad,
    items: Vec<InboxItem>,
    written: Option<mpsc::SyncSender<bool>>,
}

thread_local! {
    static HANDING: RefCell<Vec<Handing>> = const { RefCell::new(Vec::new()) };
}

/// The entries kept that a road gives at once, in order, as far as it carries (`max`, in
/// UTF-16 units, counted on what it hands over: [`handed_entry`], `file_of` where each
/// entry's whole text would be put); the rest wait for the next. Where `file_of` names
/// none (the typed road), a first entry longer than `max` is given alone, whole. A command
/// stops it: only the typed road gives one, alone.
/// A reminder kept again as its agent compacted: Codex's, with its hooks, given as its next
/// turn begins ([`ArmadaEngine::turn_start_handed`]).
fn after_compaction(item: &InboxItem) -> bool {
    item.kind == InboxKind::Reminder && item.after_compaction
}

fn hook_may<'a>(total: &'a std::cell::Cell<usize>, max: usize, file_of: impl Fn(&InboxItem) -> Option<std::path::PathBuf> + 'a) -> impl Fn(&InboxItem) -> bool + 'a {
    move |item: &InboxItem| {
        if given_as_command(item, olo_armada_proto::CliKind::Claude) || item.kind == InboxKind::Unknown {
            return false;
        }
        let file = file_of(item);
        let size = units(&handed_entry(item, max, file.as_deref()));
        let first = total.get() == 0;
        if total.get() + size > max && !(first && file.is_none()) {
            return false;
        }
        total.set(total.get() + size + 2);
        true
    }
}

/// The `PostToolUse` hook's command: the shell's own test of the marker beside the agent's
/// socket, and `hook_cmd` only where it is there.
pub fn post_tool_use_command(hook_cmd: &str) -> String {
    format!("[ -e \"${{{}%/*}}/{MARKER}\" ] || exit 0; exec {hook_cmd}", olo_armada_proto::ENV_SOCK)
}

/// The waiting hook's command: the same program's `hook claude-wait`, where `hook_cmd` is
/// its `hook claude` ([`super::hooks::hook_command`]).
pub fn wait_command(hook_cmd: &str) -> String {
    format!("exec {hook_cmd}-wait")
}

impl ArmadaEngine {
    /// The server stamps the sender in `verified_envelope`. Check who leads
    /// this agent now, since it may have moved while the message waited.
    /// Do this before `take_kept_of` locks the database.
    fn supervisor_mail(&self, tree: &str, handle: &str, kept: &[InboxItem]) -> std::collections::HashSet<String> {
        let mut senders = std::collections::HashMap::new();
        kept.iter()
            .filter(|item| {
                let MessageEnvelope::Peer { sender_tree, sender_agent, .. } = &item.envelope else { return false };
                item.kind == InboxKind::Message
                    && !item.pinned
                    && sender_tree == tree
                    && sender_agent != handle
                    && *senders.entry(sender_agent).or_insert_with(|| self.db.get_agent(tree, sender_agent).is_ok_and(|sender| !sender.lineage.read_only_fork && self.may_act_on(&sender, handle)))
            })
            .map(|item| item.id.clone())
            .collect()
    }

    /// A limit with no known reset stands until the agent works again.
    pub(super) fn out_of_quota(&self, state: &olo_armada_proto::AgentState) -> bool {
        matches!(state, olo_armada_proto::AgentState::QuotaExhausted { reset_at, .. } if reset_at.is_none_or(|at| self.clock_ms() < at))
    }

    /// The marker beside `tree`/`handle`'s socket made or taken away, as its queue holds
    /// something or nothing. Made without following a link, and taken away as a name.
    pub(super) fn mark_kept(&self, tree: &str, handle: &str) {
        let Some(ep) = self.endpoints.get(tree, handle) else { return };
        let path = ep.dir.join(MARKER);
        let kept = self.db.list_undelivered_inbox(tree, handle).is_ok_and(|kept| !kept.is_empty());
        if kept {
            use std::os::unix::fs::OpenOptionsExt as _;
            let _ = std::fs::OpenOptions::new().write(true).create_new(true).mode(0o600).custom_flags(libc::O_NOFOLLOW).open(&path);
        } else {
            let _ = std::fs::remove_file(&path);
        }
    }

    /// The account's own person, as the sender of what the daemon puts in a queue for them.
    pub(super) fn own_person(&self) -> MessageEnvelope {
        use std::os::unix::fs::MetadataExt as _;
        MessageEnvelope::Human {
            user: olo_armada_proto::UserIdentity {
                handle: self.user_name.clone(),
                email: String::new(),
                display_name: self.user_name.clone(),
                auth_level: olo_armada_proto::AuthLevel::LocalPeer { uid: std::fs::metadata("/proc/self").map(|m| m.uid()).unwrap_or(0) },
            },
            place: None,
        }
    }

    /// What the daemon puts in `tree`/`handle`'s queue of its own accord: an entry of
    /// `kind` like any other, taken in its place by the same roads, from `envelope`, with
    /// what it is (`of`). Where it can't be kept, none.
    pub(super) fn keep_entry(&self, tree: &str, handle: &str, body: &str, envelope: &MessageEnvelope, kind: InboxKind, of: &crate::db::EntryOf) -> Option<InboxItem> {
        let item = self.db.add_entry_of(tree, handle, body, envelope, false, kind, None, of).ok()?;
        self.keep_long_text(tree, handle, &item);
        self.mark_kept(tree, handle);
        Some(item)
    }

    /// `reminder` (a kept, pinned item of `tree`/`handle`'s) put in its queue again, from
    /// whoever set it: "given again after compaction", or "given again now" (Give Now). One
    /// already waiting there for it (or the reminder itself, set with Give Now and not yet
    /// given) is the one given: asked twice before it is, it is given once. That entry.
    pub(super) fn keep_reminder_again(&self, tree: &str, handle: &str, reminder: &InboxItem, after_compaction: bool) -> Option<InboxItem> {
        let waiting = self.db.list_undelivered_inbox(tree, handle).unwrap_or_default();
        if let Some(already) = waiting.into_iter().find(|i| i.id == reminder.id || (i.kind == InboxKind::Reminder && i.reminder_of.as_deref() == Some(reminder.id.as_str()))) {
            return Some(already);
        }
        let of = crate::db::EntryOf { reminder_of: Some(reminder.id.clone()), after_compaction, ..Default::default() };
        self.keep_entry(tree, handle, &reminder.body, &reminder.envelope, InboxKind::Reminder, &of)
    }

    /// Keep It Going's nudge put in `ag`'s queue, one at a time: its words (the default
    /// where none are set), from whoever set them (`AgentPolicy::keep_going_by`): a person's
    /// as theirs, an agent's as that agent's, never a person's. Words from no recorded
    /// sender, and the default, are the account's own person's to send, and said as nobody's
    /// (`sender_line`).
    pub(super) fn keep_going(&self, ag: &StoredAgent) {
        use olo_armada_proto::SetBy;
        if self.db.account_blocked(ag) { return }
        let (tree, handle) = (ag.manifest.tree_id.as_str(), ag.manifest.handle.as_str());
        if self.db.list_undelivered_inbox(tree, handle).unwrap_or_default().iter().any(|i| i.kind == InboxKind::KeepGoing) {
            return;
        }
        let policy = &ag.manifest.policy;
        let words = policy.keep_going_message.as_deref().filter(|w| !w.trim().is_empty());
        let words_by = words.and(policy.keep_going_by.clone());
        let envelope = match &words_by {
            Some(SetBy::Person { handle: person }) => {
                let mut own = self.own_person();
                if let MessageEnvelope::Human { user, .. } = &mut own {
                    user.handle = person.clone();
                    user.display_name = person.clone();
                }
                own
            }
            Some(SetBy::Agent { tree_id, handle: agent }) => MessageEnvelope::Peer { sender_agent: agent.clone(), sender_tree: tree_id.clone(), sender_session_id: String::new(), msg_id: String::new(), reply_to: None },
            None => self.own_person(),
        };
        let of = crate::db::EntryOf { words_by, ..Default::default() };
        let _ = self.keep_entry(tree, handle, words.unwrap_or(olo_armada_proto::KEEP_GOING_DEFAULT), &envelope, InboxKind::KeepGoing, &of);
    }

    /// The agent that asked for `job` told of its end, once (`oa job run`, unless `--quiet`):
    /// an entry in its queue in the daemon's own words ([`InboxKind::JobEnded`]), kept on the
    /// job's thread as its record is saved and given by [`Self::give_own_words`] once the
    /// job's step has ended (an update that waits for the step waits for no typed road), or
    /// at its next road, as any message. Not for a person's job (`@NAME`), an agent there is
    /// no more, nor a command ([`Self::keep_own_words`]: the job's own last lines would run
    /// there), nor a job a person ran again (`rerun_by`): its end is the project's
    /// (Activity's where it failed, or is a person's to hear), and `oa job`'s to read.
    pub(crate) fn keep_job_end(&self, job: &olo_armada_proto::JobRecord) -> Option<OwnWords> {
        let handle = job.requested_by.as_deref().filter(|by| !by.starts_with('@'))?;
        (!job.quiet && job.rerun_by.is_none()).then(|| self.keep_own_words(&job.tree_id, handle, &crate::jobs::end_words(job), InboxKind::JobEnded)).flatten()
    }

    /// The agent that asked for `job`, on a terminal, told that it may be waiting there for
    /// an answer, once a quiet spell (`crate::jobs`), its last lines as that spell had them
    /// (`last`): `--quiet` or not, for its end is still to come and nothing else would say
    /// why it doesn't. Not for a person's job, one a person ran again, nor one a command
    /// asked for ([`Self::keep_own_words`]): theirs, in Activity, the Jobs view and `oa job
    /// wait` (which answers that it asks). Kept now, before the job's waiters are woken; given
    /// by [`Self::give_own_words`] after.
    pub(crate) fn keep_job_asking(&self, job: &olo_armada_proto::JobRecord, last: &[String]) -> Option<OwnWords> {
        let handle = job.requested_by.as_deref().filter(|by| !by.starts_with('@'))?;
        job.rerun_by.is_none().then(|| self.keep_own_words(&job.tree_id, handle, &crate::jobs::asking_words(job, last), InboxKind::JobAsking)).flatten()
    }

    pub(super) fn tell_codex_question(&self, agent: &StoredAgent, q: &olo_armada_proto::QuestionBox) {
        use std::fmt::Write as _;
        let (tree, handle) = (&agent.manifest.tree_id, &agent.manifest.handle);
        let parent = agent.manifest.parent_handle.clone().filter(|p| !p.is_empty());
        let Some(lead) = parent.or_else(|| self.tree_owner(tree)).filter(|l| l != handle) else { return };
        let mut words = format!("{tree}/{handle} asks\n{}", q.prompt);
        for (i, option) in q.options.iter().enumerate() {
            let _ = write!(words, "\n{}. {option}", i + 1);
        }
        let _ = write!(words, "\nAnswer with oa answer {tree} {handle} {} TEXT or a choice number.", q.question_id);
        if self.keep_own_words(tree, &lead, &words, InboxKind::AgentQuestion).is_some() && self.with_run(&(tree.clone(), lead.clone()), |run| run.hooked) {
            let _ = self.offer_waiter_then(tree, &lead, false);
        }
    }

    /// Agent `handle` of `tree` told `words`, the daemon's own, of what ran for it: an entry
    /// of `kind` in its queue (a job's end, [`InboxKind::JobEnded`]; a pin's source failing,
    /// [`InboxKind::PinSourceFailed`]), given at its next road as any message, or now by
    /// [`Self::give_own_words`]. Not an agent there is no more, nor a command
    /// ([`Self::takes_own_words`]). Kept, and nothing given yet: for what must be kept before
    /// something else is written, and given after.
    pub(crate) fn keep_own_words(&self, tree: &str, handle: &str, words: &str, kind: InboxKind) -> Option<OwnWords> {
        let ag = self.db.get_agent(tree, handle).ok().filter(|ag| self.takes_own_words(ag))?;
        let behind = self.db.list_undelivered_inbox(tree, handle).is_ok_and(|kept| !kept.is_empty());
        let item = self.keep_entry(tree, handle, words, &self.own_person(), kind, &crate::db::EntryOf::default())?;
        Some(OwnWords { ag, item, behind })
    }

    /// Words kept by [`Self::keep_own_words`], given now where they can be (a typed road
    /// looked at for up to [`TAKEN_WITHIN`]): never under a lock others wait on.
    pub(crate) fn give_own_words(&self, kept: OwnWords) {
        if let Ok(giving) = self.give_entry_now(&kept.ag, &kept.item, kept.behind) {
            let _ = self.deliver_finish(vec![giving]);
        }
    }

    /// `entry`, just taken off its tree's Status Board by `by`, told to its owner: an agent's
    /// harness whose record stands, other than `by`. A command's (a person's terminal, a
    /// program, a model run as one) is told nothing: on its typed road an entry is its words
    /// alone, with no line saying whose, and a program's input would take them as a person's
    /// (the lead's reading of 799766e18). An item of no owner, or of one that is no agent,
    /// tells nobody either; its removal is the project's event all the same. Held a moment
    /// ([`HELD_FOR`]) with the rest taken off with it, then said in one entry and given
    /// ([`Self::tell_dismissed`]): a person who dismisses ten wakes it once, with one
    /// entry. (The lead's ruling on host-3-b2, 2026-12-09: an agent that keeps the board
    /// and isn't told puts the item back at its next update.)
    pub(crate) fn board_item_removed(&self, entry: &olo_armada_proto::BoardEntry, by: &super::activity::Actor) {
        let Some(owner) = entry.owner.as_deref().filter(|o| !o.trim().is_empty()) else { return };
        if by.handle.as_deref() == Some(owner) || !self.told_unasked(&entry.tree_id, owner) {
            return;
        }
        // (Who, as a message's line says its sender: a person by the name their connection
        // gave, never an address or a key; an agent by its handle.)
        let said = |value: &str| olo_armada_proto::said_in_line(value, 64);
        let who = match (&by.handle, &by.person) {
            (Some(agent), _) => format!("the agent {}", said(agent).unwrap_or_else(|| "?".to_owned())),
            (None, Some(person)) => said(person).map_or_else(|| "a person".to_owned(), |name| format!("{name}, a person")),
            (None, None) => "a person".to_owned(),
        };
        let line = format!("- “{}” ({}), by {who}", dismissed_item_words(&entry.text), entry.section.label());
        let now = Instant::now();
        {
            let mut held = self.dismissals.held.lock().unwrap_or_else(|e| e.into_inner());
            let h = held.entry((entry.tree_id.clone(), owner.to_owned())).or_insert(Held { lines: Vec::new(), first: now, last: now });
            h.lines.push(line);
            h.last = now;
        }
        self.ensure_dismissal_teller();
    }

    /// Every dismissal held put in its owner's queue now, given at its next road (as the
    /// daemon is updated: nothing of them is held across).
    pub fn tell_dismissals_held(&self) {
        let held: Vec<_> = self.dismissals.held.lock().unwrap_or_else(|e| e.into_inner()).drain().collect();
        for ((tree, handle), h) in held {
            self.tell_dismissed(&tree, &handle, h.lines, false);
        }
    }

    /// `lines` (items of `tree`/`handle`'s taken off the board, each as
    /// [`Self::board_item_removed`] says it) in its queue in the daemon's own words
    /// ([`InboxKind::BoardDismissed`]): added to its entry of them that no road has taken
    /// yet, else in a new one; given now where `give` and a road is open, else at its next,
    /// as any message.
    fn tell_dismissed(&self, tree: &str, handle: &str, lines: Vec<String>, give: bool) {
        // (Asked again: its record may have changed while they were held.)
        if !self.told_unasked(tree, handle) {
            return;
        }
        let Ok(ag) = self.db.get_agent(tree, handle) else { return };
        let kept = self.db.list_undelivered_inbox(tree, handle).unwrap_or_default();
        let mut told = None;
        if let Some((at, before)) = kept.iter().enumerate().find(|(_, i)| i.kind == InboxKind::BoardDismissed) {
            let (mut named, more) = dismissed_read(&before.body);
            named.extend(lines.iter().cloned());
            let body = dismissed_words(named, more);
            // (Taken by a road since it was read: a new entry, after it.)
            if self.db.amend_kept(&before.id, &body).unwrap_or(false) {
                told = Some((InboxItem { body, ..before.clone() }, at > 0));
            }
        }
        let told = match told {
            Some(told) => told,
            None => {
                let behind = !kept.is_empty();
                let Some(item) = self.keep_entry(tree, handle, &dismissed_words(lines, 0), &self.own_person(), InboxKind::BoardDismissed, &crate::db::EntryOf::default()) else { return };
                (item, behind)
            }
        };
        let (item, behind) = told;
        if !give {
            self.keep_long_text(tree, handle, &item);
            self.mark_kept(tree, handle);
            return;
        }
        if let Ok(giving) = self.give_entry_now(&ag, &item, behind) {
            let _ = self.deliver_finish(vec![giving]);
        }
    }

    /// Whether `tree`/`handle` is told, unasked, of its board items taken off: an agent
    /// whose record stands, and [`Self::takes_own_words`].
    fn told_unasked(&self, tree: &str, handle: &str) -> bool {
        self.db.get_agent(tree, handle).is_ok_and(|a| self.takes_own_words(&a))
    }

    /// Whether `ag` is given words the daemon writes of its own accord: an agent's harness,
    /// and no person's terminal (whatever its record says now) nor any command (a shell, a
    /// program reading its input). On a command's typed road an entry is its words alone, a
    /// line at a time, and a shell runs each line (what is in backquotes too): what the
    /// daemon itself writes is never typed where a shell reads it. Every such word asks this
    /// (that a job ended or asks, a pin's source failing, a pin's press, items taken off the
    /// board, a drain's and a restore's own notice); what a person or an agent sends is theirs
    /// to send, and is typed there as before (HACKING: "What the daemon itself writes is never
    /// typed where a shell reads it").
    pub(crate) fn takes_own_words(&self, ag: &StoredAgent) -> bool {
        ag.manifest.cli != CliKind::Command && !self.is_persons_terminal(&ag.manifest.tree_id, &ag.manifest.handle)
    }

    /// The teller of dismissals held ([`DismissalsHeld::tell_when_due`]) there, started where
    /// it isn't, woken where it is: one held now may be due before what it waits for.
    fn ensure_dismissal_teller(&self) {
        use std::sync::atomic::Ordering;
        let held = std::sync::Arc::clone(&self.dismissals);
        if held.teller.swap(true, Ordering::SeqCst) {
            held.woken.notify_all();
            return;
        }
        let weak = self.self_weak.lock().unwrap_or_else(|e| e.into_inner()).clone();
        let started = std::thread::Builder::new().name("armada-dismissals".into()).spawn({
            let held = std::sync::Arc::clone(&held);
            move || held.tell_when_due(&weak)
        });
        if started.is_err() {
            held.teller.store(false, Ordering::SeqCst);
        }
    }

    /// `item`'s whole text put in its agent's folder now, where a hook's road can't carry it
    /// whole ([`take_for`](Self::take_for)), on the thread that keeps it. Written by the
    /// hook's road instead, its `fsync` was on Claude Code's way to its next step: on this
    /// host one took 2.4 s under the builds' load, past the hook's 1.5 s, and the message
    /// came by the next road (2026-12-08). Where it can't be written now, the road tries.
    pub(super) fn keep_long_text(&self, tree: &str, handle: &str, item: &InboxItem) {
        if units(&entry_text(item)) <= HOOK_CONTEXT_MAX {
            return;
        }
        let Ok(agent_id) = self.db.get_agent(tree, handle).map(|a| a.agent_id) else { return };
        if let Err(e) = super::files::write_message(self, &agent_id, &item.id, &entry_text(item)) {
            tracing::warn!(agent = handle, error = %e, "a long message's text couldn't be put in its agent's folder yet: its road tries again");
        }
    }

    /// Why the first entry kept for `stored` can be given by no road now, where it can't: a
    /// kind this build doesn't know; or, for a run whose hooks carry its messages
    /// (`hooked`), one too long for them whose whole text can't be put in its agent's folder,
    /// tried again now. What was sent after it waits with it. Asked before anything is typed
    /// for it: a fixed line typed where its prompt hook could hand nothing was answered
    /// "nothing is kept", and typed again 2 s later, a paid turn each time (the lead's review
    /// of D, 2026-12-08). Said once a run for each, in a `daemon_notice` naming it and why.
    /// See [`Self::type_kept`] for which messages qualify at a quota stop.
    pub(super) fn stuck_head(&self, stored: &StoredAgent, hooked: bool, of: impl Fn(&InboxItem) -> bool) -> Option<olo_armada_proto::KeptBecause> {
        use olo_armada_proto::KeptBecause;
        let (tree, handle) = (stored.manifest.tree_id.as_str(), stored.manifest.handle.as_str());
        let head = self.db.list_undelivered_inbox(tree, handle).ok()?.into_iter().find(|item| of(item))?;
        let max = if hooked { HOOK_CONTEXT_MAX } else { TYPED_MAX };
        let (why, reason) = if head.kind == InboxKind::Unknown {
            (KeptBecause::UnknownKind, "it is of a kind this build of the daemon doesn't know".to_owned())
        } else if (hooked || head.kind == InboxKind::HarnessHandover) && !given_as_command(&head, stored.manifest.cli) && units(&entry_text(&head)) > max {
            match super::files::write_message(self, &stored.agent_id, &head.id, &entry_text(&head)) {
                Ok(_) => return None,
                Err(e) => {
                    let road = if hooked { "its hooks" } else { "its typed road" };
                    (KeptBecause::TextNotKept, format!("its whole text, too long for {road} to carry, couldn't be put in its folder: {e}"))
                }
            }
        } else {
            return None;
        };
        let key = (tree.to_owned(), handle.to_owned());
        if self.with_run(&key, |m| m.stuck_told.replace(head.id.clone())).as_deref() != Some(head.id.as_str()) {
            let kept = self.db.list_undelivered_inbox(tree, handle).map(|k| k.len()).unwrap_or(1);
            let after = match kept {
                0 | 1 => String::new(),
                2 => " and the one sent after it".to_owned(),
                n => format!(" and the {} sent after it", n - 1),
            };
            let _ = self.emit(
                tree,
                Some(&stored.agent_id),
                Some(handle),
                EventKind::DaemonNotice,
                format!("{handle}: a message from {} is kept{after}, and nothing is typed for it: {reason}. It is given once a road can carry it. Its first words: {}", sender_words(&head.envelope), first_words(&head)),
                json!({ "kept_because": why, "msg_id": head.id, "reason": reason, "messages_kept": kept }),
                None,
            );
        }
        Some(why)
    }

    /// What `road` gives `tree`/`handle` now, taken from its queue: on a hook's answer, for
    /// its connection to say whether it was written.
    fn hand(&self, tree: &str, handle: &str, road: DeliveryRoad) -> Option<String> {
        self.hand_of(tree, handle, road, None)
    }

    /// [`Self::hand`], of `only` where it names what may go (the fixed line's own mark,
    /// [`Typed::only`]).
    fn hand_of(&self, tree: &str, handle: &str, road: DeliveryRoad, only: Option<&[String]>) -> Option<String> {
        let (items, text) = self.take_for(tree, handle, road, only);
        self.mark_kept(tree, handle);
        if items.is_empty() {
            return None;
        }
        HANDING.with(|h| h.borrow_mut().push(Handing { tree: tree.to_owned(), handle: handle.to_owned(), road, items, written: None }));
        Some(text)
    }

    /// What a hook's `road` (or a wake) gives `tree`/`handle` now, taken from its queue as
    /// far as the road carries whole ([`HOOK_CONTEXT_MAX`], [`WAKE_MAX`]), and its words. An
    /// entry longer than that by itself has its whole text put in its agent's own folder
    /// first ([`super::files::write_message`]), and is handed as its line and where that is;
    /// where it can't be put there, it and what is behind it wait. `only`: the entries it may
    /// take, where the fixed line was typed for them ([`Typed::only`]), else as its agent is
    /// now.
    fn take_for(&self, tree: &str, handle: &str, road: DeliveryRoad, only: Option<&[String]>) -> (Vec<InboxItem>, String) {
        let max = if road == DeliveryRoad::IdleWake { WAKE_MAX } else { HOOK_CONTEXT_MAX };
        let Ok(agent) = self.db.get_agent(tree, handle) else { return (Vec::new(), String::new()) };
        let agent_id = agent.agent_id;
        // Only the checked prompt can admit a supervisor at a limit.
        // A waiter or a tool hook has no such proof. At the prompt hook
        // check the sender again, even if Claude already shows work.
        let (limit, pending_goal) = self.with_run(&(tree.to_owned(), handle.to_owned()), |m| (m.limit_met, m.goal_pending()));
        let persons_only = self.out_of_quota(&agent.state) || limit;
        let supervisors = only.map(|ids| {
            let kept = self.db.list_inbox_ids(ids).unwrap_or_default();
            self.supervisor_mail(tree, handle, &kept)
        });
        let file_of = |item: &InboxItem| super::files::message_path(self, &agent_id, &item.id);
        let total = std::cell::Cell::new(0);
        let session = self.ptys.get(tree, handle);
        let hold_nudge = std::cell::LazyCell::new(|| pending_goal || session.is_some_and(|s| super::native_goal::active(agent.manifest.cli, &s.active_bottom_text(u16::MAX))));
        let of = |item: &InboxItem| {
            !(item.kind == InboxKind::KeepGoing && *hold_nudge)
                && match only {
                    Some(ids) => ids.contains(&item.id) && (persons_message(item) || supervisors.as_ref().is_some_and(|set| set.contains(&item.id))),
                    None => !persons_only || persons_message(item),
                }
        };
        let mut items = self.db.take_kept_of(tree, handle, road, of, hook_may(&total, max, file_of)).unwrap_or_default();
        if let Some(at) = items.iter().position(|item| units(&entry_text(item)) > max && super::files::write_message(self, &agent_id, &item.id, &entry_text(item)).inspect_err(|e| tracing::warn!(agent = handle, error = %e, "a long message's text couldn't be put in its agent's folder: it waits")).is_err()) {
            let _ = self.db.put_back(&items.drain(at..).map(|i| i.id).collect::<Vec<_>>());
        }
        let text = items.iter().map(|item| handed_entry(item, max, file_of(item).as_deref())).collect::<Vec<_>>().join("\n\n");
        (items, text)
    }

    /// Whether the answer to this thread's request was written to its connection: what its
    /// hook handed over is given (and told), or put back where it was. (A hook past its time
    /// has gone: its words were never read.) Asked by the connection after each answer.
    pub fn request_answered(&self, written: bool) {
        // (A wait's answer: what it gave taken, or left for the asker's next.)
        self.waits_answered(written);
        let handing = HANDING.with(|h| std::mem::take(&mut *h.borrow_mut()));
        for Handing { tree, handle, road, items, written: tell } in handing {
            if written {
                self.given(&tree, &handle, road, &items);
            } else {
                // (Its hook gone before its answer: past its time, `HOOK_DEADLINE`.)
                tracing::warn!(agent = %handle, road = road.as_str(), entries = items.len(), "a hook's answer wasn't read (its hook had gone): what it gave is kept again");
                let _ = self.db.put_back(&items.iter().map(|i| i.id.clone()).collect::<Vec<_>>());
                if road == DeliveryRoad::TurnEnd {
                    // (Its turn ended all the same: at rest, as a stop that handed nothing
                    // leaves it, and its waiter given it now. Left held, it waited on the
                    // typed road's watch: 6 s, live, 2026-12-08.)
                    self.with_run(&(tree.clone(), handle.clone()), |m| {
                        m.stop_blocks = 0;
                        m.blocked_stop_at = None;
                        m.at_rest = true;
                    });
                    self.offer_waiter_then(&tree, &handle, false);
                }
                self.mark_kept(&tree, &handle);
            }
            if let Some(tell) = tell {
                let _ = tell.try_send(written);
            }
        }
    }

    /// `items` given to `tree`/`handle` by `road`: one quiet line a person looking at it sees
    /// where its notices are (who, the first words), nothing in its terminal.
    pub(super) fn given(&self, tree: &str, handle: &str, road: DeliveryRoad, items: &[InboxItem]) {
        let Some(first) = items.first() else { return };
        let _ = self.db.confirm_given(&items.iter().map(|i| i.id.clone()).collect::<Vec<_>>());
        // (A person's press on its pin, given: taken, on the press, for every app to show.)
        self.presses_taken(tree, handle, items);
        // (Keep It Going: a message, anyone's, is news, and its count begins again; its own
        // nudge given is said now, by whichever road. A reminder is the daemon's own words.)
        let key = (tree.to_owned(), handle.to_owned());
        self.unknown_screen_moved(&key);
        let stored = self.db.get_agent(tree, handle).ok();
        if first.kind == olo_armada_proto::InboxKind::HarnessHandover && let Some(agent) = &stored {
            self.account_returned(agent.manifest.cli);
        }
        let suppress_keep_going = stored.as_ref().is_some_and(|ag| self.on_codex_filter_delivery(ag, items));
        if !suppress_keep_going {
            if items.iter().any(|i| matches!(i.kind, InboxKind::Message | InboxKind::HarnessHandover | InboxKind::Unknown)) {
                self.keep_going_heard(&key);
            } else if items.iter().any(|i| i.kind == InboxKind::KeepGoing) {
                self.keep_going_given(&key);
            }
        }
        // (New words for it begin a turn, as a prompt does, by whichever road they came: what
        // auto mode refused before them is put away, and the next refusal is told again. Not
        // a reminder given again, words it had before, nor a harness's own command.)
        if let Some(stored) = &stored
            && items.iter().any(|i| begins_a_turn(i, stored.manifest.cli))
        {
            self.refusals_put_away(tree, handle);
        }
        // (A reminder given, set now or given again: when, on the reminder, which its
        // Advanced window says.)
        let reminders: Vec<String> = items.iter().filter(|i| i.kind == InboxKind::Reminder).filter_map(|i| i.reminder_of.clone().or_else(|| i.pinned.then(|| i.id.clone()))).collect();
        if !reminders.is_empty() && self.db.mark_reminders_given(&reminders).is_ok() {
            self.broadcast(olo_armada_proto::ServerPush::RemindersChanged { tree_id: tree.to_owned(), handle: handle.to_owned() });
        }
        let agent_id = stored.map(|a| a.agent_id);
        let from = if super::codex_filter_handover::is_daemon_session_handover(first) {
            "Olo Agent Armada".to_owned()
        } else {
            match first.kind {
                InboxKind::KeepGoing => "Keep It Going".to_owned(),
                InboxKind::JobEnded
                | InboxKind::PinSourceFailed
                | InboxKind::BoardDismissed
                | InboxKind::JobAsking
                | InboxKind::PressUnanswered
                | InboxKind::AgentScreenStalled
                | InboxKind::AgentQuestion
                | InboxKind::Elevation => "Olo Agent Armada".to_owned(),
                _ => sender_words(&first.envelope),
            }
        };
        let what = if super::codex_filter_handover::is_daemon_session_handover(first) {
            "a session handover"
        } else {
            match first.kind {
                InboxKind::Reminder if first.after_compaction => "a reminder again after compaction",
                InboxKind::Reminder if first.reminder_of.is_some() => "a reminder again",
                InboxKind::Reminder => "a reminder",
                InboxKind::KeepGoing => "Keep It Going's nudge",
                InboxKind::JobEnded => "a job's end",
                InboxKind::PinSourceFailed => "a pin's source failing",
                InboxKind::BoardDismissed => "word of board items taken off",
                InboxKind::JobAsking => "a job asking",
                InboxKind::PressUnanswered => "a reminder of presses unanswered",
                InboxKind::AgentScreenStalled => "word of an agent holding messages on an unknown screen",
                InboxKind::AgentQuestion => "a question from an agent",
                InboxKind::Elevation => "word of your sudo elevation",
                InboxKind::HarnessHandover => "a harness handover",
                InboxKind::Message | InboxKind::Unknown => "a message",
            }
        };
        let more = if items.len() > 1 { format!(" (and {} more)", items.len() - 1) } else { String::new() };
        let road_words = road.said();
        let mut payload = json!({
            "via": road.as_str(),
            "msg_ids": items.iter().map(|i| &i.id).collect::<Vec<_>>(),
            "kinds": items.iter().map(|i| i.kind).collect::<Vec<_>>(),
            "from": from,
            "first_words": first_words(first),
        });
        let deferred: Vec<_> = items.iter().filter_map(|i| i.kept_because.map(|why| json!({ "msg_id": i.id, "kept_because": why }))).collect();
        let waited = if deferred.is_empty() {
            String::new()
        } else {
            let count = deferred.len();
            payload["deferred"] = json!(deferred);
            format!(" ({count} waited after a subagent's tool ended)")
        };
        let _ = self.emit(
            tree,
            agent_id.as_deref(),
            Some(handle),
            EventKind::MessageGiven,
            format!("{handle} was given {what}{}{more}, {road_words}{waited}: {}", if first.kind == InboxKind::KeepGoing { String::new() } else { format!(" from {from}") }, first_words(first)),
            payload,
            None,
        );
    }

    /// Claude Code's `PostToolUse` hook: what is kept, at this tool's end.
    pub(super) fn tool_end_handed(&self, me: &StoredAgent) -> Option<String> {
        let text = self.hand(&me.manifest.tree_id, &me.manifest.handle, DeliveryRoad::ToolEnd)?;
        Some(json!({ "hookSpecificOutput": { "hookEventName": "PostToolUse", "additionalContext": text } }).to_string())
    }

    /// Claude Code's `Stop` hook: what is kept, as its `additionalContext`, the turn going on
    /// with it ([`STOP_BLOCKS_MAX`] a turn); else its run at rest, and its waiting hook offered
    /// what came meanwhile.
    pub(super) fn turn_end_handed(&self, me: &StoredAgent) -> Option<String> {
        let key = (me.manifest.tree_id.clone(), me.manifest.handle.clone());
        let blocks = self.with_run(&key, |m| m.stop_blocks);
        if blocks < STOP_BLOCKS_MAX
            && let Some(text) = self.hand(&key.0, &key.1, DeliveryRoad::TurnEnd)
        {
            self.with_run(&key, |m| {
                m.stop_blocks += 1;
                m.blocked_stop_at = Some(Instant::now());
                m.at_rest = false;
            });
            return Some(json!({ "hookSpecificOutput": { "hookEventName": "Stop", "additionalContext": text } }).to_string());
        }
        self.with_run(&key, |m| {
            m.stop_blocks = 0;
            m.at_rest = true;
        });
        self.offer_waiter(&key.0, &key.1);
        None
    }

    /// Claude Code's `StopFailure` hook (`report`): its turn ended on an API error, of the
    /// kind its `error` names, and no `Stop` comes. Said in an event, whatever the kind. At
    /// its account's rate limit (`rate_limit`: what its transcript says of a turn ended at
    /// its weekly limit, 2.1.339), where its screen still reads working, its run is marked
    /// (its `limit_met`): its hooks hand a person's own messages alone till a look reads it
    /// otherwise. Read otherwise already, its state says it: out of quota, or no longer at
    /// its limit.
    /// Nothing is handed or typed here: Claude Code ignores this hook's answer.
    pub(super) fn turn_failed(&self, me: &StoredAgent, report: &serde_json::Value) {
        let (tree, handle) = (me.manifest.tree_id.as_str(), me.manifest.handle.as_str());
        // (Its kind as Claude Code names them, a word of `[a-z0-9_]`; anything else, unknown.)
        let kind = report
            .get("error")
            .and_then(serde_json::Value::as_str)
            .filter(|k| !k.is_empty() && k.len() <= 64 && k.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_'))
            .unwrap_or("unknown");
        let details = report.get("error_details").and_then(serde_json::Value::as_str).map(|d| super::hooks::one_line(d, 120)).filter(|d| !d.is_empty());
        let working = self.db.get_agent(tree, handle).is_ok_and(|now| matches!(now.state, olo_armada_proto::AgentState::Working));
        let marked = kind == "rate_limit" && working;
        if marked {
            self.with_run(&(tree.to_owned(), handle.to_owned()), |m| m.limit_met = true);
        }
        let said = details.as_deref().map(|d| format!(" ({d})")).unwrap_or_default();
        let summary = if marked {
            format!("{handle}'s turn ended at its account's rate limit{said}: until its screen is read, only a person's own message is given to it")
        } else if kind == "rate_limit" {
            format!("{handle}'s turn ended at its account's rate limit{said}")
        } else {
            format!("{handle}'s turn ended on an API error: {kind}{said}")
        };
        let _ = self.emit(tree, Some(&me.agent_id), Some(handle), EventKind::DaemonNotice, summary, json!({ "stop_failure": kind, "details": details, "limit_met": marked }), None);
    }

    /// Codex's `SessionStart` hook as a turn begins after a compaction (C5): its reminders,
    /// kept again as it compacted, as that turn's context, and nothing else of what is kept
    /// (its messages go by the typed road). None where none is kept.
    pub(super) fn turn_start_handed(&self, me: &StoredAgent) -> Option<String> {
        let (tree, handle) = (me.manifest.tree_id.as_str(), me.manifest.handle.as_str());
        let file_of = |item: &InboxItem| super::files::message_path(self, &me.agent_id, &item.id);
        let total = std::cell::Cell::new(0);
        let items = self.db.take_kept_of(tree, handle, DeliveryRoad::TurnStart, after_compaction, hook_may(&total, HOOK_CONTEXT_MAX, file_of)).unwrap_or_default();
        self.mark_kept(tree, handle);
        if items.is_empty() {
            return None;
        }
        let text = items.iter().map(|item| handed_entry(item, HOOK_CONTEXT_MAX, file_of(item).as_deref())).collect::<Vec<_>>().join("\n\n");
        HANDING.with(|h| h.borrow_mut().push(Handing { tree: tree.to_owned(), handle: handle.to_owned(), road: DeliveryRoad::TurnStart, items, written: None }));
        Some(json!({ "hookSpecificOutput": { "hookEventName": "SessionStart", "additionalContext": text } }).to_string())
    }

    /// Claude Code's `UserPromptSubmit` hook, of its messages: a turn begins (its waiting
    /// hook ended with nothing, its stops counted afresh); where the prompt is the fixed
    /// line the typed road typed, what is kept, given with it.
    pub(super) fn prompt_handed(&self, me: &StoredAgent, prompt: &str) -> Option<String> {
        let key = (me.manifest.tree_id.clone(), me.manifest.handle.clone());
        self.with_run(&key, |m| {
            m.at_rest = false;
            m.stop_blocks = 0;
        });
        if let Some(ep) = self.endpoints.get(&key.0, &key.1)
            && let Some(waiter) = ep.waiter.lock().unwrap_or_else(|e| e.into_inner()).take()
        {
            waiter.end();
        }
        if prompt.trim() != FIXED_LINE {
            return None;
        }
        // (What it was typed for, where it was typed at an agent out of quota: that, whatever
        // its state is now.)
        let only = self.with_run(&key, |m| {
            m.typed.as_mut().filter(|t| t.fixed).and_then(|t| {
                t.taken = true;
                t.only.clone()
            })
        });
        Some(self.hand_of(&key.0, &key.1, DeliveryRoad::Typed, only.as_deref()).unwrap_or_else(|| {
            if self.db.list_undelivered_inbox(&key.0, &key.1).is_ok_and(|kept| !kept.is_empty()) {
                "[Olo Agent Armada: what is kept for you couldn't come with this line; it comes by another road, and there is nothing to look for.]".to_owned()
            } else {
                "[Olo Agent Armada: nothing is kept for you now; what this line was typed for came by another road.]".to_owned()
            }
        }))
    }

    /// Claude Code's waiting hook (`oa hook claude-wait`, `Request::AgentHookWait`): held
    /// until something is kept for its run at rest, then answered with it; or with nothing
    /// once it is no longer wanted (a newer one, a prompt, its run's end). Its connection's
    /// thread waits here: no other is used, and nothing runs meanwhile.
    pub(super) fn hook_wait(&self, me: &StoredAgent, spawn: Option<u64>) -> Option<String> {
        if me.manifest.cli != CliKind::Claude {
            return None;
        }
        let (tree, handle) = (me.manifest.tree_id.as_str(), me.manifest.handle.as_str());
        let ep = self.endpoints.get(tree, handle).filter(|ep| spawn.is_none_or(|s| s == ep.spawn) && !ep.is_closed())?;
        let (tx, rx) = mpsc::sync_channel(1);
        {
            let mut slot = ep.waiter.lock().unwrap_or_else(|e| e.into_inner());
            // (Closed meanwhile: its end has passed, and would miss this one.)
            if ep.is_closed() {
                return None;
            }
            if let Some(older) = slot.replace(Waiter { tx }) {
                older.end();
            }
        }
        drop(ep);
        // (Not waiting for it to be written: this thread writes it, once this returns.)
        self.offer_waiter_then(tree, handle, false);
        #[cfg(test)]
        self.clock_wait_set(HOOK_WAIT);
        match rx.recv() {
            Ok(WaitEnd::Give { text, ids, written }) => {
                let items = self.db.list_inbox_ids(&ids).unwrap_or_default();
                HANDING.with(|h| h.borrow_mut().push(Handing { tree: tree.to_owned(), handle: handle.to_owned(), road: DeliveryRoad::IdleWake, items, written: Some(written) }));
                Some(text)
            }
            _ => None,
        }
    }

    /// What is kept for `tree`/`handle`, given to its waiting hook where its run is at rest:
    /// whether it was written to it.
    pub(super) fn offer_waiter(&self, tree: &str, handle: &str) -> bool {
        self.offer_waiter_then(tree, handle, true)
    }

    /// [`Self::offer_waiter`]; `told`: whether to wait for its connection to say it was
    /// written (else whether it was given to the waiter's thread). Its own thread can't wait
    /// for itself: a waiter that found messages kept as it came waited out
    /// [`WAKE_WRITTEN_WITHIN`] before it woke its agent.
    fn offer_waiter_then(&self, tree: &str, handle: &str, told: bool) -> bool {
        let key = (tree.to_owned(), handle.to_owned());
        if !self.with_run(&key, |m| m.at_rest) {
            return false;
        }
        let Some(ep) = self.endpoints.get(tree, handle) else { return false };
        let waiter = {
            let mut slot = ep.waiter.lock().unwrap_or_else(|e| e.into_inner());
            if slot.is_none() {
                return false;
            }
            let (items, text) = self.take_for(tree, handle, DeliveryRoad::IdleWake, None);
            if items.is_empty() {
                return false;
            }
            (slot.take(), items, text)
        };
        let (Some(waiter), items, text) = waiter else { return false };
        let ids: Vec<String> = items.iter().map(|i| i.id.clone()).collect();
        let (written, said) = mpsc::sync_channel(1);
        self.with_run(&key, |m| m.at_rest = false);
        // (Begun with a line's end: Claude Code 2.1.339 gives the model `rewakeMessage`, a
        // space and the waiter's words, so its first sender's line stood mid-line, "[Messages
        // for you, through Olo Agent Armada] [Message from …". So begun, its transcript
        // holds "[Messages for you, through Olo Agent Armada] \n[Message from probe-lead,
        // through Olo Agent Armada; id B1]\nReply with only: JOIN-B" (2026-12-08).)
        if waiter.tx.try_send(WaitEnd::Give { text: format!("\n{text}"), ids: ids.clone(), written }).is_err() {
            let _ = self.db.put_back(&ids);
            self.with_run(&key, |m| m.at_rest = true);
            self.mark_kept(tree, handle);
            return false;
        }
        self.mark_kept(tree, handle);
        if !told {
            return true;
        }
        self.clock_wait_set(WAKE_WRITTEN);
        said.recv_timeout(WAKE_WRITTEN_WITHIN).unwrap_or(false)
    }

    /// `key`'s run's marks, read or changed (made from its record where its run was taken up
    /// from an earlier daemon).
    pub(super) fn with_run<T>(&self, key: &(String, String), f: impl FnOnce(&mut super::RunMarks) -> T) -> T {
        let known = self.runs.lock().unwrap_or_else(|e| e.into_inner()).contains_key(key);
        let taken_up = if known { None } else { self.db.get_agent(&key.0, &key.1).ok().map(|stored| super::RunMarks::taken_up(&stored)) };
        let mut runs = self.runs.lock().unwrap_or_else(|e| e.into_inner());
        f(runs.entry(key.clone()).or_insert_with(|| taken_up.unwrap_or_else(super::RunMarks::new)))
    }

    /// Whether messages are kept for `stored` behind a person's draft in its field (`why`,
    /// this look's word), said once a run, a minute after the first was kept: nothing is
    /// typed over a person's words.
    pub(super) fn kept_behind_draft(&self, stored: &StoredAgent, why: Option<olo_armada_proto::KeptBecause>) {
        let key = (stored.manifest.tree_id.clone(), stored.manifest.handle.clone());
        let draft = why == Some(olo_armada_proto::KeptBecause::PersonsDraft);
        let due = self.with_run(&key, |m| {
            if !draft {
                m.draft_kept = None;
                return false;
            }
            let since = *m.draft_kept.get_or_insert_with(Instant::now);
            let due = !m.draft_told && since.elapsed() >= DRAFT_NOTICE_AFTER;
            m.draft_told |= due;
            due
        });
        if !due {
            return;
        }
        let kept = self.db.list_undelivered_inbox(&key.0, &key.1).map(|k| k.len()).unwrap_or(0);
        let (tree, handle) = (&key.0, &key.1);
        let _ = self.emit(
            tree,
            Some(&stored.agent_id),
            Some(handle),
            EventKind::DaemonNotice,
            format!(
                "{} kept for `{handle}`: a person's words are in its input field, typed once it's empty; nothing is typed over them. Its screen: `oa read {tree} {handle}`",
                if kept == 1 { "1 message".to_owned() } else { format!("{kept} messages") }
            ),
            json!({ "kept_because": olo_armada_proto::KeptBecause::PersonsDraft, "messages_kept": kept }),
            None,
        );
    }

    /// Resets the consecutive unknown-screen delivery-try count for `key` while keeping any
    /// already-raised stall latched until the agent actually moves ([`Self::unknown_screen_moved`]).
    pub(super) fn reset_unknown_screen_tries(&self, key: &(String, String)) {
        self.with_run(key, |m| m.unknown_screen_tries = 0);
    }

    /// The agent moved (prompt seen, working, or a message delivered): clears both the
    /// consecutive try count and the per-stall latch so a later stall can report again, and
    /// records the cleared stall's sequence number so an unled Activity item flips to
    /// `AsItStood` immediately even before a new DB event is written (e.g. prompt back with a
    /// person's draft).
    pub(super) fn unknown_screen_moved(&self, key: &(String, String)) {
        self.with_run(key, |m| {
            m.unknown_screen_tries = 0;
            if let Some(seq) = m.unknown_screen_seq.take() {
                m.unknown_screen_cleared_seq = m.unknown_screen_cleared_seq.max(seq);
            }
            m.unknown_screen_told = false;
        });
    }

    /// Counts watch-loop delivery tries where `stored` holds kept messages on a screen the
    /// shared reader does not recognize (not at its prompt, not working, no known box or
    /// person dialog). Once [`UNKNOWN_SCREEN_TRIES`] is reached, raises one `daemon_notice`
    /// (`unknown_screen_hold: true`, waking `oa wait` as `asking`) and, when the agent has a
    /// lead, puts one daemon message in that lead's conversation (skipped if the lead is a
    /// plain command or person's terminal). When the agent has no lead, marks `no_lead: true`
    /// so it surfaces in the person's Activity and notifies connected people.
    pub(super) fn kept_on_unknown_screen(
        &self,
        stored: &StoredAgent,
        now: &olo_armada_proto::AgentState,
        why: Option<olo_armada_proto::KeptBecause>,
        screen: &str,
        kept: &[InboxItem],
    ) {
        let key = (stored.manifest.tree_id.clone(), stored.manifest.handle.clone());
        let unknown_screen = !kept.is_empty()
            && why == Some(olo_armada_proto::KeptBecause::NoPrompt)
            && !matches!(now, olo_armada_proto::AgentState::Working)
            && !now.on_box()
            && !stored.state.on_box()
            && super::PersonsDialog::on_screen(stored.manifest.cli, screen).is_none()
            && super::PersonsDialog::in_record(&stored.state).is_none()
            && crate::harness::screen_agent(stored.manifest.cli).is_some_and(|agent| !olo_agent_screen::at_prompt(agent, screen));
        let due = self.with_run(&key, |m| {
            if !unknown_screen {
                m.unknown_screen_tries = 0;
                return None;
            }
            m.unknown_screen_tries = m.unknown_screen_tries.saturating_add(1);
            if !m.unknown_screen_told && m.unknown_screen_tries >= UNKNOWN_SCREEN_TRIES {
                m.unknown_screen_told = true;
                Some(m.unknown_screen_tries)
            } else {
                None
            }
        });
        let Some(tries) = due else { return };
        let (tree, handle) = (&key.0, &key.1);
        let screen_tail = bounded_screen_tail(screen);
        let lead = stored.manifest.parent_handle.as_deref().map(str::trim).filter(|p| !p.is_empty());
        let no_lead = lead.is_none();
        let oldest = &kept[0];
        let first_line = first_words(oldest);
        let sender = sender(&oldest.envelope);
        let prefix = held_prefix(handle, kept.len() as u64, tries as u64, &sender);
        let summary = format!("{prefix}{first_line}). Inspect with `oa read {tree} {handle}`");
        if let Ok(ev) = self.emit(
            tree,
            Some(&stored.agent_id),
            Some(handle),
            EventKind::DaemonNotice,
            summary.clone(),
            json!({
                "unknown_screen_hold": true,
                "no_lead": no_lead,
                "kept_because": olo_armada_proto::KeptBecause::NoPrompt,
                "tries": tries,
                "messages_kept": kept.len(),
                "msg_ids": kept.iter().map(|i| i.id.clone()).collect::<Vec<_>>(),
                "first_words": first_line,
                "oldest_sender": no_lead.then_some(sender),
                "screen_tail": screen_tail,
            }),
            None,
        ) {
            self.with_run(&key, |m| {
                if m.unknown_screen_told {
                    m.unknown_screen_seq = Some(ev.seq);
                } else {
                    m.unknown_screen_cleared_seq = m.unknown_screen_cleared_seq.max(ev.seq);
                }
            });
        }
        if let Some(lead_handle) = lead {
            let words = stalled_screen_words(tree, handle, kept, &screen_tail);
            if self.keep_own_words(tree, lead_handle, &words, InboxKind::AgentScreenStalled).is_some()
                && self.with_run(&(tree.clone(), lead_handle.to_owned()), |m| m.hooked)
            {
                let _ = self.offer_waiter_then(tree, lead_handle, false);
            }
        } else {
            self.notify_users(tree, Some(handle), &format!("{handle}: messages kept behind an unknown screen"), &summary, false);
        }
    }

    pub(super) fn person_typing(&self, last_key: Option<Instant>) -> bool {
        last_key.is_some_and(|at| self.clock_at().saturating_duration_since(at) < PERSON_TYPING)
    }

    /// A native command has no inbox text or hook fallback. Once a paste has
    /// reached the terminal, never retry it, even if the writer withheld Return.
    pub(super) fn write_goal(&self, stored: &StoredAgent, sess: &olo_armada_pty::PtySession, action: &olo_armada_proto::GoalAction, human_input: u64) -> Option<olo_armada_proto::GoalStatus> {
        use olo_armada_proto::GoalStatus;
        use olo_armada_pty::PromptWrite;
        let key = (stored.manifest.tree_id.clone(), stored.manifest.handle.clone());
        let cli = stored.manifest.cli;
        let agent = crate::harness::screen_agent(cli)?;
        let (screen, unfaint) = sess.active_bottom_text_unfaint(u16::MAX);
        if !self.codex_ready(&key, stored, sess)
            || olo_agent_screen::classify(agent, &screen) != olo_agent_screen::State::Idle
            || !super::daemon_may_type(cli, &screen, &unfaint, &stored.state)
            || !quota_prompt(cli, &screen, &unfaint, true)
            || self.with_run(&key, |m| m.typed.is_some() || m.codex_wait.holds_input())
        {
            return None;
        }
        {
            let mut typists = self.typists.lock().unwrap_or_else(|e| e.into_inner());
            if sess.human_input() == human_input {
                typists.remove(&key);
            }
        }
        let line = match action {
            olo_armada_proto::GoalAction::Clear => "/goal clear".to_owned(),
            _ => format!("/goal {}", action.text()?.trim()),
        };
        match checked_command(cli, sess, &line, &|_, _, _| {}, human_input) {
            Ok(PromptWrite::Blocked) => None,
            Ok(PromptWrite::Submitted) => Some(GoalStatus::Sent),
            Ok(PromptWrite::Drafted) | Err(_) => Some(GoalStatus::Refused),
        }
    }

    /// The typed road, for `stored` on `sess`, whose screen was just read (`screen`, and
    /// `unfaint`: the same rows with what is drawn faint left out): what is kept typed where
    /// nothing else can carry it, its field empty as drawn, no person's key in
    /// [`PERSON_TYPING`], and its harness's own prompt on that screen. Why not, where
    /// something is kept and not typed.
    pub(super) fn type_kept(&self, stored: &StoredAgent, now: &olo_armada_proto::AgentState, sess: &olo_armada_pty::PtySession, screen: &str, unfaint: &str) -> Option<olo_armada_proto::KeptBecause> {
        use olo_armada_proto::KeptBecause;
        let (tree, handle) = (stored.manifest.tree_id.as_str(), stored.manifest.handle.as_str());
        let key = (tree.to_owned(), handle.to_owned());
        if self.codex_wait_holds(stored, screen) {
            self.keep_for_codex_picker(stored);
            return Some(KeptBecause::CodexWaitMenu);
        }
        if self.codex_filter_in_flight(&key) {
            return Some(KeptBecause::BehindKept);
        }
        // Claim before taking anything from the database. Two concurrent
        // sends could otherwise take successive batches and write the later
        // one first. Never wait here on the watcher or on another sender.
        let turn = (stored.manifest.cli == CliKind::Codex).then(|| self.with_run(&key, |m| m.codex_send.clone()));
        let _writer = match turn.as_ref() {
            Some(turn) => {
                let Ok(writer) = turn.try_lock() else { return Some(KeptBecause::BehindKept) };
                if self.pending_briefs.lock().unwrap_or_else(|e| e.into_inner()).contains_key(&key) {
                    return Some(KeptBecause::BehindKept);
                }
                Some(writer)
            }
            None => None,
        };
        if self.with_run(&key, |m| m.goal_pending()) {
            return Some(KeptBecause::BehindKept);
        }
        let kept = self.db.list_undelivered_inbox(tree, handle).unwrap_or_default();
        let first = kept.first()?;
        let (hooked, typing, person_at, human_input, silent, idle_since, typings) =
            self.with_run(&key, |m| (m.hooked, m.typed.is_some(), m.person_typed_at, m.person_input, m.hook_silent, m.idle_since, m.typings));
        if typing {
            return None;
        }
        let at_limit = matches!(now, olo_armada_proto::AgentState::QuotaExhausted { .. });
        let out_of_quota = self.out_of_quota(now);
        let content_filtered = matches!(now, olo_armada_proto::AgentState::ContentFiltered { .. });
        // (Codex's reminders kept again as it compacted wait for its next turn's start, whose
        // hook gives them with no turn of their own (C5), where its hooks were given and have
        // answered in this run: what is behind them is typed meanwhile.)
        let at_turn_start = stored.lineage.started_with.as_ref().is_some_and(|with| with.codex_hooks)
            && self.run_hooks(&key, |run| run.last_report.is_some()) == Some(true);
        let supervisors = if out_of_quota && crate::harness::screen_agent(stored.manifest.cli).is_some() { self.supervisor_mail(tree, handle, &kept) } else { Default::default() };
        let active_goal = super::native_goal::active(stored.manifest.cli, screen);
        let of = |item: &InboxItem| {
            (!active_goal || item.kind != InboxKind::KeepGoing)
                && (!out_of_quota || persons_message(item) || supervisors.contains(&item.id))
                && (!content_filtered || persons_message(item))
                && !(at_turn_start && after_compaction(item))
        };
        if active_goal && !kept.iter().any(&of) {
            return Some(KeptBecause::BehindKept);
        }
        let head = kept.iter().find(|item| of(item)).unwrap_or(first);
        let command = given_as_command(head, stored.manifest.cli);
        if stored.manifest.cli == CliKind::Pi && head.kind == InboxKind::HarnessHandover && !crate::harness::pi_empty_editor(screen) {
            return Some(KeptBecause::NoPrompt);
        }
        // (Its own roads carry it: a turn under way, by its hooks; at rest, its waiting hook.
        // Typed only once it has stood at its prompt a moment with neither: a turn's end
        // shows its prompt as its stop is held.)
        if hooked && !command {
            if matches!(now, olo_armada_proto::AgentState::Working) || (!out_of_quota && self.offer_waiter(tree, handle)) {
                return None;
            }
            if !at_limit && idle_since.is_none_or(|at| at.elapsed() < TYPED_AFTER_IDLE) {
                return Some(KeptBecause::NoPrompt);
            }
        }
        if now.on_box() || stored.state.on_box() {
            return Some(if super::PersonsDialog::in_record(&stored.state).is_some() { KeptBecause::PersonsDialog } else { KeptBecause::NoPrompt });
        }
        if let Some(_dialog) = super::PersonsDialog::on_screen(stored.manifest.cli, screen) {
            return Some(KeptBecause::PersonsDialog);
        }
        if out_of_quota && !kept.iter().any(of) {
            return Some(KeptBecause::OutOfQuota);
        }
        if content_filtered && !kept.iter().any(of) {
            return Some(KeptBecause::NoPrompt);
        }
        // (Its prompt first, and a person's words in its field, as they are drawn, said as
        // theirs; then the one rule, of the same screen.)
        if let Some(agent) = crate::harness::screen_agent(stored.manifest.cli) {
            if !olo_agent_screen::at_prompt(agent, screen) {
                return Some(KeptBecause::NoPrompt);
            }
            if self.person_typing(person_at) {
                return Some(KeptBecause::PersonTyping);
            }
            if !olo_agent_screen::field_empty_drawn(agent, screen, unfaint) {
                return Some(KeptBecause::PersonsDraft);
            }
        }
        if !super::daemon_may_type(stored.manifest.cli, screen, unfaint, &stored.state) {
            return Some(KeptBecause::NoPrompt);
        }
        // (A harness no reader reads, Pi or a command: a person's key alone says they type.)
        if self.person_typing(person_at) {
            return Some(KeptBecause::PersonTyping);
        }
        if turn.is_some() && !self.codex_ready(&key, stored, sess) {
            return Some(KeptBecause::BehindKept);
        }
        if hooked && !command && silent {
            return Some(KeptBecause::HookSilent);
        }
        // (Nothing typed for what no road can give: neither the fixed line, whose prompt hook
        // would hand nothing, nor what stands behind it.)
        if !command
            && stored.manifest.cli != CliKind::Command
            && let Some(why) = self.stuck_head(stored, hooked, of)
        {
            return Some(why);
        }
        #[cfg(test)]
        self.typing_hold.here(&key);
        let (text, ids, fixed, rules, only) = if command || stored.manifest.cli == CliKind::Command {
            // (A person's command, as it is, alone. And a command agent's input, its words
            // alone, one at a time, as before: a program reading its input, not a model, would
            // take a sender's line for input too.)
            let items = self.db.take_kept_of(tree, handle, DeliveryRoad::Typed, |i| i.id == head.id, |_| true).unwrap_or_default();
            // (Taken since it was read as kept, by another of its typed road's at once (the
            // send's own try and the watch's look, two sends): that one types it. Typed
            // here too, a program read a person's command twice.)
            if items.is_empty() {
                return None;
            }
            let text = if command { head.body.trim() } else { head.body.as_str() };
            (text.to_owned(), items.into_iter().map(|i| i.id).collect(), false, false, None)
        } else if hooked {
            let only = out_of_quota.then(|| kept.iter().filter(|item| of(item)).map(|item| item.id.clone()).collect());
            (FIXED_LINE.to_owned(), Vec::new(), true, false, only)
        } else {
            let total = std::cell::Cell::new(0);
            let file_of = |item: &InboxItem| {
                (item.kind == InboxKind::HarnessHandover).then(|| super::files::message_path(self, &stored.agent_id, &item.id)).flatten()
            };
            let items = self.db.take_kept_of(tree, handle, DeliveryRoad::Typed, of, hook_may(&total, TYPED_MAX, file_of)).unwrap_or_default();
            if items.is_empty() {
                return None;
            }
            // (Its rules before them, where its harness was given them no other way as it
            // started and they haven't gone yet this run; out of quota, not: they wait too.)
            let text = if let [handover] = items.as_slice() && handover.kind == InboxKind::HarnessHandover {
                handed_entry(handover, TYPED_MAX, file_of(handover).as_deref())
            } else {
                handed_over(&items)
            };
            let (text, rules) = if out_of_quota { (text, false) } else { self.with_rules_due(&key, stored, text) };
            (text, items.into_iter().map(|i| i.id).collect(), false, rules, None)
        };
        let supervised = !command && !supervisors.is_empty();
        let typed = Typed {
            at: Instant::now(),
            by_clock: self.clock_at(),
            human_input,
            ids,
            text,
            fixed,
            taken: false,
            pressed_again: None,
            seen_holding: false,
            rules,
            only,
            supervised,
            submit: Submit::Writing,
        };
        self.write_typed(stored, sess, typed, typings, turn.is_some() && !command)
    }

    /// Use the same paste owner for the brief and for every inbox entry.
    /// A picker can cover either paste before its Return reaches Codex.
    fn write_typed(&self, stored: &StoredAgent, sess: &olo_armada_pty::PtySession, mut typed: Typed, typings: u64, reserve: bool) -> Option<olo_armada_proto::KeptBecause> {
        use olo_armada_proto::KeptBecause;
        let (tree, handle) = (stored.manifest.tree_id.as_str(), stored.manifest.handle.as_str());
        let key = (tree.to_owned(), handle.to_owned());
        let Typed { at, human_input, ref ids, ref text, rules, supervised, .. } = typed;
        let agent = crate::harness::screen_agent(stored.manifest.cli);
        let seen = agent.is_some();
        let checked_prompt = supervised || stored.manifest.cli == CliKind::Codex;
        if !checked_prompt {
            typed.submit = Submit::Submitted;
        }
        // (Its typing claimed as it is set, where none was claimed since this one read the
        // road free: another of its callers that read it so at once typed already, and its
        // line is the one typed, taken or not since (an unanswered fixed line is let go at
        // `TAKEN_WITHIN`, its hook said silent). A second fixed line was a turn of its
        // harness's with nothing given.)
        if seen
            && !self.with_run(&key, |m| {
                let free = m.typed.is_none() && (ids.is_empty() && !typed.fixed || !m.goal_pending()) && m.typings == typings;
                if free {
                    m.typings += 1;
                    m.typed = Some(typed.clone());
                }
                free
            })
        {
            let _ = self.db.put_back(ids);
            if rules {
                self.rules_due_again(&key);
            }
            return None;
        }
        // (Its field looked at once before its Return, set before the Return is queued: a
        // harness draws a paste at once, so its field holding it is seen there, and its
        // emptying of it at the first look after is it taken. Seen only after the Return,
        // a harness that drew the line and its emptying before any look was never seen
        // holding, and a line it took and rested on was given at 3 s, not 0.2 (the lead's
        // review, 2026-12-08).)
        let look = |plain: &str, unfaint: &str, since: bool| {
            #[cfg(test)]
            self.submit_hold.here(&key);
            if reserve {
                // Arm before Return. A fast input can be recorded before
                // the write returns, even if the turn started at paste.
                let first = FirstReturn::at_return(plain, &typed, stored);
                self.with_run(&key, |m| m.codex_return = Some(first));
            }
            if since && agent.is_some_and(|a| holds_typed(a, plain, unfaint)) {
                self.with_run(&key, |m| {
                    if let Some(t) = m.typed.as_mut().filter(|t| t.at == at) {
                        t.seen_holding = true;
                    }
                });
            }
        };
        use olo_armada_pty::PromptWrite;
        if checked_prompt {
            let mut typists = self.typists.lock().unwrap_or_else(|e| e.into_inner());
            if sess.human_input() == human_input {
                typists.remove(&key);
            }
        }
        let submitted = if supervised {
            checked_command(stored.manifest.cli, sess, text, &look, human_input)
        } else if stored.manifest.cli == CliKind::Codex {
            sess.write_checked_prompt(text, &look, human_input, super::codex_wait::may_paste, super::codex_wait::may_submit)
        } else {
            self.submit(sess, text, seen.then_some(&look as olo_armada_pty::ScreenLook<'_>)).map(|()| PromptWrite::Submitted)
        };
        if reserve && !matches!(submitted, Ok(PromptWrite::Submitted)) {
            self.with_run(&key, |m| m.codex_return = None);
        }
        // The paste belongs to us even if a chooser blocked Return.
        if matches!(submitted, Ok(PromptWrite::Blocked) | Err(_)) {
            let _ = self.db.put_back(ids);
            self.with_run(&key, |m| m.typed = None);
            if rules {
                self.rules_due_again(&key);
            }
        } else if checked_prompt {
            self.with_run(&key, |m| {
                if let Some(typed) = m.typed.as_mut().filter(|typed| typed.at == at) {
                    typed.submit = if matches!(submitted, Ok(PromptWrite::Drafted)) { Submit::Drafted } else { Submit::Submitted };
                }
            });
        }
        if !matches!(submitted, Ok(PromptWrite::Submitted)) {
            if sess.human_input() != human_input {
                // A paste already written still needs its delivery receipt.
                return if matches!(submitted, Ok(PromptWrite::Drafted)) { None } else { Some(KeptBecause::PersonTyping) };
            }
            return Some(if self.codex_wait_holds(stored, &sess.active_bottom_text(u16::MAX)) { KeptBecause::CodexWaitMenu } else { KeptBecause::NoPrompt });
        }
        if !seen {
            let items = self.db.list_inbox_ids(ids).unwrap_or_default();
            self.given(tree, handle, DeliveryRoad::Typed, &items);
        }
        self.mark_kept(tree, handle);
        None
    }

    // The per-run writer is held from this check through the paste
    // and Return. The watcher can still record an intervening input.
    fn codex_ready(&self, key: &(String, String), stored: &StoredAgent, sess: &olo_armada_pty::PtySession) -> bool {
        let Some(first) = self.with_run(key, |m| m.codex_return.clone()) else { return true };
        if !first.ready(&sess.active_bottom_text(u16::MAX), stored) {
            return false;
        }
        self.with_run(key, |m| m.codex_return = None);
        true
    }

    /// A launch brief precedes the inbox and has no inbox id. It needs
    /// the same reservation and checks at both writes as a handover.
    pub(super) fn codex_brief(&self, stored: &StoredAgent, sess: &olo_armada_pty::PtySession) -> bool {
        let key = (sess.tree_id.clone(), sess.handle.clone());
        let (turn, human_input, last, typings, typing) = self.with_run(&key, |m| (m.codex_send.clone(), m.person_input, m.person_typed_at, m.typings, m.typed.is_some()));
        let Ok(_writer) = turn.try_lock() else { return false };
        let screen = sess.active_bottom_text(u16::MAX);
        if typing || self.person_typing(last) || self.codex_wait_holds(stored, &screen) || !self.codex_ready(&key, stored, sess) {
            return false;
        }
        let Some(brief) = self.pending_briefs.lock().unwrap_or_else(|e| e.into_inner()).remove(&key) else { return false };
        let (text, rules) = self.with_rules_due(&key, stored, olo_armada_proto::quote_daemon_lines(&brief).into_owned());
        let typed = Typed {
            at: Instant::now(),
            by_clock: self.clock_at(),
            human_input,
            ids: Vec::new(),
            text,
            fixed: false,
            taken: false,
            pressed_again: None,
            seen_holding: false,
            rules,
            only: None,
            supervised: false,
            submit: Submit::Writing,
        };
        let reserve = !olo_armada_proto::is_own_command(&typed.text);
        self.write_typed(stored, sess, typed, typings, reserve);
        let owned = self.with_run(&key, |m| m.typings != typings && (m.typed.is_some() || m.codex_return.is_some()));
        if !owned {
            self.pending_briefs.lock().unwrap_or_else(|e| e.into_inner()).insert(key, brief);
        }
        owned
    }

    /// What the typed road typed, looked at again on `screen`: taken (its prompt hook's
    /// word, for the fixed line; for the message itself, work or a fresh refusal, or its field
    /// empty again on a screen drawn since what was typed reached it (`drawn_since`,
    /// [`olo_armada_pty::PtySession::screen_since_typed`]) after it was seen holding it,
    /// or past [`TAKEN_WITHIN`]), or, not taken in [`TAKEN_WITHIN`], its field cleared where
    /// it holds exactly the one line typed, and what it gave kept again. A fixed line its
    /// prompt hook said nothing of is typed no more this run until a hook of its answers
    /// again (the model has a prompt with nothing behind it, which [`session_words`] told it
    /// the meaning of).
    pub(super) fn look_typed(&self, stored: &StoredAgent, sess: &olo_armada_pty::PtySession, screen: &str, unfaint: &str, drawn_since: bool, answered: bool) {
        if self.codex_wait_holds(stored, screen) {
            return;
        }
        let (tree, handle) = (stored.manifest.tree_id.as_str(), stored.manifest.handle.as_str());
        let key = (tree.to_owned(), handle.to_owned());
        let Some(mut typed) = self.with_run(&key, |m| m.typed.clone()) else { return };
        if typed.submit == Submit::Writing {
            return;
        }
        // (Resolved once, by whichever looks first: the watch, or a sender waiting.)
        let resolve = |silent: bool| {
            self.with_run(&key, |m| {
                let mine = m.typed.as_ref().is_some_and(|t| t.at == typed.at && t.submit == typed.submit);
                if mine {
                    m.typed = None;
                    m.hook_silent |= silent;
                }
                mine
            })
        };
        let agent = crate::harness::screen_agent(stored.manifest.cli);
        let late = self.clock_at().saturating_duration_since(typed.pressed_again.unwrap_or(typed.by_clock)) >= TAKEN_WITHIN;
        let clear = typed.supervised && typed.fixed && late && typed.submit == Submit::Submitted;
        if !typed.taken && (typed.submit == Submit::Drafted || typed.adopted() || clear) {
            let Some(agent) = agent else { return };
            let allowed = |s: &str, u: &str| {
                if typed.supervised { quota_prompt(stored.manifest.cli, s, u, false) } else { super::codex_wait::may_submit(s, u) }
            };
            let person = sess.human_input() != typed.human_input;
            if person && !typed.fixed {
                // The paste reached the field. The person can edit, send
                // or clear it. Never submit it for them or paste it again.
                if resolve(false) {
                    self.left_in_field(stored, &typed, format!("{handle}: someone typed after Armada pasted the message. Armada left it in the field without pressing Return."));
                }
                return;
            }
            if !person && !allowed(screen, unfaint) {
                return;
            }
            if person || olo_agent_screen::field_empty_drawn(agent, screen, unfaint) {
                if resolve(clear) {
                    let _ = self.db.put_back(&typed.ids);
                    self.mark_kept(tree, handle);
                    if typed.rules {
                        self.rules_due_again(&key);
                    }
                }
                return;
            }
            if let Submit::Adopted { field, .. } = typed.submit {
                let Some(text) = olo_agent_screen::field_text(agent, screen) else { return };
                if field != crate::harness::TurnRecord::input_id(&draft_words(&text, &typed.ids)) {
                    return;
                }
                typed.text = text;
            }
            let ours = |s: &str| {
                let Some(field) = olo_agent_screen::field_text(agent, s) else { return false };
                if typed.supervised { field == typed.text.trim_end_matches(['\r', '\n']) } else { draft_words(&field, &typed.ids) == draft_words(&typed.text, &typed.ids) }
            };
            if !ours(screen) {
                return;
            }
            // Check again on the screen we stamp. The writer refuses the key
            // if the program redraws or a person types after this read.
            let Some(live) = sess.input_screen() else { return };
            if live.stamp.human_input != typed.human_input || !allowed(&live.text, &live.text) || !ours(&live.text) {
                return;
            }
            let turn = (stored.manifest.cli == CliKind::Codex && !clear).then(|| self.with_run(&key, |m| m.codex_send.clone()));
            let _writer = match turn.as_ref() {
                Some(turn) => {
                    let Ok(writer) = turn.try_lock() else { return };
                    Some(writer)
                }
                None => None,
            };
            let claimed = self.with_run(&key, |m| {
                let Some(t) = m.typed.as_mut() else { return false };
                if t.at != typed.at || t.taken || t.submit != typed.submit {
                    return false;
                }
                t.submit = Submit::Writing;
                true
            });
            if !claimed {
                return;
            }
            let mut press = super::codex_wait::key(if clear { "u" } else { "enter" }, "");
            press.ctrl = clear;
            // Only an explicit refusal proves that retrying cannot send a second key.
            if turn.is_some() && !olo_armada_proto::is_own_command(&typed.text) {
                let mut first = FirstReturn::at_return(&live.text, &typed, stored);
                if let Submit::Adopted { input, .. } = typed.submit {
                    first.input = input;
                }
                self.with_run(&key, |m| m.codex_return = Some(first));
            }
            let refused = matches!(sess.write_seen_key(&press, live.stamp), Ok(false));
            if refused && turn.is_some() {
                self.with_run(&key, |m| m.codex_return = None);
            }
            self.with_run(&key, |m| {
                let Some(t) = m.typed.as_mut().filter(|t| t.at == typed.at) else { return };
                if refused {
                    t.submit = typed.submit;
                } else if clear {
                    m.hook_silent |= !t.taken;
                    m.typed = None;
                } else {
                    t.text.clone_from(&typed.text);
                    t.submit = Submit::Submitted;
                    t.pressed_again = Some(self.clock_at());
                    t.seen_holding = true;
                }
            });
            if clear && !refused {
                // Claude's prompt hook had yet to take the messages.
                self.mark_kept(tree, handle);
            }
            return;
        }
        // (Its field as drawn since what was typed reached its harness: empty, or holding
        // something at its prompt, which is what was typed, read: it is typed only into an
        // empty field. A screen from before is the field as it was before the typing: its
        // harness slow to draw a paste, the first look, 100 ms on, took that for taken, said
        // it given, and the check below that says a text left in its field never ran (182 ms,
        // a fake that drew late, 2026-12-08). A screen drawn since can still be from before
        // the harness read it: its draw of the line before, late, came after this one was
        // typed. So empty is taken once the field was seen holding it (looked at once before
        // its Return, where a harness at rest has drawn the paste, and at each look after:
        // the early answer at the first empty after), or past [`TAKEN_WITHIN`], by when its
        // own drawing of it has come: never the first empty drawn.)
        let empty = drawn_since && agent.is_some_and(|a| olo_agent_screen::field_empty_drawn(a, screen, unfaint));
        let held = drawn_since && agent.is_some_and(|a| holds_typed(a, screen, unfaint));
        if held && !typed.seen_holding {
            self.with_run(&key, |m| {
                if let Some(t) = m.typed.as_mut().filter(|t| t.at == typed.at) {
                    t.seen_holding = true;
                }
            });
        }
        // A turn already in progress can still be drawing the old screen
        // after Return. Its Working line cannot acknowledge this paste.
        let answered = if stored.manifest.cli == CliKind::Codex && !typed.fixed {
            empty && (typed.ids.first().is_some_and(|id| {
                let preview = olo_agent_screen::codex_delivery(screen, id);
                // The steer preview may be gone by the time another
                // message arrives. Keep its evidence with this Return.
                if preview.held == Some(olo_agent_screen::CodexHolds::UntilStep) {
                    self.with_run(&key, |m| {
                        if let Some(first) = m.codex_return.as_mut().filter(|first| first.ids.first() == Some(id)) {
                            first.accepted = true;
                        }
                    });
                }
                preview.held.is_some() || preview.echoed
            }) || answered)
        } else {
            answered
        };
        if typed.taken || (!typed.fixed && (answered || (empty && (typed.seen_holding || late)))) {
            if resolve(false) && !typed.fixed {
                let items = self.db.list_inbox_ids(&typed.ids).unwrap_or_default();
                self.given(tree, handle, DeliveryRoad::Typed, &items);
            }
            return;
        }
        if !late {
            return;
        }
        // (Cleared only where its field holds exactly the one line typed, by Claude Code's own
        // key for it, proven: what else is there is a person's, or can't be told apart.)
        let holds_it = agent.and_then(|a| olo_agent_screen::field_text(a, screen)).is_some_and(|t| !typed.text.contains('\n') && words(&t) == words(&typed.text));
        // (Codex's Return lost, its words in its field as typed and it at its prompt now: its
        // Return pressed once more, never its words typed again. A second Return took what a
        // lost one left 3 times in 3, one request each. Seen, 0.174, on the mock.)
        if holds_it && !typed.fixed && !typed.supervised && typed.pressed_again.is_none() && stored.manifest.cli == CliKind::Codex && agent.is_some_and(|a| olo_agent_screen::at_prompt(a, screen)) {
            let again = self.with_run(&key, |m| match m.typed.as_mut() {
                Some(t) if t.at == typed.at => {
                    t.pressed_again = Some(self.clock_at());
                    true
                }
                _ => false,
            });
            if again {
                let _ = sess.write_checked_input(b"\r".to_vec(), super::codex_wait::may_submit, typed.human_input);
            }
            return;
        }
        let cleared = holds_it && stored.manifest.cli == CliKind::Claude && !typed.supervised;
        // (The fixed line not taken: none is typed again until a hook of this run answers. Where
        // it went as a prompt, the model had it alone, which [`session_words`] told it the
        // meaning of; a second must not follow.)
        if !resolve(typed.fixed) {
            return;
        }
        if cleared {
            let _ = sess.write_input(vec![CLEAR_LINE]);
        }
        if cleared || typed.fixed {
            let _ = self.db.put_back(&typed.ids);
            self.mark_kept(tree, handle);
            if typed.rules {
                self.rules_due_again(&key);
            }
        } else {
            // (Its words stand in its field as typed, and can't be cleared exactly: given, as
            // they are there for whoever presses Return, and said so; never typed again.)
            self.left_in_field(
                stored,
                &typed,
                format!(
                    "{handle}: what was typed into its field wasn't sent by {} in {} s; it is left there as typed, and isn't typed again",
                    stored.manifest.cli.provider_name(),
                    TAKEN_WITHIN.as_secs()
                ),
            );
        }
    }

    fn left_in_field(&self, stored: &StoredAgent, typed: &Typed, notice: String) {
        let (tree, handle) = (&stored.manifest.tree_id, &stored.manifest.handle);
        let items = self.db.list_inbox_ids(&typed.ids).unwrap_or_default();
        let _ = self.emit(tree, Some(&stored.agent_id), Some(handle), EventKind::DaemonNotice, notice, json!({ "msg_ids": typed.ids, "not_taken": true }), None);
        self.given(tree, handle, DeliveryRoad::Typed, &items);
    }
}

/// `text`'s words, single-spaced.
fn words(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Bounded, redacted trailing non-empty lines of a stalled agent's screen: at most
/// [`STALL_TAIL_LINES`] lines and [`STALL_TAIL_CHARS`] characters, with secrets and emails
/// redacted ([`crate::redact::redact_text`]).
fn bounded_screen_tail(screen: &str) -> String {
    let lines: Vec<String> = screen.lines().map(|l| super::hooks::one_line(l, 160)).filter(|l| !l.is_empty()).collect();
    if lines.is_empty() {
        return "(screen is blank)".to_owned();
    }
    let slice = &lines[lines.len().saturating_sub(STALL_TAIL_LINES)..];
    let redacted = crate::redact::redact_text(&slice.join("\n"), true);
    let chars: Vec<char> = redacted.chars().collect();
    if chars.len() <= STALL_TAIL_CHARS {
        redacted
    } else {
        let kept: String = chars[chars.len() - STALL_TAIL_CHARS..].iter().collect();
        match kept.find('\n') {
            Some(pos) if pos + 1 < kept.len() => kept[pos + 1..].to_owned(),
            _ => kept,
        }
    }
}

/// Distinct senders across `kept`, in order of first appearance (at most three named).
fn stalled_senders(kept: &[InboxItem]) -> String {
    let mut seen: Vec<String> = Vec::new();
    let mut more = false;
    for item in kept {
        let who = sender_words(&item.envelope);
        if !seen.contains(&who) {
            if seen.len() < 3 {
                seen.push(who);
            } else {
                more = true;
            }
        }
    }
    if more {
        format!("{} and others", seen.join(", "))
    } else {
        seen.join(", ")
    }
}

/// Daemon message body sent to an agent's lead when kept messages stall behind an unknown
/// screen: who, count and senders, oldest message's first words, redacted screen tail, and
/// `oa read` / `oa key ... esc` commands to inspect or clear it.
fn stalled_screen_words(tree: &str, handle: &str, kept: &[InboxItem], screen_tail: &str) -> String {
    let n = kept.len();
    let count_said = if n == 1 { "1 message is".to_owned() } else { format!("{n} messages are") };
    let senders = stalled_senders(kept);
    let oldest = &kept[0];
    let oldest_from = sender_words(&oldest.envelope);
    let oldest_words = first_words(oldest);
    format!(
        "{count_said} kept for `{handle}` (from {senders}) because its screen shows no prompt or known dialog.\n\
         Oldest kept message (from {oldest_from}): {oldest_words}\n\
         Last lines of `{handle}`'s screen:\n\
         {screen_tail}\n\
         Inspect it with `oa read {tree} {handle}`, or dismiss a stray prompt with `oa key {tree} {handle} esc`."
    )
}
