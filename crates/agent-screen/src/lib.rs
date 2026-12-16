//! Coding agents in a terminal (Claude Code, Codex, Antigravity), read as
//! a person reads them: which one a program is, what it is doing from the
//! bottom of its screen, whether its own prompt is showing, and whether
//! the question it asks may be answered Yes for the person. Text in, an
//! answer out: nothing here reads a process, a terminal or a clock.
//! Terminal reads its tabs' screens with it, and Rex its panes', on this
//! computer or a far host, so the two apps' Keep It Going and Auto
//! Approve see an agent the same way (Ben, 2026-11-24: "did we already
//! add the support for auto approve + keep it going for all the coding
//! harnesses in our olo rex?").

use std::time::Duration;

/// How long a question shows before Auto Approve answers it (Ben,
/// 2026-11-09: "have it auto approve / select yes after 30s").
pub const AUTO_APPROVE_AFTER: Duration = Duration::from_secs(30);
/// How long Keep It Going waits with nothing happening (Ben: "change it
/// from 60s to 120s without activity").
pub const KEEP_GOING_QUIET: Duration = Duration::from_secs(120);
/// At most once in this long ("limit it to sending up to one "please
/// continue" per hour").
pub const KEEP_GOING_EVERY: Duration = Duration::from_secs(3600);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Agent {
    Claude,
    Codex,
    /// Google's Antigravity CLI (`agy`). (Ben, 2026-11-23: "make sure
    /// that keep it going and auto approve and any and all other agent
    /// features for both terminal and olo rex work with antigravity tui
    /// (agy)". Its screens here are of agy 1.5.15.)
    Antigravity,
}

impl Agent {
    pub fn name(self) -> &'static str {
        match self {
            Agent::Claude => "Claude Code",
            Agent::Codex => "Codex",
            Agent::Antigravity => "Antigravity",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum State {
    /// Busy with its turn.
    Working,
    /// Stopped on a question: a permission to grant, a choice to make.
    Blocked,
    /// Its turn is over: waiting for the next message.
    Idle,
}

impl State {
    pub fn describe(self) -> &'static str {
        match self {
            State::Working => "working",
            State::Blocked => "needs your answer",
            State::Idle => "waiting for you",
        }
    }
}

pub fn identify(comm: &str, exe: &str, args: &[String]) -> Option<Agent> {
    let base = |s: &str| s.rsplit('/').next().unwrap_or(s).to_owned();
    let names: Vec<String> = [comm.to_owned(), base(exe)].into_iter().chain(args.iter().take(2).map(|a| base(a))).collect();
    if exe.contains("/claude/versions/") || names.iter().any(|n| n == "claude") || args.iter().any(|a| a.contains("@anthropic-ai/claude-code")) {
        return Some(Agent::Claude);
    }
    if names.iter().any(|n| n == "codex") || args.iter().any(|a| a.contains("@openai/codex")) {
        return Some(Agent::Codex);
    }
    // (One program, `agy`, wherever its installer put it.)
    if names.iter().any(|n| n == "agy" || n == "antigravity") {
        return Some(Agent::Antigravity);
    }
    None
}

/// Whether a program is an agent's server for all its sessions: Codex's
/// app server, one daemon that runs every Codex session's tools and hooks.
pub fn shared_server(comm: &str, exe: &str, args: &[String]) -> bool {
    identify(comm, exe, args) == Some(Agent::Codex) && args.iter().skip(1).take(3).any(|a| a == "app-server")
}

/// Codex's status line, by its own shape: a bullet or a spinner, words,
/// and its clock with its hint in brackets, "• Working (1m 43s • esc to
/// interrupt)" (and whatever it writes after them). Not any line that
/// has the hint's words: an answer that speaks of the hint ("• The hint
/// reads (esc to interrupt)") kept a finished Codex "working" for ever,
/// and so did those words typed into its field (a code review,
/// 2026-11-27).
fn codex_status(line: &str) -> bool {
    let l = line.trim();
    let mut chars = l.chars();
    // (A bullet or a spinner. Not the marks Codex sets before what a
    // command printed or what waits in its queue: those lines are quoted.)
    // (Nor Codex's own mark, which begins its field and every message
    // of the person's shown above it: "› Explain Working (4s • esc to
    // interrupt)" typed at a finished Codex kept it "at work". A code
    // review, 2026-11-27.)
    let led = chars.next().is_some_and(|c| !c.is_alphanumeric() && !c.is_ascii_punctuation() && !matches!(c, '└' | '↳' | '│' | '›' | '»')) && chars.next() == Some(' ');
    let Some(at) = l.find(" • esc to interrupt)").filter(|_| led) else { return false };
    let Some(open) = l[..at].rfind('(') else { return false };
    codex_clock(&l[open + 1..at])
}

fn codex_clock(text: &str) -> bool {
    // (Its clock: "4s", "1m 43s", "2h 03m 10s".)
    let clock: Vec<&str> = text.split(' ').collect();
    let part = |p: &str, unit: char| p.strip_suffix(unit).is_some_and(|n| !n.is_empty() && n.len() <= 3 && n.bytes().all(|b| b.is_ascii_digit()));
    match clock.as_slice() {
        [s] => part(s, 's'),
        [m, s] => part(m, 'm') && part(s, 's'),
        [h, m, s] => part(h, 'h') && part(m, 'm') && part(s, 's'),
        _ => false,
    }
}

// With animations off, Working can start at the left edge or after
// the two cells the spinner and its space would occupy. Only trust
// this whole row at the field. A reply can quote it further up.
fn codex_unmarked_status(line: &str) -> bool {
    let line = line.strip_prefix("  ").unwrap_or(line);
    line.strip_prefix("Working (").and_then(|rest| rest.strip_suffix(" • esc to interrupt)")).is_some_and(codex_clock)
}

/// Codex's own word that it is at work, wherever its field has pushed
/// it: its status line stands above its field, and the field grows with
/// what is typed or queued in it. Looked for in the screen's last six
/// lines alone, a working Codex with a long message waiting in its field
/// read as at rest, at its prompt (the ShiftUp lead's items 50 and 51,
/// 2026-11-27; what settles those is its conversation's file,
/// `olo_rex_link::agents::state::turn_on`: this is what its screen can
/// say). The field is the last line that begins with Codex's mark at the
/// screen's edge (what is typed under it is set in from the edge; a
/// message that begins "2. Verify" is still the field: only a list of
/// choices with the mark on one of them is not), and the status line is
/// looked for among the sixteen lines above it, no further up than the
/// line Codex ends a turn with ("Worked for 16s • 1:04 PM", as 0.172
/// draws it) or a rule drawn across the screen. A field between rules
/// has its own status and hints immediately above the top rule.
fn codex_at_work(lines: &[&str]) -> bool {
    let numbered = |s: &str| s.trim_start().split_once('.').is_some_and(|(n, rest)| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()) && rest.starts_with(' '));
    let Some(field) = lines.iter().rposition(|l| l.starts_with(['›', '»'])) else { return false };
    // (A chooser: the mark on one numbered choice, another numbered one
    // under or over it, and Codex's own words under a list of choices,
    // "Press enter to confirm or esc to cancel". Without those words a
    // message in its field that begins "2. Verify" with "3. Repeat"
    // under it was a chooser.)
    let choice = numbered(lines[field].trim_start_matches(['›', '»']));
    let beside = |i: usize| lines.get(i).is_some_and(|l| !l.starts_with(['›', '»']) && numbered(l));
    let foot = lines[field + 1..].iter().rev().find(|l| !l.trim().is_empty()).map(|l| l.trim().to_ascii_lowercase()).unwrap_or_default();
    let asks = foot.contains("enter to confirm") || foot.contains("esc to cancel") || foot.contains("enter to select");
    if choice && asks && (beside(field + 1) || field.checked_sub(1).is_some_and(beside)) {
        return false;
    }
    // What Codex draws only while a turn is on: under its field, "tab
    // to queue message" (its footer while something is typed there);
    // over it, "shift+← edit last queued message" under what was queued.
    // (Its footer: the screen's last line. Those words on a line of a
    // message in the field are the person's.)
    if foot == "tab to queue message" {
        return true;
    }
    // A tip above the field and two footer rows put the clock seven
    // rows from the bottom. Only step over the field's own rule and
    // the tip. A finished reply can quote a status or a queue hint.
    const EDIT_HINT: &str = "shift+← edit last queued message";
    let ruled = field > 0 && lines[field - 1].trim_start().starts_with('─') && codex_ruled_field(lines).is_some_and(|(top, _)| top + 1 == field);
    let top = if ruled { field - 1 } else { field };
    if ruled {
        // Codex 0.177.4 can leave a blank row after the queue. During
        // a tool call the interrupt hint can be the only sign of work.
        let above = &lines[..top];
        if without_codex_warning(&foot) == "← for agents · esc to interrupt"
            || above.last().is_some_and(|l| l.trim() == EDIT_HINT)
            || matches!(above, [.., hint, gap] if gap.trim().is_empty() && hint.trim() == EDIT_HINT)
        {
            return true;
        }
        // A burst of steers can push the clock out of the last six rows.
        let before = codex_pending_lists(above, |_, _| {});
        if before.len() < above.len() && before.iter().rev().find(|l| !l.trim().is_empty()).is_some_and(|l| codex_status(l) || codex_unmarked_status(l)) {
            return true;
        }
    }
    let mut above = lines[..top].iter().rev().map(|l| l.trim_end()).filter(|l| !l.is_empty());
    let Some(last) = above.next() else { return false };
    let status = if last.trim_start().starts_with("Tip:") { above.next().unwrap_or_default() } else { last };
    if codex_unmarked_status(status) {
        return true;
    }
    if ruled {
        return codex_status(status);
    }
    // (Sixteen lines: what is queued stands between the status line and
    // the field, "• Queued follow-up inputs" and a line for each.)
    lines[..field]
        .iter()
        .rev()
        .filter(|l| !l.trim().is_empty())
        .take(16)
        .take_while(|l| !l.trim_start().starts_with('─') && !l.trim_start().starts_with("Worked for "))
        .any(|l| codex_status(l) || l.trim().eq_ignore_ascii_case(EDIT_HINT))
}

/// One of Antigravity's rules: a line of dashes from its one end to its
/// other, whatever its theme sets into its middle ("────/^v^\────" in
/// its Halloween season). A draft that ends in dashes is not one ("> Explain
/// ────" was taken for the field's upper rule, the field for empty, and a
/// turn for over. Two code reviews, 2026-11-27).
fn agy_rule(l: &str) -> bool {
    let t = l.trim();
    t.starts_with("────") && t.ends_with("────")
}

/// Antigravity's status line, and what it says it is doing: one frame of
/// its spinner, a gap, and something said ("⣷  Generating...", "⣷  ✓ 1/1
/// steps · Generating..."). Not braille in what it wrote: art, whose
/// figures stand together ("⣿⣿⣿"), nor a legend's cell and its letter
/// ("⠁  A": no frame of a spinner).
fn agy_status(l: &str) -> Option<&str> {
    // (Its spinners' frames: the eight of the dot, the ten of the small dot.)
    const FRAMES: &str = "⣾⣽⣻⢿⡿⣟⣯⣷⠋⠙⠹⠸⠼⠴⠦⠧⠇⠏";
    let t = l.trim_start();
    let mut chars = t.chars();
    if !chars.next().is_some_and(|c| FRAMES.contains(c)) {
        return None;
    }
    let rest = chars.as_str();
    let said = rest.trim_start();
    (said.len() < rest.len() && said.starts_with(|c: char| !('\u{2800}'..='\u{28ff}').contains(&c))).then_some(said)
}

/// Whether `line` starts an Antigravity background-task row (`● [HH:MM:SS] …`).
fn agy_task_row_head(line: &str) -> bool {
    let t = line.trim_start();
    let mut chars = t.chars();
    let Some(glyph) = chars.next() else { return false };
    let is_glyph = matches!(glyph, '●' | '•' | '○' | '◯' | '✓' | '✔' | '✗' | '✘' | '×' | '✕' | '⚠') || ('\u{2800}'..='\u{28ff}').contains(&glyph);
    if !is_glyph {
        return false;
    }
    let rest = chars.as_str();
    let after_gap = rest.trim_start();
    if after_gap.len() == rest.len() {
        return false;
    }
    let b = after_gap.as_bytes();
    if b.len() < 11
        || b[0] != b'['
        || !b[1].is_ascii_digit()
        || !b[2].is_ascii_digit()
        || b[3] != b':'
        || !b[4].is_ascii_digit()
        || !b[5].is_ascii_digit()
        || b[6] != b':'
        || !b[7].is_ascii_digit()
        || !b[8].is_ascii_digit()
        || b[9] != b']'
        || !b[10].is_ascii_whitespace()
    {
        return false;
    }
    !after_gap[10..].trim().is_empty()
}

/// Whether `line` ends with an Antigravity background-task status word (`running`, `done`,
/// `failed`, `cancelled`, `exit N`, etc.).
fn agy_task_status_tail(line: &str) -> bool {
    const STATES: &[&str] = &[
        "running", "done", "completed", "finished", "failed", "error", "cancelled", "canceled", "stopped", "killed", "exited", "queued", "pending", "waiting",
    ];
    let t = line.trim().trim_end_matches(['.', '…']).trim_end();
    let base = t
        .rsplit_once('(')
        .and_then(|(before, paren)| {
            let inner = paren.strip_suffix(')')?.trim().to_ascii_lowercase();
            (inner.starts_with("exit ") || inner.starts_with("code ")).then_some(before.trim_end())
        })
        .unwrap_or(t);
    let last = base.split_whitespace().last().unwrap_or_default().to_ascii_lowercase();
    if STATES.contains(&last.as_str()) {
        return true;
    }
    let words: Vec<&str> = base.split_whitespace().collect();
    if words.len() >= 2 && words[words.len() - 1].bytes().all(|b| b.is_ascii_digit()) {
        let prev = words[words.len() - 2].to_ascii_lowercase();
        if prev == "exit" || prev == "exited" {
            return true;
        }
        if words.len() >= 3 && prev == "code" && words[words.len() - 3].eq_ignore_ascii_case("exit") {
            return true;
        }
    }
    false
}

/// Whether `line` is an Antigravity task-box overflow row (`… 2 more`, `⋮ 3 more`, `+2 more`).
fn agy_task_overflow_row(line: &str) -> bool {
    let t = line.trim();
    let Some(rest) = t.strip_prefix(['…', '⋮', '+']).or_else(|| t.strip_prefix("...")) else { return false };
    let mut parts = rest.split_whitespace();
    let Some(n) = parts.next() else { return false };
    let Some(word) = parts.next() else { return false };
    !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()) && word.eq_ignore_ascii_case("more")
}

/// Whether Antigravity's footer below its lowest rule advertises background tasks
/// (`N task(s) · /tasks`, even when wrapped onto a second footer line).
fn agy_footer_has_tasks(footer: &[&str]) -> bool {
    let mut has_count = false;
    let mut has_cmd = false;
    for line in footer {
        let trimmed = line.trim();
        if trimmed.is_empty() || agy_task_row_head(trimmed) {
            continue;
        }
        for col in trimmed.split("  ") {
            for seg in col.split(" · ") {
                let seg = seg.trim().trim_matches('·').trim();
                if let Some(num) = seg.strip_suffix(" task(s)")
                    && !num.is_empty()
                    && num.bytes().all(|b| b.is_ascii_digit())
                    && num.parse::<u32>().is_ok_and(|n| n > 0)
                {
                    has_count = true;
                }
                if seg == "/tasks" {
                    has_cmd = true;
                }
            }
        }
    }
    has_count && has_cmd
}

/// Whether `inside` (rows between two Antigravity rules directly above a `N task(s) · /tasks`
/// footer) has strictly the shape of Antigravity's background task box: one or more
/// `● [HH:MM:SS] … <state>` rows (with optional indented wrapped continuations and an optional
/// `… N more` overflow row), and nothing else.
fn agy_task_box_inside(inside: &[&str]) -> bool {
    let rows: Vec<&str> = inside.iter().copied().filter(|l| !l.trim().is_empty()).collect();
    if rows.is_empty() || rows.len() > 24 {
        return false;
    }
    let mut in_task = false;
    let mut head_indent = 0usize;
    let mut last_task_row: Option<&str> = None;
    let mut task_count = 0usize;
    for row in rows {
        if agy_task_row_head(row) {
            if let Some(prev) = last_task_row
                && !agy_task_status_tail(prev)
            {
                return false;
            }
            in_task = true;
            head_indent = row.bytes().take_while(|&b| b == b' ').count();
            last_task_row = Some(row);
            task_count += 1;
            continue;
        }
        if !in_task {
            return false;
        }
        if agy_task_overflow_row(row) {
            if let Some(prev) = last_task_row
                && !agy_task_status_tail(prev)
            {
                return false;
            }
            last_task_row = None;
            in_task = false;
            continue;
        }
        let indent = row.bytes().take_while(|&b| b == b' ').count();
        let t = row.trim_start();
        if indent > head_indent && !t.starts_with(['>', '!', ':']) {
            last_task_row = Some(row);
            continue;
        }
        return false;
    }
    task_count > 0 && last_task_row.is_none_or(agy_task_status_tail)
}

/// Antigravity's background task box directly under its input field:
/// `────` / `● [HH:MM:SS] … running` (one or more task rows) / `────` above a footer carrying
/// `N task(s) · /tasks`. Returns `(top_rule, bottom_rule)`.
fn agy_trailing_task_box(lines: &[&str]) -> Option<(usize, usize)> {
    let bottom = lines.iter().rposition(|l| agy_rule(l))?;
    if !agy_footer_has_tasks(&lines[bottom + 1..]) {
        return None;
    }
    let top = lines[..bottom].iter().rposition(|l| agy_rule(l))?;
    agy_task_box_inside(&lines[top + 1..bottom]).then_some((top, bottom))
}

/// Rows used to read a prompt, dialog, or status. Antigravity's task commands
/// can contain the words of a chooser. Keep the field's lower rule and the
/// real footer, skipping the task rows and their lower rule.
pub fn foreground_rows(agent: Agent, screen: &str) -> Vec<&str> {
    let mut lines: Vec<&str> = screen.lines().collect();
    if agent == Agent::Codex
        && let Some(last) = lines.iter_mut().rev().find(|line| !line.trim().is_empty())
    {
        *last = without_codex_warning(last);
    }
    if agent == Agent::Antigravity
        && let Some((top, bottom)) = agy_trailing_task_box(&lines)
    {
        lines.drain(top + 1..=bottom);
    }
    lines
}

/// First row of Antigravity's footer under `field_bottom`: past its trailing task box when one
/// sits immediately below the field, else right after `field_bottom`.
fn agy_footer_start(lines: &[&str], field_bottom: usize) -> usize {
    match agy_trailing_task_box(lines) {
        Some((task_top, task_bottom)) if task_top == field_bottom => task_bottom + 1,
        _ => field_bottom + 1,
    }
}

/// Locates Antigravity's input field (`────` / `> …` / `────`) at the
/// bottom of `lines`, returning `(top_rule, bottom_rule)` and whether it
/// is its chat field (`>`; `!` is its shell mode's, `:` its search's).
/// Pre-chat screens (such as its `"Welcome to the Antigravity CLI ... ⣷
/// Signing in..."` startup splash) have no input field and return
/// `None`. When Antigravity draws a background task box (`● [HH:MM:SS] …
/// running` above a `N task(s) · /tasks` footer) immediately under the
/// field, `bottom_rule` stops at the rule above that task box so the task
/// box is never read as part of the field. The upper rule is the nearest
/// above the lower whose first line is a field's own. A draft can contain
/// rules, but an earlier turn can have a ruled box too. One reading for
/// whoever asks where the field is ([`classify`], [`at_prompt`]): two
/// that differed made a working agy idle.
fn agy_input_box(lines: &[&str]) -> Option<(usize, usize, bool)> {
    let (bottom, last_rule) = agy_trailing_task_box(lines).or_else(|| lines.iter().rposition(|l| agy_rule(l)).map(|i| (i, i)))?;
    let assistant = |line: &str| line.trim_start().starts_with(['○', '•', '●']) && !agy_task_row_head(line);
    // A survey can replace the prompt without drawing any new rule.
    // Older versions also list tasks as indented bullets in the footer.
    for line in &lines[last_rule + 1..] {
        if line.starts_with("  ● ") || agy_task_row_head(line) {
            continue;
        }
        if assistant(line) || !(agy_footer(line) || agy_work_hint(line)) {
            return None;
        }
    }
    let mut under = bottom;
    // (No further up than a field is tall.)
    while bottom - under <= 60 {
        let top = lines[..under].iter().rposition(|l| agy_rule(l))?;
        let inside = &lines[top + 1..under];
        let first_inside = inside.iter().map(|l| l.trim_start()).find(|l| !l.is_empty());
        if let Some(first) = first_inside.filter(|l| l.starts_with(['>', '!', ':'])) {
            return Some((top, bottom, first.starts_with('>')));
        }
        // Only check for a closed turn when crossing a rule. A draft can
        // quote the entire survey below its own prompt marker.
        if inside.iter().any(|l| assistant(l)) || (inside.iter().any(|l| l.contains("[0]")) && agy_survey_tail(&lines[top + 1..bottom]).is_some()) {
            return None;
        }
        under = top;
    }
    None
}

/// Where `agent`'s own chat field stands among `screen`'s lines, as its
/// reader finds it: its upper and lower rules (Antigravity's: the field
/// whose first line inside is its mark, however many rows of dashes a
/// draft in it has). None where the agent's field isn't one so drawn.
pub fn field_rows(agent: Agent, screen: &str) -> Option<(usize, usize)> {
    match agent {
        Agent::Antigravity => {
            let lines: Vec<&str> = screen.lines().collect();
            agy_input_box(&lines).filter(|(_, _, chat)| *chat).map(|(top, bottom, _)| (top, bottom))
        }
        Agent::Claude | Agent::Codex => None,
    }
}

/// Where `agent`'s own chat field stands at the screen's foot: its first row (its upper
/// rule, its box's top border, or its prompt's row where neither is drawn over it) and its
/// last (its lower rule, its box's bottom border, or, with neither, the row over its status
/// line). What is in it is a person's, typed and not sent ("please run /login" in a draft is
/// no notice of the harness's); over it is what the harness said, and under it the
/// harness's own lines (its hints and status line: Claude Code's "? for shortcuts", Codex's
/// "← for agents"). None where its field isn't found.
pub fn field_span(agent: Agent, screen: &str) -> Option<(usize, usize)> {
    let lines: Vec<&str> = screen.lines().collect();
    // (The nearest row over the prompt's that isn't blank, where it is the field's edge:
    // a rule, or a box's top.)
    let edge_over = |row: usize| match lines[..row].iter().rposition(|l| !l.trim().is_empty()) {
        Some(over) if lines[over].trim().starts_with(['─', '╭', '┌']) && drawn_only(lines[over]) => over,
        _ => row,
    };
    // (The first row under the prompt's that is drawing alone, its lower rule or its box's
    // foot; with none, the prompt's row.)
    let edge_under = |row: usize| lines[row + 1..].iter().position(|l| !l.trim().is_empty() && drawn_only(l)).map_or(row, |at| row + 1 + at);
    match agent {
        Agent::Claude => claude_field_row(&lines).map(|row| (edge_over(row), edge_under(row))),
        Agent::Codex => codex_ruled_field(&lines).or_else(|| {
            // (Its field unruled, before 0.174: from its prompt down to its status line.)
            let row = prompt_line_indices(agent, &lines).last().copied()?;
            let status = codex_field_len(&lines[row + 1..]).map_or(lines.len(), |at| row + 1 + at);
            Some((edge_over(row), status - 1))
        }),
        Agent::Antigravity => agy_input_box(&lines).map(|(top, bottom, _)| (top, bottom)),
    }
}

/// Whether `row` is drawing alone: a box's border or a rule, nothing said on it (box
/// drawing's characters and spaces).
fn drawn_only(row: &str) -> bool {
    row.chars().all(|c| c.is_whitespace() || ('\u{2500}'..='\u{257F}').contains(&c))
}

/// A single line in the chat field. A second line can hold a draft.
fn agy_chat_text<'a>(inside: &[&'a str]) -> Option<&'a str> {
    let mut rows = inside.iter().map(|l| l.trim()).filter(|l| !l.is_empty());
    let text = rows.next()?.strip_prefix('>')?.trim();
    rows.next().is_none().then_some(text)
}

/// Antigravity 1.5.30 can omit the shortcut. A draft that starts with
/// “Auto mode:” still belongs to the person typing it.
fn agy_mode_hint(text: &str) -> bool {
    const MODES: [&str; 5] = ["accept-edits", "plan", "auto", "manual", "default"];
    text == "Auto mode: edits and safe commands auto-approved"
        || text
            .split_once(" mode")
            .is_some_and(|(name, after)| MODES.contains(&name.to_ascii_lowercase().as_str()) && (after.is_empty() || (after.starts_with(':') && after.ends_with("(shift+tab to cycle)"))))
}

fn agy_footer(line: &str) -> bool {
    if drawn_only(line) {
        return true;
    }
    if agy_chooser_foot(line) {
        return false;
    }
    let t = line.trim();
    if t.starts_with(['●', '•', '*', '>', '"', '\'', '`']) {
        return false;
    }
    let low = t.to_ascii_lowercase();
    low.starts_with("? for shortcuts") || low.starts_with("esc to ") || (t.contains(" · ") && !t.contains(". "))
}

/// Antigravity out of quota, as it says it ([`agy_quota_line`]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AgyQuota {
    /// Its words: its line's rows joined, its "Error ID: …" left out ("Individual quota
    /// reached. Please upgrade your subscription to increase your limits. Resets in
    /// 148h13m48s.").
    pub words: String,
    /// A chooser of its stands under the line where its chat field would be (none seen: an
    /// offer with choices, were a version to draw one, is a person's to answer).
    pub chooser: bool,
}

/// Antigravity 1.5.26 shows a bare `>` below a quota stop. In 1.5.30
/// the feedback survey can take its place. A mode hint in the ruled
/// field means the prompt is live and the warning is history.
pub fn agy_quota_line(screen: &str) -> Option<AgyQuota> {
    agy_quota(screen, false)
}

/// Keep a known stop across a partial redraw or a resize that splits
/// the field borders. Those fragments alone cannot establish a new stop.
pub fn agy_quota_stands(screen: &str) -> bool {
    agy_quota(screen, true).is_some_and(|q| !q.chooser)
}

fn agy_quota(screen: &str, holding: bool) -> Option<AgyQuota> {
    let lines = foreground_rows(Agent::Antigravity, screen);
    let at = lines.iter().rposition(|l| l.starts_with('⚠'))?;
    // A row as wide as the field can end mid-word at the terminal edge.
    let width = lines.iter().filter(|l| agy_rule(l)).map(|l| l.trim_end().chars().count()).max();
    let (words, end) = agy_quota_said(&lines, at, width)?;
    // A chooser replaces the field. Its numbered choices can also start with ">".
    if let Some(foot) = (end..lines.len()).rev().filter(|&i| !lines[i].trim().is_empty()).take(8).find(|&i| agy_chooser_foot(lines[i])) {
        let choice = |rest: &str| {
            let rest = rest.trim_start();
            rest.starts_with('[') || rest.split_once('.').is_some_and(|(n, _)| !n.is_empty() && n.len() <= 2 && n.chars().all(|c| c.is_ascii_digit()))
        };
        let later = lines[end..foot].iter().any(|l| agy_status(l).is_some() || l.strip_prefix('>').is_some_and(|rest| !choice(rest)));
        return (!later).then_some(AgyQuota { words, chooser: true });
    }
    let top = if let Some((top, bottom, chat)) = agy_input_box(&lines) {
        // A resize can split the lower rule across several rows.
        let inside = &lines[top + 1..bottom];
        let field = inside.split(|l| agy_rule(l)).next().unwrap_or_default();
        if !chat || agy_chat_text(field).is_some_and(agy_mode_hint) || lines[bottom + 1..].iter().any(|l| agy_work_hint(l) || !agy_footer(l)) {
            return None;
        }
        if inside.iter().filter(|l| l.starts_with('>')).count() > 1 {
            return None;
        }
        top
    } else if let Some((question, _)) = parse_agy_survey(&lines) {
        if lines[question..].iter().any(|l| agy_work_hint(l)) {
            return None;
        }
        question
    } else if holding {
        // The lower rule may still be missing. Only a bare prompt
        // can follow the warning in that partial frame.
        lines.iter().rposition(|l| !l.trim().is_empty()).filter(|&i| lines[i].trim() == ">").unwrap_or(lines.len())
    } else {
        return None;
    };
    let between = lines.get(end..top)?;
    between.iter().all(|l| l.trim().is_empty() || agy_error_id(l) || (holding && agy_rule(l))).then_some(AgyQuota { words, chooser: false })
}

/// Antigravity's "Error ID: …" row, under its line at its limit.
fn agy_error_id(l: &str) -> bool {
    l.starts_with("Error ID:")
}

/// Antigravity's line at its limit at row `at` of `lines`: its words, its rows from its `⚠`
/// down to a blank row, its "Error ID:" or a rule joined (a row `width` wide ran on with no
/// space: the terminal cut it there), where they say "quota reached" however they were
/// cut; and the first row past them.
fn agy_quota_said(lines: &[&str], at: usize, width: Option<usize>) -> Option<(String, usize)> {
    lines[at].strip_prefix('⚠')?;
    let mut end = at + 1;
    while end < lines.len() && !lines[end].trim().is_empty() && !agy_error_id(lines[end]) && !agy_rule(lines[end]) {
        // Without an Error ID or a blank line, distinguish a wrap from
        // new output. A word that would have fitted did not wrap.
        let next = lines[end].trim_start();
        let fits = width.is_some_and(|w| lines[end - 1].trim_end().chars().count() + next.split_whitespace().next().unwrap_or_default().chars().count() < w);
        if fits || next.starts_with(['●', '>', '⚠']) || agy_status(next).is_some() {
            break;
        }
        end += 1;
    }
    let mut words = String::new();
    for (i, row) in lines[at..end].iter().enumerate() {
        let cut = i > 0 && width.is_some_and(|w| lines[at + i - 1].trim_end().chars().count() >= w);
        let row = if i == 0 { row.trim_start_matches('⚠').trim() } else if cut { row.trim_end() } else { row.trim() };
        if !words.is_empty() && !cut {
            words.push(' ');
        }
        words.push_str(row);
    }
    let bare: String = words.chars().filter(|c| !c.is_whitespace()).collect::<String>().to_ascii_lowercase();
    bare.contains("quotareached").then_some((words, end))
}

/// Whether `screen` is Antigravity's pre-chat `"Signing in..."` splash
/// (before its chat input field is drawn, and before any interactive
/// `"Select login method:"` chooser appears). `agy` emits
/// `OSC 7501;state=blocked:kind=auth` while this splash is on screen, which
/// must neither take up a pending prompt expectation nor fail as an
/// unrecognised `waiting_question` dialog while automatic sign-in completes.
/// Its status line says "Signing in" and no more ("⠋ Designing
/// interfaces" has the letters, "⠋ Signing invoices" the start).
pub fn is_agy_signing_in(screen: &str) -> bool {
    let lines = foreground_rows(Agent::Antigravity, screen);
    if agy_input_box(&lines).is_some() {
        return false;
    }
    let non_empty: Vec<&str> = lines.iter().map(|l| l.trim()).filter(|l| !l.is_empty()).collect();
    let tail = &non_empty[non_empty.len().saturating_sub(8)..];
    if tail.iter().any(|l| agy_chooser_foot(l)) {
        return false;
    }
    let signing_in = |said: &str| said.trim_end_matches(['.', '…', ' ']).eq_ignore_ascii_case("signing in");
    // (Its status alone on its row, or wrapped by a narrow pane onto the
    // next: "⣷  Signing" / "in...", read as the one status it is. A code
    // review's 7, 2026-11-27.)
    tail.iter().enumerate().any(|(i, l)| {
        agy_status(l).is_some_and(|said| signing_in(said) || tail.get(i + 1).is_some_and(|next| agy_status(next).is_none() && signing_in(&format!("{} {}", said.trim_end(), next.trim()))))
    })
}

/// The foot of one of Antigravity's choosers: its keys for moving among
/// the answers and for choosing ("↑/↓ Navigate · enter Select"; "k/j
/// Navigate · enter Confirm" with its keys bound anew).
fn agy_chooser_foot(l: &str) -> bool {
    let l = l.to_ascii_lowercase();
    l.contains("navigate") && l.contains('·')
}

/// One of the lines under Antigravity's chat field that says it is at
/// work: its hint for stopping ("esc to cancel", "… · ctrl+x to cancel"),
/// or its queue's ("Press up to edit queued messages", whatever the
/// key). Real `agy` footers right-align the mode/model column on the same
/// line ("esc to cancel     auto · Gemini 4 Neon · xhigh") or join it with
/// " · " on narrow terminals ("esc to cancel · accept-edits · ...").
/// By each line's own shape: a task's row under the field that only has
/// the words ("  ● Document how to edit queued messages") or an idle
/// "? for shortcuts     auto · ..." footer is not one.
fn agy_work_hint(l: &str) -> bool {
    let trimmed = l.trim();
    if trimmed.is_empty() || trimmed.starts_with(['●', '○', '◯', '✓', '✔', '⎿', '⋮', '☐', '☑', '?']) {
        return false;
    }
    // Strip the right-aligned mode/model column (separated by 2+ spaces).
    let left = trimmed.split_once("  ").map_or(trimmed, |(l, _)| l).trim_end().to_ascii_lowercase();
    let is_cancel_seg = |seg: &str| {
        let seg = seg.trim();
        seg == "esc to cancel"
            || (seg.ends_with(" to cancel") && seg.split_whitespace().count() <= 3 && !seg.contains(':') && !seg.starts_with("how ") && !seg.starts_with("when ") && !seg.starts_with("why "))
    };
    let is_work_seg = |seg: &str| {
        let seg = seg.trim();
        is_cancel_seg(seg) || (seg.starts_with("press ") && seg.ends_with(" to edit queued messages"))
    };
    // Match across every ` · `-separated segment so wide footers, narrow
    // 2-segment footers, and narrow 3+ segment footers ("hint · esc to cancel ·
    // auto · Gemini 4 Neon") all match without matching prose or idle footers.
    left.split(" · ").any(is_work_seg)
}

/// Scans upward from Antigravity's input-box upper rule (`top`) for its
/// braille status spinner (`agy_status`), stepping over empty lines,
/// `└ Tip:` lines, indented multi-step checklist items (`  ⎿  ✓ ...`,
/// `     ● ...`, `     ○ ...`, `     ⋮ N more`), and indented wrapped
/// continuation lines of checklist items or tips in narrow panes, up to 20
/// non-empty lines, stopping at rules, prompts, or unindented tool output.
fn agy_spinner_above(lines: &[&str], top: usize) -> bool {
    let mut seen = 0usize;
    for &raw in lines[..top].iter().rev() {
        let t = raw.trim();
        if t.is_empty() {
            continue;
        }
        if agy_status(t).is_some() {
            return true;
        }
        seen += 1;
        if seen >= 20 {
            break;
        }
        if agy_rule(t) || t.starts_with(['>', '❯', '›']) {
            break;
        }
        let is_tip = t.starts_with("└ ") || t.starts_with("└\t");
        let indented = raw.starts_with([' ', '\t']);
        let is_checklist = indented && t.starts_with(['⎿', '✓', '✔', '●', '○', '◯', '☐', '☑', '⋮', '└']);
        // Wrapped continuation lines of checklist items or `└ Tip:` in narrow
        // panes are indented by 2+ spaces or a tab; unindented completed output
        // (`● Finished...`, plain column-0 lines) still stops the scan at once.
        let is_wrapped_cont = raw.starts_with("  ") || raw.starts_with('\t');
        if is_tip || is_checklist || is_wrapped_cont {
            continue;
        }
        break;
    }
    false
}

/// Returns `(top_rule_idx, bottom_rule_idx)` spans for ruled chat input boxes
/// (`────\n❯ ...\n────` or `────\n> ...\n────`), including multi-line drafts.
fn ruled_input_box_spans(lines: &[&str]) -> Vec<(usize, usize)> {
    let is_rule = |l: &str| {
        let t = l.trim();
        t.contains("────") && (t.starts_with('─') || t.ends_with('─'))
    };
    let rule_idxs: Vec<usize> = lines.iter().enumerate().filter_map(|(i, l)| is_rule(l).then_some(i)).collect();
    let mut spans = Vec::new();
    for pair in rule_idxs.windows(2) {
        let (top, bottom) = (pair[0], pair[1]);
        if bottom <= top + 1 {
            continue;
        }
        let first_non_empty = lines[top + 1..bottom].iter().map(|l| l.trim()).find(|t| !t.is_empty());
        if let Some(first) = first_non_empty
            && (first.starts_with('❯') || first.starts_with('>') || first.starts_with("│ >") || first.starts_with("│ ❯"))
        {
            spans.push((top, bottom));
        }
    }
    spans
}

fn line_in_spans(idx: usize, spans: &[(usize, usize)]) -> bool {
    spans.iter().any(|&(top, bottom)| idx > top && idx < bottom)
}

/// Canonical folder-trust choice phrases (matching [`parse_folder_trust`])
/// rather than open prose prefixes like `"Yes, add a note..."`.
fn is_canonical_trust_choice(label: &str, allow_codex_continue: bool) -> bool {
    let nl = normalize_choice_text(label);
    nl == "yes, i trust this folder"
        // (Claude Code 2.1.33x, of a folder in a repository: see `FolderTrustPrompt::repository`.)
        || nl == "yes, i trust this folder and its repository"
        || nl == "yes, i trust this project"
        || nl == "yes, trust this folder"
        || nl == "yes, trust this project"
        || nl == "yes, proceed"
        || nl == "yes, add this directory"
        || nl == "yes, add directory"
        || nl == "yes, add it"
        || nl == "yes, add"
        || nl.starts_with("yes, add /")
        || nl.starts_with("yes, add ~")
        || (allow_codex_continue && (nl == "yes, continue" || nl.starts_with("yes, continue")))
        // (Codex 0.174's "Folder access" dialog: see `parse_folder_trust`.)
        || (allow_codex_continue && (nl == CODEX_TRUST_YES || nl == CODEX_TRUST_NO))
        || nl == "no"
        || nl == "no, exit"
        || nl == "no, quit"
        || nl == "no, i don't trust this folder"
        || nl == "no, i don't trust this project"
}

/// Codex 0.174's "Folder access" dialog's yes and no, as read (`normalize_choice_text`).
const CODEX_TRUST_YES: &str = "trust and continue";
const CODEX_TRUST_NO: &str = "back to agent command center";

/// A trust dialog's choice that says yes: "Yes, …", or Codex 0.174's "Trust and continue".
fn says_yes(label: &str) -> bool {
    let nl = normalize_choice_text(label);
    nl.starts_with("yes") || nl == CODEX_TRUST_YES
}

/// A trust dialog's choice that says no: "No, …", or Codex 0.174's "Back to Agent Command
/// Center", which leaves the folder untrusted.
pub fn trust_says_no(label: &str) -> bool {
    let nl = normalize_choice_text(label);
    nl.starts_with("no") || nl == CODEX_TRUST_NO
}

/// What a box that couldn't be read whole asks ([`has_approval_fragment`]):
/// the lowest of its last rows that is an approval's question ("Do you want
/// to …?", "Would you like to …?", "Allow …?"), as it stands. None where
/// none of them is one. For whoever is told of the box: "dialog redrawing"
/// was all that was said of one that stood for minutes (BUG-45).
pub fn unread_box_question(screen: &str) -> Option<String> {
    unread_box_question_in(screen.lines().rev())
}

pub fn unread_box_question_for(agent: Agent, screen: &str) -> Option<String> {
    unread_box_question_in(foreground_rows(agent, screen).into_iter().rev())
}

fn unread_box_question_in<'a>(rows: impl Iterator<Item = &'a str>) -> Option<String> {
    rows.filter(|l| !l.trim().is_empty()).take(24).map(|l| l.trim().trim_start_matches(['│', '┃']).trim()).find_map(|t| {
        let tl = t.to_ascii_lowercase();
        (tl.ends_with('?') && (tl.starts_with("do you want to ") || tl.starts_with("would you like to ") || tl.starts_with("run this command") || tl.starts_with("allow "))).then(|| t.to_owned())
    })
}

/// True when the bottom of `screen` shows an incomplete approval or
/// folder-trust dialog repaint (e.g. `Do you want to proceed?` + `❯ 1. Yes`
/// before `No` finishes drawing) that failed full [`parse_approval`] /
/// [`parse_folder_trust`]. Never fires on ordinary prose above an active
/// spinner or idle chat prompt, nor on a genuine non-approval chooser
/// (`Which database?` or a plan chooser with an actual `Keep planning` choice).
pub fn has_approval_fragment(agent: Agent, screen: &str) -> bool {
    let lines = foreground_rows(agent, screen);
    if parse_folder_trust_rows(&lines).is_some() || parse_tool_approval_rows(agent, &lines).is_some() {
        return false;
    }
    approval_fragment_in(agent, &lines)
}

fn approval_fragment_in(agent: Agent, lines: &[&str]) -> bool {
    let lines = if agent == Agent::Codex { codex_chooser_rows(lines) } else { lines };
    let non_empty: Vec<&str> = lines.iter().map(|l| l.trim()).filter(|l| !l.is_empty()).collect();
    let tail_joined = |n: usize| -> String {
        let start = non_empty.len().saturating_sub(n);
        non_empty[start..].join("\n").to_ascii_lowercase()
    };
    let bottom10 = tail_joined(10);
    let bottom6 = tail_joined(6);
    let navigated = bottom10.contains("↑/↓ navigate") || agent == Agent::Antigravity;
    let marks: &[char] = if navigated { &['❯', '›', '>'] } else { &['❯', '›'] };
    let prompt_idxs = prompt_line_indices(agent, lines);
    let input_spans = ruled_input_box_spans(lines);
    let agy_box = (agent == Agent::Antigravity).then(|| agy_input_box(lines)).flatten();
    let bottom_input_box_top = agy_box.map(|(t, _, _)| t).or_else(|| input_spans.last().map(|&(t, _)| t));
    // For unruled screens (e.g. Codex), the bottom active prompt line also
    // bounds historical scrollback so echoed `› 1. Yes` above an idle `› `
    // prompt is never misread as a live approval fragment (Astra #19).
    let history_cutoff = bottom_input_box_top.or_else(|| prompt_idxs.last().copied());
    let dialog_top = lines.len().saturating_sub(14);

    // Note: on Antigravity, `esc to cancel` is the normal working footer, not chooser chrome.
    let has_footer_chrome = bottom6.contains("enter to select")
        || bottom6.contains("enter to confirm")
        || bottom6.contains("press enter to continue")
        || bottom6.contains("tab to amend")
        || bottom6.contains("↑/↓ navigate")
        || (agent != Agent::Antigravity && bottom6.contains("esc to cancel"));

    // Reject 3+-space indented tool-output continuations and lines belonging to
    // a contiguous `  ⎿  ...` tool-output block (Neon #8: streaming Claude Bash
    // output containing `"     Do you want to proceed?"` above a ruled chat box
    // + `esc to interrupt` with no spinner must stay `Working`, not `Blocked`).
    let in_tool_output_block = |idx: usize, raw: &str| -> bool {
        let indent = raw.bytes().take_while(|&b| b == b' ').count();
        if indent >= 3 {
            return true;
        }
        if indent >= 2 {
            for prev in lines[..idx].iter().rev() {
                let pt = prev.trim();
                if pt.is_empty() {
                    break;
                }
                if pt.starts_with('⎿') {
                    return true;
                }
                if prev.bytes().take_while(|&b| b == b' ').count() < 2 {
                    break;
                }
            }
        }
        false
    };
    let is_approval_q = |idx: usize, l: &str| {
        if in_tool_output_block(idx, l) {
            return false;
        }
        let t = l.trim();
        if t.starts_with(['●', '•', '⎿', '│']) {
            return false;
        }
        let tl = t.to_ascii_lowercase();
        tl.ends_with('?')
            && (tl.starts_with("do you want to ") || tl.starts_with("would you like to ") || tl.starts_with("run this command") || tl.starts_with("allow this ") || tl.starts_with("allow "))
    };
    let is_trust_choice = |label: &str| is_canonical_trust_choice(label, false) && normalize_choice_text(label) != "no";
    let is_specific_approval_choice = |label: &str| {
        let kind = classify_choice_kind(label);
        let nl = normalize_choice_text(label);
        matches!(kind, ChoiceKind::AllowSession | ChoiceKind::DontAskAgain | ChoiceKind::SwitchMode | ChoiceKind::NoAlways)
            || nl.starts_with("yes, run")
            || nl.starts_with("yes, allow")
            || nl.starts_with("no, and tell ")
            || nl.starts_with("no, cancel")
    };
    let is_approval_label = |label: &str| classify_choice_kind(label) != ChoiceKind::Other || is_trust_choice(label);
    let is_dialog_header = |l: &str| {
        let t = l.trim();
        let tl = t.to_ascii_lowercase();
        tl == "bash command"
            || tl == "command"
            || tl.starts_with("edit file")
            || tl.starts_with("write file")
            || tl.starts_with("create file")
            || tl.starts_with("read file")
            || tl.starts_with("requesting permission for:")
            || tl.starts_with("read outside the working directories")
            || (t.len() >= 12 && t.chars().all(|c| c == '╌'))
    };
    let is_working_spinner = |l: &str| {
        let t = l.trim();
        if agy_status(t).is_some() || codex_status(t) {
            return true;
        }
        let mut chars = t.chars();
        let led = chars.next().is_some_and(|c| matches!(c, '✻' | '✽' | '✶' | '✳' | '✢' | '·')) && chars.next() == Some(' ');
        led && (t.contains('…') || t.contains("...") || t.to_ascii_lowercase().contains("esc to interrupt)"))
    };
    let bottom_spinner_idx = lines.iter().enumerate().rev().find_map(|(i, l)| is_working_spinner(l).then_some(i));

    let in_input_box = |i: usize| prompt_idxs.contains(&i) || line_in_spans(i, &input_spans) || agy_box.is_some_and(|(top, bottom, _)| i > top && i < bottom);

    let mut has_marked_approval_choice = false;
    let mut has_marked_trust_choice = false;
    let mut has_marked_specific_choice = false;
    let mut has_non_prompt_mark = false;
    let mut has_numbered_approval_row = false;
    let mut has_yes_row = false;
    let mut has_no_row = false;
    let mut plan_row_idxs: Vec<usize> = Vec::new();
    let mut approval_row_idxs: Vec<usize> = Vec::new();
    for (i, raw) in lines.iter().enumerate().skip(dialog_top) {
        if in_input_box(i) {
            continue;
        }
        // Ignore candidate rows positioned above a live working spinner, or
        // above the bottom chat input box / active unruled prompt when no
        // chooser footer sits below it.
        if bottom_spinner_idx.is_some_and(|si| si > i) {
            continue;
        }
        if history_cutoff.is_some_and(|bt| i < bt) && !has_footer_chrome {
            continue;
        }
        let t = raw.trim();
        if t.is_empty() {
            continue;
        }
        let (marked, rest) = match marks.iter().find_map(|m| t.strip_prefix(*m)) {
            Some(r) => (true, r.trim_start()),
            None => (false, t),
        };
        if marked {
            has_non_prompt_mark = true;
        }
        if let Some((num_s, label)) = rest.split_once(". ")
            && !num_s.is_empty()
            && num_s.len() <= 2
            && num_s.bytes().all(|b| b.is_ascii_digit())
        {
            if normalize_choice_text(label).contains("keep planning") {
                plan_row_idxs.push(i);
            }
            if is_approval_label(label) {
                has_numbered_approval_row = true;
                approval_row_idxs.push(i);
                let kind = classify_choice_kind(label);
                if matches!(kind, ChoiceKind::Once | ChoiceKind::AllowSession | ChoiceKind::DontAskAgain | ChoiceKind::SwitchMode) || is_trust_choice(label) {
                    has_yes_row = true;
                }
                if matches!(kind, ChoiceKind::No | ChoiceKind::NoAlways) {
                    has_no_row = true;
                }
                if marked {
                    has_marked_approval_choice = true;
                    if is_trust_choice(label) {
                        has_marked_trust_choice = true;
                    }
                    if is_specific_approval_choice(label) {
                        has_marked_specific_choice = true;
                    }
                }
            }
        } else if marked && is_trust_choice(rest) {
            has_marked_approval_choice = true;
            has_marked_trust_choice = true;
            approval_row_idxs.push(i);
        }
    }
    let claude_interrupt_foot = agent == Agent::Claude && bottom6.contains("esc to interrupt");
    let approval_q_idx = lines.iter().enumerate().skip(lines.len().saturating_sub(18)).rev().find_map(|(i, l)| {
        if in_input_box(i) || bottom_spinner_idx.is_some_and(|si| si > i) {
            return None;
        }
        // Above a ruled chat input box / active unruled prompt: only consider
        // an approval question when there is active chooser chrome OR Claude's
        // interrupt footer without a live spinner (partial approval redraw
        // exposing the underlying chat box).
        if history_cutoff.is_some_and(|bt| i < bt) && !has_footer_chrome && !claude_interrupt_foot {
            return None;
        }
        is_approval_q(i, l).then_some(i)
    });
    // Plan choosers are genuine non-approval questions for the person — ONLY
    // when an actual numbered `keep planning` row belongs to the CURRENT bottom
    // chooser (sits below any approval question, within 4 lines of the bottom
    // choice row, and with no dialog header between them — Astra #19).
    let last_choice_idx = approval_row_idxs.last().copied();
    let has_plan_choice_row = plan_row_idxs.iter().any(|&pi| {
        if approval_q_idx.is_some_and(|qi| pi < qi) {
            return false;
        }
        if let Some(ci) = last_choice_idx {
            let (lo, hi) = if pi <= ci { (pi, ci) } else { (ci, pi) };
            if hi - lo > 4 || (lo + 1 < hi && lines[lo + 1..hi].iter().enumerate().any(|(off, l)| is_dialog_header(l) || is_approval_q(lo + 1 + off, l))) {
                return false;
            }
        }
        true
    });
    if has_plan_choice_row {
        return false;
    }
    let has_approval_q = approval_q_idx.is_some();
    let has_dialog_header = approval_q_idx.is_some_and(|qi| {
        let header_start = qi.saturating_sub(14);
        let header_above = lines[header_start..qi].iter().any(|l| is_dialog_header(l));
        let spinner_below = lines[qi + 1..].iter().any(|l| is_working_spinner(l));
        header_above && !spinner_below
    });
    // A13: A bare approval question above Claude's ruled chat box + interrupt
    // footer with NO live working spinner below is an inconclusive partial
    // redraw (must NOT read as `Working` and retire an active box).
    let bare_q_over_interrupt = has_approval_q && claude_interrupt_foot && bottom_input_box_top.is_some();
    // Marked approval/trust choice: always a fragment when it's a trust choice,
    // a CLI-specific approval choice (session/always/cancel), paired with an
    // approval question/header, or an incomplete yes-without-no repaint (never
    // a genuine non-approval `1. Yes / 2. No` user question like "Should I update README?").
    if has_marked_trust_choice || has_marked_specific_choice || (has_marked_approval_choice && (has_approval_q || has_dialog_header || (has_yes_row && !has_no_row))) {
        return true;
    }
    has_approval_q && (has_non_prompt_mark || has_footer_chrome || has_numbered_approval_row || has_dialog_header || bare_q_over_interrupt)
}

/// What the agent is doing, from the bottom of its screen (where its
/// prompt, dialogs and status line are). Antigravity's words are its
/// own: "esc to cancel" is under its field while it works (Claude
/// Code's is under a question), and a question of its has "↑/↓
/// Navigate" under its answers; working with a message queued, its last
/// line is "Press up to edit queued messages" and only its spinner (a
/// braille figure at a line's start, above its field) says it works.
///
/// Scoped to each CLI's bottom chrome / dialog region so ordinary output
/// prose (e.g. `"Do you want to keep the old API?"` or `"esc to cancel"`
/// in docs or test logs) is never misclassified as `Blocked` or `Working`.
pub fn classify(agent: Agent, screen: &str) -> State {
    if agent == Agent::Antigravity {
        // (A question of its own has its foot, a folder's trust among
        // them, or its box. Its words alone in a draft, "> Yes, I trust
        // this folder", are no question: read as one here, Auto Approve
        // sent the draft. A code review, 2026-11-27.)
        let rows = foreground_rows(agent, screen);
        let chooser = rows.iter().rev().filter(|l| !l.trim().is_empty()).take(8).any(|l| agy_chooser_foot(l));
        if chooser || parse_folder_trust_rows(&rows).is_some() || parse_tool_approval_rows(agent, &rows).is_some() || approval_fragment_in(agent, &rows) {
            return State::Blocked;
        }
        // Its work is read round its input field alone (`agy_input_box`):
        // under its chat field, a line that is its hint for stopping or
        // its queue's (`agy_work_hint`); over any field of its, its status
        // line (`agy_status`) above it (stepping over `└ Tip:`, multi-step
        // checklist rows, and wrapped continuations). In its shell and
        // search modes the foot's "esc to cancel" is the mode's own way
        // out, and says nothing of work. Pre-chat screens such as `"⣷
        // Signing in..."` have no field and must never read as
        // `State::Working`.
        let lines: Vec<&str> = screen.lines().collect();
        let Some((top, bottom, chat)) = agy_input_box(&lines) else {
            return State::Idle;
        };
        let footer_from = agy_footer_start(&lines, bottom);
        let hinted = chat && lines[footer_from..].iter().any(|l| agy_work_hint(l));
        let spinning = agy_spinner_above(&lines, top);
        return if hinted || spinning { State::Working } else { State::Idle };
    }
    let lines: Vec<&str> = screen.lines().collect();
    let non_empty: Vec<&str> = lines.iter().map(|l| l.trim()).filter(|l| !l.is_empty()).collect();
    let chooser_lines = if agent == Agent::Codex { codex_chooser_rows(&lines) } else { &lines };
    let scoped;
    let chooser_rows = if chooser_lines.len() == lines.len() {
        &non_empty
    } else {
        scoped = chooser_lines.iter().map(|l| l.trim()).filter(|l| !l.is_empty()).collect();
        &scoped
    };
    let tail_joined = |n: usize| -> String {
        let start = chooser_rows.len().saturating_sub(n);
        chooser_rows[start..].join("\n").to_ascii_lowercase()
    };
    if parse_folder_trust(screen).is_some() || parse_approval(agent, screen).is_some() {
        return State::Blocked;
    }
    // (Codex's menu over a slow response: a chooser, whatever is at work under it.)
    if agent == Agent::Codex && (codex_wait_menu(chooser_rows).is_some() || codex_rate_limit_switch(screen).is_some()) {
        return State::Blocked;
    }
    // (Its questions asked while it works: it works on, and they wait for an answer.)
    if agent == Agent::Codex && codex_questions(screen).is_some() {
        return State::Blocked;
    }
    let bottom6 = tail_joined(6);
    // Check chooser/dialog chrome strictly within the bottom region so prose never triggers Blocked
    // and so a partial approval repaint exposing Claude's underlying `esc to interrupt` footer never
    // reads as `State::Working` (and instead classifies as `State::Blocked`, never `State::Idle`).
    let has_dialog_mark = if agent == Agent::Codex {
        chooser_lines.iter().rev().map(|row| row.trim_end()).filter(|row| !row.is_empty()).take(10).any(|row| row.starts_with("› 1. ") || row == "› 1.")
    } else {
        let bottom10 = tail_joined(10);
        bottom10.contains("❯ 1. ") || bottom10.contains("› 1. ") || bottom6.contains("❯ 1.") || bottom6.contains("› 1.")
    };
    let has_footer_chrome = bottom6.contains("enter to select") || bottom6.contains("enter to confirm") || bottom6.contains("press enter to continue") || bottom6.contains("esc to cancel");
    let has_non_prompt_chooser_mark = {
        let prompt_idxs = prompt_line_indices(agent, chooser_lines);
        // (The last rows with something on them: a dialog drawn from the top of a tall
        // terminal has blank rows under it. Counted from the screen's foot, Claude Code's
        // Full Permissions warning was read as idle, 2026-12-08.)
        let end = chooser_lines.iter().rposition(|l| !l.trim().is_empty()).map_or(0, |i| i + 1);
        let start = end.saturating_sub(14);
        chooser_lines[..end].iter().enumerate().skip(start).any(|(i, l)| {
            !prompt_idxs.contains(&i) && {
                let t = if agent == Agent::Codex { *l } else { l.trim_start() };
                t.starts_with('❯') || t.starts_with('›')
            }
        })
    };
    let approval_frag = has_approval_fragment(agent, screen);
    // (Claude Code draws no field under a box of its own: its live field at the foot, a
    // chooser's marks above it are history, a box answered or quoted in a turn's words. Read
    // as a box, a turn quoting its menu at the usage limit was a question an agent answers,
    // and nothing was typed at its prompt, 2026-12-08. A row boxed in an older Claude Code's
    // way is its field only where it holds no numbered choice: a chooser drawn in a box has
    // one, "│ ❯ 1. Yes, proceed", and was read as a prompt to type at (the lead's review).)
    let live_field = agent == Agent::Claude && {
        claude_field_row(&lines).is_some_and(|i| !boxed_choice(lines[i]))
    };
    let dialog_frag = approval_frag || (!live_field && (has_dialog_mark || (has_footer_chrome && has_non_prompt_chooser_mark)));
    // Genuine working indicator in Claude Code / Codex status footer.
    // (Codex's by its status line's own shape, at the foot or over its
    // field: `codex_status`, `codex_at_work`. Claude's requires either a
    // working spinner line carrying `(…esc to interrupt)` or its own input
    // field above the `esc to interrupt` footer — never a bare footer or a
    // partial dialog repaint.)
    let at_work = match agent {
        Agent::Codex => non_empty.iter().rev().take(6).any(|l| codex_status(l)) || codex_at_work(&lines),
        _ => {
            !dialog_frag
                && ((bottom6.contains("esc to interrupt")
                    && (at_prompt(agent, screen)
                        || non_empty.iter().rev().take(6).any(|l| {
                            let t = l.trim_start();
                            !t.starts_with('❯') && !t.starts_with('>') && t.to_ascii_lowercase().contains("esc to interrupt)")
                        })))
                    || (agent == Agent::Claude && claude_spinner_over_field(screen)))
        }
    };
    if at_work {
        return State::Working;
    }
    if dialog_frag
        || bottom6.contains("allow command?")
        || chooser_rows.last().is_some_and(|l| {
            let low = l.to_ascii_lowercase();
            low.ends_with("(y/n)") || low.ends_with("[y/n]")
        })
    {
        State::Blocked
    } else {
        State::Idle
    }
}

/// Codex replaces the prompt with a dialog. A later prompt or work
/// line puts the dialog in the transcript, even if its footer is still
/// visible. A mark beside a numbered answer belongs to the dialog.
fn codex_chooser_rows<'a, 'screen>(lines: &'a [&'screen str]) -> &'a [&'screen str] {
    let prompt = |line: &str| line.trim_start().strip_prefix(['›', '»']).is_some_and(|rest| !numbered_choice_text(rest.trim_start()));
    let rows = match codex_ruled_field(lines) {
        Some((top, bottom)) if prompt(lines[top + 1]) || codex_ready_under(lines, bottom) => &lines[bottom + 1..],
        _ => lines,
    };
    rows.iter().rposition(|line| prompt(line) || codex_status(line)).map_or(rows, |i| &rows[i + 1..])
}

fn codex_dialog_ended(below: &[&str]) -> bool {
    codex_chooser_rows(below).len() < below.len()
}

fn numbered_choice_text(text: &str) -> bool {
    text.split_once('.').is_some_and(|(n, rest)| !n.is_empty() && n.bytes().all(|c| c.is_ascii_digit()) && (rest.is_empty() || rest.starts_with(' ')))
}

/// Returns line indices in `lines` that correspond to the agent's own chat input prompt
/// (as opposed to chooser cursor lines like `❯ 1. Yes` or `❯ No, exit`).
fn prompt_line_indices(agent: Agent, lines: &[&str]) -> Vec<usize> {
    let rule = |l: &str| {
        let t = l.trim();
        t.contains("────") && (t.starts_with('─') || t.ends_with('─'))
    };
    let numbered = |s: &str| s.split_once('.').is_some_and(|(n, rest)| !n.is_empty() && n.chars().all(|c| c.is_ascii_digit()) && rest.starts_with(' '));
    let mut out = Vec::new();
    for (i, l) in lines.iter().enumerate() {
        let t = l.trim_start();
        let is_prompt = match agent {
            Agent::Claude => (t.starts_with('❯') && lines[..i].iter().rev().find(|l| !l.trim().is_empty()).is_some_and(|l| rule(l))) || t.starts_with("│ >") || t.starts_with("│ ❯"),
            Agent::Codex => t.strip_prefix(['›', '»']).is_some_and(|rest| !numbered(rest.trim_start())),
            Agent::Antigravity => {
                let ruled = |l: Option<&&str>| l.is_some_and(|l| rule(l));
                t.starts_with('>') && ruled(lines[..i].iter().rev().find(|l| !l.trim().is_empty())) && ruled(lines[i + 1..].iter().find(|l| !l.trim().is_empty()))
            }
        };
        if is_prompt {
            out.push(i);
        }
    }
    out
}

/// Whether `row` is a chooser's numbered choice drawn in a box ("│ ❯ 1. Yes, proceed"), as
/// an older Claude Code drew its choosers, never its field.
fn boxed_choice(row: &str) -> bool {
    let Some(inside) = row.trim_start().strip_prefix('│') else { return false };
    let said = inside.trim_start().trim_start_matches(['❯', '>']).trim_start();
    said.split_once(". ").is_some_and(|(n, _)| !n.is_empty() && n.len() <= 2 && n.chars().all(|c| c.is_ascii_digit()))
}

/// Claude Code's own input field on `lines`: the row of its "❯", or of its older boxed
/// field's "│ >". The field is the last "❯" line under a rule whose rows run down to the
/// field's lower rule, with nothing under that rule but its footer: no other rule, no
/// other "❯". So a transcript that quotes a prompt under a rule higher up is not the field
/// (the lead's review of C, 2026-12-08: any "❯" under a rule in the rows read was taken
/// for it), nor a chooser's "❯ No, exit" (no rule under it), nor a field with a menu open
/// under it that has a "❯" of its own.
fn claude_field_row(lines: &[&str]) -> Option<usize> {
    let rule = |l: &str| {
        let t = l.trim();
        t.contains("────") && (t.starts_with('─') || t.ends_with('─'))
    };
    if let Some(boxed) = lines.iter().rposition(|l| {
        let t = l.trim_start();
        t.starts_with("│ >") || t.starts_with("│ ❯")
    }) {
        return Some(boxed);
    }
    let mark = lines.iter().rposition(|l| l.trim_start().starts_with('❯'))?;
    let ruled_above = lines[..mark].iter().rev().find(|l| !l.trim().is_empty()).is_some_and(|l| rule(l));
    let lower = mark + 1 + lines[mark + 1..].iter().position(|l| rule(l))?;
    let footer_only = lines[lower + 1..].iter().all(|l| !rule(l) && !l.trim_start().starts_with('❯'));
    (ruled_above && footer_only).then_some(mark)
}

/// Claude Code at work, by its spinner's row over its field. It says "esc to interrupt"
/// under its field only while the field is empty: with a person's words in it (Esc would
/// clear them) its foot is its mode alone, "⏸ manual mode on" (2.1.339, read through a
/// turn woken under a draft, 2026-12-08: no turn's end was ever told, the turn read idle
/// from its start). The row then says it: at the screen's left edge, the last above the
/// field's upper rule, one of its turning figures and a word ending "…" ("· Simmering…
/// (0s · ↓ 23 tokens · thinking)", "* Determining…"). A finished turn's row is "✻ Brewed
/// for 3s · done 7:09 AM", and the model's own words are never at the edge after a figure
/// (its first line after "●", the rest set in).
fn claude_spinner_over_field(screen: &str) -> bool {
    let lines: Vec<&str> = screen.lines().collect();
    let Some(mark) = claude_field_row(&lines) else { return false };
    let Some(upper) = lines[..mark].iter().rposition(|l| !l.trim().is_empty()) else { return false };
    let Some(row) = lines[..upper].iter().rev().find(|l| !l.trim().is_empty()) else { return false };
    let mut chars = row.chars();
    let turning = chars.next().is_some_and(|c| matches!(c, '✻' | '✽' | '✶' | '✳' | '✢' | '·' | '*')) && chars.next() == Some(' ');
    turning && chars.as_str().split(' ').next().is_some_and(|word| word.chars().count() > 1 && word.ends_with('…'))
}

/// `agent`'s own prompt is on `screen`, waiting for a message: what Keep
/// It Going types into, and nothing else (a chooser takes its words as
/// keys and its Return as a choice). Claude Code's "❯" in the box under
/// its rule (or its older "│ >" box), Codex's "›" on a line that isn't an
/// answer ("› 1. Yes"). Not Claude Code's "Make auto mode your default
/// permission mode?", whose "❯" is on an answer with no number: Return
/// there would have said yes for the person. Antigravity's ">" between
/// its field's two rules, with nothing being asked (a question's chosen
/// answer begins with ">" too) and nothing under way.
pub fn at_prompt(agent: Agent, screen: &str) -> bool {
    // (Not while Claude Code's offer to send a drafted feedback report
    // stands over its field: what is typed there may answer it. Whoever
    // types by this word, Keep It Going, a refusal's reason, a notice
    // after a move, holds off until it is gone: [`feedback_draft`].)
    if feedback_draft(agent, screen).is_some() {
        return false;
    }
    let lines: Vec<&str> = screen.lines().collect();
    if agent == Agent::Claude {
        return claude_field_row(&lines).is_some();
    }
    let numbered = |s: &str| s.split_once('.').is_some_and(|(n, rest)| !n.is_empty() && n.chars().all(|c| c.is_ascii_digit()) && rest.starts_with(' '));
    // (Codex 0.174's field is the row under the first of the two rules at its foot, never a
    // `›` row of its history above them; and Codex is at it only once a sign of its
    // session's being ready stands under them ([`codex_ready_under`]). Its field, even its
    // hint, is drawn before, and a Return then was lost 6 times in 6 at 0.6 and 0.9 s, its
    // words left in the field. Seen, on the mock.)
    // (Nor while one of its screens that are a person's stands: its lock screen has no field,
    // and its history's `›` rows above it were read as one, where a message's first letter
    // is its key: r, f, q. Its Command Center's list has the keyboard, its conversation's
    // field dim beside it; its offer at the account's rate limits, a chooser.)
    if agent == Agent::Codex && (codex_persons_screen(screen) || codex_rate_limit_switch(screen).is_some()) {
        return false;
    }
    if agent == Agent::Codex
        && let Some((top, bottom)) = codex_ruled_field(&lines)
    {
        let field = lines[top + 1].trim_start().trim_start_matches(['›', '»']).trim_start();
        return !numbered(field) && codex_ready_under(&lines, bottom);
    }
    lines.iter().enumerate().any(|(i, l)| {
        let t = l.trim_start();
        match agent {
            // (Read by its field's own row, above.)
            Agent::Claude => false,
            Agent::Codex => t.strip_prefix(['›', '»']).is_some_and(|rest| !numbered(rest.trim_start())),
            // (Its chat field as [`classify`] finds it, that field's own
            // first line, with nothing under way: one reading of where the
            // field is, and of the screen, for the one line it could be.)
            Agent::Antigravity => {
                t.starts_with('>')
                    && agy_input_box(&lines).is_some_and(|(top, bottom, chat)| chat && top < i && i < bottom && lines[top + 1..i].iter().all(|l| l.trim().is_empty()))
                    && classify(agent, screen) == State::Idle
            }
        }
    })
}

/// Codex's screen over a conversation it can't open, its shared background server
/// holding it for another screen: its own words, as one line, where it stands ("🔒 This
/// conversation is open in another app / Close it there and press R to continue here.",
/// keys "r retry · f fork · …"). Seen, 0.174, on the mock.
pub fn codex_open_elsewhere(screen: &str) -> Option<String> {
    let lines: Vec<&str> = screen.lines().map(str::trim).collect();
    let at = lines.iter().rposition(|l| l.contains("This conversation is open in another app"))?;
    let rest = &lines[at..lines.len().min(at + 6)];
    if !rest.iter().any(|l| l.contains("press R to continue here")) || codex_dialog_ended(&lines[at + 1..]) {
        return None;
    }
    // (Its words, not its key's hint set apart to the right: "r to retry".)
    Some(rest.iter().filter(|l| !l.is_empty()).take(2).map(|l| l.trim_start_matches('🔒').trim().split("   ").next().unwrap_or_default()).collect::<Vec<_>>().join(" "))
}

/// Codex's review of hooks new or changed since a person last trusted them: as it stands at
/// its start ("Hooks need review / N hooks are new or changed. / Hooks can run outside the
/// sandbox after you trust them. / 1. Review hooks / 2. Trust all and continue / 3.
/// Continue without trusting (hooks won't run)"), or its page of them ("⚠ N hooks need
/// review before they can run.", "t trust all · enter review · esc close"): its words, as
/// one line. Seen, 0.174, on the mock.
pub fn codex_hooks_review(screen: &str) -> Option<String> {
    let lines: Vec<&str> = screen.lines().map(str::trim).collect();
    let at = lines.iter().rposition(|l| l.to_ascii_lowercase().contains("hooks need review"))?;
    let rest = &lines[at..lines.len().min(at + 30)];
    if rest.iter().take(12).any(|l| normalize_choice_text(l).contains("trust all and continue")) {
        return (!codex_dialog_ended(&lines[at + 1..])).then(|| rest.iter().filter(|l| !l.is_empty()).take(3).copied().collect::<Vec<_>>().join(" "));
    }
    // The hooks table puts an unnumbered mark beside the selected
    // event. Only a prompt below the table's own footer ends the page.
    let foot = rest.iter().position(|l| l.contains("t trust all") && l.contains("esc close"))?;
    (!codex_dialog_ended(&lines[at + foot + 1..])).then(|| lines[at].trim_start_matches('⚠').trim().to_owned())
}

/// Codex's Command Center, its list of tasks beside its conversation, the list holding the
/// keyboard ("Command Center  by Project  g" over the list, "? help · ↑/↓ move · enter open
/// …" at its foot, the conversation's field dim to its right): where Codex stands after a
/// person's no to its folder's trust, and after a person's ← at its prompt. A message's
/// letters typed there would be keys of the list. Seen, 0.174, on the mock.
pub fn codex_command_center(screen: &str) -> bool {
    let lines: Vec<&str> = screen.lines().map(str::trim).filter(|l| !l.is_empty()).collect();
    let Some(head) = lines.iter().position(|l| l.starts_with("Command Center")) else { return false };
    lines[head..].iter().rev().take(3).any(|l| l.contains("↑/↓ move") && l.contains("enter open"))
}

/// Codex 0.177.1 wraps the heading, link and footer independently. A
/// five-row terminal shows only the heading and footer. The in-session
/// notice says “Update available!” and has no picker. Quoted menus have
/// a prompt or other output below them.
pub fn codex_update_offer(screen: &str) -> bool {
    let Some(at) = screen.rfind("Update available") else { return false };
    if !screen[..at].rsplit('\n').next().unwrap_or_default().trim().is_empty() {
        return false;
    }
    let picker: String = screen[at..].split_whitespace().collect();
    picker.starts_with("Updateavailable·") && picker.contains('→') && picker.ends_with("entercontinue·escskip")
}

/// Codex 0.177.1's shared daemon menu and its two confirmations.
/// A confirmation can be centred. A quoted menu has the conversation
/// or the composer below it, in place of the picker's footer.
pub fn codex_daemon_menu(screen: &str) -> bool {
    if !screen.contains("Daemon") && !screen.contains("background server?") && !screen.contains("Update daemon") {
        return false;
    }
    let mut rows = screen.lines().rev().map(str::trim).filter(|s| !s.is_empty() && *s != "│");
    let mut foot = rows.next();
    if foot.is_some_and(|s| s.ends_with(" · /daemon")) {
        foot = rows.next();
    }
    if foot != Some("enter select · esc back") {
        return false;
    }
    let Some(title) = rows.find(|line| matches!(*line, "Daemon" | "Restart background server?" | "Update daemon and exit Codex?")) else {
        return false;
    };
    let Some((_, menu)) = screen.rsplit_once(title) else { return false };
    match title {
        "Daemon" => menu.contains("Running daemon:") || menu.contains("Not connected to the local background server."),
        "Restart background server?" => menu.contains("Cancel") && menu.contains("Restart"),
        _ => menu.contains("Cancel") && menu.contains("Update and exit"),
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CodexRateLimitMenu {
    Drawing,
    KeepCurrentModel,
    Changed,
}

/// Read Codex's rate-limit menu at the foot of the screen. The supported menu
/// has three choices and one selection mark at the left edge. Codex 0.174
/// can put descriptions beside choices 1 and 3 and draw an Enter/Esc footer.
pub fn codex_rate_limit_switch(screen: &str) -> Option<CodexRateLimitMenu> {
    const TITLE: &str = "Approaching rate limits";
    const FOOTER: &str = "enter select · esc back";
    let at = screen.rfind(TITLE)?;
    if !screen[..at].rsplit('\n').next()?.trim().is_empty() {
        return None;
    }
    let mut rows = foreground_rows(Agent::Codex, &screen[at..]).into_iter().map(str::trim_end).filter(|line| !line.is_empty()).peekable();
    if rows.next()? != TITLE {
        return None;
    }
    let Some(offer) = rows.next().map(str::trim_start) else { return Some(CodexRateLimitMenu::Drawing) };
    let model = offer.strip_prefix("Switch to ").and_then(|offer| offer.strip_suffix(" for lower credit usage?")).filter(|model| !model.is_empty() && !model.contains(char::is_whitespace));
    let mut labels = [""; 3];
    let mut marks = 0;
    for (number, label) in ["1", "2", "3"].into_iter().zip(&mut labels) {
        let Some(row) = rows.next() else {
            return model.is_some().then_some(CodexRateLimitMenu::Drawing);
        };
        let choice = row.trim_start();
        if choice.starts_with('›') && !row.starts_with('›') {
            return None;
        }
        let choice = choice.strip_prefix('›').map_or(choice, |row| {
            marks += 1;
            row.trim_start()
        });
        let Some((index, text)) = choice.split_once(". ") else {
            let partial_number = choice.strip_suffix('.').unwrap_or(choice);
            return (model.is_some() && partial_number == number && rows.next().is_none()).then_some(CodexRateLimitMenu::Drawing);
        };
        if index != number {
            return None;
        }
        *label = text;
        // The picker wraps its right-hand description at narrow widths.
        if number != "2"
            && let Some((label, desc)) = text.split_once("  ")
        {
            let column = row.chars().count() - desc.trim_start().chars().count();
            if !label.is_empty() {
                while rows.peek().is_some_and(|row| row.len() - row.trim_start().len() == column) {
                    rows.next();
                }
            }
        }
    }
    let footer = rows.next().map(str::trim_start);
    if rows.next().is_some() || marks != 1 {
        return None;
    }
    if footer.is_some_and(|line| !(FOOTER.starts_with(line) || line.starts_with("enter ") && line.contains("esc "))) {
        return None;
    }
    fn label_without_description(text: &str) -> &str {
        text.split_once("  ").map_or(text, |(label, _)| label)
    }
    let first_two = model.is_some_and(|model| label_without_description(labels[0]).strip_prefix("Switch to ") == Some(model)) && labels[1] == "Keep current model";
    let last = label_without_description(labels[2]);
    const LAST: &str = "Keep current model (never show again)";
    if first_two && footer.is_none() && last != LAST && LAST.starts_with(last) {
        return Some(CodexRateLimitMenu::Drawing);
    }
    Some(match (first_two && last == LAST, footer) {
        (true, None | Some(FOOTER)) => CodexRateLimitMenu::KeepCurrentModel,
        (true, Some(footer)) if FOOTER.starts_with(footer) => CodexRateLimitMenu::Drawing,
        _ => CodexRateLimitMenu::Changed,
    })
}

/// The choices of Claude Code's menu at its account's usage limit (`/rate-limit-options`),
/// phrases of them by what each does, as 2.1.339's own strings have them (read from its
/// program, 2026-12-08: it puts some labels together as it runs, "Switch to usage credits",
/// and shows them by plan and version): waiting for the reset; waiting here and going on by
/// itself; the account's usage credits, funds added; more usage, its admin asked; an
/// upgrade; the monthly spend limit raised, removed or kept, or turned on again; another
/// model. Two kinds of them among a box's choices name the menu, or one with the limit's
/// line in sight above: a model's own question may offer one ("Switch to Opus"), and would
/// be told as out of quota, which it isn't.
pub const CLAUDE_LIMIT_CHOICES: &[&[&str]] = &[
    &["wait for limit to reset"],
    &["wait here, then continue automatically"],
    &["usage credits", "add funds"],
    &["extra usage", "more usage", "ask your admin"],
    &["upgrade to max", "upgrade to ultra", "upgrade to pro", "upgrade your plan"],
    &["spend limit", "remove limit", "keep the limit", "re-enable and continue"],
    &["switch to opus", "switch to sonnet", "switch to haiku", "switch to fable", "fallback model"],
];

/// A choice of Claude Code's own that names its menu by itself, with nothing else of it in
/// sight: "Add funds to continue with usage credits", under "Your Claude Code trial has
/// ended." (2.1.339), which neither echoes a command nor says the limit's line.
pub const CLAUDE_LIMIT_CHOICE_ALONE: &[&str] = &["add funds"];

/// The words of Claude Code's line at its account's usage limit, where `line` is it ("⎿
/// You've hit your weekly limit · resets Dec 14, 12am (UTC)", 2.1.339): a 5-hour limit, a
/// model's, said the same way. Else None.
fn claude_limit_words(line: &str) -> Option<&str> {
    let said = line.trim().trim_start_matches(['⎿', ' ']).trim();
    let folded = normalize_choice_text(said);
    (folded.starts_with("you've hit your ") && folded.contains(" limit")).then_some(said)
}

/// The limit's words on `lines[i]`, and on the rows Claude Code wrapped them onto under it
/// in a narrow terminal (set in under its `⎿`: "     12am (UTC)"), as one line.
fn claude_limit_said(lines: &[&str], i: usize) -> Option<String> {
    let mut said = claude_limit_words(lines[i])?.to_owned();
    for l in &lines[i + 1..] {
        let t = l.trim();
        if t.is_empty() || !l.starts_with("     ") || t.starts_with(['⎿', '●', '❯', '─']) {
            break;
        }
        said.push(' ');
        said.push_str(t);
    }
    Some(said)
}

/// Claude Code's menu at its account's usage limit, standing at the foot of `screen` as a
/// live box: the last rule (`─` alone), numbered choices under it, and its foot ("Enter to
/// confirm · Esc to cancel") the last line with words. Named by either of two signs, so that
/// a change to the other leaves it named: the `❯ /rate-limit-options` its harness types for
/// it, standing right above the rule, whatever its choices; or its own choices
/// ([`CLAUDE_LIMIT_CHOICES`]: two kinds of them, or one with the limit's line in sight above,
/// or [`CLAUDE_LIMIT_CHOICE_ALONE`]), whatever else stands above. Its 3 in 2.1.339 spends the
/// account's usage credits: a person's to answer, never an agent's. Its words: the limit's
/// line where it stands above ("You've hit your weekly limit · resets Dec 14, 12am (UTC)"),
/// else its question. Never the words alone: a turn that quotes the screen has its prompt
/// under it, a draft its field, and neither has a box at the foot.
pub fn claude_limit_menu(screen: &str) -> Option<String> {
    let lines: Vec<&str> = screen.lines().collect();
    let rule = |l: &str| {
        let t = l.trim();
        t.chars().count() >= 4 && t.chars().all(|c| c == '─')
    };
    let foot = lines.iter().rposition(|l| !l.trim().is_empty())?;
    let footed = normalize_choice_text(lines[foot]);
    if !(footed.contains("esc to cancel") || footed.starts_with("enter to confirm") || footed.starts_with("enter to select")) {
        return None;
    }
    let top = lines[..foot].iter().rposition(|l| rule(l))?;
    let choices: Vec<String> = lines[top + 1..foot]
        .iter()
        .filter_map(|l| {
            let t = l.trim().trim_start_matches('❯').trim_start();
            let (n, label) = t.split_once(". ")?;
            (!n.is_empty() && n.len() <= 2 && n.chars().all(|c| c.is_ascii_digit())).then(|| normalize_choice_text(label))
        })
        .collect();
    if choices.is_empty() {
        return None;
    }
    let above = lines[..top].iter().rposition(|l| !l.trim().is_empty());
    let asked = above.is_some_and(|i| {
        lines[i].trim().strip_prefix('❯').map(str::trim).is_some_and(|c| c == "/rate-limit-options" || c.starts_with("/rate-limit-options "))
    });
    // (Its limit's line, the nearest above it.)
    let limit = (0..top).rev().filter(|&i| !lines[i].trim().is_empty()).take(12).find_map(|i| claude_limit_said(&lines[..top], i));
    // (By its choices: two kinds of its own, or one with its line in sight, or the one that
    // names it alone.)
    let mut kinds: Vec<usize> = choices.iter().filter_map(|c| CLAUDE_LIMIT_CHOICES.iter().position(|kind| kind.iter().any(|own| c.contains(own)))).collect();
    kinds.sort_unstable();
    kinds.dedup();
    let alone = choices.iter().any(|c| CLAUDE_LIMIT_CHOICE_ALONE.iter().any(|own| c.contains(own)));
    let offered = alone || kinds.len() >= 2 || (kinds.len() == 1 && limit.is_some());
    if !(asked || offered) {
        return None;
    }
    // (Its words: its line; else the box's question, its first words.)
    let question = lines[top + 1..foot].iter().map(|l| l.trim()).find(|l| !l.is_empty());
    Some(limit.unwrap_or_else(|| question.unwrap_or("Claude Code's menu at its usage limit").to_owned()))
}

/// Claude Code at its prompt with its account's usage limit the last thing it said, its menu
/// gone (a person answered it): its line ("⎿  You've hit your weekly limit · resets …")
/// under the message it answered, nothing after it but that menu's own command
/// (`❯ /rate-limit-options`) and what it said under it, then its field. Its words. Never a
/// tool's output that quotes them (its `⎿` is under a "●" call), nor the model's prose.
pub fn claude_limit_line(screen: &str) -> Option<String> {
    let lines: Vec<&str> = screen.lines().collect();
    let field = claude_field_row(&lines)?;
    let upper = lines[..field].iter().rposition(|l| !l.trim().is_empty())?;
    // (Up from the field's upper rule: the menu's command and its answers, passed over.)
    let mut i = upper;
    let mut at = None;
    while i > 0 {
        i -= 1;
        let t = lines[i].trim();
        if t.is_empty() {
            continue;
        }
        if t.starts_with('⎿')
            && let Some(said) = claude_limit_said(&lines[..upper], i)
        {
            at = Some((i, said));
            break;
        }
        let menus = t.strip_prefix('❯').map(str::trim).is_some_and(|c| c.starts_with("/rate-limit-options"));
        // (A row its line, or what the menu's command said, was wrapped onto.)
        let wrapped = lines[i].starts_with("     ") && !t.starts_with('●');
        if !(menus || t.starts_with('⎿') || wrapped) {
            return None;
        }
    }
    let (at, said) = at?;
    // (The message it answered, above: its lines set in under its "❯".)
    for l in lines[..at].iter().rev() {
        let t = l.trim_start();
        if t.starts_with('❯') {
            return Some(said);
        }
        if l.trim().is_empty() || !l.starts_with("  ") || t.starts_with('●') || t.starts_with('⎿') {
            return None;
        }
    }
    None
}

/// Codex stopped on OpenAI's cybersecurity/Daybreak content banner immediately
/// above its chat input field (`field_span`), with no later turn, tool output,
/// or working status below it.
///
/// This detector supports Armada's one-shot fresh-session retry for frequent
/// false positives on ordinary, safe coding work. It is not an attempt to
/// bypass legitimate security triggers: if a prompt genuinely triggers the
/// filter, the unmodified fresh Codex session flags it again and Armada stops
/// for a person.
pub fn codex_cybersecurity_filter(screen: &str) -> Option<String> {
    if !at_prompt(Agent::Codex, screen) || classify(Agent::Codex, screen) == State::Working {
        return None;
    }
    if codex_questions(screen).is_some()
        || parse_folder_trust_for(Agent::Codex, screen).is_some()
        || parse_approval(Agent::Codex, screen).is_some()
    {
        return None;
    }
    let (field_top, _) = field_span(Agent::Codex, screen)?;
    let lines = foreground_rows(Agent::Codex, screen);
    if field_top == 0 || field_top > lines.len() {
        return None;
    }
    let above = &lines[..field_top];
    let end = above.iter().rposition(|l| !l.trim().is_empty())?;
    // Walk upward over the contiguous non-empty block ending at `end` (bounded to
    // at most 20 wrapped rows so long terminal history is never scanned).
    let mut head = None;
    let min_row = end.saturating_sub(19);
    for i in (min_row..=end).rev() {
        let row = above[i];
        if row.trim().is_empty() {
            break;
        }
        if row.starts_with('ⓘ') {
            head = Some(i);
            break;
        }
        let t = row.trim_start();
        if t.starts_with(['›', '»', '•', '▸', '■', '└', '─', 'ⓘ', '⚠'])
            || t.starts_with("```")
            || t.starts_with("Worked for ")
            || t.starts_with("Tip:")
            || codex_status(row)
            || codex_unmarked_status(row)
        {
            return None;
        }
    }
    let head = head?;
    // Reject banners quoted inside a fence, blockquote, box, or tool output tree.
    if head > 0 {
        let prev = above[head - 1].trim_start();
        if prev.starts_with(['`', '>', '"', '\'', '│', '├', '└']) {
            return None;
        }
    }
    let prose: String = above[head..=end]
        .iter()
        .map(|r| r.trim())
        .collect::<Vec<_>>()
        .join(" ")
        .to_ascii_lowercase()
        .replace(['’', '‘'], "'");
    let compact: String = prose.chars().filter(|c| !c.is_whitespace()).collect();
    if compact.len() > 400 {
        return None;
    }
    const HEAD: &str = "ⓘthiscontentcan'tbeshown";
    const CYBER: &str = "wetakeextracarewithsomecybersecurityrequests";
    const LEARN: &str = "learnmore:https://help.openai.com/en/articles/20001326";
    const APPLY: &str = "applyfordaybreak:https://chatgpt.com/admin/status-and-access";
    if !compact.starts_with(HEAD) || !compact.ends_with(APPLY) {
        return None;
    }
    let cyber_at = compact.find(CYBER)?;
    let learn_at = compact.find(LEARN)?;
    let apply_at = compact.rfind(APPLY)?;
    if !(HEAD.len() <= cyber_at && cyber_at < learn_at && learn_at < apply_at) {
        return None;
    }
    Some(
        "This content can't be shown: We take extra care with some cybersecurity requests. If you're doing authorized security work, apply for Daybreak to get broader access."
            .to_owned(),
    )
}

/// Whether one of Codex's screens that are a person's stands on `screen`: its lock over a
/// conversation held elsewhere, its review of hooks or its Command Center.
fn codex_persons_screen(screen: &str) -> bool {
    codex_open_elsewhere(screen).is_some() || codex_hooks_review(screen).is_some() || codex_command_center(screen) || codex_update_offer(screen) || codex_daemon_menu(screen) || codex_warnings_open(screen)
}

fn codex_warnings_open(screen: &str) -> bool {
    let lines = screen.lines().map(str::trim).filter(|line| !line.is_empty());
    let mut tail = lines.rev();
    tail.next().is_some_and(|line| line.contains("esc dismiss & close") && line.contains("keep & next")) && tail.take(20).any(|line| line.starts_with("Warnings · "))
}

/// Remove the passive warning count from the right side of a footer.
fn without_codex_warning(line: &str) -> &str {
    let Some((left, warning)) = line.rsplit_once('⚠') else { return line };
    if !left.trim().is_empty() && !left.ends_with("  ") {
        return line;
    }
    let Some(count) = warning.trim().strip_suffix(" · f2 to view").and_then(|text| text.strip_suffix(" warning").or_else(|| text.strip_suffix(" warnings"))) else {
        return line;
    };
    if !count.is_empty() && count.bytes().all(|c| c.is_ascii_digit()) { left.trim_end() } else { line }
}

/// Codex 0.174's field: the two rules it draws at its foot (rows of `─` alone), the first
/// with its field's `›` row under it.
fn codex_ruled_field(lines: &[&str]) -> Option<(usize, usize)> {
    let rule = |l: &&str| {
        let t = l.trim();
        t.chars().count() >= 4 && t.chars().all(|c| c == '─')
    };
    let bottom = lines.iter().rposition(&rule)?;
    let top = lines[..bottom].iter().rposition(rule)?;
    (bottom > top + 1 && lines[top + 1].trim_start().starts_with(['›', '»'])).then_some((top, bottom))
}

/// The two quota items at the start of Codex's own status row. A clipped
/// pair, a warning above the editor or a draft quoting the row gives none.
pub fn codex_quota_footer(screen: &str) -> Option<(u8, u8)> {
    let rows = foreground_rows(Agent::Codex, screen);
    let (_, bottom) = codex_ruled_field(&rows)?;
    let (line, tail) = rows[bottom + 1..].split_first()?;
    if tail.iter().any(|s| !matches!(s.trim(), "" | "← for agents · ? for shortcuts" | "? for shortcuts")) {
        return None;
    }
    let mut parts = line.trim().split(" · ");
    let first = parts.clone().next()?;
    let mut item = |label: &str| {
        let number = parts.next()?.strip_prefix(label)?.strip_suffix('%')?;
        if !number.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        number.parse::<u8>().ok().filter(|&n| n <= 100)
    };
    if first.starts_with("Weekly ") {
        let week = item("Weekly ")?;
        Some((item("5h ")?, week))
    } else {
        Some((item("5h ")?, item("Weekly ")?))
    }
}

/// Whether Codex 0.174 shows, under its field's lower rule (`bottom`), a sign it draws only
/// once its session is ready to take a Return: its status line's folder ("GPT-5.5 default ·
/// ~/work", "/srv/work · GPT-5.5": a part of it that is a path, wherever it stands), or its
/// hint for its list of agents ("← for agents · ? for shortcuts"), there whenever its field
/// is empty. Before, it draws its field with "? for shortcuts" alone under it. Neither sign
/// is its model's name, which needn't hold a digit ("codex-mini-latest"), and the account's
/// own status line may hold no folder (`tui.status_line`), or nothing at all: each seen,
/// 0.174, on the mock, where the model's digit was read for the sign and each such agent
/// stood starting for good.
fn codex_ready_under(lines: &[&str], bottom: usize) -> bool {
    let folder = |part: &str| part == "~" || part.strip_prefix("~/").or_else(|| part.strip_prefix('/')).is_some_and(|rest| rest.chars().next().is_some_and(|c| !c.is_whitespace()));
    lines[bottom + 1..].iter().map(|l| l.trim()).filter(|l| !l.is_empty()).take(3).any(|line| line.contains("← for agents") || line.split(" · ").any(|part| folder(part.trim())))
}

/// Where Codex's chat field ends, read down from its "›" row: its own status line ("…%
/// left", "? for shortcuts"), or, from 0.174, the rule it draws under the field, with its
/// model's line ("GPT-5.5 default · …") and then its status line below that. Read as the
/// status line alone, 0.174's empty field had a rule and a line of words in it: a
/// draft, so nothing that waits for an empty field typed into it.
fn codex_field_len(rows: &[&str]) -> Option<usize> {
    // A draft can quote the model line. Use the lower rule when present.
    // For an unruled field the model sits directly above the shortcut hint.
    if let Some(at) = rows.iter().position(|row| {
        let t = row.trim();
        t.contains("────") && (t.starts_with('─') || t.ends_with('─'))
    }) {
        return Some(at);
    }
    let end = rows.iter().rposition(|l| l.contains("for shortcuts"));
    if let Some(last) = rows[..end.unwrap_or(rows.len())].iter().rposition(|l| !l.trim().is_empty()) {
        let line = rows[last].trim();
        if line.contains("% left") || codex_footer_parts(line, true).is_some() {
            return Some(last);
        }
    }
    end
}

/// `agent`'s own field at its prompt ([`at_prompt`]) with nothing of
/// anybody's typed in it: what types by itself (Keep It Going, a refusal's
/// reason, a notice) types into, and nothing else. A field holding a draft
/// is at its prompt all the same, and a Return after the words typed there
/// would send the draft with them (a code review's 2, 2026-11-27: "`at_prompt`
/// accepts every one-line `> …` field between rules … Give automatic typing
/// its own empty-field check"). Empty: Antigravity's blank field, or its
/// mode's word there ("Accept-edits mode: file edits auto-approved (shift+tab
/// to cycle)"); Claude Code's bare "❯", or its own suggestion (`Try "…"`);
/// Codex's bare "›", or one of its own hints for an empty field.
pub fn field_empty(agent: Agent, screen: &str) -> bool {
    if !at_prompt(agent, screen) {
        return false;
    }
    let lines: Vec<&str> = screen.lines().collect();
    match agent {
        Agent::Antigravity => {
            let Some((top, bottom, true)) = agy_input_box(&lines) else { return false };
            agy_chat_text(&lines[top + 1..bottom]).is_some_and(|text| text.is_empty() || agy_mode_hint(text))
        }
        Agent::Claude => claude_field_row(&lines).is_some_and(|i| {
            let t = lines[i].trim_start();
            let typed = t.strip_prefix('❯').or_else(|| t.strip_prefix("│ >")).or_else(|| t.strip_prefix("│ ❯")).unwrap_or(t).trim().trim_end_matches('│').trim();
            // (And nothing on the field's rows under it, to its rule: a draft
            // begun with Shift+Enter has its words there. Round 1.)
            let rule = |l: &str| l.contains("────") && (l.starts_with('─') || l.ends_with('─') || l.starts_with('╰') || l.starts_with('╭'));
            let below = lines[i + 1..].iter().map(|l| l.trim()).take_while(|l| !rule(l)).all(|l| l.trim_matches(|c: char| c == '│' || c.is_whitespace()).is_empty());
            // (Its own suggestion only as it makes them, a placeholder in it,
            // `Try "refactor <filepath>"`: a draft that begins "Try" is a
            // draft. Round 2.)
            let suggestion = typed.starts_with("Try \"") && typed.ends_with('"') && typed.find('<').is_some_and(|a| typed[a..].contains('>'));
            below && (typed.is_empty() || suggestion)
        }),
        Agent::Codex => prompt_line_indices(agent, &lines).last().is_some_and(|&i| {
            // (And every row under its mark blank down to the field's end: a
            // draft begun with line breaks has its words further down; with no
            // end in sight, nobody can say: a draft. Rounds 1 and 2.)
            let Some(to) = codex_field_len(&lines[i + 1..]) else { return false };
            if lines[i + 1..i + 1 + to].iter().any(|l| !l.trim().is_empty()) {
                return false;
            }
            let typed = lines[i].trim_start().strip_prefix(['›', '»']).unwrap_or_default().trim();
            const HINTS: [&str; 9] = [
                "Ask Codex to do anything",
                "Implement {feature}",
                "Find and fix a bug in @filename",
                "Explain this codebase",
                "Summarize recent commits",
                "Write tests for @filename",
                "Improve documentation in @filename",
                "Run /review on my current changes",
                "Use /skills to list available skills",
            ];
            typed.is_empty() || HINTS.contains(&typed)
        }),
    }
}

/// The words in `agent`'s own chat field as `screen` shows them, where its prompt is
/// there: its rows top to bottom, each without its mark or frame, blank rows at its ends
/// left out. Its own hints are words here too: [`field_empty`] says whether it is empty.
pub fn field_text(agent: Agent, screen: &str) -> Option<String> {
    if !at_prompt(agent, screen) {
        return None;
    }
    let lines: Vec<&str> = screen.lines().collect();
    let rows: Vec<String> = match agent {
        Agent::Claude => {
            let i = claude_field_row(&lines)?;
            let t = lines[i].trim_start();
            let first = t.strip_prefix('❯').or_else(|| t.strip_prefix("│ >")).or_else(|| t.strip_prefix("│ ❯")).unwrap_or(t).trim().trim_end_matches('│').trim();
            let rule = |l: &str| l.contains("────") && (l.starts_with('─') || l.ends_with('─') || l.starts_with('╰') || l.starts_with('╭'));
            std::iter::once(first.to_owned())
                .chain(lines[i + 1..].iter().map(|l| l.trim()).take_while(|l| !rule(l)).map(|l| l.trim_matches(|c: char| c == '│' || c.is_whitespace()).to_owned()))
                .collect()
        }
        Agent::Codex => {
            let &i = prompt_line_indices(agent, &lines).last()?;
            let first = lines[i].trim_start().strip_prefix(['›', '»']).unwrap_or_default().trim();
            std::iter::once(first.to_owned()).chain(lines[i + 1..].iter().take(codex_field_len(&lines[i + 1..]).unwrap_or(usize::MAX)).map(|l| l.trim().to_owned())).collect()
        }
        Agent::Antigravity => {
            let (top, bottom, true) = agy_input_box(&lines)? else { return None };
            lines[top + 1..bottom]
                .iter()
                .enumerate()
                .map(|(n, l)| {
                    let l = l.trim();
                    if n == 0 { l.strip_prefix('>').unwrap_or(l).trim().to_owned() } else { l.to_owned() }
                })
                .collect()
        }
    };
    let start = rows.iter().position(|r| !r.is_empty()).unwrap_or(rows.len());
    let end = rows.iter().rposition(|r| !r.is_empty()).map_or(start, |e| e + 1);
    Some(rows[start..end.max(start)].join("\n"))
}

/// [`field_empty`], with the field's words read as they are drawn: `unfaint` is the same
/// rows as `screen` with what is drawn faint left out as blanks (`olo_rex_vt`'s
/// `active_bottom_text_unfaint`, one screen read once). Claude Code draws its own hint
/// (`Try "…"`) and its suggestion of a next prompt faint, and a person's words plain
/// (2.1.339, its bytes recorded: `❯\u{a0}ESC[2mTry … ESC[22m`; "abc" typed is drawn plain).
/// So its field is empty where nothing plain is in it, whatever the hint says: a person
/// who types the hint's own words, or the words of a suggestion, has typed something.
/// Codex and Antigravity as [`field_empty`] reads them (how they draw their hints is
/// read in C2).
pub fn field_empty_drawn(agent: Agent, screen: &str, unfaint: &str) -> bool {
    if agent != Agent::Claude {
        return field_empty(agent, screen);
    }
    if !at_prompt(agent, screen) {
        return false;
    }
    let lines: Vec<&str> = screen.split('\n').collect();
    let drawn: Vec<&str> = unfaint.split('\n').collect();
    // (Rows of another screen than `screen`'s: nobody can say.)
    if lines.len() != drawn.len() {
        return false;
    }
    let Some(i) = claude_field_row(&lines) else { return false };
    let rest = lines[i].trim_start();
    let prefix = ["│ >", "│ ❯", "❯"].into_iter().find(|p| rest.starts_with(p)).unwrap_or("");
    let skip = lines[i].chars().count() - rest.chars().count() + prefix.chars().count();
    let plain = |l: &str| l.trim_matches(|c: char| c == '│' || c.is_whitespace()).is_empty();
    let typed: String = drawn[i].chars().skip(skip).collect();
    // (And the field's rows under it, to its lower rule: a draft begun with Shift+Enter
    // has its words there.)
    let rule = |l: &str| l.contains("────") && (l.trim().starts_with('─') || l.trim().ends_with('─') || l.trim().starts_with('╰') || l.trim().starts_with('╭'));
    let below = lines[i + 1..].iter().zip(&drawn[i + 1..]).take_while(|(l, _)| !rule(l)).all(|(_, d)| plain(d));
    plain(&typed) && below
}

/// A question its agent asks that Auto Approve may answer Yes to: one
/// asking leave to go on ("Do you want to proceed?", "Do you want to make
/// this edit to …?", Codex's "Would you like to run the following
/// command?") with its first answer, "1. Yes", chosen.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Ask {
    /// Which question it is: the dialog's text, its digits aside (Claude
    /// Code's "will automatically block this request in 1:50" counts down
    /// under it), so the same question isn't taken for a new one.
    pub key: u64,
    /// The key this same question had before 2026-11-29, when a box that
    /// shows no command of its own had nothing of what it asks about in
    /// its key ([`ApprovalPrompt::key_was`]); the same as [`Self::key`]
    /// for every other question. For a Stop kept across an upgrade: the
    /// key Rex or Terminal saved was made by the build before, so a
    /// question is still the person's where the saved key is either. (It
    /// matches more boxes than `key` does, which only ever holds Auto
    /// Approve back.)
    pub was: u64,
    /// Its question ("Do you want to proceed?").
    pub question: String,
    /// How many answers below the mark its yes for this once stands: 0
    /// where Return says it, as in nearly every question. Claude Code's
    /// read outside the working directories has a kept yes first, under
    /// the mark, and "Yes, but ask again next time" fourth: Down three
    /// times, and Return only once the mark is seen to stand on it.
    pub down: usize,
}

/// The question on `screen` that Auto Approve may answer, if one is: the
/// last line asking "Do you want to …?" or "Would you like to …?", its
/// first answer after it "1. Yes" with the chooser (❯, ›) on it.
/// Antigravity's too: a question ("Run this command?") with its first
/// answer, "> 1. Yes, run command", right under it and "↑/↓ Navigate"
/// under its answers. (Return there is yes for this once: never its
/// "always allow", which are answers 2 and 3.)
/// Not a plan waiting to be approved (Claude Code's "No, keep planning"):
/// that answer is the person's.
pub fn approvable(screen: &str) -> Option<Ask> {
    // (Without its countdown's rows: see [`AutoBlock`].)
    let all: Vec<&str> = screen.lines().collect();
    let (lines, _) = without_auto_block(&all);
    // (Antigravity's chooser is a plain ">", which is also where a
    // message is typed: taken for a chooser only on a screen that has
    // its line of keys.)
    let navigated = screen.contains("↑/↓ Navigate");
    let marks: &[char] = if navigated { &['❯', '›', '>'] } else { &['❯', '›'] };
    let q = lines.iter().enumerate().rposition(|(i, l)| {
        let t = l.trim().to_lowercase();
        let first_under = || lines[i + 1..].iter().find(|l| !l.trim().is_empty()).is_some_and(|l| l.trim().strip_prefix('>').is_some_and(|rest| rest.trim_start().starts_with("1. ")));
        // ("Allow this read outside the working directories?": Claude Code, 2.1.33x.)
        t.ends_with('?') && (t.starts_with("do you want to ") || t.starts_with("would you like to ") || t.starts_with("allow this ") || (navigated && first_under()))
    })?;
    let rest = &lines[q + 1..];
    // Its first answer (Codex shows the command between): "1. …", chosen.
    let at = rest.iter().position(|l| l.trim().trim_start_matches(marks).trim_start().starts_with("1. "))?;
    // (Its own: no other question between; but for the reason Codex gives
    // for a command, which it's told to put as a question, "Reason: Do you
    // want to …?": Auto Approve never answered Codex.)
    if rest[..at].iter().zip(reason_rows(&rest[..at])).any(|(l, reason)| !reason && l.trim().ends_with('?')) {
        return None;
    }
    if rest.iter().any(|l| l.to_lowercase().contains("keep planning")) {
        return None;
    }
    // Its answers, each with whether the mark stands on it: "N. …"
    // lines, a line under one that isn't numbered being the rest of it.
    let mut answers: Vec<(bool, String)> = Vec::new();
    for line in &rest[at..] {
        let t = line.trim();
        let (marked, unmarked) = match marks.iter().find_map(|mark| t.strip_prefix(*mark)) {
            Some(after) => (true, after.trim_start()),
            None => (false, t),
        };
        let numbered = unmarked.split_once(". ").or_else(|| unmarked.split_once(".\t")).filter(|(n, _)| !n.is_empty() && n.len() <= 2 && n.bytes().all(|b| b.is_ascii_digit()));
        match (numbered, answers.last_mut()) {
            (Some((_, label)), _) => answers.push((marked, label.trim().to_owned())),
            // (The line of keys under them, or the end of them.)
            (None, _) if t.is_empty() || t.contains("Esc to cancel") || t.contains("↑/↓") || t.to_lowercase().starts_with("press enter") => break,
            (None, Some(last)) => {
                last.1.push(' ');
                last.1.push_str(t);
            }
            (None, None) => break,
        }
    }
    // The mark stands on one of them: where the agent put it (the
    // first), or on the yes for this once.
    let mut marked = answers.iter().enumerate().filter(|(_, (m, _))| *m).map(|(i, _)| i);
    let (Some(at_mark), None) = (marked.next(), marked.next()) else { return None };
    let once: Vec<usize> = answers.iter().enumerate().filter(|(_, (_, label))| classify_choice_kind(label) == ChoiceKind::Once).map(|(i, _)| i).collect();
    let down = match once[..] {
        // (As ever: the first answer is the yes, and the mark is on it.)
        _ if at_mark == 0 && once.first() == Some(&0) => 0,
        // One yes for this once, further down: the mark where the agent
        // put it (to be moved there), or on it already. Anywhere else,
        // someone moved it: theirs.
        [only] if at_mark == only => 0,
        [only] if at_mark == 0 => only,
        _ => return None,
    };
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    for l in &lines[q.saturating_sub(12)..] {
        // Only its words, the digits of a clock counting down aside: not
        // the marks a program animates as it waits (Claude Code's "●"
        // before the tool call it asks about blinks, so the question
        // never read the same twice: Auto Approve answered only once it
        // stopped, half a minute on).
        l.chars().filter(|c| c.is_alphanumeric()).map(|c| if c.is_ascii_digit() { '#' } else { c }).collect::<String>().hash(&mut h);
    }
    let key = h.finish();
    Some(Ask { key, was: key, question: lines[q].trim().to_owned(), down })
}

/// The permission question an agent asks, whatever its shape, as Auto
/// Approve may answer it (Ben, 2026-11-26, of a read outside the working
/// directories that never counted down: "when it's on it should auto
/// approve everything after a 30s countdown"): any question
/// [`parse_approval`] reads (each agent's, its answers by what they
/// mean), answered with the yes that keeps nothing: the one for this
/// once, wherever it stands; where a question has none, the one for this
/// conversation alone. Never a yes that is kept in settings or switches
/// the agent's mode, and never a plan to choose a mode for (Ben, the same
/// day, of the two left unanswered: "i want folder trust auto approved.
/// plans should not be though").
///
/// A folder to trust is answered too, with its yes ([`trust_ask`]): the
/// agent can't begin without it, and whoever turned Auto Approve on for
/// a pane has said yes to what it does there.
///
/// The mark must stand where the agent put it (the first answer) or on
/// that yes already: anywhere else, someone moved it and it is theirs.
/// [`Ask::down`] says how far below the mark the yes is.
pub fn approvable_for(agent: Agent, screen: &str) -> Option<Ask> {
    // Suppress Auto Approve while a drafted feedback report OR a feedback
    // survey owns foreground input (Astra #16).
    if feedback_draft_in_front(agent, screen) || parse_survey(agent, screen).is_some() || has_strong_survey_fragment(agent, screen) {
        return None;
    }
    if let Some(trust) = parse_folder_trust_for(agent, screen) {
        return trust_ask(&trust);
    }
    let asked = parse_approval(agent, screen)?;
    let of_kind = |kind: ChoiceKind| -> Vec<usize> { asked.choices.iter().filter(|c| c.kind == kind).map(|c| c.index).collect() };
    let (once, session) = (of_kind(ChoiceKind::Once), of_kind(ChoiceKind::AllowSession));
    let yes = match (&once[..], &session[..]) {
        ([only], _) => *only,
        // (More than one reads as a plain yes: the first answer, where it is one, as ever.)
        ([first, ..], _) if *first == 0 => 0,
        ([], [only]) => *only,
        _ => return None,
    };
    let at_mark = asked.selected_index?;
    let down = match at_mark {
        m if m == yes => 0,
        0 => yes,
        _ => return None,
    };
    Some(Ask { key: asked.key, was: asked.key_was, question: asked.question, down })
}

/// Whether `bottom`, the last rows of an agent's screen as they are read
/// (the bottom 30, where its prompt, its dialogs and its state are),
/// holds the lower part of a question whose own line is above them: a
/// chooser's answers ("1. …", the mark on one, or under a chooser's foot,
/// "Esc to cancel"), with no line above its first answer that asks
/// anything. Rows further up are then to be read before the screen is
/// judged (`olo_rex_vt::GhosttyTerminal::active_bottom_text`, as far as
/// the screen goes): two wrapped answers put Claude Code's question 35
/// rows over its footer in a 60-row pane, and the 30 rows read held its
/// answers alone, so Auto Approve never saw it (a code review's 19,
/// 2026-11-27). One pass over the rows and nothing parsed: asked of every
/// reading, it costs that (`the_cost_of_reading_a_box`).
pub fn question_above(agent: Agent, bottom: &str) -> bool {
    let lines = foreground_rows(agent, bottom);
    let answer = |l: &str| {
        let t = l.trim_start().trim_start_matches(['❯', '›', '>']).trim_start();
        t.split_once(". ").is_some_and(|(n, rest)| !n.is_empty() && n.len() <= 2 && n.bytes().all(|b| b.is_ascii_digit()) && !rest.trim().is_empty())
    };
    let marked = |l: &str| {
        let t = l.trim_start();
        t.starts_with(['❯', '›']) || (t.starts_with('>') && agent == Agent::Antigravity)
    };
    let foot = lines.iter().rev().filter(|l| !l.trim().is_empty()).take(6).any(|l| {
        let t = l.trim().to_ascii_lowercase();
        t.starts_with("↑/↓ navigate")
            || t.starts_with("enter to select")
            || t.starts_with("tab to amend")
            || t.contains("enter to confirm")
            || (agent != Agent::Antigravity && t.starts_with("esc to cancel"))
    });
    // (A chooser's foot with no answer in sight: the rows read are the
    // rest of a last answer that wraps further than they go. Round 1.)
    let Some(first) = lines.iter().position(|l| answer(l)) else { return foot };
    let chooser = foot || lines[first..].iter().any(|l| answer(l) && marked(l));
    if !chooser {
        return false;
    }
    // (Its first answer out of sight: the question is further up.)
    let number = |l: &str| l.trim_start().trim_start_matches(['❯', '›', '>']).trim_start().split_once(". ").and_then(|(n, _)| n.parse::<u32>().ok());
    if number(lines[first]) != Some(1) {
        return true;
    }
    // (A question of its own above it. For Claude Code and Codex, a box's
    // own question, on one row or wrapped onto two: never a line that
    // only ends with "?", a wrapped reason's or a path's (round 2: the read
    // stopped short of the real one). Antigravity's chooser asks anything.)
    if agent == Agent::Antigravity {
        return !lines[..first].iter().any(|l| {
            let t = l.trim();
            t.ends_with('?') && !t.starts_with("Reason:")
        });
    }
    box_question_at(&lines[..first]).is_none()
}

/// A folder an agent asks to trust before it begins, as Auto Approve
/// answers it: with its yes ("Yes, I trust this folder"; Codex's "Yes,
/// continue"; "Yes, add it" for a folder added), wherever it stands.
/// Claude Code puts the mark on "No, exit" above it, Antigravity on the
/// yes (both read from the programs, 2026-11-26). As for any question:
/// a mark must be seen, on the first answer or on the yes; anywhere
/// else it was moved, and is theirs.
fn trust_ask(trust: &FolderTrustPrompt) -> Option<Ask> {
    use std::hash::{Hash, Hasher};
    // (Never one read in part: what its yes trusts may be in the rows cut off.)
    if !trust.marked || !trust.whole {
        return None;
    }
    // (A yes that trusts a repository besides the folder is the person's: its
    // root may be anybody's, and its settings can run commands. Only where the
    // repository is the folder itself is it the folder's own yes.)
    if trust.repository.as_ref().is_some_and(|root| root.is_empty() || Some(root) != trust.folder.as_ref()) {
        return None;
    }
    let down = match trust.selected_index {
        at if at == trust.trust_index => 0,
        0 => trust.trust_index,
        _ => return None,
    };
    let mut h = std::collections::hash_map::DefaultHasher::new();
    ("trust", &trust.folder, trust.is_add_dir).hash(&mut h);
    let key = h.finish();
    Some(Ask { key, was: key, question: trust.question.clone(), down })
}

/// What the screen shows, for telling a change: its text with the
/// clocks that count by themselves taken out (Codex's "Pursuing goal
/// (17h 52m)", whose time goes on every minute whatever it's doing: Ben,
/// 2026-11-06).
pub fn fingerprint(screen: &str) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    for line in screen.lines() {
        match line.find("Pursuing goal (") {
            Some(at) => {
                let rest = &line[at + "Pursuing goal (".len()..];
                let after = rest.find(')').map_or("", |e| &rest[e + 1..]);
                (&line[..at], after).hash(&mut h);
            }
            None => line.hash(&mut h),
        }
    }
    h.finish()
}

/// A feedback survey an agent draws over its own last lines, which
/// takes a digit as its answer (Claude Code's "How is Claude doing this
/// session? … 1: Bad 2: Fine 3: Good 0: Dismiss"; Antigravity's "How's
/// the CLI experience so far? … [1] Good [2] Fine [3] Bad [0] Skip").
/// Never a question for whoever looks after the agent: it once hid a
/// permission prompt under it for 25 minutes, and a message beginning
/// with a digit would answer it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Survey {
    pub question: String,
    /// The key that sets it aside without answering it.
    pub dismiss: &'static str,
}

/// The feedback survey showing on an agent's screen, if one is: its
/// question and its choices as the agent draws them, on two lines one
/// after the other at the screen's foot, each from its line's start. (A
/// message that quotes the survey in its prose isn't one.)
pub fn parse_survey(agent: Agent, screen: &str) -> Option<Survey> {
    let lines: Vec<&str> = screen.lines().collect();
    if agent == Agent::Antigravity {
        return parse_agy_survey(&lines).map(|(_, survey)| survey);
    }
    let (asks, first, last) = match agent {
        Agent::Claude => ("How is Claude doing this session?", "1: Bad", "0: Dismiss"),
        Agent::Antigravity | Agent::Codex => return None,
    };
    let input_spans = ruled_input_box_spans(&lines);
    let foot: Vec<&str> = lines.iter().enumerate().rev().filter(|(i, l)| !l.trim().is_empty() && !line_in_spans(*i, &input_spans)).take(12).map(|(_, l)| *l).collect();
    foot.windows(2).find_map(|pair| {
        // (`pair`: a line and the one above it, the foot being read upwards.)
        let choices = pair[0].split_whitespace().collect::<Vec<_>>().join(" ");
        let question = pair[1].trim().trim_start_matches(['●', '•', '*']).trim();
        (choices.starts_with(first) && choices.ends_with(last) && question.starts_with(asks)).then(|| Survey { question: question.to_owned(), dismiss: "0" })
    })
}

/// Antigravity's feedback survey at the foot of `lines`, replacing its input box:
/// `How's the CLI experience so far? Help us improve:` directly above
/// `[1] Good  [2] Fine  [3] Bad  [0] Skip`, followed by nothing or Antigravity's
/// own rules/footer chrome. The index marks the first row of the question.
/// Returns `None` whenever Antigravity's ruled input box
/// is on screen (an answer quoting those lines above its prompt, or a draft holding
/// them, is never a live survey).
fn parse_agy_survey(lines: &[&str]) -> Option<(usize, Survey)> {
    if agy_input_box(lines).is_some() {
        return None;
    }
    agy_survey_tail(agy_trailing_task_box(lines).map_or(lines, |(task_top, _)| &lines[..task_top]))
}

// Match the survey itself without looking for another input box.
fn agy_survey_tail(scan_lines: &[&str]) -> Option<(usize, Survey)> {
    fn strip_box(line: &str) -> &str {
        let t = line.trim();
        t.strip_prefix('│').and_then(|rest| rest.strip_suffix('│')).map_or(t, str::trim)
    }
    let norm = |s: &str| s.split_whitespace().collect::<Vec<_>>().join(" ");
    let non_empty: Vec<_> = scan_lines.iter().copied().enumerate().filter(|(_, l)| !l.trim().is_empty()).collect();
    let end = non_empty.len();
    let (mut footer_rows, mut border_rows) = (0usize, 0usize);
    let mut choices_idx = None;
    for i in (0..end).rev() {
        let (_, line) = non_empty[i];
        if norm(strip_box(line)) == "[1] Good [2] Fine [3] Bad [0] Skip" {
            choices_idx = Some(i);
            break;
        }
        if !agy_footer(line) && !agy_work_hint(line) {
            return None;
        }
        if drawn_only(line) {
            border_rows += 1;
            if border_rows > 2 {
                return None;
            }
        } else {
            footer_rows += 1;
            if footer_rows > 2 {
                return None;
            }
        }
    }
    let idx = choices_idx?;
    if idx == 0 {
        return None;
    }
    let is_question = |q: &str| q == "How's the CLI experience so far? Help us improve:" || q == "How's the CLI experience so far?";
    let q1 = strip_box(non_empty[idx - 1].1);
    // Never strip bullet or quote prefixes (`●`, `•`, `*`, `>`, `"`, `'`, `` ` ``): an
    // assistant message quoting the survey's question line must never match.
    let q1_norm = norm(q1);
    if is_question(&q1_norm) {
        return Some((non_empty[idx - 1].0, Survey { question: q1_norm, dismiss: "0" }));
    }
    // Narrow-pane wrap of the exact question across two consecutive lines directly above choices.
    if idx >= 2 && !q1.starts_with(['●', '•', '*', '>', '"', '\'', '`']) {
        let q2 = strip_box(non_empty[idx - 2].1);
        if !q2.starts_with(['●', '•', '*', '>', '"', '\'', '`']) {
            let joined = norm(&format!("{q2} {q1}"));
            if is_question(&joined) {
                return Some((non_empty[idx - 2].0, Survey { question: joined, dismiss: "0" }));
            }
        }
    }
    None
}

/// True when the screen's foot contains independent survey evidence outside
/// ruled input boxes (the survey question line, a full `1: Bad` / `[1] Good`
/// choice, `1: Bad ... 2:`, or `0: Dismiss` / `[0] Skip` — never an isolated
/// `1:` or `[1]` in ordinary output). Safe for claiming foreground ownership
/// from idle (Astra #20).
pub fn has_strong_survey_fragment(agent: Agent, screen: &str) -> bool {
    let (asks, first, second, last) = match agent {
        Agent::Claude => ("How is Claude doing this session?", "1: Bad", "2:", "0: Dismiss"),
        Agent::Antigravity => ("How's the CLI experience so far?", "[1] Good", "[2]", "[0] Skip"),
        Agent::Codex => return false,
    };
    let lines = foreground_rows(agent, screen);
    let input_spans = ruled_input_box_spans(&lines);
    let mut seen = 0usize;
    for (i, line) in lines.iter().enumerate().rev() {
        if line.trim().is_empty() {
            continue;
        }
        seen += 1;
        if seen > 12 {
            break;
        }
        if line_in_spans(i, &input_spans) {
            continue;
        }
        let q = line.trim().trim_start_matches(['●', '•', '*']).trim();
        let c = line.split_whitespace().collect::<Vec<_>>().join(" ");
        if q.starts_with(asks) || c == first || (c.starts_with(first) && c.contains(second)) || c.ends_with(last) {
            return true;
        }
    }
    false
}

/// True when the screen's foot contains either line of a feedback survey or a
/// short half-drawn choices prefix (`1:`, `0:`, `[1]`, `[0]`) outside ruled
/// input boxes: preserves an active dismissal claim / `Submitted` state so a
/// partial repaint never rearms a survey whose `0` was already pressed.
pub fn has_survey_fragment(agent: Agent, screen: &str) -> bool {
    if has_strong_survey_fragment(agent, screen) {
        return true;
    }
    let (first, last, min_prefix) = match agent {
        Agent::Claude => ("1: Bad", "0: Dismiss", 2usize),
        Agent::Antigravity => ("[1] Good", "[0] Skip", 3usize),
        Agent::Codex => return false,
    };
    let lines = foreground_rows(agent, screen);
    let input_spans = ruled_input_box_spans(&lines);
    let mut seen = 0usize;
    for (i, line) in lines.iter().enumerate().rev() {
        if line.trim().is_empty() {
            continue;
        }
        seen += 1;
        if seen > 12 {
            break;
        }
        if line_in_spans(i, &input_spans) {
            continue;
        }
        let c = line.split_whitespace().collect::<Vec<_>>().join(" ");
        if c.len() >= min_prefix && (first.starts_with(&c) || last.starts_with(&c)) {
            return true;
        }
    }
    false
}

/// Claude Code's offer to send a feedback report it has drafted: one
/// line of three keys, "1 to review · 2 to send · 0 to dismiss", the
/// last thing above its field. Not a survey and never set aside for
/// anyone: the ShiftUp lead's item 48 (2026-11-27), with Ben's rule
/// there: "no feedback report is ever sent, and nothing answers that box
/// by itself". While it shows, a message beginning "2 …" would send the
/// report, so nothing is typed into that screen and whoever looks after
/// the agent is told. Its line as drawn, if it shows: the three keys in
/// their order and nothing else on the line, at the screen's foot. (Read
/// from the words the lead quoted, not yet from a capture of the box:
/// where it is drawn otherwise it isn't seen, which is today's state.)
pub fn feedback_draft(agent: Agent, screen: &str) -> Option<String> {
    feedback_draft_at(agent, screen).map(|(_, keys)| keys)
}

/// The drafted feedback report's box stands in front of whatever else
/// `screen` shows: no question is asked under its line of keys, so a
/// question still on the screen above it (a permission's, a folder's
/// trust) is not what a Return would answer. Nobody says yes through
/// it: [`approvable_for`], the agents service's reading of a screen.
/// (A code review, 2026-11-27: "With `ls` allowed … `approve` writes
/// Return into the foreground draft.")
pub fn feedback_draft_in_front(agent: Agent, screen: &str) -> bool {
    let Some((at, _)) = feedback_draft_at(agent, screen) else { return false };
    let below = screen.lines().skip(at).collect::<Vec<_>>().join("\n");
    parse_folder_trust(&below).is_none() && parse_approval(agent, &below).is_none()
}

/// [`feedback_draft`], and the line its keys are on.
fn feedback_draft_at(agent: Agent, screen: &str) -> Option<(usize, String)> {
    if agent != Agent::Claude {
        return None;
    }
    // (The last thing above its field: the line under it, blanks aside,
    // is the rule over the field, or the field itself. The same words
    // printed in what it wrote, a bullet's line or a line of a list
    // further up, are not the box: taken for it, every message to a
    // healthy agent was refused, and the `0` it was told to press was
    // typed into its field. A code review, 2026-11-27.)
    let lines: Vec<&str> = screen.lines().collect();
    let rule = |l: &str| l.trim().chars().filter(|c| *c == '─').count() >= 20;
    let field = |l: &str| {
        let t = l.trim_start();
        t.starts_with('❯') || t.starts_with("│ >") || t.starts_with("╭")
    };
    let from = lines.len().saturating_sub(40);
    (from..lines.len()).rev().find_map(|i| {
        let words = lines[i].split_whitespace().collect::<Vec<_>>().join(" ");
        let keys = words.trim_start_matches(['│', ' ']).trim_end_matches(['│', ' ']);
        let rest = keys.strip_prefix("1 to review")?.strip_suffix("0 to dismiss")?;
        // (Between them: the middle key and what divides the three, nothing more.)
        let middle = rest.trim_matches(|c: char| !c.is_alphanumeric());
        let over_the_field = lines[i + 1..].iter().find(|l| !l.trim().is_empty()).is_some_and(|l| rule(l) || field(l));
        (middle == "2 to send" && over_the_field).then(|| (i, keys.to_owned()))
    })
}

/// Semantic kind of a choice in a tool approval dialog.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ChoiceKind {
    /// Approve this single invocation only ("1. Yes", "1. Yes, proceed", "1. Yes, run command").
    Once,
    /// Allow for the rest of this session/conversation/project without persisting globally.
    AllowSession,
    /// Persist allowance / "don't ask again" across future turns or sessions.
    DontAskAgain,
    /// Switch the agent's execution/permission mode (e.g. "switch to auto mode").
    SwitchMode,
    /// Deny / cancel this once ("No", "No, cancel", "No, and tell ...",
    /// "No, and ask again next time").
    No,
    /// A no that is kept ("No, and block reads", "No, and don't ask
    /// again"): it refuses the like from now on, as `DontAskAgain`
    /// allows it. Never what "no, this once" means.
    NoAlways,
    /// Any other choice.
    Other,
}

impl ChoiceKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Once => "once",
            Self::AllowSession => "allow_session",
            Self::DontAskAgain => "dont_ask_again",
            Self::SwitchMode => "switch_mode",
            Self::No => "no",
            Self::NoAlways => "no_always",
            Self::Other => "other",
        }
    }
}

/// One parsed option inside an approval chooser.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApprovalChoice {
    /// 0-based position in the displayed list.
    pub index: usize,
    /// Leading item number (`1`, `2`, …) if shown.
    pub number: Option<u32>,
    /// Cleaned label text (without leading cursor mark or item number).
    pub label: String,
    /// True if the cursor mark (`❯`, `›`, `>`) currently rests on this choice.
    pub selected: bool,
    /// Semantic kind of the choice so callers can pick `"once"` or `"no"` safely by meaning.
    pub kind: ChoiceKind,
}

/// Structured details of a live tool-approval dialog on screen.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApprovalPrompt {
    pub key: u64,
    /// [`Self::key`] as it was made before 2026-11-29: of the box's parsed
    /// parts alone, without what a box that shows no command of its own
    /// asks about. Equal to `key` wherever the box has a command. Only for
    /// knowing again a key that a build before saved ([`Ask::was`]); two
    /// boxes may share it.
    pub key_was: u64,
    pub question: String,
    pub tool: Option<String>,
    pub command: Option<String>,
    /// Set when the terminal folded long output (e.g. agy's `"⋯ 28 lines hidden"`).
    pub folded_lines: Option<usize>,
    pub choices: Vec<ApprovalChoice>,
    pub selected_index: Option<usize>,
    /// How long its CLI says it will wait before it refuses the box by
    /// itself, in seconds, as this reading shows it ([`auto_block`]:
    /// Claude Code's "will automatically block this request in 1:50").
    /// Never a part of what the box is ([`Self::key`], its command, its
    /// choices): it counts down every second.
    pub auto_block_secs: Option<u32>,
    /// Whether the box shows the whole of its command: not folded
    /// ([`Self::folded_lines`]), not cut with an ellipsis, and not left
    /// hanging on its last row by an operator that needs more (`&&`, `||`,
    /// `|`, a line's `\`). The one word for whatever allows a box by what
    /// it reads of it (a list, `--approve-all-but`): a command the box
    /// shows part of is nobody's to allow unread (a code review's 3,
    /// 2026-11-27: `cargo test &&` on one row, `cargo fmt` on the next,
    /// once read as the first alone). True of a box with no command.
    pub command_whole: bool,
}

/// Whether `command`, as a box shows it, is all of it: not cut with an
/// ellipsis and not hanging on an operator at its end ([`ApprovalPrompt::command_whole`]).
fn shows_whole(command: Option<&str>, folded: Option<usize>) -> bool {
    if folded.is_some() {
        return false;
    }
    let Some(command) = command else { return true };
    let last = command.lines().rev().map(str::trim_end).find(|l| !l.trim().is_empty()).unwrap_or_default();
    !(last.ends_with('…') || last.ends_with("...") || last.ends_with("&&") || last.ends_with("||") || last.ends_with('|') || last.ends_with('\\'))
}

/// Claude Code's word on a box it will refuse by itself where nobody
/// answers ("⚠ Claude Code will automatically block this request in
/// 1:50, to avoid holding up an unattended session": Claude Code 2.1.33x,
/// as Ben's screenshot of 2026-11-09 has it), redrawn every second as it
/// counts down: the rows it takes (a narrow pane wraps the one sentence
/// onto two or three) and the seconds it says are left. Never a part of
/// what the box is: a box is its call and its choices, and a countdown
/// that wrapped into its command, or stood right under its last answer,
/// made it another box each second (the ShiftUp lead, 2026-11-26, item
/// 29: "`approve copyweb no` aborted ('approval dialog changed during
/// navigation') on a box whose countdown line is redrawn every second").
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AutoBlock {
    /// Its first row of the screen's lines, and the row after its last.
    pub start: usize,
    pub end: usize,
    /// What it says is left, in seconds ("in 1:50": 110), where it says.
    pub secs_left: Option<u32>,
}

/// Seconds a countdown's clock says: "1:50", "0:05", "1:02:03", "45s",
/// "2m", "1m30s" (a comma or a full stop after it aside).
fn clock_secs(word: &str) -> Option<u32> {
    let w = word.trim_end_matches([',', '.', ';', ')']).trim_start_matches('(');
    if w.is_empty() {
        return None;
    }
    if w.contains(':') {
        let parts: Vec<&str> = w.split(':').collect();
        if parts.len() > 3 || parts.iter().any(|p| p.is_empty() || p.len() > 3 || !p.bytes().all(|b| b.is_ascii_digit())) || parts[1..].iter().any(|p| p.len() != 2) {
            return None;
        }
        return parts.iter().try_fold(0u32, |acc, p| acc.checked_mul(60)?.checked_add(p.parse::<u32>().ok()?));
    }
    // "45s", "2m", "1m30s", "1h".
    let (mut total, mut num, mut any) = (0u32, String::new(), false);
    for c in w.chars() {
        match c {
            '0'..='9' => num.push(c),
            'h' | 'm' | 's' if !num.is_empty() => {
                let n: u32 = num.parse().ok()?;
                total = total.checked_add(n.checked_mul(match c {
                    'h' => 3600,
                    'm' => 60,
                    _ => 1,
                })?)?;
                num.clear();
                any = true;
            }
            _ => return None,
        }
    }
    (any && num.is_empty()).then_some(total)
}

/// The countdowns on `lines` ([`AutoBlock`]), top to bottom: a run of
/// rows, each of the sentence's own words and nothing else (or its
/// clock), whose words joined say "automatically block". Only as many
/// rows as the one sentence takes: back to its start ("⚠", "Claude
/// Code will") where the row holding its verb doesn't begin it, on to
/// its end ("session") where that row doesn't end it.
fn auto_blocks(lines: &[&str]) -> Vec<AutoBlock> {
    const WORDS: &[&str] = &["⚠", "⚠️", "claude", "code", "will", "automatically", "block", "this", "request", "in", "to", "avoid", "holding", "up", "an", "unattended", "session"];
    let words_of = |l: &str| -> Vec<String> { l.split_whitespace().map(|w| w.trim_end_matches([',', '.', ';']).to_lowercase()).filter(|w| !w.is_empty()).collect() };
    let its_own = |l: &str| {
        let ws = words_of(l);
        !ws.is_empty() && ws.iter().all(|w| WORDS.contains(&w.as_str()) || clock_secs(w).is_some())
    };
    let begins = |l: &str| words_of(l).first().is_some_and(|w| matches!(w.as_str(), "⚠" | "⚠️" | "claude"));
    let ends = |l: &str| words_of(l).last().is_some_and(|w| w == "session");
    let mut out: Vec<AutoBlock> = Vec::new();
    let mut i = 0;
    while i < lines.len() {
        // (Its verb, on one row or across two: "will automatically" /
        // "block this request in 1:50".)
        let here = words_of(lines[i]);
        let says = |ws: &[String]| ws.windows(2).any(|p| p[0] == "automatically" && p[1] == "block");
        let verb_end = if !its_own(lines[i]) {
            None
        } else if says(&here) {
            Some(i + 1)
        } else if here.last().is_some_and(|w| w == "automatically") && lines.get(i + 1).is_some_and(|n| its_own(n) && words_of(n).first().is_some_and(|w| w == "block")) {
            Some(i + 2)
        } else {
            None
        };
        let Some(mut end) = verb_end else {
            i += 1;
            continue;
        };
        // (Its rows, however many the pane wraps it onto: a narrow one puts
        // a word a row, and the sentence has eighteen, its sign and its
        // clock among them. Bounded by the sentence's own words, so a run
        // of them can't be followed into a command — and the whole check
        // below is what says it is the sentence.)
        const ROWS: usize = 24;
        let mut start = i;
        // Back to its start, three rows at most.
        while !begins(lines[start]) && start > 0 && i - start < 3 && its_own(lines[start - 1]) {
            start -= 1;
        }
        // On to its end, however many rows that takes.
        while !ends(lines[end - 1]) && end < lines.len() && end - start < ROWS && its_own(lines[end]) {
            end += 1;
        }
        let joined: Vec<String> = lines[start..end].iter().flat_map(|l| words_of(l)).collect();
        // (Its own sentence, whole, in its own order, from its warning sign
        // to its end: "⚠ Claude Code will automatically block this request
        // in 1:50, to avoid holding up an unattended session". Rows that
        // only say some of it, a line of a command among them, are the
        // command's: Astra, rounds 1 and 2.)
        let words: Vec<&str> = joined.iter().map(String::as_str).collect();
        let words = match words.first() {
            Some(&("⚠" | "⚠️")) => &words[1..],
            _ => &words[..],
        };
        const BEGINS: [&str; 8] = ["claude", "code", "will", "automatically", "block", "this", "request", "in"];
        const ENDS: [&str; 7] = ["to", "avoid", "holding", "up", "an", "unattended", "session"];
        let whole = words.len() == BEGINS.len() + 1 + ENDS.len() && words[..BEGINS.len()] == BEGINS && words[BEGINS.len() + 1..] == ENDS;
        let Some(secs_left) = whole.then(|| clock_secs(words[BEGINS.len()])).flatten() else {
            i += 1;
            continue;
        };
        out.push(AutoBlock { start, end, secs_left: Some(secs_left) });
        i = end;
    }
    out
}

/// Where the box asking now begins among `lines`, and the column its own
/// words stand at: the rule over its question (its last question: "Do
/// you want to …?", "Would you like to …?", "Allow …?"), or, with none, 24
/// rows above it, as `parse_approval` reads its head; and that question's
/// indent. None where no such question stands.
fn box_top(lines: &[&str]) -> Option<(usize, usize)> {
    let (q, _) = box_question_at(lines)?;
    let ruled = lines[..q].iter().rposition(|l| {
        let t = l.trim();
        t.chars().count() >= 8 && t.chars().all(|c| c == '─')
    });
    Some((ruled.unwrap_or(q.saturating_sub(24)), indent_of(lines[q])))
}

/// Whether `q` is a question an approval box asks in its CLI's own words:
/// "Do you want to …?", "Would you like to …?", "Run this command?",
/// "Allow …?".
fn is_box_question(q: &str) -> bool {
    let t = q.trim().to_ascii_lowercase();
    t.ends_with('?') && (t.starts_with("do you want to ") || t.starts_with("would you like to ") || t.starts_with("run this command") || t.starts_with("allow "))
}

/// The last box question among `lines`, on one row or wrapped onto two
/// ("Do you want to make this edit to" / "path/to/file.rs?", as
/// `parse_approval` reads it): the rows it begins and ends on. Round 2: one
/// wrapped was no box's question here, and its countdown stayed in it.
fn box_question_at(lines: &[&str]) -> Option<(usize, usize)> {
    lines.iter().enumerate().rev().find_map(|(i, l)| {
        let t = l.trim();
        if !t.ends_with('?') {
            return None;
        }
        if is_box_question(t) {
            return Some((i, i));
        }
        let (pi, prev) = lines[..i].iter().enumerate().rev().find(|(_, pl)| !pl.trim().is_empty())?;
        is_box_question(&format!("{} {t}", prev.trim())).then_some((pi, i))
    })
}

/// The rows of `lines` from `top` on that a box's dashed fences (`╌╌╌╌`,
/// in pairs) hold its command between: nothing in them is the box's own
/// words, a countdown least of all (Neon, round 2).
fn fenced(lines: &[&str], top: usize) -> Vec<bool> {
    let fence = |l: &str| {
        let t = l.trim();
        t.chars().count() >= 8 && t.chars().all(|c| c == '╌')
    };
    let mut inside = vec![false; lines.len()];
    let mut open = None;
    for (i, l) in lines.iter().enumerate().skip(top) {
        if fence(l) {
            match open.take() {
                Some(from) => (from + 1..i).for_each(|r| inside[r] = true),
                None => open = Some(i),
            }
        }
    }
    inside
}

/// A row's indent: the whitespace it begins with, in characters.
fn indent_of(line: &str) -> usize {
    line.chars().take_while(|c| c.is_whitespace()).count()
}

/// The countdown Claude Code shows on a box it will refuse by itself
/// ([`AutoBlock`]), the last on `screen`: where it stands among the
/// screen's lines and the seconds it says are left.
pub fn auto_block(screen: &str) -> Option<AutoBlock> {
    let lines: Vec<&str> = screen.lines().collect();
    auto_blocks(&lines).pop()
}

/// `lines` without the rows of the countdown of the box asking now
/// ([`auto_blocks`], within [`box_top`] and after, at the column of the
/// box's own words), and the seconds it says are left. One left higher on
/// the screen, of a box before, is no part of this one, its clock least of
/// all; and a line of a command that says the same words, further in, is
/// the command's (Neon and Astra, round 1).
fn without_auto_block<'a>(lines: &[&'a str]) -> (Vec<&'a str>, Option<u32>) {
    let Some((top, column)) = box_top(lines) else { return (lines.to_vec(), None) };
    let fenced = fenced(lines, top);
    let found: Vec<AutoBlock> =
        auto_blocks(lines).into_iter().filter(|b| b.start >= top && lines[b.start..b.end].iter().all(|l| indent_of(l) <= column) && !(b.start..b.end).any(|r| fenced[r])).collect();
    if found.is_empty() {
        return (lines.to_vec(), None);
    }
    let secs = found.last().and_then(|b| b.secs_left);
    let kept = lines.iter().enumerate().filter(|(i, _)| !found.iter().any(|b| (b.start..b.end).contains(i))).map(|(_, l)| *l).collect();
    (kept, secs)
}

/// Startup folder-trust safety dialog (Claude Code workspace/`--add-dir` trust or Codex directory trust).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FolderTrustPrompt {
    pub folder: Option<String>,
    /// True when Claude Code is asking about a secondary `--add-dir` directory rather than the primary workspace.
    pub is_add_dir: bool,
    /// 0-based index of the currently highlighted choice (`❯` / `›`).
    pub selected_index: usize,
    /// 0-based index of `"Yes, I trust this folder"` / `"Yes, add it"` / `"Yes, continue"`.
    pub trust_index: usize,
    /// True when the cursor is already on the trust choice.
    pub selected_trust: bool,
    /// Its question was read: false in a terminal too short for the dialog's head, where
    /// its choices and foot alone stand (and its folder, and what else its yes trusts, are
    /// unread). Only a whole one is ever Auto Approve's ([`trust_ask`]).
    pub whole: bool,
    /// A mark was seen on one of its choices (without one,
    /// `selected_index` is the first by default and nothing is known of
    /// where Return would land).
    pub marked: bool,
    /// The question as it is said to the person where it counts down
    /// ("Trust /var/tmp/new?").
    pub question: String,
    /// Its choices as the dialog shows them, in order ("No, exit", "Yes, I
    /// trust this folder"): for showing it, its own words.
    pub choices: Vec<String>,
    /// The repository its yes trusts too, where the dialog names one (Claude
    /// Code 2.1.33x: "This folder is part of the repository at: /var/tmp.
    /// Saying yes trusts that whole repository, including anything added
    /// there later, and its settings can run commands."), as it names it;
    /// empty where it says so and its root couldn't be read. A yes to more
    /// than the folder is never Auto Approve's ([`trust_ask`]): on one host
    /// an empty `/var/tmp/.git`, not its account's, made every folder under
    /// `/var/tmp` part of one world-writable "repository" (2026-12-07).
    pub repository: Option<String>,
    /// Its words of what else it trusts, as one line, where it names a
    /// repository: what the person is to read before saying yes.
    pub repository_said: Option<String>,
}

/// Usage or rate-limit notice parsed from an agent's screen footer/status.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UsageInfo {
    pub line: String,
    pub percent: Option<u8>,
    pub limit_reached: bool,
}

/// Normalizes Unicode apostrophes/quotes, strips zero-width characters, and collapses whitespace
/// so choice matching handles typographic punctuation like Claude Code's `don’t ask again` (U+2019).
fn normalize_choice_text(label: &str) -> String {
    let replaced: String = label
        .chars()
        .filter(|c| !matches!(c, '\u{200B}' | '\u{200C}' | '\u{200D}' | '\u{FEFF}' | '\u{00AD}'))
        .map(|c| match c {
            '\u{2018}' | '\u{2019}' | '\u{02BC}' | '\u{2032}' | '`' => '\'',
            '\u{201C}' | '\u{201D}' => '"',
            '\u{00A0}' => ' ',
            other => other.to_ascii_lowercase(),
        })
        .collect();
    replaced.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Strips a single trailing parenthetical shortcut hint such as `(y)`,
/// `(1)`, `(esc)`, `(shift+tab)`: a key and nothing else. Any short
/// word in brackets used to go: "Yes (always)" lost its "(always)" and
/// read as a yes for this once (a code review, 2026-11-27).
fn strip_trailing_shortcut(s: &str) -> &str {
    let t = s.trim();
    if let Some(open) = t.rfind('(')
        && t.ends_with(')')
    {
        let inside = &t[open + 1..t.len() - 1];
        let key = |k: &str| (k.len() == 1 && k.chars().all(|c| c.is_ascii_alphanumeric())) || matches!(k, "esc" | "escape" | "enter" | "return" | "tab" | "space" | "shift" | "ctrl" | "alt" | "cmd");
        if !inside.is_empty() && inside.split('+').all(key) {
            return t[..open].trim_end();
        }
    }
    t
}

/// A choice's label less what it quotes: the spans in quotes taken out
/// ('…', "…", and `…`, which `normalize_choice_text` has made '…'). An
/// apostrophe inside a word ("don't") opens nothing: a quote opens at
/// the label's start or after a space or a bracket, and closes before
/// a space, the end or punctuation. What a label quotes is a command
/// or a path the agent chose, not the CLI's wording, and may say
/// anything.
fn own_words(lower: &str) -> String {
    let chars: Vec<char> = lower.chars().collect();
    let closes = |j: usize, c: char| chars[j] == c && (j + 1 == chars.len() || chars[j + 1].is_whitespace() || matches!(chars[j + 1], ',' | '.' | ';' | ':' | ')' | ']' | '?'));
    let mut out = String::with_capacity(lower.len());
    // (A quote with nothing to close it from here has nothing to close it
    // further on either: not looked for twice, so a label of many
    // unclosed quotes is still read once through.)
    let mut unclosed = [false; 2];
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        let which = usize::from(c == '"');
        let opens = matches!(c, '\'' | '"') && !unclosed[which] && (i == 0 || chars[i - 1].is_whitespace() || matches!(chars[i - 1], '(' | '[' | ':'));
        if opens {
            match (i + 1..chars.len()).find(|&j| closes(j, c)) {
                Some(end) => {
                    out.push(' ');
                    i = end + 1;
                    continue;
                }
                None => unclosed[which] = true,
            }
        }
        out.push(c);
        i += 1;
    }
    out.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// What a choice does, from its label. From the CLI's own words alone
/// (`own_words`): a label quotes the command or the path it would
/// allow, and words in those moved a choice from one kind to another.
/// Antigravity's "always allow in this conversation for commands that
/// start with 'cat settings.json'" read as a grant kept in the
/// settings; Claude Code's "always allow access to" a folder whose
/// name had "this session" in it read as one for this session, which a
/// caller asking for the session alone would then have taken, and it
/// is kept for good (a code review, 2026-11-27). A yes for this once
/// is only ever one of a list of whole labels, quoted words or not.
pub fn classify_choice_kind(label: &str) -> ChoiceKind {
    let whole = normalize_choice_text(label);
    if whole.is_empty() {
        return ChoiceKind::Other;
    }
    // The CLIs' own sentences around what they quote, told by how they
    // begin and end, before anything inside them is read: what a label
    // quotes may have quotes of its own (`python3 -c '` and a script:
    // the outer quote then "closes" at the inner one, and the script's
    // words were read as the CLI's), and a path may hold any words
    // ("this session notes/": a folder kept for the project read as
    // allowed for the session).
    if whole.starts_with("yes, and always allow in this conversation for commands that start with ") {
        return ChoiceKind::AllowSession;
    }
    if whole.starts_with("yes, and always allow for commands that start with ") || (whole.starts_with("yes, and always allow access to ") && whole.ends_with(" from this project")) {
        return ChoiceKind::DontAskAgain;
    }
    let lower = own_words(&whole);
    if lower.contains("switch to auto")
        || lower.contains("auto-accept")
        || lower.contains("auto mode")
        || lower.contains("shift+tab")
        || lower.contains("bypass permission")
        || lower.contains("full-auto")
    {
        return ChoiceKind::SwitchMode;
    }
    // A no that is kept, before anything else a "no" could be taken for.
    let is_no =
        lower == "no" || lower.starts_with("no,") || lower.starts_with("no ") || lower.starts_with("no(") || lower.starts_with("deny") || lower.starts_with("reject") || lower.starts_with("never");
    if is_no
        && (lower.contains("block")
            || lower.contains("don't ask")
            || lower.contains("dont ask")
            || lower.contains("do not ask")
            || lower.contains("always")
            || lower.contains("never")
            || lower.contains("remember"))
    {
        return ChoiceKind::NoAlways;
    }
    if lower.contains("persist to settings")
        || lower.contains("settings.json")
        || lower.contains("keep allowing")
        || lower.contains("don't ask")
        || lower.contains("dont ask")
        || lower.contains("do not ask")
        || lower.contains("remember")
        || lower.contains("all future")
        || lower.contains("for future")
    {
        return ChoiceKind::DontAskAgain;
    }
    // (For this session or conversation only where the CLI says so
    // before it names any path: a path is not in quotes, and its own
    // words are not the CLI's.)
    let head = lower.split(' ').take_while(|word| !word.contains('/') && !word.starts_with('~')).collect::<Vec<_>>().join(" ");
    if lower.contains("always allow") || lower.contains("always approve") || lower.contains("always run") {
        if head.contains("this conversation") || head.contains("this session") {
            return ChoiceKind::AllowSession;
        }
        return ChoiceKind::DontAskAgain;
    }
    if lower.contains("allow all")
        || lower.contains("allow reading")
        || lower.contains("allow edits")
        || lower.contains("during this session")
        || lower.contains("in this session")
        || lower.contains("for this session")
        || lower.contains("this conversation")
        || lower.contains("rest of this session")
        || lower.contains("for commands that start with")
        || lower.contains("for commands in")
    {
        return ChoiceKind::AllowSession;
    }
    if lower == "no" || lower.starts_with("no,") || lower.starts_with("no ") || lower.starts_with("no(") || lower.contains("cancel") || lower.starts_with("deny") || lower.starts_with("reject") {
        return ChoiceKind::No;
    }
    // Strict allowlist for single-use `Once`: NEVER classify unknown `"Yes, and ..."` or
    // standing-permission phrasing as `Once`.
    // (Of the whole label: one that quotes anything is not on the list.)
    let clean = strip_trailing_shortcut(&whole).trim_end_matches('.');
    if matches!(
        clean,
        "yes"
            | "y"
            | "yes, proceed"
            | "yes, continue"
            | "yes, run"
            | "yes, run command"
            | "yes, run this command"
            | "yes, run tool"
            | "yes, run once"
            | "yes, once"
            | "yes, allow once"
            | "yes, allow this once"
            | "yes, approve once"
            | "yes, this time"
            // (Claude Code's read outside the working directories: a yes for this read alone.)
            | "yes, but ask again next time"
            | "yes, and ask again next time"
            | "yes, allow"
            | "yes, allow this"
            | "yes, allow this tool"
            | "yes, allow this command"
            | "allow once"
            | "approve once"
            | "run once"
            | "run command"
            | "proceed"
    ) {
        return ChoiceKind::Once;
    }
    ChoiceKind::Other
}

/// Whether a dialog's `line` speaks of a repository in its words: a path in it (a word with
/// a `/` in it, or a line that is one word, a path's part wrapped onto it) says nothing.
fn speaks_of_a_repository(line: &str) -> bool {
    let words: Vec<&str> = line.split_whitespace().collect();
    words.len() > 1 && words.iter().any(|w| !w.contains('/') && !w.starts_with('~') && w.to_ascii_lowercase().contains("repositor"))
}

/// A dialog's line without the bar Claude Code draws before a path it quotes ("│ /home/…/outer":
/// a long repository root, 2026-12-08), nor the spaces around it. No path begins with one.
fn unquoted(line: &str) -> &str {
    line.trim().trim_start_matches(['│', '┃', '▎', '▌']).trim_start()
}

/// Claude Code's warning before it runs with no permission checks
/// (`--dangerously-skip-permissions`: an agent given Full Permissions).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FullPermissionsWarning {
    /// Its choices as it shows them, in order ("No, exit", "Yes, I accept").
    pub choices: Vec<String>,
    /// 0-based: the choice its mark is on (it starts on "No, exit").
    pub selected_index: usize,
}

/// Claude Code's warning before it runs with no permission checks, where it stands at the
/// foot of `screen` (2.1.339: "WARNING: Claude Code running in Bypass Permissions mode",
/// what that means, then "❯ No, exit" and "Yes, I accept", with no numbers, and "Enter to
/// confirm"). A person's to answer: its yes accepts the responsibility it names, and is
/// kept in the account's settings. Named by its words above its choices, or, in a terminal
/// too short for them, by its choices with its foot right under them. Never one quoted in a
/// draft under its prompt, nor one with a prompt drawn below it (gone by, in its
/// scrollback).
pub fn parse_full_permissions_warning(screen: &str) -> Option<FullPermissionsWarning> {
    let lines: Vec<&str> = screen.lines().collect();
    let input_spans = ruled_input_box_spans(&lines);
    let in_draft = |i: usize| {
        let t = lines[i].trim();
        t.starts_with("│ >") || t.starts_with("│ ❯") || line_in_spans(i, &input_spans)
    };
    let choice = |i: usize| {
        let t = lines[i].trim();
        let (marked, rest) = match t.strip_prefix('❯') {
            Some(rest) => (true, rest.trim_start()),
            None => (false, t),
        };
        (marked, rest.to_owned(), normalize_choice_text(rest))
    };
    // (Its "No, exit" lowest on the screen, "Yes, I accept" just under it.)
    let no = (0..lines.len()).rev().find(|&i| !in_draft(i) && choice(i).2 == "no, exit")?;
    let yes = (no + 1..lines.len().min(no + 3)).find(|&i| !in_draft(i) && choice(i).2 == "yes, i accept")?;
    if input_spans.iter().any(|&(top, _)| top > yes) {
        return None;
    }
    // (Its own words, above its choices within the dialog: never a line far up. Else, its
    // head cut off in a short terminal, its foot right under its choices: in the app's pane
    // at 1.5x its head was above the rows shown, and the warning was read as a nameless
    // question an agent's keys could answer, 2026-12-08.)
    let worded = (no.saturating_sub(16)..no).any(|i| !in_draft(i) && normalize_choice_text(lines[i]).contains("bypass permissions mode"));
    let (no_marked, no_words, _) = choice(no);
    let (yes_marked, yes_words, _) = choice(yes);
    if !(worded || confirm_foot_under(&lines, yes)) || no_marked == yes_marked {
        return None;
    }
    Some(FullPermissionsWarning { choices: vec![no_words, yes_words], selected_index: usize::from(yes_marked) })
}

/// Whether the first row with anything on it under row `last` (a chooser's last choice) is
/// a dialog's foot that says Enter confirms: Claude Code's "Enter to confirm · Esc to
/// cancel", Antigravity's "↑/↓ Navigate · enter Confirm".
fn confirm_foot_under(lines: &[&str], last: usize) -> bool {
    lines[last + 1..].iter().find(|l| !l.trim().is_empty()).is_some_and(|l| {
        let t = normalize_choice_text(l);
        t.starts_with("enter to confirm") || t.contains("enter confirm") || t.starts_with("enter continue")
    })
}

/// Detects Claude Code's startup folder-trust / `--add-dir` trust dialog or Codex's
/// directory-trust safety dialog and reports exact cursor & trust indices.
pub fn parse_folder_trust(screen: &str) -> Option<FolderTrustPrompt> {
    let lines: Vec<&str> = screen.lines().collect();
    parse_folder_trust_rows(&lines)
}

/// Read a folder-trust dialog in the foreground of a known harness.
pub fn parse_folder_trust_for(agent: Agent, screen: &str) -> Option<FolderTrustPrompt> {
    parse_folder_trust_rows(&foreground_rows(agent, screen))
}

fn parse_folder_trust_rows(lines: &[&str]) -> Option<FolderTrustPrompt> {
    let input_spans = ruled_input_box_spans(lines);
    let in_draft_box = |i: usize, trimmed: &str| trimmed.starts_with("│ >") || trimmed.starts_with("│ ❯") || line_in_spans(i, &input_spans);

    // Evaluate trust headers and questions strictly OUTSIDE any ruled chat
    // input box so a multiline pasted draft inside a Claude/Agy input box can
    // never satisfy `asked` or supply choices.
    let outside: Vec<(usize, &str)> = lines.iter().enumerate().filter(|(i, l)| !in_draft_box(*i, l.trim())).map(|(i, l)| (i, *l)).collect();
    let outside_text: String = outside.iter().map(|(_, l)| *l).collect::<Vec<_>>().join("\n");
    let lower = normalize_choice_text(&outside_text);
    let has_add_dir_header = lower.contains("adding a new directory") && (lower.contains("yes, add") || lower.contains("is this a directory you created or one you trust"));
    // (Codex 0.174's: "Folder access", its folder, "Trust this folder? Codex can read, edit,
    // and run files here …", then "› 1. Trust and continue / 2. Back to Agent Command
    // Center" over "enter continue · esc back · ^c quit". Seen, on the mock.)
    let is_codex_access = lower.contains("folder access") && (lower.contains(CODEX_TRUST_YES) || lower.contains(CODEX_TRUST_NO));
    let is_codex_trust = (lower.contains("do you trust the contents of this directory") && lower.contains("yes, continue")) || is_codex_access;
    let is_folder_trust = has_add_dir_header
        || is_codex_trust
        || lower.contains("trust this folder")
        || lower.contains("is this a project you created or one you trust")
        || lower.contains("is this a directory you created or one you trust")
        || lower.contains("do you trust the contents of this project")
        || lower.contains("do you trust the files in this folder");
    // (In a terminal too short for its head, only its choices and foot stand: still the
    // dialog, by them alone below.)
    if !is_folder_trust && !lower.contains("yes, i trust this folder") {
        return None;
    }

    let marks = ['❯', '›', '>'];
    let mut all_choices: Vec<(usize, bool, String)> = Vec::new();
    for &(i, l) in &outside {
        let trimmed = l.trim();
        let (marked, rest) = match marks.iter().find_map(|m| trimmed.strip_prefix(*m)) {
            Some(r) => (true, r.trim_start()),
            None => (false, trimmed),
        };
        let rest_clean = rest.split_once(". ").filter(|(n, _)| !n.is_empty() && n.chars().all(|c| c.is_ascii_digit())).map(|(_, r)| r.trim_start()).unwrap_or(rest);
        if is_canonical_trust_choice(rest_clean, is_codex_trust) {
            all_choices.push((i, marked, rest_clean.to_owned()));
        }
    }
    // Parse strictly a SINGLE contiguous bottom dialog's choices (walk back
    // from the bottom-most canonical choice while adjacent choices are <= 4
    // lines apart and total chooser height <= 8 lines) so echoed historical
    // choices in scrollback are NEVER mixed with the live dialog (Astra #8).
    let last_choice_idx = all_choices.last()?.0;
    if input_spans.iter().any(|&(top, _)| top > last_choice_idx) {
        return None;
    }
    let mut choices: Vec<(usize, bool, String)> = Vec::new();
    let mut prev_idx = last_choice_idx;
    for item in all_choices.into_iter().rev() {
        if prev_idx - item.0 > 4 || last_choice_idx - item.0 > 8 {
            break;
        }
        prev_idx = item.0;
        choices.push(item);
    }
    choices.reverse();

    let trust_index = choices.iter().position(|(_, _, c)| says_yes(c))?;
    let has_no = choices.iter().any(|(_, _, c)| trust_says_no(c));
    let first_choice_idx = choices.first()?.0;
    // Require the trust question/header to belong to this SINGLE bottom dialog
    // (within 40 lines above its first choice, never distant scrollback: Claude
    // Code's dialog for a folder in a repository is 18 lines at 80 columns and
    // more where a narrower terminal wraps it. At 18 its question was cut off
    // at 60, and the dialog read as a question with no answers, 2026-12-08).
    let dialog_window_start = first_choice_idx.saturating_sub(40);
    let dialog_lines: Vec<(usize, &str)> = outside.iter().copied().filter(|(i, _)| *i >= dialog_window_start && *i <= last_choice_idx).collect();
    let dialog_text: String = dialog_lines.iter().map(|(_, l)| *l).collect::<Vec<_>>().join("\n");
    let dialog_lower = normalize_choice_text(&dialog_text);
    let dialog_add_dir_header = dialog_lower.contains("adding a new directory") && (dialog_lower.contains("yes, add") || dialog_lower.contains("is this a directory you created or one you trust"));
    let dialog_codex_access = dialog_lower.contains("folder access") && dialog_lower.contains("trust this folder");
    let dialog_codex_trust = (dialog_lower.contains("do you trust the contents of this directory") && dialog_lower.contains("yes, continue")) || dialog_codex_access;
    let asked = dialog_add_dir_header
        || dialog_codex_trust
        || dialog_lower.contains("is this a project you created or one you trust")
        || dialog_lower.contains("is this a directory you created or one you trust")
        || dialog_lower.contains("do you trust the contents of this project")
        || dialog_lower.contains("do you trust the files in this folder");
    // (Its question cut off above, in a terminal shorter than the dialog (the app's pane at
    // 2x, under its banner, 2026-12-08): its own choices, its yes trusting a folder, and
    // its foot right under them, are the dialog, read less: with no folder, never one the
    // daemon trusts by itself. Unread, it was taken for a nameless question, and an agent's
    // keys could answer it.)
    let pair = |yes: &str, no: &str| choices.iter().any(|(_, _, c)| normalize_choice_text(c).starts_with(yes)) && choices.iter().any(|(_, _, c)| normalize_choice_text(c) == no);
    let cut_short = !asked && (pair("yes, i trust this folder", "no, exit") || pair(CODEX_TRUST_YES, CODEX_TRUST_NO)) && confirm_foot_under(lines, last_choice_idx);
    if !has_no || !(asked || cut_short) {
        return None;
    }
    // Require strictly ONE marked choice inside this bottom dialog (zero marks
    // or ambiguous multiple marks cannot safely identify cursor position).
    let marked_count = choices.iter().filter(|(_, m, _)| *m).count();
    if marked_count != 1 {
        return None;
    }
    // Bind `folder` strictly to this bottom dialog's own header (never reusing
    // an older "Accessing workspace" path from scrollback if the current header
    // has not finished drawing its path!). Read only where its question is: its folder
    // stands above that, and one cut short has neither.
    let mut folder: Option<String> = None;
    for &(i, l) in dialog_lines.iter().filter(|(i, _)| asked && *i < first_choice_idx) {
        let lt = l.to_ascii_lowercase();
        if lt.contains("accessing workspace") || lt.contains("adding a new directory") || (dialog_codex_access && lt.trim() == "folder access") {
            folder = None;
            for (ni, next) in lines.iter().enumerate().skip(i + 1) {
                if ni >= first_choice_idx || in_draft_box(ni, next.trim()) {
                    break;
                }
                let t = unquoted(next);
                if t.is_empty() {
                    continue;
                }
                if t.starts_with('/') || t.starts_with('~') {
                    // (A folder wider than its terminal goes on onto the rows under it, up to
                    // the blank one: read in part, a redraw at another width was another box,
                    // 2026-12-08.)
                    let rest = lines[ni + 1..first_choice_idx].iter().map(|l| unquoted(l)).take_while(|l| !l.is_empty() && !l.contains(char::is_whitespace));
                    folder = Some(std::iter::once(t).chain(rest).collect());
                }
                break;
            }
        } else if dialog_codex_trust && let Some(pos) = lt.find("you are in ") {
            let rest = l[pos + "you are in ".len()..].trim().trim_end_matches('.');
            if rest.starts_with('/') || rest.starts_with('~') {
                folder = Some(rest.to_owned());
            }
        }
    }
    // (The repository its yes trusts too, from this dialog's own lines above its
    // choices: the root after "part of the repository at:", on that row or wrapped
    // onto the rows under it, up to the sentence that says what yes means.)
    let above: Vec<&str> = dialog_lines.iter().filter(|(i, _)| *i < first_choice_idx).map(|(_, l)| unquoted(l)).collect();
    let (repository, repository_said) = match above.iter().position(|l| l.to_ascii_lowercase().contains("part of the repository at")) {
        // (Its compact form, in a terminal too short for the whole dialog (the app's, a banner
        // over it): "Trust the whole repository:", the root on the rows under it, no blank
        // rows. 2026-12-08: unread, the dialog was taken for the folder's alone, and the
        // daemon trusted the whole repository.)
        None => match above.iter().position(|l| {
            let l = l.to_ascii_lowercase();
            l.contains("whole repository") && l.ends_with(':')
        }) {
            Some(at) => {
                let root: String = above[at + 1..].iter().take_while(|l| !l.is_empty()).copied().collect();
                let said = format!("{} {}.", above[at], root);
                let root = if root.starts_with('/') || root.starts_with('~') { root } else { String::new() };
                (Some(root), Some(said))
            }
            // (A dialog that speaks of a repository, in words not read here: one it couldn't
            // name, never the folder's own. Its words, not a path's: a folder named
            // ".../trust-own-repository/work" was taken for one, 2026-12-08, the live suite.)
            None if above.iter().copied().chain(choices.iter().map(|(_, _, c)| c.as_str())).any(speaks_of_a_repository) => (Some(String::new()), None),
            None => (None, None),
        },
        Some(at) => {
            let head = above[at];
            let after = head[head.to_ascii_lowercase().find("repository at").map_or(head.len(), |p| p + "repository at".len())..].trim_start_matches(':').trim();
            let mut root = after.to_owned();
            let mut said = vec![head.to_owned()];
            let mut in_root = true;
            for l in &above[at + 1..] {
                if l.is_empty() {
                    break;
                }
                let says_yes = l.to_ascii_lowercase().starts_with("saying yes");
                // (The root's line ends with no stop on the screen: the words read whole
                // put one there, "at: /var/tmp. Saying yes …".)
                if says_yes
                    && in_root
                    && let Some(last) = said.last_mut()
                    && !last.ends_with(['.', '!', '?', ':'])
                {
                    last.push('.');
                }
                said.push((*l).to_owned());
                in_root &= !says_yes;
                if in_root {
                    root.push_str(l);
                }
            }
            let root = root.trim_end_matches('.').to_owned();
            let root = if root.starts_with('/') || root.starts_with('~') { root } else { String::new() };
            (Some(root), Some(said.join(" ")))
        }
    };
    let has_yes_add = choices.iter().any(|(_, _, c)| normalize_choice_text(c).starts_with("yes, add"));
    let is_add_dir = dialog_add_dir_header || has_yes_add;
    let selected_index = choices.iter().position(|(_, m, _)| *m)?;
    let question = match &folder {
        Some(folder) if is_add_dir => format!("Add and trust {folder}?"),
        Some(folder) => format!("Trust {folder}?"),
        None => "Trust this folder?".to_owned(),
    };
    let choices = choices.into_iter().map(|(_, _, label)| label).collect();
    Some(FolderTrustPrompt { folder, is_add_dir, selected_index, trust_index, selected_trust: selected_index == trust_index, whole: asked, marked: true, question, choices, repository, repository_said })
}

/// Parses a structured tool-approval prompt across Claude Code, Codex, and Antigravity (`agy`).
/// Unlike `approvable()`, returns choices even when the cursor is not on choice 1, and labels
/// each choice semantically (`Once`, `AllowSession`, `DontAskAgain`, `SwitchMode`, `No`, `Other`).
pub fn parse_approval(agent: Agent, screen: &str) -> Option<ApprovalPrompt> {
    let lines = foreground_rows(agent, screen);
    if parse_folder_trust_rows(&lines).is_some() {
        return None;
    }
    parse_tool_approval_rows(agent, &lines)
}

fn parse_tool_approval_rows(agent: Agent, lines: &[&str]) -> Option<ApprovalPrompt> {
    // (Its countdown, where its CLI shows one, is read and set aside
    // first: it is no part of the box, its command, its last answer or
    // its key, which would otherwise change with every second of it.)
    // (Claude Code alone draws the countdown.)
    let (without_countdown, auto_block_secs) = if agent == Agent::Claude { without_auto_block(lines) } else { (Vec::new(), None) };
    let lines = if agent == Agent::Claude { &without_countdown } else { lines };
    let navigated = agent == Agent::Antigravity || lines.iter().any(|line| line.contains("↑/↓ Navigate"));
    let marks: &[char] = if navigated { &['❯', '›', '>'] } else { &['❯', '›'] };
    let parse_numbered = |raw: &str| -> Option<(bool, u32, String)> {
        let t = raw.trim();
        if t.is_empty() {
            return None;
        }
        let (selected, rest) = match marks.iter().find_map(|m| t.strip_prefix(*m)) {
            Some(r) => (true, r.trim_start()),
            None => (false, t),
        };
        let (num_s, label) = rest.split_once(". ")?;
        if num_s.is_empty() || !num_s.chars().all(|c| c.is_ascii_digit()) {
            return None;
        }
        let num = num_s.parse::<u32>().ok()?;
        Some((selected, num, label.trim().to_owned()))
    };
    // The same, with the column its number stands at: a chooser's
    // answers stand in one column, marked or not ("> 1." and "  2.",
    // " ❯ 1." and "   2."), and what a choice quotes of a command does
    // not ("3. Read the log" at the line's start, inside a script an
    // "always allow" choice shows): only a line at the answers' own
    // column is an answer. Before its number: spaces, and one mark at
    // most.
    let numbered_at = |raw: &str| -> Option<(bool, u32, String, usize)> {
        let lead: Vec<char> = raw.chars().take_while(|c| !c.is_ascii_digit()).collect();
        if !lead.iter().all(|c| c.is_whitespace() || marks.contains(c)) || lead.iter().filter(|c| marks.contains(c)).count() > 1 {
            return None;
        }
        let (selected, num, label) = parse_numbered(raw)?;
        Some((selected, num, label, lead.len()))
    };
    // What ends a chooser: the line under its answers.
    let footer_marker = |l: &str| {
        let tl = l.trim().to_ascii_lowercase();
        tl.starts_with("esc to cancel")
            || tl.starts_with("press enter to confirm")
            || tl.starts_with("press enter to continue")
            || tl.starts_with("↑/↓ navigate")
            || tl.starts_with("enter to select")
            || tl.starts_with("tab to amend")
            || tl.starts_with("ctrl+")
    };

    let is_known_question = |q: &str| -> bool {
        let t = q.trim().to_ascii_lowercase();
        t.ends_with('?') && (t.starts_with("do you want to ") || t.starts_with("would you like to ") || t.starts_with("run this command") || t.starts_with("allow "))
    };

    // Match single-line OR 2-line wrapped approval question headers (e.g. long edit file paths).
    let (q_start_idx, q_idx, question_text) = lines.iter().enumerate().rev().find_map(|(i, l)| {
        let trimmed = l.trim();
        if !trimmed.ends_with('?') {
            return None;
        }
        let first_under = || lines[i + 1..].iter().find(|nl| !nl.trim().is_empty()).and_then(|nl| parse_numbered(nl)).is_some_and(|(_, num, _)| num == 1);
        if is_known_question(trimmed) || (navigated && first_under()) {
            return Some((i, i, trimmed.to_owned()));
        }
        // Try joining with the preceding non-empty line for wrapped questions (`Do you want to make this edit to` / `path/to/file.rs?`).
        if let Some((pi, prev)) = lines[..i].iter().enumerate().rev().find(|(_, pl)| !pl.trim().is_empty()) {
            let joined = format!("{} {}", prev.trim(), trimmed);
            if is_known_question(&joined) {
                return Some((pi, i, joined));
            }
        }
        None
    })?;

    // The question found is the last one on the screen. Where an earlier
    // one stands above it with a marked answer between them, the last is
    // one an answer quotes (a transcript of a chooser, in a command an
    // "always allow" answer shows), and the CLI's own cursor is up there,
    // on an answer of the real question: this box would be read as the
    // quoted one, its quoted mark on its quoted Yes, and Return pressed
    // on whatever the real mark stands on. Not read at all. (A code
    // review, 2026-11-27.)
    if let Some(earlier) = lines[..q_start_idx].iter().rposition(|l| is_known_question(l.trim()))
        && lines[earlier + 1..q_start_idx].iter().any(|l| numbered_at(l).is_some_and(|(selected, ..)| selected))
    {
        return None;
    }
    let rest = &lines[q_idx + 1..];
    // Where the chooser ends: its foot, the last such lines read (a run
    // of them: Antigravity draws two). Looked for from the bottom: a
    // line that only looks like one, quoted in an answer's label
    // ("Ctrl+G opens the editor", in a script an answer shows), ended
    // the chooser where it stood, the answers under it and its No lost
    // (a code review, 2026-11-27). Never one above every numbered line:
    // a line of a footerless Codex's command shown above its answers was
    // that foot, and the box had no answers (a code review's 29). Its
    // first run after the last answer is then the foot (below).
    // (The first answer with the mark on it: a line of a command shown
    // above the answers, numbered of its own, is no answer. Neon, round 1.)
    let first_numbered = rest.iter().position(|l| numbered_at(l).is_some_and(|(selected, ..)| selected)).unwrap_or(rest.len());
    // (And no further in than that answer's own column: a row of a label
    // that begins "Ctrl+…", before the last answer, is the label's, and as
    // the foot it cut every answer under it away. Round 2.)
    let marked_col = rest.get(first_numbered).and_then(|l| numbered_at(l)).map(|(.., col)| col);
    let foot_at = |l: &str| footer_marker(l) && marked_col.is_none_or(|c| indent_of(l) <= c);
    let foot = rest.iter().rposition(|l| foot_at(l)).filter(|at| *at > first_numbered).map(|mut at| {
        while let Some(before) = rest[..at].iter().rposition(|l| !l.trim().is_empty()) {
            if before <= first_numbered || !foot_at(rest[before]) {
                break;
            }
            at = before;
        }
        at
    });
    let region = &rest[..foot.unwrap_or(rest.len())];
    // Every numbered line between the question and the foot, with its
    // column; and the one that carries the mark, which says which
    // column the answers stand in. One mark, or the box isn't read: a
    // second marked number is a line an answer quotes (a blockquote,
    // "> 3. …", where `>` is the mark), and which of the two the CLI's
    // own cursor is can't be told. (The mark used to be looked for
    // from a first answer down, and the *last* "1." with a mark under
    // it began the chooser: a list an answer quoted, "1. …" at the
    // answers' column with the mark moved to No, was read as a chooser
    // of that line and No. The same review.)
    let numbered: Vec<(usize, bool, u32, String, usize)> = region.iter().enumerate().filter_map(|(i, l)| numbered_at(l).map(|(selected, num, label, col)| (i, selected, num, label, col))).collect();
    let mut marked = numbered.iter().filter(|n| n.1);
    let (Some(mark), None) = (marked.next(), marked.next()) else { return None };
    let choice_col = mark.4;
    // The answers: the numbered lines at that column, all of them from
    // the question to the foot. They count up from 1 (a number may be
    // left out: Antigravity's 1, 2, 4), each once: a number seen twice
    // or out of order there is a list quoted inside an answer (or in
    // the command shown above them), indented as they are, and which
    // lines are answers can't be told. Not read as a question at all:
    // half its answers would be worse.
    let answers: Vec<&(usize, bool, u32, String, usize)> = numbered.iter().filter(|n| n.4 == choice_col).collect();
    if answers.first().map(|a| a.2) != Some(1) || !answers.windows(2).all(|w| w[1].2 > w[0].2 && w[1].2 <= w[0].2 + 3) {
        return None;
    }
    // The chooser's own foot: the first after its last answer. What is
    // drawn under that (a status row, another shortcut: "ctrl+t to show
    // todos") was the last such line, and was read as the rest of "No"
    // (a code review's 29: "constrain footer candidates to the actual
    // menu").
    let last_answer = answers.last().map_or(0, |a| a.0);
    // A command can itself print a prompt. Keep all the command text
    // and the checks for nested choices above the last answer.
    if agent == Agent::Codex && codex_dialog_ended(&rest[last_answer + 1..]) {
        return None;
    }
    // (No further in than the answers' own column: a row of a last answer's
    // label that begins "Ctrl+…" is the label's, further in. Round 1.)
    let foot = rest[last_answer + 1..].iter().position(|l| footer_marker(l) && indent_of(l) <= choice_col).map(|at| last_answer + 1 + at);
    let region = &rest[..foot.unwrap_or(rest.len())];
    let first_choice_rel = answers[0].0;
    if rest[..first_choice_rel].iter().zip(reason_rows(&rest[..first_choice_rel])).any(|(l, reason)| !reason && l.trim().ends_with('?')) {
        return None;
    }
    if rest.iter().any(|l| l.to_ascii_lowercase().contains("keep planning")) {
        return None;
    }

    // Each answer's label: its line, and what stands under it to the
    // next answer. A label may quote the command it would allow, and a
    // command of several lines is quoted with its line ends, blank
    // lines and numbered lines of its own (at another column) among
    // them: all of it is the label's. (A box whose "always allow"
    // choices quoted `python3 -c '` and a script was read as two
    // choices, its "No" never seen, and `olo agent approve --no` found
    // no "No" to choose: a minder's report, 2026-11-27.) The last
    // answer's goes on as a wrapped label does, to a blank line or a
    // rule (three lines at most where no foot was found). One pass over the rows (each answer once:
    // every line under an answer used to look ahead for the next).
    let is_rule_or_chrome =
        |t: &str| t.starts_with('─') || t.starts_with('╌') || t.starts_with('═') || t.starts_with('━') || t.starts_with('❯') || t.starts_with('›') || t.starts_with("> ") || t.starts_with("? for ");
    let mut choices: Vec<ApprovalChoice> = Vec::with_capacity(answers.len());
    for (index, a) in answers.iter().enumerate() {
        let mut label = a.3.clone();
        let under = region[a.0 + 1..answers.get(index + 1).map_or(region.len(), |next| next.0)].iter().map(|l| l.trim());
        let mut add = |t: &str| {
            label.push(' ');
            label.push_str(t);
        };
        if index + 1 < answers.len() {
            under.filter(|t| !t.is_empty()).for_each(&mut add);
        } else if foot.is_some() {
            // (To the foot, where one was found: a last answer wrapped
            // over more lines than three lost its end, and "Yes, but ask
            // again next time" cut short is no yes for this once.)
            under.take_while(|t| !t.is_empty() && !is_rule_or_chrome(t)).for_each(&mut add);
        } else {
            under.take_while(|t| !t.is_empty() && !is_rule_or_chrome(t)).take(3).for_each(&mut add);
        }
        choices.push(ApprovalChoice { index, number: Some(a.2), kind: classify_choice_kind(&label), label, selected: a.1 });
    }
    if choices.len() < 2 {
        return None;
    }
    // Must actually look like a complete yes/no approval dialog (at least one
    // allow/yes choice AND at least one refusal choice): a partial repaint of a
    // 3-choice prompt showing only `1. Yes` and `2. Yes, don't ask again` before
    // `3. No` draws must never parse as a replacement approval box.
    let has_yes = choices.iter().any(|c| matches!(c.kind, ChoiceKind::Once | ChoiceKind::AllowSession | ChoiceKind::DontAskAgain | ChoiceKind::SwitchMode));
    let has_no = choices.iter().any(|c| matches!(c.kind, ChoiceKind::No | ChoiceKind::NoAlways));
    if !has_yes || !has_no {
        return None;
    }
    // The answer the mark stands on (one, by the above).
    let selected_index = choices.iter().position(|c| c.selected)?;

    // Extract tool name, full command/arguments, and folded-line indicator from the dialog body above `q_start_idx`
    // (and between `q_idx` and `first_choice_rel` for Codex).
    let dialog_start = lines[..q_start_idx]
        .iter()
        .rposition(|l| {
            let t = l.trim();
            t.starts_with("────────") && t.chars().all(|c| c == '─')
        })
        .unwrap_or_else(|| q_start_idx.saturating_sub(24));
    let header_slice = &lines[dialog_start..q_start_idx];
    let between_slice = &rest[..first_choice_rel];

    let mut tool: Option<String> = None;
    let mut cmd_lines: Vec<String> = Vec::new();
    let mut folded_lines: Option<usize> = None;
    // (Codex's box names no tool: none is given it. "Bash" is Claude Code's word, and an
    // approval of Codex's was named so, 2026-12-08: its command after "$ " says what it is.)
    let names_tools = agent != Agent::Codex;

    // A line that says lines are folded away, and how many: the mark
    // (an ellipsis) and its count, alone on their line, "⋯ 28 lines
    // hidden" or, as Antigravity writes it, "⋯ (19 lines hidden)"; the
    // count was read only without the brackets, and a folded command was
    // told as a whole one (seen on two boxes, 2026-11-27). Never words
    // inside a command: `python3 -c 'print("lines hidden")'` is whole.
    let parse_folded = |t: &str| -> Option<usize> {
        let said = t.trim().strip_prefix('⋯').or_else(|| t.trim().strip_prefix('…'))?.trim();
        let said = said.strip_prefix('(').and_then(|s| s.strip_suffix(')')).unwrap_or(said);
        let (count, words) = said.split_once(' ')?;
        matches!(words.trim().to_ascii_lowercase().as_str(), "lines hidden" | "line hidden" | "more lines hidden").then(|| count.parse::<usize>().ok()).flatten()
    };

    // Detect dashed command block (Claude Code 2.1.331: `╌╌╌╌` ... `╌╌╌╌`).
    let is_dash = |l: &str| {
        let t = l.trim();
        t.len() >= 12 && t.chars().all(|c| c == '╌' || c == '─')
    };
    let dash_positions: Vec<usize> = header_slice.iter().enumerate().filter_map(|(i, l)| is_dash(l).then_some(i)).collect();
    if dash_positions.len() >= 2 {
        let a = dash_positions[dash_positions.len() - 2];
        let b = dash_positions[dash_positions.len() - 1];
        for l in &header_slice[a + 1..b] {
            let t = l.trim().trim_start_matches('│').trim();
            if let Some(n) = parse_folded(t) {
                folded_lines = Some(n);
            } else if !t.is_empty() {
                cmd_lines.push(t.to_owned());
            }
        }
    }

    // Check `Requesting permission for:` (Antigravity) and tool headers (`Bash command`, `Edit file`, etc.).
    let mut in_req = false;
    for l in header_slice {
        let t = l.trim();
        if let Some(n) = parse_folded(t) {
            folded_lines = Some(n);
        }
        let tl = t.to_ascii_lowercase();
        if tool.is_none() && names_tools {
            if tl == "bash command" || tl == "command" || tl.starts_with("bash(") {
                tool = Some("Bash".into());
            } else if tl.starts_with("edit file") || tl.starts_with("edit(") {
                tool = Some("Edit".into());
            } else if tl.starts_with("write file") || tl.starts_with("create file") || tl.starts_with("write(") {
                tool = Some("Write".into());
            } else if tl.starts_with("read file") || tl.starts_with("read(") {
                tool = Some("Read".into());
            } else if let Some(after) = t.strip_prefix("● ").and_then(|s| s.split('(').next()) {
                let name = after.trim();
                if !name.is_empty() && name.len() <= 40 && !name.contains(' ') {
                    tool = Some(name.to_owned());
                }
            }
        }
        if tl.starts_with("requesting permission for:") {
            in_req = true;
            let after = t["Requesting permission for:".len()..].trim();
            if !after.is_empty() && cmd_lines.is_empty() {
                cmd_lines.push(after.to_owned());
            }
            continue;
        }
        if in_req && !t.is_empty() && !is_dash(l) && (cmd_lines.is_empty() || parse_folded(t).is_none()) {
            cmd_lines.push(t.to_owned());
        }
    }

    // Codex puts `$ command` between the question and `1. Yes`.
    let reasons = reason_rows(between_slice);
    for (l, in_reason) in between_slice.iter().zip(reasons) {
        let t = l.trim();
        if let Some(n) = parse_folded(t) {
            folded_lines = Some(n);
        }
        if let Some(c) = t.strip_prefix("$ ") {
            if tool.is_none() && names_tools {
                tool = Some("Bash".into());
            }
            cmd_lines.push(c.trim().to_owned());
        } else if !cmd_lines.is_empty() && !t.is_empty() && !t.starts_with("Environment:") && !in_reason {
            cmd_lines.push(t.to_owned());
        }
    }

    // Claude Code older format (no dashed box, indented command directly under `Bash command`).
    // Collect ALL continuation command lines within the dialog header (never
    // stopping at line 1 so multi-line commands with a dangerous second line
    // cannot slip past approval-list matching — Astra #7).
    if cmd_lines.is_empty() {
        let mut saw_tool_hdr = false;
        for l in header_slice {
            let t = l.trim();
            let tl = t.to_ascii_lowercase();
            if tl == "bash command" || tl == "edit file" || tl == "write file" {
                saw_tool_hdr = true;
                cmd_lines.clear();
                continue;
            }
            if !saw_tool_hdr {
                continue;
            }
            if let Some(n) = parse_folded(t) {
                folded_lines = Some(n);
                continue;
            }
            if t.is_empty() || tl.starts_with("tip:") || t.starts_with('⚠') || is_dash(l) {
                continue;
            }
            cmd_lines.push(t.to_owned());
        }
    }

    if tool.is_none() && names_tools {
        let ql = question_text.to_ascii_lowercase();
        if ql.contains("command") {
            tool = Some("Bash".into());
        } else if ql.contains("edit") {
            tool = Some("Edit".into());
        } else if ql.contains("write") || ql.contains("create") {
            tool = Some("Write".into());
        }
    }

    let command = (!cmd_lines.is_empty()).then(|| cmd_lines.join("\n"));

    // (The box's key, its timer's for Auto Approve: what it asks as it was
    // read, word for word and digit for digit, its countdown (taken out
    // before it was read) and its mark (no part of an answer's label) no
    // part of it. Astra, round 3: every digit read as `#`, a box for
    // `main2.rs` in the place of one for `main1.rs` was the same box, and
    // answered at the first one's time.)
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    ("approval", &question_text, &tool, &command, folded_lines).hash(&mut h);
    for c in &choices {
        (&c.label, c.kind).hash(&mut h);
    }
    let key_was = h.finish();
    // (A box that shows no command of its own still asks about something:
    // what its own rows say (a read outside the working directories names
    // its file there, a fetch its address), or, where no rule bounds it,
    // the call drawn over it, "● Bash(touch y)". That is part of what it
    // asks, word for word as the command is. Left out, a box for `rm -rf
    // build` in the place of one for `touch y` was the same box, and Auto
    // Approve answered it at the first one's time: Rex's
    // `a_question_is_answered_when_its_time_comes` said so from the day
    // the key was made of the box's parts alone; found 2026-11-29.)
    if command.is_none() {
        let ruled = |l: &str| {
            let t = l.trim();
            t.starts_with("────────") && t.chars().all(|c| c == '─')
        };
        // (The mark before a call blinks while the agent waits, a dot and
        // then a space: no part of the call. A key that changed with it
        // never came to its time.)
        fn unmarked(l: &str) -> &str {
            let t = l.trim();
            match t.chars().next() {
                Some(c) if !c.is_alphanumeric() && t[c.len_utf8()..].starts_with(' ') => t[c.len_utf8()..].trim_start(),
                _ => t,
            }
        }
        let named = |t: &str| t.split_once('(').is_some_and(|(name, _)| !name.is_empty() && name.len() <= 40 && name.chars().all(|c| c.is_alphanumeric() || c == '_' || c == '-'));
        if header_slice.first().is_some_and(|l| ruled(l)) {
            // Its own rows, under its rule: all it says but what counts
            // down or comes and goes there (its warning of the time left,
            // a tip).
            // (A warning left standing, where its countdown wasn't taken
            // out whole before this: a sentence wrapped onto more rows than
            // `auto_blocks` follows, in a very narrow pane. All of it to
            // the next empty row: its clock is on one of them.)
            let mut warning = false;
            for l in &header_slice[1..] {
                let t = l.trim();
                if t.is_empty() {
                    warning = false;
                    continue;
                }
                warning |= t.starts_with('⚠');
                if warning || t.to_ascii_lowercase().starts_with("tip:") || is_dash(l) {
                    continue;
                }
                t.hash(&mut h);
            }
        } else if let Some(at) = header_slice.iter().rposition(|l| named(unmarked(l))) {
            // The call nearest over it (an earlier call further up is no
            // part of this box), with the rows it wraps onto: to where its
            // brackets close, eight rows at most.
            let mut open = 0i32;
            for (i, l) in header_slice[at..].iter().take(8).enumerate() {
                let t = if i == 0 { unmarked(l) } else { l.trim() };
                t.hash(&mut h);
                open += t.matches('(').count() as i32 - t.matches(')').count() as i32;
                if open <= 0 {
                    break;
                }
            }
        }
    }

    let command_whole = shows_whole(command.as_deref(), folded_lines);
    Some(ApprovalPrompt { key: h.finish(), key_was, question: question_text, tool, command, folded_lines, choices, selected_index: Some(selected_index), auto_block_secs, command_whole })
}

/// Codex 0.177.1 may draw a folder and a title in place of a context meter.
fn codex_footer_parts(line: &str, below_field: bool) -> Option<(&str, &str)> {
    let mut parts = line.split(" · ");
    let first = parts.next()?;
    let folder = |part: &str| part == "~" || part.starts_with("~/") || part.starts_with('/');
    let model_part = if below_field && folder(first) { parts.next()? } else { first };
    let mut words = model_part.split_whitespace();
    let model = words.next()?;
    let effort = words.next().unwrap_or_default();
    if words.next().is_some()
        || !model.contains('-')
        || !model.bytes().all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'.'))
        || !(model.bytes().any(|c| c.is_ascii_digit()) || model.starts_with("codex-"))
    {
        return None;
    }
    let meter = |part: &str| part.contains("% left") || part.contains("% used");
    (below_field && folder(first) || parts.any(|p| meter(p) || below_field && folder(p))).then_some((model, effort))
}

/// The model and effort in Codex's footer, which may change during a run.
/// The effort is empty if the footer shows only the model.
pub fn codex_model_now(screen: &str) -> Option<(String, String)> {
    let lines = foreground_rows(Agent::Codex, screen);
    let field = codex_ruled_field(&lines).map(|(_, bottom)| bottom).or_else(|| lines.iter().rposition(|l| l.starts_with(['›', '»'])));
    let rows = field.map_or(&lines[..], |i| &lines[i + 1..]);
    rows.iter()
        .rev()
        .map(|line| line.trim())
        .filter(|line| !line.is_empty())
        .take(4)
        .find_map(|line| codex_footer_parts(line, field.is_some()))
        .map(|(model, effort)| (model.to_ascii_lowercase(), effort.to_ascii_lowercase()))
}

/// Codex's menu over a response that is slow to come ("Giving this request
/// a little extra thought. If you'd rather not wait, retry with a faster
/// model.": `› 1. Retry with a faster model`, `2. Dismiss and keep
/// waiting`, `3. Learn more`, and "No action is required. Codex will keep
/// waiting, and this menu will close when the response is ready."), as it
/// stands among `rows` (a screen's rows that aren't blank, trimmed): what it
/// says, and what Return would choose. It has none of a chooser's footers
/// and asks no question, so the screen read as at work, and a message sent
/// with its Return chose the answer the mark stood on: "Retry with a faster
/// model", an agent's model changed by a message (ShiftUp's lead,
/// 2026-12-01, BUG-47). A chooser it is: nothing is typed into it.
fn codex_wait_menu(rows: &[&str]) -> Option<String> {
    let bottom = &rows[rows.len().saturating_sub(12)..];
    let numbered = |row: &str| -> Option<(bool, u32, String)> {
        let marked = row.starts_with('›');
        let (n, label) = row.trim_start_matches('›').trim_start().split_once(". ")?;
        Some((marked, n.parse().ok().filter(|_| n.len() <= 2)?, label.trim().to_owned()))
    };
    let first = bottom.iter().position(|row| numbered(row).is_some_and(|(_, n, _)| n == 1))?;
    let choices: Vec<(bool, u32, String)> = bottom[first..].iter().map_while(|row| numbered(row)).collect();
    // Its own: an answer that keeps waiting among at least two, the mark on one.
    let (_, _, marked) = choices.iter().find(|(marked, _, _)| *marked)?;
    if choices.len() < 2 || !choices.iter().any(|(_, _, label)| label.to_ascii_lowercase().contains("keep waiting")) {
        return None;
    }
    let says = first.checked_sub(1).map(|at| bottom[at]).filter(|row| !row.starts_with(['›', '•'])).unwrap_or("Codex offers a faster model while it waits");
    Some(format!("{says} [no answer is needed: Codex keeps waiting. Return would choose \"{marked}\"]"))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CodexFasterModelPicker {
    /// The PTY has drawn the numbered list. Wait for the rest before pressing a key.
    Drawing,
    /// Every word and the selection mark are visible.
    Complete,
}

/// Codex 0.177.1's faster-model picker at the foot of its active screen.
pub fn codex_faster_model_picker(screen: &str) -> Option<CodexFasterModelPicker> {
    const PICKER: &str = concat!(
        "Giving this request a little extra thought If you'd rather not wait, retry with a faster model. It may be less capable of handling complex requests. ",
        "1. Retry with a faster model 2. Dismiss and keep waiting 3. Learn more ",
        "No action is required. Codex will keep waiting, and this menu will close when the response is ready.",
    );
    let start = screen.rfind("Giving this request")?;
    if !screen[..start].rsplit('\n').next()?.trim().is_empty() {
        return None;
    }
    let mut marks = 0;
    let mut choices = Vec::new();
    let mut text = String::new();
    for line in foreground_rows(Agent::Codex, &screen[start..]).into_iter().map(str::trim).filter(|line| !line.is_empty()) {
        let row = if let Some(choice) = line.strip_prefix('›') {
            marks += 1;
            choice.trim_start()
        } else {
            line
        };
        if let Some((number @ ("1" | "2" | "3"), _)) = row.split_once(". ") {
            choices.push(number);
        } else if row != line {
            return None;
        }
        if !text.is_empty() {
            text.push(' ');
        }
        text.push_str(row);
    }
    match (marks, choices.as_slice()) {
        (1, ["1", "2", "3"]) if text == PICKER => Some(CodexFasterModelPicker::Complete),
        (1, ["1", "2"] | ["1", "2", "3"]) if PICKER.starts_with(&text) => Some(CodexFasterModelPicker::Drawing),
        _ => None,
    }
}

/// The questions a Codex asks while its turn goes on (0.172's
/// `request_user_input_async`: it works on and keeps them "pending"),
/// as its screen has them, in either of two shapes (drawn here as its
/// own tests draw them, `tui/src/chatwidget/tests/questions_tests.rs`
/// at `rust-v0.172.0`):
///
/// ```text
/// • Working (12s • esc to interrupt)        • Queued follow-up inputs
///                                             ↳ queued
/// • Queued follow-up inputs
///   ? 2 questions · 15s                       1 of 2
///     shift+← to answer
///                                             Which way?
/// › Ask Codex to do anything
///                                             › 1. Left
///                                               2. Other
///
///                                             enter submit   ⌃] skip   ⇧→ main prompt   ⇧← next question
/// ```
///
/// Folded under its queue (left), over its field, with the key that
/// opens them; or one open in its editor (right), which stands where the
/// field was. Folded, the screen read as at work and nothing more: its
/// status line is still over them, and nobody was told a question
/// waited (the ShiftUp lead, 2026-12-02: two questions of a builder's
/// stood ten minutes while `olo agent status` said `working`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CodexQuestions {
    /// How many wait, as the screen says: the folded row's count, an
    /// open one's "1 of 2", else the one.
    pub waiting: usize,
    /// The countdown beside the folded count, only while visible.
    /// Codex leaves the question in place when these seconds run out.
    pub seconds: Option<u32>,
    /// The one open in Codex's editor, in its own words; None while they
    /// are folded under its queue.
    pub open: Option<String>,
    /// Folded: the key that opens them, as Codex draws it ("shift+←").
    pub key: Option<String>,
}

impl CodexQuestions {
    /// Codex replaces the editor's key hints with this line when a
    /// shortcut would submit a choice that was only partly visible.
    pub const CLIPPED: &str = "Scroll to read the entire option";

    /// In a line, for whoever is told. Never with the seconds Codex
    /// counts down beside the folded count: whoever is told of each
    /// question once would be told of a new one each second.
    pub fn describe(&self) -> String {
        match (&self.open, &self.key) {
            (Some(asked), _) if self.waiting > 1 => format!("{asked} [one of {} questions Codex asks while it works]", self.waiting),
            (Some(asked), _) => format!("{asked} [a question Codex asks while it works]"),
            (None, key) => {
                let many = if self.waiting == 1 { "1 question waits".to_owned() } else { format!("{} questions wait", self.waiting) };
                // (The key by the name `olo agent send --key` takes, where it is the one Codex comes with.)
                let opens = match key.as_deref() {
                    Some("shift+←" | "⇧←") | None => "Shift+Left opens them".to_owned(),
                    Some(key) => format!("{key} opens them"),
                };
                format!("{many} under Codex’s queue while it works [not shown until opened: {opens}, and each is then answered in turn]")
            }
        }
    }
}

/// Until when Codex holds a message sent to it while it works: its
/// screen lists what it holds over its field, under one of three heads
/// (`tui/src/bottom_pane/pending_input_preview.rs` at `rust-v0.172.0`):
///
/// ```text
/// • Messages to be submitted after next tool call (press esc to interrupt and send immediately)
///   ↳ told while it ran a command
///
/// • Messages to be submitted at end of turn
///   ↳ told during a review
///
/// • Queued follow-up inputs
///   ↳ queued by its window
///
/// › Ask Codex to do anything
/// ```
///
/// Told "delivered" for all three, whoever sent a message couldn't know
/// it would wait for the turn's end, which for an agent at work on a
/// long task is hours (Ben, 2026-12-02: "when messages get sent to a
/// codex agent it currently queues them and doesn't send until the agent
/// stops doing anything which sometimes cna be hours").
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CodexHolds {
    /// Taken into its turn when the step it is on ends: a command it
    /// runs, an answer it is writing.
    UntilStep,
    /// Not read until its turn ends: a turn that takes nothing in (a
    /// review, a compaction), or held back by its window (the queue).
    UntilTurnEnds,
}

/// Visit Codex's pending input lists above the composer's top rule,
/// bottom first. Each slice starts with the first arrow and keeps the
/// indentation of wrapped rows. Return the rows above the lists.
pub fn codex_pending_lists<'a>(mut above: &'a [&'a str], mut visit: impl FnMut(CodexHolds, &'a [&'a str])) -> &'a [&'a str] {
    const AFTER: &str = "• Messages to be submitted after next tool call";
    const STEER: &str = "• Messages to be submitted after next tool call (press esc to interrupt and send immediately)";
    loop {
        let mut end = above.len();
        while end > 0 && above[end - 1].trim().is_empty() {
            end -= 1;
        }
        let edit = end > 0 && above[end - 1].trim() == "shift+← edit last queued message";
        if edit {
            end -= 1;
        }
        let mut first = end;
        // Codex can leave a blank row before an indented ellipsis.
        while first > 0 && (above[first - 1].starts_with("  ↳ ") || above[first - 1].starts_with("    ") || above[first - 1].trim().is_empty()) {
            first -= 1;
        }
        if first == end || !above[first].starts_with("  ↳ ") {
            return above;
        }
        // At 80 columns Codex wraps "immediately)" onto a second row.
        let mut head = first;
        while head > 0 && above[head - 1].starts_with("  ") {
            head -= 1;
        }
        if head == 0 || !above[head - 1].starts_with("• ") {
            return above;
        }
        head -= 1;
        let heading = |text: &str| above[head..first].iter().flat_map(|row| row.split_whitespace()).eq(text.split_whitespace());
        let how = if heading("• Queued follow-up inputs") || heading("• Messages to be submitted at end of turn") {
            CodexHolds::UntilTurnEnds
        } else if !edit && (heading(STEER) || heading(AFTER)) {
            CodexHolds::UntilStep
        } else {
            return above;
        };
        visit(how, &above[first..end]);
        above = &above[..head];
    }
}

/// Where Codex's screen lists `message` among what it holds
/// ([`CodexHolds`]): under which head the line that begins as the
/// message does stands (the last such, where an earlier message began
/// the same way). None where it lists it nowhere: taken already, or
/// begun a turn of its own.
pub fn codex_holds(screen: &str, message: &str) -> Option<CodexHolds> {
    let words = |s: &str| s.split_whitespace().collect::<Vec<_>>().join(" ");
    let first = words(message.lines().find(|l| !l.trim().is_empty())?);
    let (mut head, mut found) = (None, None);
    for line in screen.lines().map(str::trim_end) {
        if line.starts_with("• Messages to be submitted after next tool call") {
            head = Some(CodexHolds::UntilStep);
        } else if line == "• Messages to be submitted at end of turn" || line == "• Queued follow-up inputs" {
            head = Some(CodexHolds::UntilTurnEnds);
        } else if line.starts_with('•') || line.starts_with(['›', '»']) {
            head = None;
        } else if let (Some(head), Some(listed)) = (head, line.strip_prefix("  ↳ ")) {
            // (A long first line is listed as far as the screen is wide;
            // a short one whole. Twelve characters at least of a long
            // one: a word isn't taken for another message's start.)
            let listed = words(listed);
            if listed == first || (listed.chars().count() >= 12 && first.starts_with(&listed)) {
                found = Some(head);
            }
        }
    }
    found
}

/// The local Codex composer can be empty before it will take a steer.
/// Only the preview attached to the last ruled field says where an
/// entry went. Its headings and the sender line can wrap independently.
#[derive(Debug, Default)]
pub struct CodexDelivery {
    pub held: Option<CodexHolds>,
    pub progress: bool,
    pub running_after: Option<String>,
    pub echoed: bool,
    pub completed: usize,
    pub finished: bool,
}

pub fn codex_delivery(screen: &str, id: &str) -> CodexDelivery {
    let rows: Vec<_> = screen.lines().map(str::trim_end).collect();
    let Some((top, _)) = codex_ruled_field(&rows) else { return CodexDelivery::default() };
    let mut above = &rows[..top];
    let mut seen = CodexDelivery::default();
    let marker = format!(";id{id}]");
    // Match the whole id, including its closing bracket. A preview can
    // cut two messages from the same sender at the same word.
    let names = |lines: &[&str]| {
        if id.is_empty() {
            return false;
        }
        let words = lines.iter().flat_map(|line| line.split_whitespace()).collect::<String>();
        let header = words.trim_start_matches(['↳', '›', '»']);
        (header.starts_with("[Messagefrom") || header.starts_with("[OloAgentArmada")) && header.split_inclusive(']').next().is_some_and(|h| h.ends_with(&marker))
    };
    above = codex_pending_lists(above, |kind, mut rest| {
        while !rest.is_empty() {
            let next = rest[1..].iter().position(|l| l.starts_with("  ↳ ")).map_or(rest.len(), |i| i + 1);
            if names(&rest[..next]) {
                seen.held = Some(kind);
            }
            rest = &rest[next..];
        }
    });

    let echo = above.iter().rposition(|l| l.starts_with(['›', '»']));
    if let Some(pos) = echo {
        // The rules can precede a message in the same paste. Look only
        // in the last user echo and stop at the first unindented answer.
        let user_end = above[pos + 1..].iter().position(|l| !l.is_empty() && !l.starts_with(' ')).map_or(above.len(), |n| pos + 1 + n);
        let user = &above[pos..user_end];
        seen.echoed = names(user) || user.windows(2).enumerate().any(|(i, pair)| pair[0].is_empty() && pair[1].trim_start().starts_with('[') && names(&user[i + 1..]));
        // With no transcript, a tool that Codex ran after this particular
        // input also proves acceptance. A Working clock alone cannot.
        seen.progress = seen.echoed && above[user_end..].iter().any(|row| row.starts_with("• Ran ") || row.starts_with("• Explored") || row.starts_with("• Called "));
    }
    // The first lines of a long brief can scroll away. Keep the end
    // immediately before the tool for the sender to compare. A clock
    // alone appears before the first input has been accepted.
    let mut bottom = above.iter().rposition(|line| !line.is_empty());
    if let Some(i) = bottom
        && above[i].trim_start().starts_with("Tip:")
    {
        bottom = above[..i].iter().rposition(|line| !line.is_empty());
    }
    let working = bottom.filter(|&i| codex_status(above[i]) || codex_unmarked_status(above[i]));
    seen.progress &= working.is_some();
    if let Some(i) = working
        && let Some(tool) = above[..i].iter().rposition(|line| !line.is_empty())
        && let Some(details) = above[tool].strip_prefix("    ▸ ")
    {
        let command = details.split_once(" tool calls · ").filter(|(count, _)| count.parse::<usize>().is_ok()).map_or(details, |(_, command)| command);
        if command.starts_with("Running ") || command.starts_with("Ran ") {
            let start = echo.unwrap_or(0).min(tool);
            seen.running_after = Some(above[start..tool].join("").trim_start_matches(['›', '»']).to_owned());
        }
    }
    // Short turns can finish between looks. A reply bullet, warning
    // or reflow of an older answer cannot stand in for a turn boundary.
    for (index, row) in above.iter().enumerate() {
        let elapsed = row.strip_prefix("  Worked for ").and_then(|rest| rest.split(" • ").next());
        if elapsed.is_some_and(|s| s == "<1s" || codex_clock(s)) || row.starts_with("■ ") {
            seen.completed += 1;
            seen.finished = working.is_none() && seen.held.is_none() && echo.is_none_or(|start| index > start);
        }
    }
    seen
}

/// Codex's questions asked while it works ([`CodexQuestions`]), if its
/// screen has them: folded under the last "• Queued follow-up inputs"
/// with its field under them, or one open with the editor's own foot as
/// the screen's last line.
pub fn codex_questions(screen: &str) -> Option<CodexQuestions> {
    if !screen.contains("• Queued follow-up inputs") {
        return None;
    }
    let lines: Vec<&str> = screen.lines().map(str::trim_end).collect();
    let head = lines.iter().rposition(|l| *l == "• Queued follow-up inputs")?;
    let under = &lines[head + 1..];
    // (What is queued, a line or more each: "  ↳ words", and what they go on with, set in further.)
    let queued = |l: &str| l.is_empty() || l.starts_with("  ↳") || l.starts_with("    ");
    let set_in_two = |l: &str| l.starts_with("  ") && !l[2..].starts_with(' ');
    // A transcript can quote a whole queue, including its prompt.
    // Only the last prompt can have a question waiting above it.
    let field = under.iter().rposition(|l| l.starts_with(['›', '»']));
    if let Some(field) = field {
        // Folded: the count and the key, the two last lines over the field.
        let top = codex_ruled_field(under).filter(|(top, _)| top + 1 == field).map_or(field, |(top, _)| top);
        let rows: Vec<&str> = under[..top].iter().copied().filter(|l| !l.is_empty()).collect();
        let [.., count, hint] = rows.as_slice() else { return None };
        if !rows[..rows.len() - 2].iter().all(|l| queued(l)) {
            return None;
        }
        let (n, noun) = count.strip_prefix("  ? ")?.split_once(' ')?;
        let (noun, seconds) = match noun.split_once(" · ") {
            Some((noun, duration)) => (noun, Some(duration.strip_suffix('s')?.parse().ok()?)),
            None => (noun, None),
        };
        let waiting = n.parse::<usize>().ok().filter(|n| *n > 0 && ((*n == 1) == (noun == "question")) && matches!(noun, "question" | "questions"))?;
        let key = hint.strip_prefix("    ")?.strip_suffix(" to answer")?.trim();
        return (!key.is_empty() && !key.contains("  ")).then(|| CodexQuestions { waiting, seconds, open: None, key: Some(key.to_owned()) });
    }
    // Open: the editor's foot ends the screen, its hints three spaces
    // apart (two lines of them where the screen is narrow): how to send
    // or skip the answer, and where its keys lead from here.
    let rows: Vec<(usize, &str)> = under.iter().copied().enumerate().filter(|(_, l)| !l.is_empty()).collect();
    let foot: Vec<&str> = rows.iter().rev().take(2).flat_map(|(_, l)| l.split("   ")).map(str::trim).collect();
    let hint = |labels: &[&str]| foot.iter().any(|tip| labels.iter().any(|label| tip.strip_suffix(label).is_some_and(|key| key.ends_with(' ') && !key.trim().is_empty() && !key.trim().contains(' '))));
    let clipped = rows.last().is_some_and(|(_, l)| l.trim() == CodexQuestions::CLIPPED)
        && under.iter().any(|l| l.strip_prefix("  › ").is_some_and(numbered_choice_text));
    if !clipped && (!hint(&["submit", "skip"]) || !hint(&["main prompt", "prev question", "next question", "queued messages"])) {
        return None;
    }
    // Its words: the first lines set in by two under what is queued and
    // "1 of 2", up to the gap before its answers.
    let mut at = rows.iter().map(|(i, _)| *i).find(|i| !queued(under[*i]))?;
    let mut waiting = 1;
    if let Some((_, of)) = under[at].trim().split_once(" of ").filter(|(i, of)| set_in_two(under[at]) && [i, of].iter().all(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))) {
        waiting = of.parse().ok().filter(|n| *n > 0)?;
        at = (at + 1..under.len()).find(|i| !under[*i].is_empty())?;
    }
    let asked: Vec<&str> = under[at..].iter().take_while(|l| set_in_two(l) && !l.starts_with("  › ")).map(|l| l.trim()).collect();
    (!asked.is_empty()).then(|| CodexQuestions { waiting, seconds: None, open: Some(asked.join(" ")), key: None })
}

/// Detects whether a genuine interactive question / non-approval chooser is active on screen
/// (never fires on transient `"esc to cancel"`, idle prompt lines, or prose mentioning `"enter to confirm"`).
pub fn parse_question(agent: Agent, screen: &str) -> Option<String> {
    let lines = foreground_rows(agent, screen);
    if let Some(trust) = parse_folder_trust_rows(&lines) {
        return Some(match trust.folder {
            Some(f) => format!("Trust folder {f}?"),
            None => "Trust this folder?".into(),
        });
    }
    // (Codex's questions asked while it works, before anything is read
    // into their answers: one that may be answered "Yes" is no box of
    // leave, whole or half drawn.)
    if agent == Agent::Codex
        && let Some(asked) = codex_questions(screen)
    {
        return Some(asked.describe());
    }
    if parse_tool_approval_rows(agent, &lines).is_some() || approval_fragment_in(agent, &lines) {
        return None;
    }
    let lines = if agent == Agent::Codex {
        if codex_rate_limit_switch(screen).is_some() {
            return None;
        }
        codex_chooser_rows(&lines)
    } else {
        &lines
    };
    let non_empty: Vec<&str> = lines.iter().map(|l| l.trim()).filter(|l| !l.is_empty()).collect();
    if agent == Agent::Codex
        && let Some(menu) = codex_wait_menu(&non_empty)
    {
        return Some(menu);
    }
    let bottom8 = non_empty[non_empty.len().saturating_sub(8)..].join("\n").to_ascii_lowercase();
    let navigated = bottom8.contains("↑/↓ navigate");
    let has_chooser_footer = navigated || bottom8.contains("enter to select") || bottom8.contains("enter to confirm") || bottom8.contains("press enter to continue");
    if !has_chooser_footer {
        return None;
    }
    // Evaluate prompt lines against the WHOLE screen and exclude them so Claude's own `❯`
    // prompt never counts as a chooser cursor mark.
    let prompt_idxs = prompt_line_indices(agent, lines);
    let dialog_top = lines.len().saturating_sub(18);
    let has_mark = lines.iter().enumerate().skip(dialog_top).any(|(i, l)| {
        if prompt_idxs.contains(&i) {
            return false;
        }
        let t = if agent == Agent::Codex { *l } else { l.trim_start() };
        t.starts_with('❯') || t.starts_with('›') || (navigated && t.starts_with("> "))
    });
    if !has_mark {
        return None;
    }
    lines[dialog_top..].iter().rev().map(|l| l.trim()).find(|l| l.ends_with('?')).map(str::to_owned).or_else(|| Some("waiting for choice".into()))
}

/// What an agent that says it failed has on its screen of why: the
/// last line among its last sixty that names an error of its model's
/// service ("API Error: 529 …", as Claude Code writes it, whatever it
/// stands in: a retry's count, a tool's result), without its bullet.
/// For the *words* of a failure the agent has itself declared, where
/// nothing else has them: the service gave its last line on the screen
/// as the error, which was the last thing it had been doing (the
/// ShiftUp lead's item 49, 2026-11-27: "every Claude child's turn ended
/// as `error` with its last working sentence as the error's text").
/// Never what makes a screen a failure: that is [`parse_api_error`]'s,
/// which is strict about where such a line may stand.
pub fn error_line(screen: &str) -> Option<String> {
    // (Of this turn: no further up than the person's last message, as
    // it is drawn. And a line that *is* the error, not one that speaks
    // of it: what a tool printed, "the fixture expects API Error: 401",
    // is not why the turn failed. A code review, 2026-11-27.)
    let said = |l: &str| {
        let t = l.trim_start();
        ['❯', '›'].iter().any(|m| t.strip_prefix(*m).is_some_and(|rest| !rest.trim().is_empty())) || t.strip_prefix("> ").is_some_and(|rest| !rest.trim().is_empty())
    };
    screen.lines().rev().filter(|l| !l.trim().is_empty()).take(60).take_while(|l| !said(l)).find_map(|l| {
        let words = l.trim().trim_start_matches(['●', '•', '⎿', '└', '│', '*', ' ']).trim();
        words.get(..9).is_some_and(|head| head.eq_ignore_ascii_case("api error")).then(|| words.to_owned())
    })
}

/// Detects an API / stream mid-response error that ended the CURRENT turn without a normal Stop hook
/// (e.g. Claude Code's `"API Error: Connection lost mid-response"` or Codex's `"■ ..."`).
/// Stops scanning at prior turn boundaries so a stale error from an earlier turn never poisons
/// a later healthy turn.
pub fn parse_api_error(agent: Agent, screen: &str) -> Option<String> {
    if classify(agent, screen) == State::Working {
        return None;
    }
    let lines = foreground_rows(agent, screen);
    let prompt_idxs = prompt_line_indices(agent, &lines);
    let mut seen_non_chrome = 0usize;
    for (idx, raw) in lines.iter().enumerate().rev() {
        let line = raw.trim();
        if line.is_empty() {
            continue;
        }
        // Skip horizontal rules & prompt input box / footer chrome.
        if line.chars().all(|c| matches!(c, '─' | '╌' | '═' | '━' | '╭' | '╮' | '╰' | '╯')) {
            continue;
        }
        // If we cross back to a non-empty user turn line (`› ...`, `❯ ...`, `> ...`) that is NOT
        // the live empty prompt box / placeholder, any error above it belonged to an earlier turn!
        let is_user_turn_line = (line.starts_with(['❯', '›', '»']) || line.starts_with("> ")) && {
            let body = line.trim_start_matches(['❯', '›', '»', '>', ' ', '\u{a0}']).trim();
            let bl = body.to_ascii_lowercase();
            !body.is_empty() && !bl.starts_with("ask ") && !bl.starts_with("try \"") && !bl.starts_with("accept-edits mode") && !bl.starts_with("auto mode") && !bl.starts_with("plan mode")
        };
        if is_user_turn_line {
            break;
        }
        if prompt_idxs.contains(&idx) {
            continue;
        }
        let low_raw = line.to_ascii_lowercase();
        if low_raw.contains("? for shortcuts") || low_raw.contains("← for agents") || low_raw.contains("shift+tab to cycle") || low_raw.starts_with("gpt-") {
            continue;
        }
        // Codex's turn-completion summary or a non-error assistant reply means the current turn succeeded!
        if agent == Agent::Codex && (low_raw.contains("worked for ") || (line.starts_with("• ") && !low_raw.contains("error") && !low_raw.contains("failed") && !low_raw.contains("interrupted"))) {
            break;
        }
        seen_non_chrome += 1;
        if seen_non_chrome > 12 {
            break;
        }
        if let Some(after_sq) = line.strip_prefix("■ ").map(str::trim).filter(|s| !s.is_empty()) {
            // Skip Codex's expected user-denial notice ("Conversation interrupted - tell the model what to do differently")
            // if a turn isn't failed; wait: when an API/stream error actually happens, Codex prints "■ stream disconnected" / "■ unexpected status".
            // Keep real errors (including stream/API failures), and still report genuine unrecovered interrupts only when it's the current turn's tail!
            return Some(after_sq.to_owned());
        }
        let l = line.trim_start_matches(['⎿', '●', '•', '✗', '✕', '⚠', ' ']).trim();
        let low = l.to_ascii_lowercase();
        if l.starts_with(['>', '❯', '›', '»', '+', '-']) {
            continue;
        }
        if low.starts_with("api error:")
            || low.starts_with("api error (")
            || low.contains("connection lost mid-response")
            || low.contains("stream disconnected")
            || low.contains("overloaded_error")
            || (low.starts_with("error:") && low.contains("timed out"))
        {
            return Some(l.to_owned());
        }
    }
    None
}

/// Parses usage percentage and rate-limit banners from an agent's live screen footer/status bar.
pub fn parse_usage(screen: &str) -> Option<UsageInfo> {
    parse_usage_in(screen.lines().rev())
}

pub fn parse_usage_for(agent: Agent, screen: &str) -> Option<UsageInfo> {
    parse_usage_in(foreground_rows(agent, screen).into_iter().rev())
}

fn parse_usage_in<'a>(rows: impl Iterator<Item = &'a str>) -> Option<UsageInfo> {
    for line in rows.map(str::trim).filter(|l| !l.is_empty()).take(6) {
        let low = line.to_ascii_lowercase();
        let is_limit_hit = low.contains("you've hit your limit")
            || low.contains("hit your usage limit")
            || low.contains("usage limit reached")
            || low.contains("rate limit reached")
            || low.contains("weekly limit reached")
            || low.contains("session limit reached")
            || low.contains("out of extra usage");
        let is_usage_pct =
            (low.contains("you've used ") || low.contains("used ")) && low.contains('%') && (low.contains("limit") || low.contains("weekly") || low.contains("session") || low.contains("quota"));
        if is_limit_hit || is_usage_pct {
            let percent = line.split('%').next().and_then(|before| before.rsplit(|c: char| !c.is_ascii_digit()).next()).and_then(|d| d.parse::<u8>().ok()).filter(|&n| n <= 100);
            let limit_reached = is_limit_hit || percent == Some(100);
            return Some(UsageInfo { line: line.to_owned(), percent, limit_reached });
        }
    }
    None
}

/// Which of `lines` are Codex's reason for a command: its "Reason: …" row
/// and the rows it wraps onto, to the next blank row (or the command, or
/// "Environment:"). A reason is prose, often a question, and in a pane
/// narrower than it the row it ends on doesn't begin "Reason:": that row
/// was taken for a second question in the box, so the box was no approval
/// at all — `approve` refused it and nobody was told what stood there
/// (ShiftUp's lead, 2026-12-01: four reviewers on one for seven minutes).
fn reason_rows<S: AsRef<str>>(lines: &[S]) -> Vec<bool> {
    let mut within = false;
    lines
        .iter()
        .map(|l| {
            let t = l.as_ref().trim();
            if t.starts_with("Reason:") {
                within = true;
            } else if t.is_empty() || t.starts_with("$ ") || t.starts_with("Environment:") {
                within = false;
            }
            within
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Codex's menu over a slow response is a chooser that stands: the
    /// screen is no longer "at work" to whoever would type into it (a
    /// message's Return chose "Retry with a faster model"), and what is
    /// said of it names the menu and what Return would choose. A reply
    /// with a numbered list over the prompt is not one. (BUG-47.)
    #[test]
    fn codexs_wait_menu_is_a_chooser_not_work() {
        let menu = "\
• Working (4m 02s • esc to interrupt)

  Giving this request a little extra thought. If you'd rather not wait, retry with a faster model.

› 1. Retry with a faster model
  2. Dismiss and keep waiting
  3. Learn more

  No action is required. Codex will keep waiting, and this menu will close when the response is ready.
";
        let asked = parse_question(Agent::Codex, menu).expect("the menu is a chooser");
        assert!(asked.starts_with("Giving this request a little extra thought.") && asked.contains("Return would choose \"Retry with a faster model\""), "{asked}");
        assert_eq!(classify(Agent::Codex, menu), State::Blocked);
        // (The mark moved to its second answer: said so.)
        let moved = menu.replace("› 1. Retry", "  1. Retry").replace("  2. Dismiss", "› 2. Dismiss");
        assert!(parse_question(Agent::Codex, &moved).is_some_and(|a| a.contains("Return would choose \"Dismiss and keep waiting\"")));
        // (A reply's numbered list, the prompt under it.)
        let reply = "• Two ways:\n\n  1. Retry with a faster model\n  2. Dismiss and keep waiting\n\n› Ask Codex to do anything\n\n  gpt-6.2-sol max · 62% left\n";
        assert_eq!(parse_question(Agent::Codex, reply), None);
    }

    /// Codex's box for a command that must leave its sandbox — "Environment:",
    /// a "Reason:" in prose that ends in a question, the command, three
    /// answers — is an approval however narrow the pane: its command whole,
    /// its three answers, and Auto Approve's question. (Where the reason
    /// wrapped, the row it ended on was read as a second question and the
    /// box as no approval: `olo agent approve` refused it, its status had no
    /// command, and nobody was told what the agents stood on.)
    #[test]
    fn codexs_sandbox_box_is_an_approval_at_any_width() {
        let command = "python3 -I /home/sam/work/scripts/agent_board.py open --file /var/tmp/boards/b10.json --rex-block block:01a22f3a-1111-7222-8333-444455556666";
        let reason = "Reason: The standup script saved the board, but the sandbox could not reach the Rex session. May it open the requested live dashboard pane?";
        let always = "2. Yes, and don't ask again for commands that start with `python3 -I /home/sam/work/scripts/agent_board.py open` (p)";
        fn wrapped(text: &str, width: usize, first: &str, rest: &str) -> Vec<String> {
            let (mut rows, mut row) = (Vec::new(), String::new());
            for word in text.split(' ') {
                let lead = if rows.is_empty() { first } else { rest };
                if !row.is_empty() && lead.chars().count() + row.chars().count() + 1 + word.chars().count() > width {
                    rows.push(format!("{lead}{row}"));
                    row = word.to_owned();
                } else if row.is_empty() {
                    row = word.to_owned();
                } else {
                    row = format!("{row} {word}");
                }
            }
            rows.push(format!("{}{row}", if rows.is_empty() { first } else { rest }));
            rows
        }
        for width in [200usize, 120, 100, 80, 60] {
            let mut rows = vec![
                "• Ran scripts/standup.sh".to_owned(),
                String::new(),
                "  Would you like to run the following command?".to_owned(),
                String::new(),
                "  Environment: local".to_owned(),
                String::new(),
            ];
            rows.extend(wrapped(reason, width, "  ", "  "));
            rows.push(String::new());
            rows.extend(wrapped(&format!("$ {command}"), width, "  ", "    "));
            rows.push(String::new());
            rows.push("› 1. Yes, proceed (y)".into());
            rows.extend(wrapped(always, width, "  ", "     "));
            rows.extend(["  3. No, and tell Codex what to do differently (esc)".to_owned(), String::new(), "  Press enter to confirm or esc to cancel".to_owned()]);
            let screen = rows.join("\n");
            let ap = parse_approval(Agent::Codex, &screen).unwrap_or_else(|| panic!("at {width} columns it is no approval:\n{screen}"));
            assert_eq!(classify(Agent::Codex, &screen), State::Blocked, "at {width} columns");
            assert_eq!(ap.question, "Would you like to run the following command?", "at {width}");
            assert_eq!(ap.command.as_deref().map(|c| c.split_whitespace().collect::<Vec<_>>().join(" ")), Some(command.to_owned()), "its command whole, and no word of its reason, at {width}");
            assert_eq!(ap.choices.len(), 3, "at {width}: {:?}", ap.choices);
            assert_eq!(approvable_for(Agent::Codex, &screen).map(|a| (a.question, a.down)), Some(("Would you like to run the following command?".into(), 0)), "Auto Approve's, at {width}");
        }
    }

    #[test]
    fn a_codex_receipt_belongs_to_the_entry_under_the_live_heading() {
        let send = "• Messages to be submitted after next tool call";
        let later = "• Queued follow-up inputs";
        let row = "  ↳ [Message from the agent orchard/lee, through Olo Agent Armada; id";
        let field = "────────────────────\n› Ask Codex to do anything\n────────────────────\n  GPT-6.3-Astra high · ~/orchard";
        let work = "• Working (4s • esc to interrupt)";
        let a = "5c148adb-c45c-4901-b939-c3265747525f";
        let b = "5c148adb-c45c-4901-b939-c32657475250";
        let split = a.replace("01-b", "01-\n    b");
        let both = format!("{work}\n\n{send}\n{row} {split}]\n    Pick pears\n\n{later}\n{row} {b}]\n    Pick apples\n    shift+← edit last queued message\n\n{field}");
        assert_eq!(codex_delivery(&both, a).held, Some(CodexHolds::UntilStep));
        assert_eq!(codex_delivery(&both, b).held, Some(CodexHolds::UntilTurnEnds));
        assert_eq!(codex_delivery(&both.replace(later, "• Messages to be submitted at end of turn"), b).held, Some(CodexHolds::UntilTurnEnds));
        let quote = format!("{later}\n{row} {a}]\n\n• Finished.\n  Worked for 1s\n\n{send}\n{row} 5c148adb-\n    …\n\n{field}");
        assert_eq!(codex_delivery(&quote, a).held, None);
    }

    #[test]
    fn agents() {
        let args = |a: &[&str]| a.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert_eq!(identify("2.1.311", "/home/u/.local/share/claude/versions/2.1.311", &args(&["claude"])), Some(Agent::Claude));
        assert_eq!(identify("node", "/usr/bin/node", &args(&["node", "/usr/lib/node_modules/@anthropic-ai/claude-code/cli.js"])), Some(Agent::Claude));
        assert_eq!(identify("codex", "/usr/local/bin/codex", &args(&["codex"])), Some(Agent::Codex));
        assert_eq!(identify("node", "/usr/bin/node", &args(&["node", "/usr/local/bin/codex", "--full-auto"])), Some(Agent::Codex));
        assert_eq!(identify("vim", "/usr/bin/vim", &args(&["vim", "claude.md"])), None);
        // Codex's server for every session (as `ps` has it, codex-cli
        // 0.170), and what isn't one: a window's own Codex, a run of
        // `codex exec`, Claude Code.
        let packaged = "/home/u/.codex/packages/app-server-daemon/0.170.0/codex";
        assert!(shared_server("codex", packaged, &args(&[packaged, "app-server", "--listen", "unix://", "--analytics-default-enabled"])));
        assert!(shared_server("codex", packaged, &args(&[packaged, "app-server", "daemon", "pid-update-loop"])));
        assert!(!shared_server("codex", "/usr/local/bin/codex", &args(&["codex", "--full-auto"])));
        assert!(!shared_server("codex", "/usr/local/bin/codex", &args(&["codex", "exec", "-m", "x", "look at app-server"])));
        assert!(!shared_server("claude", "/home/u/.local/share/claude/versions/2.1.311", &args(&["claude", "app-server"])));
    }

    /// Codex's questions asked while it works (0.172), as its own tests
    /// draw them. Folded under its queue with the key that opens them,
    /// the screen is a question waiting: it read as at work, its status
    /// line standing over them, and two questions of a builder's stood
    /// ten minutes unseen (the ShiftUp lead, 2026-12-02). Said the same
    /// as its seconds count down (whoever is told once of each question
    /// would be told of a new one each second). Open, it is the question
    /// in its own words, and of how many. And what is none: a queue with
    /// no question under it, and the queue's words in an answer of
    /// Codex's.
    /// A message sent to a Codex at work is listed over its field until
    /// it is read: under which head says whether it is read when the
    /// step it is on ends or not until the turn does. The sender is told
    /// which (it was "delivered" either way, and a queued one waited
    /// hours unread). The screens as Codex 0.172 draws them.
    #[test]
    fn where_codex_holds_a_message_sent_while_it_works() {
        let told = "[Message from another agent on this host. To answer it: olo agent tell 'rex-agent://h/block:1' \"…\"]\nThe build is red.";
        let field = "\n› Ask Codex to do anything\n\n  gpt-6.2-sol max · 62% left\n";
        let steered = format!(
            "• Working (12s • esc to interrupt)\n\n• Messages to be submitted after next tool call (press esc to interrupt and send immediately)\n  ↳ [Message from another agent on this host. To answer it: olo agent tell\n    'rex-agent://h/block:1' \"…\"]\n    The build is red.\n{field}"
        );
        assert_eq!(codex_holds(&steered, told), Some(CodexHolds::UntilStep));
        let queued = format!(
            "• Working (12s • esc to interrupt)\n\n• Queued follow-up inputs\n  ↳ [Message from another agent on this host. To answer it: olo agent tell\n    'rex-agent://h/block:1' \"…\"]\n    shift+← edit last queued message\n{field}"
        );
        assert_eq!(codex_holds(&queued, told), Some(CodexHolds::UntilTurnEnds));
        let reviewing = format!("• Messages to be submitted at end of turn\n  ↳ stop after this file\n{field}");
        assert_eq!(codex_holds(&reviewing, "stop after this file"), Some(CodexHolds::UntilTurnEnds));
        // An earlier one steered and this one queued: the later listing is this one's.
        let both = format!(
            "• Messages to be submitted after next tool call\n  ↳ [Message from another agent on this host. To answer it: olo agent tell\n\n• Queued follow-up inputs\n  ↳ [Message from another agent on this host. To answer it: olo agent tell\n{field}"
        );
        assert_eq!(codex_holds(&both, told), Some(CodexHolds::UntilTurnEnds));
        // Return steers this turn. Tab queues a new one. The two
        // headings can wrap independently on a narrow screen.
        let clock = "• Working (7s • esc to interrupt)";
        let heading = "• Messages to be submitted after next tool call (press esc to interrupt and send immediately)";
        let steer = "  ↳ Please check the last card\n    before you count.\n  ↳ And the blue pile.\n\n    …";
        let queue = "  ↳ Count them again later.";
        for (step, end) in [
            (heading.to_owned(), "• Queued follow-up inputs"),
            (heading.replace("send immediately)", "send\n  immediately)"), "• Queued follow-up inputs"),
            ("• Messages to be submitted after\n  next tool call (press esc to\n  interrupt and send immediately)".to_owned(), "• Messages to be submitted at\n  end of turn"),
        ] {
            let screen = format!("{clock}\n\n{step}\n{steer}\n\n{end}\n{queue}\n    shift+← edit last queued message\n");
            let rows: Vec<_> = screen.split('\n').collect();
            let mut lists = Vec::new();
            let before = codex_pending_lists(&rows, |how, lines| lists.push((how, lines.join("\n"))));
            assert_eq!(before, [clock, ""]);
            assert_eq!(lists, [(CodexHolds::UntilTurnEnds, queue.to_owned()), (CodexHolds::UntilStep, steer.to_owned())]);
        }
        // Listed nowhere (it began a turn of its own); another's message listed; the words in what Codex wrote, not in its list.
        assert_eq!(codex_holds(&format!("• Working (0s • esc to interrupt)\n{field}"), told), None);
        assert_eq!(codex_holds(&format!("• Queued follow-up inputs\n  ↳ something else entirely\n{field}"), told), None);
        assert_eq!(codex_holds(&format!("• Queued follow-up inputs\n  ↳ stop\n{field}"), "stop after this file"), None, "a word isn't a message's start");
        assert_eq!(codex_holds(&format!("• I read: Queued follow-up inputs\n  ↳ stop after this file\n{field}"), "stop after this file"), None);
    }

    #[test]
    fn codex_without_animations_shows_work_above_its_field() {
        let work = "Working (1s • esc to interrupt)";
        let dialog = "  Would you like to run the following command?\n\n  $ make pears\n\n› 1. Yes, proceed (y)\n  2. No, and tell Codex what to do differently (esc)\n\n  Press enter to confirm or esc to cancel";
        for rule in ["", "────────────────────────"] {
            let field = format!("{rule}\n› Ask Codex to do anything\n{rule}\n  GPT-6.3-Astra high · ~/orchard\n  ← for agents · ? for shortcuts");
            for quote in [
                format!("• The status line reads\n  “{work}”"),
                format!("• The status line reads\n  {work}\n  Worked for 4s"),
                format!(" {work}"),
                format!("   {work}"),
                format!("{work} means the turn is running."),
                "Working (soon • esc to interrupt)".to_owned(),
                format!("{work}\n  Tip: Try /voice.\n  Tip: Try /help."),
                format!("{work}\n• The pears are ripe."),
                format!("• The manual shows this example.\n{work}\n{dialog}"),
            ] {
                let screen = format!("{quote}\n{field}");
                assert_eq!(classify(Agent::Codex, &screen), State::Idle, "{screen}");
                assert!(parse_approval(Agent::Codex, &screen).is_none());
            }
            let draft = field.replace("Ask Codex to do anything", &format!("Explain this line\n  {work}"));
            assert_eq!(classify(Agent::Codex, &draft), State::Idle, "{draft}");
            for indent in ["", "  "] {
                for tip in ["", "\n  Tip: Try /voice."] {
                    let screen = format!("› Count the pears.\n\n{indent}{work}{tip}\n{field}");
                    assert_eq!(classify(Agent::Codex, &screen), State::Working, "{screen}");
                }
            }
        }
    }

    #[test]
    fn a_tip_and_goal_do_not_hide_codexs_work() {
        let rule = "─".repeat(60);
        let field = format!("{rule}\n› Ask Codex to do anything\n{rule}\n  GPT-6.3-Astra high · ~/orchard · Count the boxes");
        let goal = "  ← for agents · ? for shortcuts     Pursuing goal (3h 12m)   ⚠ 2 warnings · f2 to view";
        let work = "◦ Working (2h 14m 33s • esc to interrupt)";
        for footer in [field.clone(), format!("{field}\n{goal}"), format!("{field}\n{goal}\n  ⚠ 2 warnings · f2 to view")] {
            for tip in ["", "\n  Tip: Try /voice.\n"] {
                for background in ["", " · 2 background terminals running · /ps to view · /stop to close"] {
                    let screen = format!("{work}{background}{tip}\n{footer}");
                    assert_eq!(classify(Agent::Codex, &screen), State::Working, "{screen}");
                }
            }
        }
        for end in ["Worked for 13s", &rule, "• Done."] {
            assert_eq!(classify(Agent::Codex, &format!("{work}\n{end}\n{field}\n{goal}")), State::Idle, "{end}");
        }
    }

    #[test]
    fn a_tip_and_goal_leave_a_live_folded_question_waiting() {
        let field = "───────────\n› Ask Codex to do anything\n───────────\n  GPT-6.3-Astra high · ~/orchard\n  ← for agents · ? for shortcuts   Pursuing goal (3h 12m)";
        let busy = "◦ Working (12s • esc to interrupt)\n  Tip: Try /voice.";
        let queue = "• Queued follow-up inputs\n  ? 1 question · 14s\n    shift+← to answer";
        let waiting = format!("{busy}\n{queue}\n{field}");
        assert_eq!(classify(Agent::Codex, &waiting), State::Blocked);
        assert_eq!(codex_questions(&waiting).unwrap().waiting, 1);
        assert_eq!(parse_question(Agent::Codex, &format!("{waiting}\n{busy}\n{field}")), None);
    }

    #[test]
    fn codex_busy_a_pending_steer_pushes_the_clock_above_the_last_six_rows() {
        let field = "────────────────────────\n› Ask Codex to do anything\n────────────────────────\n  model high · Amber\n  ← for agents · ? for shortcuts";
        let clock = "• Working (1s • esc to interrupt)";
        let heading = "• Messages to be submitted after next tool call (press esc to interrupt and send immediately)";
        let message = "  ↳ Please check the last card\n    before you give the count.";
        let steer = format!("{heading}\n{message}");
        let screen = format!("{clock}\n\n{steer}\n\n{field}");
        assert_eq!(classify(Agent::Codex, &format!("{steer}\n\n{field}")), State::Idle, "no clock");
        assert_eq!(classify(Agent::Codex, &screen.replace(heading, "• Sam wrote")), State::Idle, "a quoted message");
        assert_eq!(classify(Agent::Codex, &screen.replace("  ↳ ", "• ")), State::Idle, "an ordinary reply");
        let two = screen.replace("before you give the count.", "before you give the count.\n  ↳ Count the blue cards too.");
        let three = two.replace("send immediately)", "send\n  immediately)").replace("cards too.", "cards too.\n  ↳ Keep the red pile separate.");
        assert_eq!(classify(Agent::Codex, &three.replace("immediately)", "later)")), State::Idle);
        let states = [&screen, &two, &three].map(|s| classify(Agent::Codex, s));
        assert_eq!(states, [State::Working; 3]);
    }

    #[test]
    fn codex_busy_the_interrupt_footer_can_share_a_row_with_a_warning() {
        let field = "────────────────────────\n› Ask Codex to do anything\n────────────────────────\n  model high · Amber";
        let hint = "← for agents · esc to interrupt";
        let warning = "⚠ 1 warning · f2 to view";
        let screen = format!("{field}\n  {hint}     {warning}");
        assert_eq!(classify(Agent::Codex, &screen.replace("esc to interrupt", "? for shortcuts")), State::Idle);
        assert_eq!(classify(Agent::Codex, &screen.replace(warning, "⚠ check the output")), State::Idle);
        assert_eq!(classify(Agent::Codex, &format!("{hint}     {warning}\n{field}")), State::Idle);
        assert_eq!(classify(Agent::Codex, &screen), State::Working);
    }

    #[test]
    fn codexs_queue_edit_hint_just_above_the_field_shows_work() {
        let rule = "─".repeat(64);
        let field = format!("{rule}\n› Show ana Blue\n{rule}\n  model high · Amber · 62% left\n  ← back · ? for shortcuts");
        let hint = "    shift+← edit last queued message";
        let screen = format!("• Working (12s • esc to interrupt)\n• Queued follow-up inputs\n  ↳ Check Amber for sam\n{hint}\n{field}");
        // The working line, queue heading and message can all scroll away.
        let views = [0, 1, 2, 3].map(|skip| classify(Agent::Codex, &screen.lines().skip(skip).collect::<Vec<_>>().join("\n")));
        assert_eq!(views, [State::Working; 4]);

        let quoted = format!("• To edit a queued message, look for this hint.\n{hint}\n• Blue is ready.\n{field}");
        assert_eq!(classify(Agent::Codex, &quoted), State::Idle);
    }

    #[test]
    fn codexs_questions_asked_while_it_works_wait_for_an_answer() {
        let folded = "• Working (12s • esc to interrupt)\n\n• Queued follow-up inputs\n  ↳ queued follow-up\n  ? 2 questions\n    shift+← to answer\n\n› Ask Codex to do anything\n\n  gpt-6.2-sol max · 62% left\n";
        let asked = codex_questions(folded).expect("two questions folded under its queue");
        assert_eq!((asked.waiting, asked.open.as_deref(), asked.key.as_deref()), (2, None, Some("shift+←")));
        assert_eq!(classify(Agent::Codex, folded), State::Blocked);
        let said = parse_question(Agent::Codex, folded).unwrap();
        assert!(said.starts_with("2 questions wait") && said.contains("Shift+Left opens them"), "{said}");
        // (Its countdown, and the key as it is drawn elsewhere: the same question.)
        let counting = folded.replace("? 2 questions", "? 2 questions · 15s").replace("shift+←", "⇧←");
        assert_eq!(parse_question(Agent::Codex, &counting), Some(said));
        // (One, and a key of the person's own choosing.)
        let one = parse_question(Agent::Codex, &folded.replace("? 2 questions", "? 1 question").replace("shift+←", "alt+↑")).unwrap();
        assert!(one.starts_with("1 question waits") && one.contains("alt+↑ opens them"), "{one}");

        // Open: the second of two, with its choices, messages queued over it.
        let open = "• Working (0s • esc to interrupt)\n\n• Queued follow-up inputs\n  ↳ older\n  ↳ newer\n\n  2 of 2\n  Second?\n\n  › 1. Next\n    2. Other\n\n  enter submit   ⌃] skip   ⇧→ prev question   ⇧← queued messages\n";
        assert_eq!(codex_questions(open), Some(CodexQuestions { waiting: 2, seconds: None, open: Some("Second?".into()), key: None }));
        assert_eq!(classify(Agent::Codex, open), State::Blocked);
        assert_eq!(parse_question(Agent::Codex, open).as_deref(), Some("Second? [one of 2 questions Codex asks while it works]"));
        // (One to be typed, under an answer already queued and what it goes on with.)
        let typed = "• Queued follow-up inputs\n  ↳ > Which way?\n\n    !literal answer\n\n  Any details?\n\n  Type your answer\n\n  enter submit   ⌃] skip   ⇧→ main prompt   ⇧← queued messages\n";
        assert_eq!(parse_question(Agent::Codex, typed).as_deref(), Some("Any details? [a question Codex asks while it works]"));
        // None of them is a box to say yes in, one that may be answered
        // "Yes" among them: Auto Approve never answers a question of Codex's.
        let yes_or_no = open.replace("1. Next", "1. Yes").replace("2. Other", "2. No");
        assert_eq!(parse_question(Agent::Codex, &yes_or_no).as_deref(), Some("Second? [one of 2 questions Codex asks while it works]"));
        for screen in [folded, open, typed, yes_or_no.as_str()] {
            assert!(parse_approval(Agent::Codex, screen).is_none() && approvable_for(Agent::Codex, screen).is_none() && approvable(screen).is_none(), "{screen}");
        }

        // A queue with no question: at work, as before.
        let queued = "• Working (12s • esc to interrupt)\n\n• Queued follow-up inputs\n  ↳ queued follow-up\n    shift+← edit last queued message\n\n› Ask Codex to do anything\n";
        assert_eq!((codex_questions(queued), classify(Agent::Codex, queued)), (None, State::Working));
        // The queue's words in an answer of Codex's, its turn over: at rest.
        let quoted = "• Queued follow-up inputs\n  is what Codex writes over them, and under it:\n  ? 2 questions\n\n› Ask Codex to do anything\n";
        assert_eq!((codex_questions(quoted), classify(Agent::Codex, quoted)), (None, State::Idle));
    }

    #[test]
    fn codex_goal_clock_isnt_a_change() {
        let at = |t: &str| format!("• Did the thing.\n\n  Pursuing goal ({t}) · ship the browser\n› \n");
        assert_eq!(fingerprint(&at("17h 52m")), fingerprint(&at("17h 53m")));
        assert_ne!(fingerprint(&at("17h 52m")), fingerprint("• Did the thing.\n\n  Pursuing goal (17h 52m) · ship the browser\n› more\n"));
        assert_ne!(fingerprint("✻ Pondering… (12s)"), fingerprint("✻ Pondering… (13s)"));
    }

    /// Auto Approve's timer is the box's own: a box for `main2.rs` in the
    /// place of one for `main1.rs` is another box, its time its own; the
    /// same box as its countdown runs, its mark where it was, is the same
    /// (Astra, round 3: every digit read as `#`, the two were one box, and
    /// the second was answered at the first one's time).
    #[test]
    fn auto_approve_times_each_box_by_its_own_words() {
        let claude = |file: &str, left: &str| {
            format!(
                " Edit file\n   src/{file}\n ⚠ Claude Code will automatically block this request in {left}, to avoid holding up an unattended session\n\n Do you want to make this edit to {file}?\n ❯ 1. Yes\n   2. Yes, allow all edits during this session (shift+tab)\n   3. No\n\n Esc to cancel · Tab to amend\n"
            )
        };
        let key = |screen: &str| approvable_for(Agent::Claude, screen).map(|a| a.key);
        let one = key(&claude("main1.rs", "1:50")).expect("main1.rs's box");
        assert_eq!(key(&claude("main1.rs", "1:49")), Some(one), "the same box as its countdown runs");
        assert_ne!(key(&claude("main2.rs", "1:49")), Some(one), "main2.rs's box is another");
        let codex = |n: u32| format!("Would you like to run the following command?\n  $ cargo test -p olo-{n}\n› 1. Yes, proceed (y)\n  2. No (esc)\n");
        assert_ne!(key(&codex(1)), key(&codex(2)), "Codex's, a digit of its command apart");
    }

    /// A box that shows no command of its own is keyed by what it asks
    /// about all the same, word for word: the call drawn over it ("● Bash(
    /// touch y)") where no rule bounds it, its own rows where one does.
    /// Another call is another box, a mark of punctuation apart too; the
    /// mark before the call blinking is the same box still; a call that
    /// wraps is keyed by all of it; an earlier call further up is no part
    /// of it. (With the call left out of the key, a box for `rm -rf build`
    /// in the place of one for `touch y` was answered at the first one's
    /// time: Rex's `a_question_is_answered_when_its_time_comes` failed
    /// from the day the key was made of the box's parts alone.)
    #[test]
    fn a_box_with_no_command_of_its_own_is_keyed_by_what_it_asks_about() {
        const ANSWERS: &str = " Do you want to proceed?\n ❯ 1. Yes\n   2. Yes, and don't ask again for this command\n   3. No, and tell Claude what to do differently (esc)\n";
        let asks = |bullet: &str, what: &str| format!("{bullet} Bash({what})\n\n{ANSWERS}");
        // (A key or the test fails: two boxes of which one isn't read at all are not "two boxes".)
        let key = |screen: &str| approvable_for(Agent::Claude, screen).unwrap_or_else(|| panic!("a box to answer in:\n{screen}")).key;
        let was = |screen: &str| approvable_for(Agent::Claude, screen).unwrap_or_else(|| panic!("a box to answer in:\n{screen}")).was;
        let one = key(&asks("●", "touch y"));
        assert_eq!(parse_approval(Agent::Claude, &asks("●", "touch y")).and_then(|p| p.command), None, "no command of the box's own is claimed for it");
        assert_ne!(key(&asks("●", "rm -rf build")), one, "another call's box is another");
        assert_ne!(key(&asks("●", "touch y2")), key(&asks("●", "touch y1")), "a digit of the call apart");
        // (The "●" before the call blinks on and off while it asks: Claude Code 2.1.322, as `what_auto_approve_answers` has it.)
        assert_eq!(key(&asks(" ", "touch y")), one, "the same box while its mark blinks");
        // Word for word: a mark of punctuation apart is another box (an Opus review's two: 2026-11-29).
        assert_ne!(key(&asks("●", "chmod -R 755 .")), key(&asks("●", "chmod -R 755 /")), "the folder here and the root are two boxes");
        assert_ne!(key(&asks("●", "touch a-b")), key(&asks("●", "touch a/b")));
        // A call that wraps onto a second row is keyed by all of it.
        let wrapped = |tail: &str| format!("● Read(/var/tmp/olo-agents-try/shots/\n  {tail})\n\n{ANSWERS}");
        assert_ne!(key(&wrapped("light-2x.png")), key(&wrapped("dark-2x.png")), "the row a call wraps onto is part of it");
        // An earlier call further up is no part of this box.
        let after = |earlier: &str| format!("● Bash({earlier})\n  ⎿  done\n\n● Bash(touch y)\n\n{ANSWERS}");
        assert_eq!(key(&after("ls")), key(&after("pwd")), "an earlier call is no part of the box");
        assert_ne!(key(&after("ls")), key(&format!("● Bash(ls)\n  ⎿  done\n\n● Bash(rm -rf build)\n\n{ANSWERS}")));
        // Where a rule bounds the box, its own rows: Claude Code's read outside the working directories (2.1.332)
        // names its file on a row of its own, and its warning of the time left is no part of it.
        let rule = "─".repeat(40);
        let reads = |path: &str, left: &str| {
            format!(
                "● Read({path})\n{rule}\n Read outside the working directories\n {path}\n ⚠ Claude Code will automatically block this request in {left}, to avoid holding up an unattended session\n\n Allow this read outside the working directories?\n ❯ 1. Yes\n   2. No (esc)\n"
            )
        };
        let a = key(&reads("/var/tmp/shots/a.png", "1:50"));
        assert_ne!(key(&reads("/home/u/.ssh/config", "1:50")), a, "another file's read is another box");
        assert_ne!(key(&reads("/srv/app/config.env", "1:50")), key(&reads("/srv/app/config/.env", "1:50")));
        assert_eq!(key(&reads("/var/tmp/shots/a.png", "1:49")), a, "the same box as its countdown runs");
        // ... and through a warning wrapped onto more rows than its countdown is followed over (a very narrow
        // pane): the row its clock is on is no part of the key.
        let narrow = |left: &str| {
            format!(
                "{rule}\n Read outside the working directories\n /var/tmp/shots/a.png\n ⚠ Claude Code\n will\n automatically\n block this\n request in {left},\n to avoid holding\n up an unattended\n session\n\n Allow this read outside the working directories?\n ❯ 1. Yes\n   2. No (esc)\n"
            )
        };
        assert_eq!(key(&narrow("1:50")), key(&narrow("1:49")), "the same box as its wrapped countdown runs");
        // The key a build before saved for a Stop: the one these boxes had then, which two of them share (so a
        // question stopped before an upgrade is still the person's after it), and a box with a command of its own
        // has no other.
        assert_eq!(was(&reads("/var/tmp/shots/a.png", "1:50")), was(&reads("/home/u/.ssh/config", "1:50")), "as it was: one key for both");
        assert_ne!(was(&reads("/var/tmp/shots/a.png", "1:50")), a);
        assert_eq!(was(&asks("●", "touch y")), was(&asks("●", "rm -rf build")));
        let own = " Bash command\n   touch y\n\n Do you want to proceed?\n ❯ 1. Yes\n   2. No (esc)\n";
        assert_eq!(key(own), was(own), "a box with its own command: the key it always had");
    }

    /// What Auto Approve answers: leave to go on, "1. Yes" chosen (Claude
    /// Code's, as Ben's screenshot of 2026-11-09 has it, and Codex's); the
    /// same question as it counts down; not a plan, nor another answer
    /// chosen, nor a question that isn't a dialog's.
    #[test]
    fn what_auto_approve_answers() {
        let claude = |left: &str| {
            format!(
                " Bash command\n   git commit -q -m \"$MSG\" 2>&1 | tail -15\n   Commit the mechanical rename\n Dangerous rm operation not ruled out\n ⚠ Claude Code will automatically block this request in {left}, to avoid holding up an unattended session\n\n Do you want to proceed?\n ❯ 1. Yes\n   2. No\n\n Esc to cancel · Tab to amend\n"
            )
        };
        let a = approvable(&claude("1:50")).expect("Claude Code's");
        assert_eq!(a.question, "Do you want to proceed?");
        assert_eq!(approvable(&claude("1:49")).map(|b| b.key), Some(a.key));
        // Claude Code 2.1.322's, as Terminal read it (the fake model's
        // command): the "●" before the tool call blinks while it asks, the
        // same question either way.
        let real = |bullet: &str| {
            format!(
                "❯ approve-test\n\n{bullet} Mark the test approved\n  ⎿  $ touch /var/tmp/kig/work/claude-approved\n\n────────────────────────────────\n Bash command\n Tip: auto mode handles these prompts for you — choose \"switch to auto mode\" below\n Mark the test approved\n╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌\n touch /var/tmp/kig/work/claude-approved\n╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌\n Do you want to proceed?\n ❯ 1. Yes\n   2. Yes, and always allow access to /var/tmp/kig/work from this project\n   3. Yes, and switch to auto mode · auto mode handles these prompts for you\n   4. No\n\n Esc to cancel · Tab to amend\n"
            )
        };
        let on = approvable(&real("●")).expect("Claude Code 2.1.322's");
        assert_eq!(approvable(&real(" ")).map(|b| b.key), Some(on.key));
        // Codex 0.167's, as Terminal read it: its reason for the command
        // put as a question, as Codex tells its model to.
        let codex = "• Running touch /var/tmp/kig/work/codex-approved\n\n\n  Would you like to run the following command?\n\n  Environment: local\n\n  Reason: Do you want to mark the test approved?\n\n  $ touch /var/tmp/kig/work/codex-approved\n\n\n› 1. Yes, proceed (y)\n  2. Yes, and don't ask again for commands that start with `touch /var/tmp/kig/\n     work/codex-approved` (p)\n  3. No, and tell Codex what to do differently (esc)\n\n  Press enter to confirm or esc to cancel\n";
        assert_eq!(approvable(codex).map(|a| a.question), Some("Would you like to run the following command?".into()));
        assert_eq!(classify(Agent::Codex, codex), State::Blocked);
        // Codex 0.174's edit to approve, as it drew it against tools/dev/mock-openai
        // (2026-12-08; only the folder's name is another): no command of its own, the
        // file under "Destination", and a choice that changes the mode.
        let edit = "› Write notes.txt.\n\n\n• Added notes.txt (+1 -0)\n    1 +A line written by the mock, once approved.\n    + Show details\n\n\n  Would you like to make the following edits?\n\n  Description: Apply proposed file edits\n  Destination: /home/sam/work/notes.txt\n\n\n› 1. Yes, proceed (y)\n  2. Yes, and don't ask again for these files (a)\n  3. No, and tell Codex what to do differently (esc)\n\n  Press enter to confirm or esc to cancel\n";
        assert_eq!(approvable_for(Agent::Codex, edit).map(|a| a.question), Some("Would you like to make the following edits?".into()));
        assert_eq!(classify(Agent::Codex, edit), State::Blocked);
        assert!(approvable(" Edit file\n src/main.rs\n Do you want to make this edit to main.rs?\n ❯ 1. Yes\n   2. Yes, allow all edits during this session (shift+tab)\n   3. No\n").is_some());
        assert!(approvable("Would you like to run the following command?\n  $ cargo test\n› 1. Yes, proceed (y)\n  2. No (esc)\n").is_some());
        assert_ne!(approvable(&claude("1:50").replace("tail -15", "tail -16x")).map(|b| b.key), Some(a.key));
        // The person moved to No: theirs.
        assert!(approvable(" Do you want to proceed?\n   1. Yes\n ❯ 2. No\n").is_none());
        // A plan: theirs.
        assert!(approvable(" Would you like to proceed?\n ❯ 1. Yes, and auto-accept edits\n   2. Yes, and manually approve edits\n   3. No, keep planning\n").is_none());
        // Words in the conversation, not a dialog.
        assert!(approvable("● Do you want to proceed?\n\n╭────╮\n│ >  │\n╰────╯\n").is_none());
        // A choice that isn't yes or no.
        assert!(approvable(" Which database?\n ❯ 1. Postgres\n   2. SQLite\n").is_none());
        // Another question's answers under words that ask.
        assert!(approvable("Do you want to keep the old API?\n\n Which one should go?\n ❯ 1. Yes, the old\n   2. The new\n").is_none());
    }

    /// A box with Claude Code's countdown under it is the same box from
    /// one second to the next, however the pane wraps the countdown and
    /// wherever it stands: its command, its answers and its key are its
    /// own, and the seconds left are read (the ShiftUp lead's items 28
    /// and 29, 2026-11-26).
    #[test]
    fn a_countdown_is_no_part_of_its_box() {
        let sentence = |left: &str| format!("⚠ Claude Code will automatically block this request in {left}, to avoid holding up an unattended session");
        // The older layout, the command under "Bash command", in a pane
        // narrow enough to wrap the countdown before its clock: the row
        // with the clock was read as the command's last line.
        let wrapped = |left: &str| {
            format!(
                " Bash command\n   cp -r web/dist /srv/www\n   Copy the site\n ⚠ Claude Code will automatically block this request in\n {left}, to avoid holding up an unattended session\n\n Do you want to proceed?\n ❯ 1. Yes\n   2. Yes, and don't ask again for cp commands\n   3. No\n\n Esc to cancel · Tab to amend\n"
            )
        };
        // A pane narrow enough to wrap the countdown a word or two a row:
        // it was followed over three rows at most, so the rest of it (the
        // row with the clock among them) stayed in the box — its key moved
        // every second, and no timer saw the seconds left (BUG-38).
        let narrow = |left: &str| {
            format!(
                " Bash command\n   cp -r web/dist /srv/www\n   Copy the site\n ⚠ Claude Code\n will\n automatically\n block this\n request in {left},\n to avoid holding\n up an unattended\n session\n\n Do you want to proceed?\n ❯ 1. Yes\n   2. Yes, and don't ask again for cp commands\n   3. No\n\n Esc to cancel · Tab to amend\n"
            )
        };
        // The dashed layout with the countdown right under its last
        // answer: it was read as the rest of "No".
        let under = |left: &str| {
            let dashed = "╌".repeat(40);
            format!(
                "● Bash(cp -r web/dist /srv/www)\n{rule}\n Bash command\n Copy the site\n{dashed}\n cp -r web/dist /srv/www\n{dashed}\n Do you want to proceed?\n ❯ 1. Yes\n   2. Yes, and don't ask again for cp commands\n   3. No\n {}\n Esc to cancel · Tab to amend\n",
                sentence(left),
                rule = "─".repeat(40)
            )
        };
        for (name, screen) in [("wrapped", &wrapped as &dyn Fn(&str) -> String), ("narrow", &narrow), ("under", &under)] {
            let a = parse_approval(Agent::Claude, &screen("1:50")).unwrap_or_else(|| panic!("{name}: a box"));
            // (The older layout reads its description as the command's
            // last line, as it did before: its countdown, never.)
            let command = if name == "under" { "cp -r web/dist /srv/www" } else { "cp -r web/dist /srv/www\nCopy the site" };
            assert_eq!(a.command.as_deref(), Some(command), "{name}: its command alone");
            assert_eq!(a.choices.iter().map(|c| c.label.as_str()).collect::<Vec<_>>(), ["Yes", "Yes, and don't ask again for cp commands", "No"], "{name}: its answers alone");
            assert_eq!(a.choices[2].kind, ChoiceKind::No);
            assert_eq!(a.auto_block_secs, Some(110), "{name}: what is left");
            for later in ["1:49", "0:59", "0:05"] {
                let b = parse_approval(Agent::Claude, &screen(later)).unwrap_or_else(|| panic!("{name} at {later}: a box"));
                assert_eq!((b.key, &b.command, &b.choices), (a.key, &a.command, &a.choices), "{name} at {later}: the same box");
                assert_eq!(b.auto_block_secs, clock_secs(later));
            }
            // From ten minutes to under: a digit fewer, the same box.
            let ten = parse_approval(Agent::Claude, &screen("10:00")).expect("ten minutes");
            let nine = parse_approval(Agent::Claude, &screen("9:59")).expect("under ten");
            assert_eq!((ten.key, &ten.command, &ten.choices), (nine.key, &nine.command, &nine.choices), "{name}: across ten minutes");
            assert_eq!((ten.auto_block_secs, nine.auto_block_secs), (Some(600), Some(599)));
            // Auto Approve's own key, the same.
            assert_eq!(approvable(&screen("10:00")).map(|x| x.key), approvable(&screen("9:59")).map(|x| x.key), "{name}: Auto Approve's key");
        }
        // Wrapped in three, and before its verb: the one sentence still.
        let three = " Bash command\n   make deploy\n ⚠ Claude Code will\n automatically block this request in 0:42, to\n avoid holding up an unattended session\n Do you want to proceed?\n ❯ 1. Yes\n   2. No\n Esc to cancel\n";
        let lines: Vec<&str> = three.lines().collect();
        assert_eq!(auto_block(three), Some(AutoBlock { start: 2, end: 5, secs_left: Some(42) }), "{lines:?}");
        assert_eq!(parse_approval(Agent::Claude, three).and_then(|a| a.command), Some("make deploy".into()));
        // A box without one says nothing is left; a command that only
        // speaks of blocking isn't a countdown.
        let plain = " Bash command\n   echo will automatically block this request\n Do you want to proceed?\n ❯ 1. Yes\n   2. No\n Esc to cancel\n";
        assert_eq!(auto_block(plain), None);
        let p = parse_approval(Agent::Claude, plain).expect("a plain box");
        assert_eq!((p.auto_block_secs, p.command.as_deref()), (None, Some("echo will automatically block this request")));
        assert_eq!(auto_block(&sentence("2:00")).map(|b| b.secs_left), Some(Some(120)));
        for (said, secs) in [("1:50,", Some(110)), ("45s", Some(45)), ("1m30s", Some(90)), ("1:02:03", Some(3723)), ("1:5", None), ("abc", None), ("5", None)] {
            assert_eq!(clock_secs(said), secs, "{said}");
        }
    }

    /// Antigravity signing in, its status wrapped onto two rows by a narrow
    /// pane, is signing in (a code review's 7: "`⣷  Signing` and `in...`,
    /// neither row satisfies the predicate"); and at work with up to seven
    /// checklist rows between its spinner and its field, its foot not drawn,
    /// is at work (its 8).
    #[test]
    fn antigravity_signing_in_narrow_and_at_work_with_its_checklist() {
        let splash = |status: &str| format!("\n     ▄▀▀▄\n    ▀▀▀▀▀▀\n\n Welcome to the Antigravity CLI.\n\n{status}\n");
        assert!(is_agy_signing_in(&splash(" ⣷  Signing in...")));
        assert!(is_agy_signing_in(&splash(" ⣷  Signing\n in...")), "wrapped onto two rows");
        assert!(is_agy_signing_in(&splash(" ⣷  Signing in\n ...")));
        assert!(!is_agy_signing_in(&splash(" ⣷  Signing\n invoices")), "another word");
        assert!(!is_agy_signing_in(&splash(" ⣷  Designing\n interfaces")));
        for steps in [1, 4, 7] {
            let checklist: String = (0..steps).map(|i| format!("     ● Step {i} of the plan\n")).collect();
            let screen = format!("⡿  Generating...\n{checklist}{AGY_RULE}\n> Accept-edits mode\n{AGY_RULE}\n");
            assert_eq!(classify(Agent::Antigravity, &screen), State::Working, "{steps} steps, no foot:\n{screen}");
        }
    }

    /// What types by itself (Keep It Going, a refusal's reason) types only
    /// into a field with nothing of anybody's in it (`field_empty`):
    /// Antigravity's blank field or its mode's word there, Claude Code's
    /// bare mark, Codex's own hint; never a draft, which its Return would
    /// send with it (a code review's 2, 2026-11-27: `at_prompt` takes any
    /// one-line field between the rules).
    #[test]
    fn what_types_by_itself_types_only_into_an_empty_field() {
        let agy = |field: &str| format!("● Done.\n{AGY_RULE}\n{field}\n{AGY_RULE}\n? for shortcuts        accept-edits · gemini-4-neon\n");
        for empty in ["> ", ">", "> Accept-edits mode: file edits auto-approved (shift+tab to cycle)", "> Accept-edits mode", "> Plan mode"] {
            assert!(at_prompt(Agent::Antigravity, &agy(empty)) && field_empty(Agent::Antigravity, &agy(empty)), "{empty:?}");
        }
        let draft = agy("> Draft for later");
        assert!(at_prompt(Agent::Antigravity, &draft), "(at its prompt all the same)");
        assert!(!field_empty(Agent::Antigravity, &draft), "a draft is no empty field");
        assert!(!field_empty(Agent::Antigravity, &agy("> Auto mode: edits and safe commands auto-approved tomorrow")));
        let rule = "─".repeat(40);
        let claude = |field: &str| format!("● Done.\n{rule}\n{field}\n{rule}\n  ? for shortcuts\n");
        assert!(field_empty(Agent::Claude, &claude("❯ ")));
        assert!(field_empty(Agent::Claude, &claude("❯ Try \"refactor <filepath>\"")), "its own suggestion");
        assert!(!field_empty(Agent::Claude, &claude("❯ fix the flaky test and then")));
        let codex = |field: &str| format!("• Did it.\n\n{field}\n\n  GPT-6.2-Astra max · /var/tmp/x · Context 52% left\n");
        assert!(field_empty(Agent::Codex, &codex("› Ask Codex to do anything")) && field_empty(Agent::Codex, &codex("› ")));
        assert!(!field_empty(Agent::Codex, &codex("› rerun the failing test")));
        // Not at its prompt: never.
        assert!(!field_empty(Agent::Claude, " Do you want to proceed?\n ❯ 1. Yes\n   2. No\n"));
    }

    /// A chooser ends at its own foot: the first foot after its last
    /// answer, not the last thing on the screen that looks like one (a
    /// status row and a shortcut drawn after the real foot were read as the
    /// rest of "No"), and never a line above its answers (a footerless Codex
    /// box whose command has a `Ctrl+G` line had its foot there and no
    /// answers at all: a code review's 29, 2026-11-27).
    #[test]
    fn a_chooser_ends_at_its_own_foot() {
        let dashed = "╌".repeat(40);
        let after = format!(
            " Bash command\n Make it so\n{dashed}\n cargo test\n{dashed}\n Do you want to proceed?\n ❯ 1. Yes\n   2. No\n Esc to cancel · Tab to amend\n ✻ Thinking… (3s)\n ctrl+t to show todos\n"
        );
        let ap = parse_approval(Agent::Claude, &after).expect("a box");
        assert_eq!(ap.choices.iter().map(|c| (c.label.as_str(), c.kind)).collect::<Vec<_>>(), [("Yes", ChoiceKind::Once), ("No", ChoiceKind::No)], "{ap:?}");
        // A foot quoted in an answer's label is still the label's.
        let quoted = format!(
            " Bash command\n Make it so\n{dashed}\n ./edit.sh\n{dashed}\n Do you want to proceed?\n ❯ 1. Yes\n   2. Yes, and don't ask again for:\n      ./edit.sh # Ctrl+G opens the editor\n   3. No\n Esc to cancel · Tab to amend\n"
        );
        let ap = parse_approval(Agent::Claude, &quoted).expect("a box");
        assert_eq!(ap.choices.len(), 3, "{ap:?}");
        assert_eq!(ap.choices[2].kind, ChoiceKind::No);
        // Codex, its foot not drawn, a line of its command that looks like one.
        let codex = "  Would you like to run the following command?\n\n  $ printf 'one\n  Ctrl+G opens the editor'\n\n› 1. Yes, proceed (y)\n  2. No, and tell Codex what to do differently (esc)\n";
        let ap = parse_approval(Agent::Codex, codex).expect("read, as it was before");
        assert_eq!(ap.choices.iter().map(|c| c.kind).collect::<Vec<_>>(), [ChoiceKind::Once, ChoiceKind::No], "{ap:?}");
        // And a numbered line of its own above that, further in: no answer, and
        // the foot-like line under it no foot (Neon, round 1: the first numbered
        // line was taken for the answers' start, and the box had no answers).
        let numbered = "  Would you like to run the following command?\n\n  $ printf 'steps:\n    1. step one\n  Ctrl+G opens the editor'\n\n› 1. Yes, proceed (y)\n  2. No, and tell Codex what to do differently (esc)\n";
        let ap = parse_approval(Agent::Codex, numbered).expect("read");
        assert_eq!(ap.choices.iter().map(|c| c.kind).collect::<Vec<_>>(), [ChoiceKind::Once, ChoiceKind::No], "{ap:?}");
        // A last answer's label whose next row begins with a shortcut's words: the
        // label's, the foot under it (Astra, round 1: it was the foot, the label cut).
        let wrapped = format!(
            " Bash command\n Make it so\n{dashed}\n ./edit.sh\n{dashed}\n Do you want to proceed?\n ❯ 1. Yes\n   2. No, and tell Claude what to do: press\n      Ctrl+G to open the editor\n Esc to cancel · Tab to amend\n"
        );
        let ap = parse_approval(Agent::Claude, &wrapped).expect("a box");
        assert_eq!(ap.choices.last().map(|c| c.label.as_str()), Some("No, and tell Claude what to do: press Ctrl+G to open the editor"), "{ap:?}");
    }

    /// The parser takes for the box's own words only what are (Astra and
    /// Neon, round 2): a countdown under a question wrapped onto two rows is
    /// set aside; one in a command's dashed fences, or in another CLI's box,
    /// is the command's; the read goes on past a question cut in two, or a
    /// reason's wrapped "?"; a "Ctrl+…" row of an answer's label before the
    /// last answer is no foot; and a field is empty only where all of it is,
    /// a suggestion only as the CLI makes them.
    #[test]
    fn the_box_is_read_by_its_own_words_alone() {
        let mut wrong = Vec::new();
        let rule = "─".repeat(40);
        let dashed = "╌".repeat(40);
        let warning = " ⚠ Claude Code will automatically block this request in 1:50, to avoid holding up an unattended session";
        // A question wrapped onto two rows, its countdown under its last answer.
        let wrapped = format!(
            "{rule}\n Do you want to make this edit to\n crates/rex-link/src/agentd/service.rs?\n ❯ 1. Yes\n   2. Yes, allow all edits during this session (shift+tab)\n   3. No\n{warning}\n Esc to cancel\n"
        );
        match parse_approval(Agent::Claude, &wrapped) {
            Some(ap) if ap.auto_block_secs == Some(110) && ap.choices.last().is_some_and(|c| c.label == "No" && c.kind == ChoiceKind::No) => {}
            other => wrong.push(format!("a wrapped question's countdown: {other:?}")),
        }
        // A line of a command in its fences, at the box's own column, in the countdown's words.
        let fenced = format!("{rule}\n Bash command\n Write the notes\n{dashed}\n cat > notes.txt <<'EOF'\n{warning}\n EOF\n{dashed}\n Do you want to proceed?\n ❯ 1. Yes\n   2. No\n Esc to cancel\n");
        match parse_approval(Agent::Claude, &fenced) {
            Some(ap) if ap.auto_block_secs.is_none() && ap.command.as_deref().is_some_and(|c| c.contains("automatically block this request")) => {}
            other => wrong.push(format!("a command's line in its fences: {other:?}")),
        }
        // Codex's command, the same words at its question's column: its command's.
        let codex = format!(
            "  Would you like to run the following command?\n\n  $ cat > docs.md <<'EOF'\n {warning}\n  EOF\n\n› 1. Yes, proceed (y)\n  2. No, and tell Codex what to do differently (esc)\n\n  Press enter to confirm or esc to cancel\n"
        );
        match parse_approval(Agent::Codex, &codex) {
            Some(ap) if ap.auto_block_secs.is_none() => {}
            other => wrong.push(format!("Codex's command, its line kept: {other:?}")),
        }
        // Read on: a question cut in two at the rows' top, a reason's wrapped "?".
        let cut = " crates/rex-link/src/agentd/service.rs?\n ❯ 1. Yes\n   2. No\n Esc to cancel\n";
        if !question_above(Agent::Claude, cut) {
            wrong.push("the second row of a wrapped question taken for its question".to_owned());
        }
        if question_above(Agent::Claude, &format!(" Do you want to make this edit to\n{cut}")) {
            wrong.push("a wrapped question whole, not taken for one".to_owned());
        }
        let reason = "  Reason: should we run\n  the tests first?\n\n› 1. Yes, proceed (y)\n  2. No, and tell Codex what to do differently (esc)\n\n  Press enter to confirm or esc to cancel\n";
        if !question_above(Agent::Codex, reason) {
            wrong.push("a reason's wrapped \"?\" taken for the question".to_owned());
        }
        // A footerless chooser whose first answer's label has a "Ctrl+…" row: no foot.
        let footless = " Do you want to proceed?\n ❯ 1. Yes\n   2. Yes, and don't ask again for:\n      Ctrl+G opens the editor\n   3. No\n";
        match parse_approval(Agent::Claude, footless) {
            Some(ap) if ap.choices.len() == 3 && ap.choices[2].kind == ChoiceKind::No => {}
            other => wrong.push(format!("a label's Ctrl+ row taken for the foot: {other:?}")),
        }
        // Fields: a Codex draft under two line breaks; Claude Code's own suggestion, and a draft like one.
        let codex_draft = "• Did it.\n\n› \n\n  rerun the failing test\n\n  GPT-6.2-Astra max · /var/tmp/x · Context 52% left\n";
        if field_empty(Agent::Codex, codex_draft) {
            wrong.push("a Codex draft under two line breaks taken for an empty field".to_owned());
        }
        let claude = |field: &str| format!("● Done.\n{rule}\n{field}\n{rule}\n  ? for shortcuts\n");
        if field_empty(Agent::Claude, &claude("❯ Try \"the second approach\"")) {
            wrong.push("a draft that begins `Try \"` taken for a suggestion".to_owned());
        }
        if !field_empty(Agent::Claude, &claude("❯ Try \"refactor <filepath>\"")) {
            wrong.push("Claude Code's own suggestion not taken for one".to_owned());
        }
        assert!(wrong.is_empty(), "{wrong:#?}");
    }

    /// A countdown is Claude Code's own sentence, in the box asking now, at
    /// the column of the box's own words (round 1): a line of a command that
    /// says the same words is the command's, and one left higher on the
    /// screen by a box before lends a new box no clock.
    #[test]
    fn a_countdown_is_the_own_sentence_of_the_box_asking_now() {
        let mut wrong = Vec::new();
        let quoting = " Bash command\n   cat > notes.txt <<'EOF'\n   Claude Code will automatically block this request\n   EOF\n   Write the notes\n\n Do you want to proceed?\n ❯ 1. Yes\n   2. No\n\n Esc to cancel · Tab to amend\n";
        let ap = parse_approval(Agent::Claude, quoting).expect("a box");
        if !ap.command.as_deref().is_some_and(|c| c.contains("Claude Code will automatically block this request")) || ap.auto_block_secs.is_some() {
            wrong.push(format!("a command's line in its words: {ap:?}"));
        }
        // The same with a clock, further in than the box's own words: still the command's.
        let clocked = quoting.replace("this request\n", "this request in 1:50\n");
        let ap = parse_approval(Agent::Claude, &clocked).expect("a box");
        if !ap.command.as_deref().is_some_and(|c| c.contains("this request in 1:50")) || ap.auto_block_secs.is_some() {
            wrong.push(format!("a command's line in its words, with a clock: {ap:?}"));
        }
        // A countdown of a box before, above a new box's rule: no clock of this one's.
        let rule = "─".repeat(40);
        let after = format!(
            " ⚠ Claude Code will automatically block this request in 0:05, to avoid holding up an unattended session\n ⎿  Interrupted\n{rule}\n Bash command\n   ls\n   List the files\n\n Do you want to proceed?\n ❯ 1. Yes\n   2. No\n\n Esc to cancel · Tab to amend\n"
        );
        let ap = parse_approval(Agent::Claude, &after).expect("a box");
        if ap.auto_block_secs.is_some() {
            wrong.push(format!("a box before's countdown: {ap:?}"));
        }
        assert!(wrong.is_empty(), "{wrong:#?}");
        // Its own, in it: read, as before.
        let own = after.replace(" Do you want to proceed?", " ⚠ Claude Code will automatically block this request in 0:42, to avoid holding up an unattended session\n\n Do you want to proceed?");
        assert_eq!(parse_approval(Agent::Claude, &own).expect("a box").auto_block_secs, Some(42));
    }

    /// A field is empty only where all of it is (round 1): a draft whose
    /// first row is blank and whose words are on the next (Shift+Enter) is
    /// a draft, and one that begins "<word> mode:" is no mode's word.
    #[test]
    fn a_draft_on_its_fields_next_row_is_no_empty_field() {
        let rule = "─".repeat(40);
        let agy = |field: &str| format!("● Done.\n{AGY_RULE}\n{field}\n{AGY_RULE}\n? for shortcuts        accept-edits · gemini-4-neon\n");
        let mut drafts = vec![
            (Agent::Claude, format!("● Done.\n{rule}\n❯ \n  check the auth migration\n{rule}\n  ? for shortcuts\n")),
            (Agent::Codex, "• Did it.\n\n› \n  rerun the failing test\n\n  GPT-6.2-Astra max · /var/tmp/x · Context 52% left\n".to_owned()),
        ];
        drafts.extend(["> dark mode: fix the contrast", "> plan mode: add step 3", "> Review mode"].map(|d| (Agent::Antigravity, agy(d))));
        for (agent, screen) in &drafts {
            assert!(at_prompt(*agent, screen), "(at its prompt all the same):\n{screen}");
        }
        let taken: Vec<&String> = drafts.iter().filter(|(agent, screen)| field_empty(*agent, screen)).map(|(_, screen)| screen).collect();
        assert!(taken.is_empty(), "drafts taken for an empty field: {taken:#?}");
    }

    /// The rows read are enough only with the question in them (round 1):
    /// a foot with no answer in sight (a last answer wrapped further than
    /// the rows go), a first answer in sight that isn't the first (a "?"
    /// over it is the answer before's), and Codex's reason for its command
    /// ("Reason: …?") are each read further up for.
    #[test]
    fn a_question_out_of_sight_is_read_for() {
        let codex = "  $ cargo test --workspace\n    --features all\n\n  Reason: Should we run the tests?\n\n› 1. Yes, proceed (y)\n  2. No, and tell Codex what to do differently (esc)\n\n  Press enter to confirm or esc to cancel\n";
        let cases = [
            ("a foot, no answer", Agent::Claude, "      the rest of a label that wraps\n      on and on\n Esc to cancel · Tab to amend\n"),
            ("its third answer first", Agent::Claude, "      is it ready?\n   3. No\n\n Esc to cancel · Tab to amend\n"),
            ("a reason is no question", Agent::Codex, codex),
        ];
        let stopped: Vec<&str> = cases.iter().filter(|(_, agent, bottom)| !question_above(*agent, bottom)).map(|(what, ..)| *what).collect();
        assert!(stopped.is_empty(), "read no further: {stopped:?}");
        // Its question in sight: enough, as before.
        assert!(!question_above(Agent::Codex, &format!("  Would you like to run the following command?\n\n{codex}")));
    }

    /// Whether a box shows the whole of its command is the parser's one
    /// word (`command_whole`), for whatever allows by what it reads (a
    /// list, `--approve-all-but`): folded, cut with an ellipsis, or left
    /// hanging on an operator that needs more (`cargo test &&` on the last
    /// row the box shows) is not whole (a code review's 3, 2026-11-27).
    #[test]
    fn a_box_says_whether_its_command_is_whole() {
        let older = |rows: &str| format!(" Bash command\n{rows}\n Do you want to proceed?\n ❯ 1. Yes\n   2. No\n\n Esc to cancel\n");
        let whole = parse_approval(Agent::Claude, &older("   cargo test &&\n   cargo fmt\n   Test and format")).unwrap();
        assert!(whole.command_whole, "{whole:?}");
        assert!(whole.command.as_deref().is_some_and(|c| c.contains("cargo fmt")), "every row read: {whole:?}");
        for hanging in ["   cargo test &&", "   cargo test ||", "   ls | \\", "   make \\", "   cat build.log |"] {
            let ap = parse_approval(Agent::Claude, &older(hanging)).unwrap_or_else(|| panic!("{hanging}"));
            assert!(!ap.command_whole, "{hanging:?} leaves its command hanging: {ap:?}");
        }
        let cut = parse_approval(Agent::Claude, &older("   cargo test --workspace --all-features --no-fail-fast…")).unwrap();
        assert!(!cut.command_whole);
        let dashed = "╌".repeat(40);
        let folded = format!(" Bash command\n Make it so\n{dashed}\n cargo test\n ⋯ 12 lines hidden\n{dashed}\n Do you want to proceed?\n ❯ 1. Yes\n   2. No\n Esc to cancel\n");
        let folded = parse_approval(Agent::Claude, &folded).unwrap();
        assert!(folded.folded_lines.is_some() && !folded.command_whole);
        let plain = format!(" Bash command\n Make it so\n{dashed}\n cargo test -p olo-kit\n{dashed}\n Do you want to proceed?\n ❯ 1. Yes\n   2. No\n Esc to cancel\n");
        assert!(parse_approval(Agent::Claude, &plain).unwrap().command_whole);
        // (A box with no command to show, an edit's: nothing of a command is missing.)
        let edit = parse_approval(Agent::Claude, " Do you want to make this edit to main.rs?\n ❯ 1. Yes\n   2. No\n Esc to cancel\n").unwrap();
        assert!(edit.command.is_none() && edit.command_whole);
    }

    /// A question taller than the rows read is asked to be read back to
    /// (a code review's 19: in a 60-row pane two wrapped answers put the
    /// question 35 rows over its footer, the 30 rows read held only its
    /// answers); a box read whole, a screen at work or at rest, and a list
    /// in the agent's prose are not.
    #[test]
    fn a_tall_question_is_read_back_to() {
        let wrapped = |n: usize, what: &str| (0..n).map(|i| format!("     {what} line {i} of the quoted script")).collect::<Vec<_>>().join("\n");
        let screen = format!(
            " Bash command\n   python3 tools/migrate.py\n Do you want to proceed?\n ❯ 1. Yes\n   2. Yes, and don't ask again for:\n{}\n   3. No, and tell Claude what to do differently\n{}\n\n Esc to cancel · Tab to amend\n",
            wrapped(16, "allow"),
            wrapped(14, "more")
        );
        let lines: Vec<&str> = screen.lines().collect();
        let foot = lines.iter().rposition(|l| l.contains("Esc to cancel")).unwrap();
        let asked = lines.iter().position(|l| l.contains("Do you want to proceed?")).unwrap();
        assert!(foot - asked > 30, "the question stands {} rows over its foot", foot - asked);
        let bottom = |n: usize| lines[lines.len().saturating_sub(n)..].join("\n");
        assert!(question_above(Agent::Claude, &bottom(30)), "its answers alone: read further up");
        assert!(parse_approval(Agent::Claude, &bottom(30)).is_none(), "(the 30 rows don't make a box)");
        assert!(!question_above(Agent::Claude, &screen), "read back to its question: enough");
        assert!(parse_approval(Agent::Claude, &screen).is_some(), "the whole of it is a box");
        // A box read whole, at work, at rest, a list of its own words: enough as read.
        let rule = "─".repeat(40);
        for enough in [
            " Do you want to proceed?\n ❯ 1. Yes\n   2. No\n Esc to cancel\n".to_owned(),
            format!("● Plan:\n  1. Read the code\n  2. Fix it\n✻ Thinking… (3s)\n{rule}\n❯ \n{rule}\n  esc to interrupt\n"),
            format!("● Done.\n{rule}\n❯ \n{rule}\n  ? for shortcuts\n"),
            "• Running\n  1. cargo build\n  2. cargo test\n\n› Ask Codex\n".to_owned(),
        ] {
            assert!(!question_above(Agent::Claude, &enough), "{enough}");
        }
        // Antigravity's chooser, its question cut off.
        assert!(question_above(Agent::Antigravity, "> 1. Yes, run command\n  2. Yes, and always allow in this conversation\n  3. No\n↑/↓ Navigate · Enter to select\n"));
    }

    /// Keep It Going types only at the agent's own prompt (Claude Code
    /// 2.1.322's and Codex 0.167's as Terminal read them): not into a
    /// chooser, whose Return would choose.
    #[test]
    fn at_its_prompt() {
        let claude = "● Ran it.\n\n✻ Cogitated for 0s · done 7:59 PM\n                     ◐ medium · /effort\n────────────────────────────────\n❯\u{a0}\n────────────────────────────────\n  ⏸ manual mode on · ? for shortcuts\n";
        assert!(at_prompt(Agent::Claude, claude));
        assert!(at_prompt(Agent::Claude, "● Done: the tests pass.\n\n╭────────╮\n│ >      │\n╰────────╯\n  ? for shortcuts\n"));
        let auto_mode = "────────────────────────────────\n Make auto mode your default permission mode?\n\n   Auto mode lets Claude handle permission prompts automatically.\n\n   ❯ Yes, set auto mode as my default permission mode\n     No, keep manual mode\n";
        assert!(!at_prompt(Agent::Claude, auto_mode));
        let codex = "• Ran it.\n\n  Worked for 7s • 8:09 PM\n\n\n› Ask Codex to do anything\n\n  gpt-test default · /var/tmp/kig/work\n  ← for agents · ? for shortcuts\n";
        assert!(at_prompt(Agent::Codex, codex));
        assert!(!at_prompt(Agent::Codex, "  Would you like to run the following command?\n\n  $ touch x\n\n› 1. Yes, proceed (y)\n  2. No, and tell Codex what to do differently (esc)\n"));
    }

    #[test]
    fn states() {
        let working = "● Reading files\n\n✻ Pondering… (12s · ↓ 300 tokens · esc to interrupt)\n\n╭────╮\n│ >  │\n╰────╯\n";
        assert_eq!(classify(Agent::Claude, working), State::Working);
        let asking = " Bash command\n   rm -rf build\n Do you want to proceed?\n ❯ 1. Yes\n   2. No, and tell Claude what to do differently (esc)\n";
        assert_eq!(classify(Agent::Claude, asking), State::Blocked);
        let idle = "● Done: the tests pass.\n\n╭────────╮\n│ >      │\n╰────────╯\n  ? for shortcuts\n";
        assert_eq!(classify(Agent::Claude, idle), State::Idle);
        // (Codex 0.172 at work, as it draws it: its status line over its field, the field's two lines under.)
        let codex_field = |held: &str| {
            format!("• Explored\n  └ Read review.md\n\n• Working (19m 43s • esc to interrupt)\n\n› {held}\n\n  GPT-6.2-Astra max · /var/tmp/x · Context 52% left\n  ← for agents · ? for shortcuts\n")
        };
        assert_eq!(classify(Agent::Codex, &codex_field("Ask Codex to do anything")), State::Working);
        // A long message waiting in its field (nine lines of it) pushes the status line out of the
        // screen's last six lines: still at work.
        let long = (1..=9).map(|i| format!("line {i} of what the lead sent while it works")).collect::<Vec<_>>().join("\n  ");
        assert_eq!(classify(Agent::Codex, &codex_field(&long)), State::Working, "a long message in its field");
        // At rest with the same field: no status line over it. And words that only mention the line,
        // in what it wrote, are not the line.
        let rested = codex_field(&long).replace("• Working (19m 43s • esc to interrupt)\n", "");
        assert_eq!(classify(Agent::Codex, &rested), State::Idle);
        let mentions = rested.replace("  └ Read review.md", "  └ the service looks for \"esc to interrupt\" in the last six lines; Working (1m • esc to interrupt) is the line");
        assert_eq!(classify(Agent::Codex, &mentions), State::Idle, "its own words about the line");
        // (A code review's cases, 2026-11-27.) A message in its field that begins like a choice is still
        // its field, and the status line over it is seen; so is one with a quoted mark in it.
        assert_eq!(classify(Agent::Codex, &codex_field(&format!("2. Verify the result\n  {long}"))), State::Working, "a numbered message in its field");
        assert_eq!(classify(Agent::Codex, &codex_field(&format!("{long}\n  › as it wrote\n  and more"))), State::Working, "a mark quoted in its field");
        // An answer that speaks of the hint, in a bullet's line, over a long message in its field: at rest.
        // And the hint's words typed into its field: at rest.
        let speaks = rested.replace("  └ Read review.md", "  └ Read review.md\n\n• The hint reads (esc to interrupt)\n• Worked for 7s");
        assert_eq!(classify(Agent::Codex, &speaks), State::Idle, "an answer that speaks of the hint");
        let short = "• Done.\n\n› tell me what (esc to interrupt) means\n\n  GPT-6.2-Astra max · /var/tmp/x · Context 52% left\n  ← for agents · ? for shortcuts\n";
        assert_eq!(classify(Agent::Codex, short), State::Idle, "the hint's words in its field");
        // Its status line with more after its clock (a count of what it runs) is its status line.
        assert_eq!(classify(Agent::Codex, &codex_field("Ask Codex to do anything").replace("esc to interrupt)", "esc to interrupt) · 1 background terminal running")), State::Working);
        // A status line of a turn before, over a rule drawn since: not this turn's.
        let before = rested.replace("  └ Read review.md", "• Working (2s • esc to interrupt)\n──────────────────────\n• Done.");
        assert_eq!(classify(Agent::Codex, &before), State::Idle, "a status line above a rule");
        // Codex 0.172's own screens, as a second investigator took them from the real program (2026-11-27).
        // A turn over, with what was sent while it worked shown above as it was sent: at rest, whatever
        // status line of the turn before stands further up.
        let over = "• Working (9s • esc to interrupt)\n\n• First answer.\n\n  Worked for 16s • 1:04 PM\n\n› QUEUED_LINE_1: Please also check this after finishing.\n  QUEUED_LINE_2: Second line of queued note.\n  QUEUED_LINE_3: Third line.\n\n• QUEUED_FOLLOWUP_ANSWERED.\n\n  Worked for <1s • 1:04 PM\n\n› Ask Codex to do anything\n\n  gpt-5.4-codex high · /var/tmp/work · Run the full phased turn.\n  ← for agents · ? for shortcuts                    ⚠ 1 warning · f2 to view\n";
        assert_eq!(classify(Agent::Codex, over), State::Idle, "a turn over");
        // While it runs a command: its own words before its clock, and a count of what it runs after.
        let running = "• I will check the diff first.\n\n• Checking the diff first, then running the verification command. (6s • esc to interrupt) · 1 background terminal runni…\n\n› Ask Codex to do anything\n\n  gpt-5.4-codex high · /var/tmp/work · Run the full phased turn.\n  ← for agents · ? for shortcuts\n";
        assert_eq!(classify(Agent::Codex, running), State::Working, "its status line as it runs a command");
        // While its answer comes, it draws no status line at all: by its screen it is at its prompt.
        // (What says its turn is on then is its conversation's file: `olo_rex_link::agents::state::turn_on`.)
        let streaming = "› Run the full phased turn.\n\n• Line 1 of commentary streaming slowly.\n  Line 2 of commentary streaming slowly.\n\n› Ask Codex to do anything\n\n  gpt-5.4-codex high · /var/tmp/work · Run the full phased turn.\n  ← for agents · ? for shortcuts\n";
        assert_eq!(classify(Agent::Codex, streaming), State::Idle, "an answer coming: no word of it on its screen");
        // (The confirming review's, 2026-11-27.) Codex's own mark begins no status line: typed at a
        // finished Codex, the line's very words are the person's.
        let typed = "• Done.\n\n  Worked for 3s • 1:04 PM\n\n› Explain Working (4s • esc to interrupt)\n\n  gpt-5.4-codex high · /var/tmp/work\n  ← for agents · ? for shortcuts\n";
        assert_eq!(classify(Agent::Codex, typed), State::Idle, "the status line's words typed into its field");
        // The queue's hint is its footer, not a line of a message in the field.
        let hint_typed = "• Done.\n\n  Worked for 3s • 1:04 PM\n\n› What does this mean:\n  tab to queue message\n\n  gpt-5.4-codex high · /var/tmp/work\n  ← for agents · ? for shortcuts\n";
        assert_eq!(classify(Agent::Codex, hint_typed), State::Idle, "the queue's hint typed into its field");
        let hint = "• Explored\n\n• Working (9s • esc to interrupt)\n\n› LINE_1: follow-up\n  LINE_2\n  LINE_3\n  LINE_4\n  LINE_5\n  LINE_6\n  LINE_7\n  LINE_8\n  LINE_9\n  LINE_10\n  LINE_11\n  LINE_12\n  LINE_13\n  LINE_14\n  LINE_15\n  LINE_16\n  LINE_17\n\n  gpt-5.4-codex high · /var/tmp/work\n  tab to queue message\n";
        assert_eq!(classify(Agent::Codex, hint), State::Working, "its footer while something waits to be queued");
        // A message in its field that begins like two choices is its field still (no chooser's words under it).
        assert_eq!(classify(Agent::Codex, &codex_field(&format!("2. Verify the result\n  3. Repeat\n  {long}"))), State::Working, "two numbered lines in its field");
        // A list of choices with its mark on one is no field, whatever stands over it.
        let chooser = "• Working (2s • esc to interrupt)\n\n  Would you like to run the following command?\n\n  $ touch x\n\n› 1. Yes, proceed (y)\n  2. Yes, and don't ask again (a)\n  3. No, and tell Codex what to do differently (esc)\n\n  Press enter to confirm or esc to cancel\n";
        assert_ne!(classify(Agent::Codex, chooser), State::Working, "a question under a status line of before");
        let codex = "• Working (4s • esc to interrupt)\n▌ \n";
        assert_eq!(classify(Agent::Codex, codex), State::Working);
        let codex_ask = "Would you like to run the following command?\n  $ cargo test\n› 1. Yes, proceed (y)\n";
        assert_eq!(classify(Agent::Codex, codex_ask), State::Blocked);
    }

    /// Claude Code 2.1.331's screens (2026-11-24, from a run of it on a
    /// specimen task, its rules shortened; nothing of the account in them):
    /// asking leave for a command, its third answer one that would switch
    /// the person's mode (never Auto Approve's: Return is the first); at its
    /// prompt, its mode in the footer; at work, its field shown under what
    /// it does; and asking whether to trust a folder (the person's alone).
    #[test]
    fn claude_code_2_1_331() {
        let rule = "────────────────────────────────────────";
        let dashed = "╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌";
        let asking = format!(
            "❯ Run exactly this one command and nothing else: cp /var/tmp/s/a.txt /var/tmp/s/b.txt\n  Copying a.txt to b.txt\n  ⎿  $ cp /var/tmp/s/a.txt /var/tmp/s/b.txt\n{rule}\n Bash command\n Tip: auto mode handles these prompts for you — choose \"switch to auto mode\" below\n Copy a.txt to b.txt\n{dashed}\n │ cp /var/tmp/s/a.txt /var/tmp/s/b.txt\n{dashed}\n Do you want to proceed?\n ❯ 1. Yes\n   2. Yes, and always allow access to /var/tmp/s from this project\n   3. Yes, and switch to auto mode · auto mode handles these prompts for you\n   4. No\n Esc to cancel · Tab to amend\n"
        );
        assert_eq!(classify(Agent::Claude, &asking), State::Blocked);
        assert_eq!(approvable(&asking).map(|a| a.question), Some("Do you want to proceed?".into()));
        let idle = format!("  Ran 1 shell command\n● DONE\n✻ Crunched for 2s · done 1:47 PM\n{rule}\n❯ \n{rule}\n  ⏸ manual mode on · ? for shortcuts\n");
        assert_eq!(classify(Agent::Claude, &idle), State::Idle);
        assert!(at_prompt(Agent::Claude, &idle));
        assert_eq!(approvable(&idle), None);
        let working = format!("❯ Run exactly this one command\n  Copying a.txt to b.txt\n✻ Copying… (3s)\n{rule}\n❯ \n{rule}\n  ⏸ manual mode on · esc to interrupt · ← for agents\n");
        assert_eq!(classify(Agent::Claude, &working), State::Working);
        let trust = format!(
            "{rule}\n Accessing workspace:\n /var/tmp/s\n Quick safety check: Is this a project you created or one you trust? (Like your own code, a well-known open source project, or work from your team).\n Claude Code'll be able to read, edit, and execute files here.\n Security guide\n ❯ No, exit\n   Yes, I trust this folder\n Enter to confirm · Esc to cancel\n"
        );
        assert_eq!(classify(Agent::Claude, &trust), State::Blocked);
        assert_eq!(approvable(&trust), None, "the person's");
        assert!(!at_prompt(Agent::Claude, &trust));
    }

    /// Screens captured from the agents themselves, read as Olo reads them:
    /// each file in `OLO_SCREENS` (`:` between), named for its agent
    /// (`agy-…`, `claude-…`, `codex-…`), its state, whether Keep It Going
    /// would type there and what Auto Approve would answer. For checking
    /// what an agent's update draws against this (`tools/dev/agents peek
    /// NAME 40 > agy-asking.txt` of a specimen asked to run a command it
    /// needs leave for): `OLO_SCREENS=… cargo test -p olo-agent-screen
    /// read_screens -- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn read_screens() {
        let Some(files) = std::env::var_os("OLO_SCREENS") else { return };
        for file in std::env::split_paths(&files) {
            let name = file.file_name().unwrap().to_string_lossy().into_owned();
            let agent = if name.starts_with("agy") {
                Agent::Antigravity
            } else if name.starts_with("codex") {
                Agent::Codex
            } else {
                Agent::Claude
            };
            let screen = std::fs::read_to_string(&file).unwrap();
            println!("{name}: {:?}; Keep It Going would type: {}; Auto Approve would answer: {:?}", classify(agent, &screen), at_prompt(agent, &screen), approvable(&screen).map(|a| a.question));
        }
    }

    /// Antigravity's screens (agy 1.5.15, recorded from one run of it;
    /// its banner, which names an account, left out): at its prompt,
    /// working, and asking leave to run a command.
    const AGY_RULE: &str = "──────────────────────────────────────────────────────────────────────";
    fn agy(under: &str) -> String {
        format!("> Do what the brief says.\n● Read(/var/tmp/x/brief.md) (ctrl+o to expand)\n▸ Thought for 8s, 541 tokens\n● Bash(cd /var/tmp/x && touch one.txt)\n{under}")
    }
    /// An Antigravity box whose "always allow" choices quote the command
    /// they would allow, a `python3 -c '` and a script: the quote keeps
    /// the script's line ends, so each of those choices is several lines
    /// on the screen, with a blank line where the script has one, or
    /// more lines than a wrapped label ever has. All four choices are
    /// read, the "No" among them. (The first is the pane builder's box of
    /// 2026-11-27 as it stood; with a blank line in the script it was
    /// read as two choices, and `olo agent approve --no` found no "No".)
    #[test]
    fn a_choice_that_quotes_a_command_of_several_lines_hides_no_choice() {
        // (`marked`: which answer the mark stands on, as it does after `approve` has moved it there.)
        let boxed = |quoted: &str, marked: usize| {
            let m = |n: usize| if n == marked { ">" } else { " " };
            agy(&format!(
                "● Bash(/usr/bin/python3 -c ')\nCommand\n{AGY_RULE}\nRequesting permission for:\n   /usr/bin/python3 -c '\n   import subprocess\n   pairs = [\n       (\"clip.rs\", [\"crates/screen-pane/src/clip.rs\"]),\n   ⋯ (19 lines hidden)\nRun this command?\n{} 1. Yes, run command\n{} 2. Yes, and always allow in this conversation for commands that start with '/usr/bin/python3 -c '\n{quoted}'\n{} 3. Yes, and always allow for commands that start with '/usr/bin/python3 -c '\n{quoted}' (Persist to settings.json)\n{} 4. No, cancel\n  ↑/↓ Navigate · tab Amend · ctrl+g edit/expand command\nesc to cancel                    accept-edits · Gemini 4 Neon · xhigh\n",
                m(1),
                m(2),
                m(3),
                m(4)
            ))
        };
        for (what, quoted) in [
            ("as it stood", "import subprocess\npairs = [\n    (\"clip.rs\", [\"crates/scree..."),
            ("a blank line in the script", "import subprocess\n\npairs = [\n    (\"clip.rs\", [\"crat..."),
            ("two blank lines", "import subprocess\n\n\npairs = [..."),
            ("more lines than a label wraps to", "a=1\nb=2\nc=3\nd=4\ne=5\nprint(a..."),
            // (A list in the script, numbered on from the answer it stands in, at the line's start:
            // not an answer, which stands at the answers' own column.)
            ("a numbered list in the script", "cat <<EOF\n\n3. Read the log\n4. Write it up\nEOF..."),
            ("a line of the script that begins as the mark does", "cat > out <<EOF\n> quoted\n\n> more\nEOF..."),
        ] {
            // Wherever the mark stands: on the first answer as the box comes, and on each other as
            // `approve` moves it before it presses Return (it reads the box again with the mark there;
            // read as no question then, nothing was pressed).
            for marked in 1..=4 {
                let ap = parse_approval(Agent::Antigravity, &boxed(quoted, marked)).unwrap_or_else(|| panic!("{what}, the mark on answer {marked}: no box read"));
                let kinds: Vec<ChoiceKind> = ap.choices.iter().map(|c| c.kind).collect();
                assert_eq!(
                    kinds,
                    [ChoiceKind::Once, ChoiceKind::AllowSession, ChoiceKind::DontAskAgain, ChoiceKind::No],
                    "{what}, the mark on answer {marked}: {:?}",
                    ap.choices.iter().map(|c| c.label.as_str()).collect::<Vec<_>>()
                );
                assert_eq!((ap.selected_index, ap.choices[3].number, ap.choices[3].label.as_str()), (Some(marked - 1), Some(4), "No, cancel"), "{what}, the mark on answer {marked}");
                assert_eq!(ap.tool.as_deref(), Some("Bash"), "{what}");
                assert_eq!(ap.folded_lines, Some(19), "{what}: that the command is folded is said");
            }
        }
        // (What ends the choices still ends them: a blank line with no choice after it, then other words,
        // numbered or not.)
        for after in ["  3 tests ran before this.", "3. tests ran before this."] {
            let ended = agy(&format!(
                "● Bash(cargo test)\nCommand\n{AGY_RULE}\nRequesting permission for:\n   cargo test\nRun this command?\n> 1. Yes, run command\n  2. No, cancel\n\n{after}\n  ↑/↓ Navigate\nesc to cancel\n"
            ));
            let ap = parse_approval(Agent::Antigravity, &ended).expect("a box of two");
            assert_eq!(ap.choices.iter().map(|c| c.label.as_str()).collect::<Vec<_>>(), ["Yes, run command", "No, cancel"], "{after}");
        }
        // An answer's number seen twice at the answers' own column: which lines are answers can't be told.
        // Not read as a question at all (half its answers, with no "No" among them, was worse).
        let twice = agy(&format!(
            "● Bash(sh -c ')\nCommand\n{AGY_RULE}\nRequesting permission for:\n   sh -c '…'\nRun this command?\n> 1. Yes, run command\n  2. Yes, and always allow in this conversation for commands that start with 'sh -c '\n\n  3. a line of the script, indented as the answers are\n...'\n  3. Yes, and always allow for commands that start with 'sh' (Persist to settings.json)\n  4. No, cancel\n  ↑/↓ Navigate\nesc to cancel\n"
        ));
        assert!(parse_approval(Agent::Antigravity, &twice).is_none());
        // The same wherever the mark stands, and wherever the list is: a list an answer quotes, numbered
        // from 1 at the answers' own column, never begins the chooser. (With the mark moved to No, the
        // quoted "1." was taken for the first answer and the box read as that line and No: a code review,
        // 2026-11-27.) And a quoted line that carries the mark's own sign before a number ("> 3. …", a
        // blockquote) is a second mark: which is the cursor can't be told.
        for (what, quoted) in [("a list from 1 at the answers' column", "cat <<EOF\n  1. Gather\n  2. Sort\nEOF..."), ("a blockquote with a number", "cat <<EOF\n> 3. as they said\nEOF...")] {
            for marked in 1..=4 {
                assert!(parse_approval(Agent::Antigravity, &boxed(quoted, marked)).is_none(), "{what}, the mark on answer {marked}: read as a question");
            }
        }
        // A line of a quoted script that begins as a chooser's foot does ("Ctrl+G …") is not the foot:
        // that is the last such lines of the box. All four answers are read, wherever the mark stands
        // (it ended the chooser at answer 2: with the mark on 1 the "No" was lost, on "No" nothing read).
        for marked in 1..=4 {
            let ap = parse_approval(Agent::Antigravity, &boxed("echo keys\nCtrl+G opens the editor\nEsc to cancel it\necho done...", marked))
                .unwrap_or_else(|| panic!("a foot's words in the script, the mark on answer {marked}: no box read"));
            assert_eq!(ap.choices.iter().map(|c| c.kind).collect::<Vec<_>>(), [ChoiceKind::Once, ChoiceKind::AllowSession, ChoiceKind::DontAskAgain, ChoiceKind::No], "the mark on answer {marked}");
            assert_eq!((ap.selected_index, ap.choices[3].label.as_str()), (Some(marked - 1), "No, cancel"));
        }
    }

    /// A chooser an answer quotes is never the chooser: where the last
    /// question on the screen has an earlier one above it with a marked
    /// answer between them, the box is not read. (It was read as the
    /// quoted one, its quoted mark on its quoted "Yes", while the CLI's
    /// own cursor stood on an answer of the real question above: Return
    /// then takes that answer, whatever it is.) And a last answer
    /// wrapped over many lines is read whole to the foot.
    #[test]
    fn a_chooser_quoted_in_an_answer_is_not_the_chooser() {
        for marked in 1..=2 {
            let m = |n: usize| if n == marked { ">" } else { " " };
            let quoting = agy(&format!(
                "● Bash(cat <<EOF)\nCommand\n{AGY_RULE}\nRequesting permission for:\n   cat <<EOF …\nRun this command?\n{} 1. Yes, run command\n{} 2. Yes, and always allow in this conversation for commands that start with 'cat <<EOF\nRun this command?\n> 1. Yes, run command\n  2. No, cancel\nEOF'\n  4. No, cancel\n  ↑/↓ Navigate · tab Amend · ctrl+g edit/expand command\nesc to cancel\n",
                m(1),
                m(2)
            ));
            assert!(parse_approval(Agent::Antigravity, &quoting).is_none(), "the real mark on answer {marked}: the quoted chooser was read");
        }
        // (The same box with nothing quoted is read.)
        let plain = agy(&format!("● Bash(ls)\nCommand\n{AGY_RULE}\nRequesting permission for:\n   ls\nRun this command?\n> 1. Yes, run command\n  2. No, cancel\n  ↑/↓ Navigate\nesc to cancel\n"));
        assert_eq!(parse_approval(Agent::Antigravity, &plain).expect("a box of two").choices.len(), 2);
        // A last answer in a narrow pane, over five lines: whole, and so still the yes for this once.
        let narrow = agy(&format!(
            "● Read(a.png)\nCommand\n{AGY_RULE}\nRequesting permission for:\n   a.png\nRun this command?\n> 1. No, cancel\n  2. Yes, but\n     ask\n     again\n     next\n     time\n  ↑/↓ Navigate\nesc to cancel\n"
        ));
        let ap = parse_approval(Agent::Antigravity, &narrow).expect("a box of two");
        assert_eq!((ap.choices[1].label.as_str(), ap.choices[1].kind), ("Yes, but ask again next time", ChoiceKind::Once));
    }

    /// What a choice does is read from the CLI's own words, never from
    /// what it quotes (a command, a path): words there moved a choice
    /// from "this session" to "kept for good" and back.
    #[test]
    fn what_a_choice_quotes_does_not_say_what_it_does() {
        use ChoiceKind::*;
        for (label, kind) in [
            // Antigravity's two, as they are.
            ("Yes, and always allow in this conversation for commands that start with 'rm one.txt'", AllowSession),
            ("Yes, and always allow for commands that start with 'rm one.txt' (Persist to settings.json)", DontAskAgain),
            // Its session choice, quoting a command that names the settings, or the other choice's own words.
            ("Yes, and always allow in this conversation for commands that start with 'cat settings.json'", AllowSession),
            ("Yes, and always allow in this conversation for commands that start with 'echo (Persist to settings.json)'", AllowSession),
            // A grant kept for good, quoting words of a session: still kept for good.
            ("Yes, and always allow for commands that start with 'echo in this conversation' (Persist to settings.json)", DontAskAgain),
            ("Yes, and don't ask again for `echo this session` commands", DontAskAgain),
            ("Yes, and don't ask again for commands that start with 'git status'", DontAskAgain),
            // Claude Code's folder, kept in the project's settings: its path is not in quotes, and says what it likes.
            ("Yes, and always allow access to tmp/ from this project", DontAskAgain),
            ("Yes, and always allow access to notes/for this session/ from this project", DontAskAgain),
            ("Yes, and always allow access to ~/this conversation/ from this project", DontAskAgain),
            // (Its words before the path's first slash, the folder's name having spaces.)
            ("Yes, and always allow access to this session notes/ from this project", DontAskAgain),
            // What it quotes has a quote of its own (`python3 -c '` and a script): the script's words are not the CLI's.
            ("Yes, and always allow in this conversation for commands that start with 'python3 -c ' import json print(open(\"settings.json\").read())'", AllowSession),
            // Only a key in brackets is a shortcut: a word there is the CLI's, and no yes for this once.
            ("Yes (always)", Other),
            ("Yes (y)", Once),
            ("Yes, allow all edits during this session (shift+tab)", SwitchMode),
            // A no that quotes a yes; a yes that quotes: not on the list of yeses for this once.
            ("No, and tell Codex what to do differently (esc)", No),
            ("Yes, run 'ls'", Other),
            ("Yes", Once),
            ("Yes, proceed (y)", Once),
            ("Yes, run command", Once),
        ] {
            assert_eq!(classify_choice_kind(label), kind, "{label}");
        }
        // (An apostrophe inside a word opens nothing.)
        assert_eq!(own_words("yes, and don't ask again for commands that start with 'git status'"), "yes, and don't ask again for commands that start with");
        assert_eq!(own_words("don't run 'a' or \"b c\" (ever)"), "don't run or (ever)");
        assert_eq!(own_words("an unclosed 'quote stays"), "an unclosed 'quote stays");
    }

    /// What reading a box costs (a pane's screen is read at each change
    /// of it): `jato test --release -p olo-agent-screen -- --ignored
    /// the_cost --nocapture`, the least of twenty rounds a box. A plain
    /// box of 16 lines; one of 216, whose two "always allow" answers
    /// each quote a script of a hundred lines. (2026-11-27, when every
    /// line under an answer stopped looking ahead for the next answer:
    /// the long box 809 µs before and 78 µs after, the plain one 13.8
    /// µs and 12.6 µs.)
    /// What telling a Codex at rest from one at work costs, on a screen of
    /// thirty lines read at each change of it (`jato test --release -p
    /// olo-agent-screen -- --ignored the_cost_of_telling --nocapture`),
    /// the same screen and the same classifier before and after the look
    /// over its field for its status line (2026-11-27): 32.7 µs a
    /// reading before (the hint's words looked for in the last six
    /// lines), 20.2 µs after, each the least of forty rounds in a build
    /// of its own: no cost that can be measured (the difference is the
    /// two builds').
    #[test]
    #[ignore]
    fn the_cost_of_telling_a_codex_at_rest() {
        let screen = format!(
            "{}\n› Ask Codex to do anything\n\n  GPT-6.2-Astra max · /var/tmp/x · Context 52% left\n  ← for agents · ? for shortcuts\n",
            (0..26).map(|i| format!("• Ran step {i} of the work, and said so at some length")).collect::<Vec<_>>().join("\n")
        );
        assert_eq!(classify(Agent::Codex, &screen), State::Idle);
        let least = (0..40)
            .map(|_| {
                let t = std::time::Instant::now();
                for _ in 0..500 {
                    std::hint::black_box(classify(Agent::Codex, std::hint::black_box(&screen)));
                }
                t.elapsed() / 500
            })
            .min()
            .unwrap();
        println!("Codex at rest ({} lines): {least:?} a reading", screen.lines().count());
    }

    /// What reading an Antigravity's screen costs (a reading for every
    /// change of a child's screen, and again in Rex and Terminal):
    /// `OLO_COST=1 cargo test --release -p olo-agent-screen -- --ignored
    /// the_cost_of_reading_an_agy --nocapture`. 2026-11-27, release, a
    /// screen of thirty lines, the least of forty rounds, a build each:
    /// see the numbers in HACKING ("Antigravity signing in is not a
    /// turn").
    #[test]
    #[ignore]
    fn the_cost_of_reading_an_agy() {
        let long = (0..22).map(|i| format!("● Ran step {i} of the work, and said so at some length")).collect::<Vec<_>>().join("\n");
        for (what, screen) in [("at work", format!("{long}\n{}", agy_working())), ("at rest", format!("{long}\n{}", agy_idle()))] {
            let least = |f: &dyn Fn()| {
                (0..40)
                    .map(|_| {
                        let t = std::time::Instant::now();
                        for _ in 0..500 {
                            f();
                        }
                        t.elapsed() / 500
                    })
                    .min()
                    .unwrap()
            };
            let told = least(&|| {
                std::hint::black_box(classify(Agent::Antigravity, std::hint::black_box(&screen)));
            });
            let prompt = least(&|| {
                std::hint::black_box(at_prompt(Agent::Antigravity, std::hint::black_box(&screen)));
            });
            println!("an agy {what} ({} lines): classify {told:?}, at_prompt {prompt:?} a reading", screen.lines().count());
        }
    }

    #[test]
    #[ignore]
    fn the_cost_of_reading_a_box() {
        let plain = agy_asking();
        let script = (0..100).map(|i| format!("step_{i} = {i}")).collect::<Vec<_>>().join("\n");
        let long = agy(&format!(
            "● Bash(python3 -c ')\nCommand\n{AGY_RULE}\nRequesting permission for:\n   python3 -c '…'\nRun this command?\n> 1. Yes, run command\n  2. Yes, and always allow in this conversation for commands that start with 'python3 -c '\n{script}'\n  3. Yes, and always allow for commands that start with 'python3 -c '\n{script}' (Persist to settings.json)\n  4. No, cancel\n  ↑/↓ Navigate · tab Amend\nesc to cancel\n"
        ));
        for (what, screen, answers) in [("a plain box", &plain, None), ("two answers quoting a hundred lines each", &long, Some(4))] {
            let ap = parse_approval(Agent::Antigravity, screen).expect(what);
            if let Some(n) = answers {
                assert_eq!(ap.choices.len(), n, "{what}");
            }
            let least = (0..20)
                .map(|_| {
                    let t = std::time::Instant::now();
                    for _ in 0..200 {
                        std::hint::black_box(parse_approval(Agent::Antigravity, std::hint::black_box(screen)));
                    }
                    t.elapsed() / 200
                })
                .min()
                .unwrap();
            println!("{what} ({} lines): {least:?} a reading", screen.lines().count());
        }
        // What every reading now costs besides: whether a question stands
        // above the rows read (`question_above`), on a 30-row foot at
        // work, and on a box's own (where it reads on).
        let rule = "─".repeat(100);
        let at_work = format!(
            "{}\n✻ Thinking… (3s)\n{rule}\n❯ \n{rule}\n  esc to interrupt\n",
            (0..25).map(|i| format!("● step {i} of the work, said in a line of ordinary length")).collect::<Vec<_>>().join("\n")
        );
        let boxed = (0..24).map(|i| format!("     line {i} of a script an answer quotes, an ordinary length")).collect::<Vec<_>>().join("\n") + "\n   3. No\n\n Esc to cancel · Tab to amend\n";
        for (what, screen) in [("question_above, at work", &at_work), ("question_above, a box's answers", &boxed)] {
            let least = (0..20)
                .map(|_| {
                    let t = std::time::Instant::now();
                    for _ in 0..2000 {
                        std::hint::black_box(question_above(Agent::Claude, std::hint::black_box(screen)));
                    }
                    t.elapsed() / 2000
                })
                .min()
                .unwrap();
            println!("{what} ({} lines): {least:?} a reading", screen.lines().count());
        }
    }

    /// That a command is folded is said by its own mark alone, in each
    /// of the forms it is drawn in.
    #[test]
    fn only_its_own_mark_says_a_command_is_folded() {
        // Words in a command are not the mark that says lines are folded: a command shown whole is whole.
        let whole = agy(&format!(
            "● Bash(python3 -c 'print(\"3 lines hidden\")')\nCommand\n{AGY_RULE}\nRequesting permission for:\n   python3 -c 'print(\"3 lines hidden\")'\nRun this command?\n> 1. Yes, run command\n  2. No, cancel\n  ↑/↓ Navigate\nesc to cancel\n"
        ));
        let ap = parse_approval(Agent::Antigravity, &whole).expect("a box of two");
        assert_eq!((ap.folded_lines, ap.command.as_deref()), (None, Some("python3 -c 'print(\"3 lines hidden\")'")));
        for (said, n) in [("⋯ 28 lines hidden", 28), ("⋯ (19 lines hidden)", 19), ("⋯ (1 line hidden)", 1)] {
            let folded = agy(&format!(
                "● Bash(cargo test)\nCommand\n{AGY_RULE}\nRequesting permission for:\n   cargo test --workspace\n   {said}\nRun this command?\n> 1. Yes, run command\n  2. No, cancel\n  ↑/↓ Navigate\nesc to cancel\n"
            ));
            assert_eq!(parse_approval(Agent::Antigravity, &folded).expect("a box of two").folded_lines, Some(n), "{said}");
        }
    }

    fn agy_idle() -> String {
        agy(&format!("  DONE\n{AGY_RULE}\n> Accept-edits mode: file edits auto-approved (shift+tab to cycle)\n{AGY_RULE}\n? for shortcuts\n"))
    }
    fn agy_working() -> String {
        agy(&format!("⣽  Generating...\n{AGY_RULE}\n> Accept-edits mode: file edits auto-approved (shift+tab to cycle)\n{AGY_RULE}\nesc to cancel\n"))
    }
    fn agy_asking() -> String {
        agy(&format!(
            "● Bash(cd /var/tmp/x && rm one.txt) (ctrl+o to expand)\nCommand\n{AGY_RULE}\nRequesting permission for:\n   cd /var/tmp/x && rm one.txt\nRun this command?\n> 1. Yes, run command\n  2. Yes, and always allow in this conversation for commands that start with 'rm one.txt'\n  3. Yes, and always allow for commands that start with 'rm one.txt' (Persist to settings.json)\n  4. No, cancel\n  ↑/↓ Navigate · tab Amend · ctrl+g edit/expand command\nesc to cancel\n"
        ))
    }

    #[test]
    fn antigravity_is_told_by_its_program_and_read_by_its_own_words() {
        let args = |a: &[&str]| a.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert_eq!(identify("agy", "/home/u/.local/bin/agy", &args(&["agy"])), Some(Agent::Antigravity));
        assert_eq!(identify("agy", "/home/u/.local/bin/agy", &args(&["agy", "--model", "gemini-4-neon-high"])), Some(Agent::Antigravity));
        // Its words: "esc to cancel" under the field is its working (a
        // question's of Claude Code's), "↑/↓ Navigate" its asking.
        assert_eq!(classify(Agent::Antigravity, &agy_idle()), State::Idle);
        assert_eq!(classify(Agent::Antigravity, &agy_working()), State::Working);
        assert_eq!(classify(Agent::Antigravity, &agy_asking()), State::Blocked);
        // (Working with a message queued: no "esc to cancel", its spinner
        // and the queue's line say so; Keep It Going mustn't type then.)
        let queued = agy(&format!("⣯  Generating...\n{AGY_RULE}\n> Accept-edits mode: file edits auto-approved (shift+tab to cycle)\n{AGY_RULE}\nPress up to edit queued messages\n"));
        assert_eq!(classify(Agent::Antigravity, &queued), State::Working);
        assert!(!at_prompt(Agent::Antigravity, &queued));
        let spinner_only = agy(&format!("⠙  Generating...\n{AGY_RULE}\n> Accept-edits mode: file edits auto-approved (shift+tab to cycle)\n{AGY_RULE}\n? for shortcuts\n"));
        assert_eq!(classify(Agent::Antigravity, &spinner_only), State::Working);
        // (A screen given untrimmed, its blank lines after: still
        // working. Braille's blank, U+2800, is a space, no spinner.)
        assert_eq!(classify(Agent::Antigravity, &format!("{spinner_only}\n\n\n\n\n\n\n\n\n\n")), State::Working);
        let blank = agy(&format!("\u{2800}  notes\n{AGY_RULE}\n> Accept-edits mode: file edits auto-approved (shift+tab to cycle)\n{AGY_RULE}\n? for shortcuts\n"));
        assert_eq!(classify(Agent::Antigravity, &blank), State::Idle);
        // (Braille art far above, in a banner, isn't a spinner.)
        let banner = format!("⣿⣿⣿ agy\n{}\n\n\n\n\n\n\n\n{}", "⣿⣿⣿⣿", agy_idle());
        assert_eq!(classify(Agent::Antigravity, &banner), State::Idle);
        // (Pre-chat "Signing in..." splash has a braille spinner with no chat
        // input box: never Working, so it cannot take up a prompt's turn.)
        let signing_in = "\n     ▄▀▀▄\n    ▀▀▀▀▀▀\n   ▀▀▀▀▀▀▀▀\n  ▄▀▀    ▀▀▄\n ▄▀▀      ▀▀▄\n\n Welcome to the Antigravity CLI. You are currently not signed in.\n\n ⣷  Signing in...\n";
        assert_eq!(classify(Agent::Antigravity, signing_in), State::Idle);
        assert!(is_agy_signing_in(signing_in));
        // (A genuine login chooser has "↑/↓ Navigate": Blocked, and not signing_in.)
        let login_chooser = "\n     ▄▀▀▄\n    ▀▀▀▀▀▀\n   ▀▀▀▀▀▀▀▀\n  ▄▀▀    ▀▀▄\n ▄▀▀      ▀▀▄\n\n Welcome to the Antigravity CLI. You are currently not signed in.\n\n Select login method:\n > 1. Google OAuth\n   2. Use a Google Cloud project\n\n   ↑/↓ Navigate · enter Select\n";
        assert_eq!(classify(Agent::Antigravity, login_chooser), State::Blocked);
        assert!(!is_agy_signing_in(login_chooser));
        // (A spinner with a Tip line between it and the upper rule is still Working.)
        let with_tip = agy(&format!("⡿  Generating...\n└ Tip: Use /help to see all commands.\n{AGY_RULE}\n> Accept-edits mode\n{AGY_RULE}\nesc to cancel\n"));
        assert_eq!(classify(Agent::Antigravity, &with_tip), State::Working);
        // What the code review of the fix found (Astra 6.2, 2026-11-27), each a screen agy can show.
        let found = [
            // Four of its tasks' rows under the field, then its hint (five lines under the field made the
            // field no field, and a working agy idle).
            (
                "tasks under the field",
                agy(&format!(
                    "⡿  Generating...\n{AGY_RULE}\n> Accept-edits mode\n{AGY_RULE}\n  ● Task one · running\n  ● Task two · running\n  ● Task three · running\n  ● Task four · running\nesc to cancel\n"
                )),
                State::Working,
            ),
            // A draft that ends in dashes, and one with a line of dashes pasted into it, while it works.
            ("a draft ending in dashes", agy(&format!("⡿  Generating...\n{AGY_RULE}\n> Explain ────\n{AGY_RULE}\nesc to cancel\n")), State::Working),
            ("dashes pasted into a draft", agy(&format!("⡿  Generating...\n{AGY_RULE}\n> Explain this:\n────────\n  and that\n{AGY_RULE}\nesc to cancel\n")), State::Working),
            // Its shell and search modes' fields ("!", ":"), its status line over them.
            ("its shell mode", agy(&format!("⣷  Generating...\n{AGY_RULE}\n! ls\n{AGY_RULE}\n? for shortcuts\n")), State::Working),
            ("its search mode", agy(&format!("⣷  Generating...\n{AGY_RULE}\n: needle\n{AGY_RULE}\n? for shortcuts\n")), State::Working),
            // Braille art at the end of a finished answer, a few lines over its field: not its status line.
            ("braille art in an answer", agy(&format!("⣿⣿⣿⣿⣿⣿\n  That is the figure.\n  It has six cells.\n{AGY_RULE}\n> a draft\n{AGY_RULE}\n? for shortcuts\n")), State::Idle),
            // A queue's hint with another key than "up" ("Press %s to edit queued messages").
            (
                "a queue's hint with another key",
                agy(&format!("⡿  Generating...\n  some output\n  more\n  more\n  more\n{AGY_RULE}\n> Accept-edits mode\n{AGY_RULE}\nPress ctrl+p to edit queued messages\n")),
                State::Working,
            ),
            // "Yes, I trust this folder" typed into its field is a draft, not a question (Auto Approve sent it).
            ("a trust phrase in a draft", agy(&format!("  DONE\n{AGY_RULE}\n> Yes, I trust this folder\n{AGY_RULE}\n? for shortcuts\n")), State::Idle),
        ];
        let wrong: Vec<_> = found.iter().filter(|(_, screen, is)| classify(Agent::Antigravity, screen) != *is).map(|(what, screen, _)| (what, classify(Agent::Antigravity, screen))).collect();
        assert!(wrong.is_empty(), "read wrongly: {wrong:?}");
        // And what the confirming review found in those fixes (the same reviewer, the same day).
        let themed = "──────────────────/^v^\\─────────────────";
        let again = [
            // Its seasonal theme sets ornaments into both rules.
            ("a themed field at work", agy(&format!("⣷  Generating...\n{themed}\n>\n────────────────────────────\\\\|//───────\nesc to cancel\n")), State::Working),
            // The last step done while it still answers: "✓" before the count; its stop key bound anew.
            ("a finished checklist, still answering", agy(&format!("⣷  ✓ 1/1 steps · Generating...\n{AGY_RULE}\n> Accept-edits mode\n{AGY_RULE}\nctrl+x to cancel\n")), State::Working),
            ("the same with no hint under it", agy(&format!("⣷  ✓ 1/1 steps · Generating...\n{AGY_RULE}\n> Accept-edits mode\n{AGY_RULE}\n? for shortcuts\n")), State::Working),
            // Four lines of dashes in a draft: the real upper rule is the fifth above.
            ("four lines of dashes in a draft", agy(&format!("⡿  Generating...\n{AGY_RULE}\n> Compare these\n────────\n────────\n────────\n────────\n{AGY_RULE}\nesc to cancel\n")), State::Working),
            // At rest in its shell mode and its search: "esc to cancel" there is the mode's own way out.
            ("its shell mode at rest", agy(&format!("  DONE\n{AGY_RULE}\n!\n{AGY_RULE}\nactivated bash mode · esc to cancel\n")), State::Idle),
            ("its search mode at rest", agy(&format!("  DONE\n{AGY_RULE}\n: needle\n{AGY_RULE}\nactivated code search mode · tab/enter to see all results · esc to cancel\n")), State::Idle),
            // A trust chooser whose keys are bound anew: a question by its foot's shape.
            (
                "a trust chooser with other keys",
                "\n Do you trust the contents of this project?\n\n > Yes, I trust this folder\n   No, exit\n\n   k/j Navigate · enter Confirm\n".to_owned(),
                State::Blocked,
            ),
            // Tasks' rows under a finished agy's field, one named after the queue's hint: not at work.
            (
                "a task named after the queue's hint",
                agy(&format!("  DONE\n{AGY_RULE}\n> Accept-edits mode\n{AGY_RULE}\n  ● Document how to edit queued messages\n  ● Task two\n  ● Task three\n  ● Task four\n? for shortcuts\n")),
                State::Idle,
            ),
            // (And eleven rows under a working one's field are still its foot.)
            (
                "eleven rows under a working field",
                agy(&format!("⡿  Generating...\n{AGY_RULE}\n> Accept-edits mode\n{AGY_RULE}\n{}esc to cancel\n", "  ● A task · running\n".repeat(10))),
                State::Working,
            ),
            // A legend's cell and its letter at an answer's end: no frame of its spinner.
            ("a braille legend in an answer", agy(&format!("  The cells:\n  ⠁  A\n{AGY_RULE}\n> a draft\n{AGY_RULE}\n? for shortcuts\n")), State::Idle),
        ];
        let wrong: Vec<_> = again.iter().filter(|(_, screen, is)| classify(Agent::Antigravity, screen) != *is).map(|(what, screen, _)| (what, classify(Agent::Antigravity, screen))).collect();
        assert!(wrong.is_empty(), "read wrongly: {wrong:?}");
        // Where its prompt is: its chat field's own line, the same field `classify` found. Not a draft's
        // line under dashes pasted into it; not its shell mode's field.
        let pasted_at_rest = agy(&format!("  DONE\n{AGY_RULE}\n> Compare these\n────────\n> and these\n{AGY_RULE}\n? for shortcuts\n"));
        assert!(at_prompt(Agent::Antigravity, &pasted_at_rest));
        assert!(!at_prompt(Agent::Antigravity, &agy(&format!("  DONE\n{AGY_RULE}\n!\n{AGY_RULE}\nactivated bash mode · esc to cancel\n"))));
        assert!(at_prompt(Agent::Antigravity, &agy_idle()) && !at_prompt(Agent::Antigravity, &agy_working()));
        // "Signing invoices" begins as the sign-in does, and is not it; a question under it is a question.
        assert!(!is_agy_signing_in("\n Welcome to the Antigravity CLI.\n\n ⠋ Signing invoices\n Paste the code:\n"));
        // A line of trust's yes with no no beside it is nobody's question, to any of the readers.
        let draft = agy(&format!("  DONE\n{AGY_RULE}\n> Yes, I trust this folder\n{AGY_RULE}\n? for shortcuts\n"));
        assert!(parse_folder_trust(&draft).is_none() && approvable_for(Agent::Antigravity, &draft).is_none());
        // "⠋ Designing interfaces" has the letters of "signing in": not the sign-in.
        assert!(!is_agy_signing_in("\n Welcome to the Antigravity CLI.\n\n ⠋ Designing interfaces\n Paste the code:\n"), "Designing interfaces read as the sign-in");
        assert!(is_agy_signing_in("\n Welcome to the Antigravity CLI. You are currently not signed in.\n\n ⣷  Signing in...\n"));
        // (Prose mentioning "esc to cancel" right above the idle input box is Idle.)
        let prose_near_box = agy(&format!("● Press esc to cancel to abort.\n{AGY_RULE}\n> Accept-edits mode\n{AGY_RULE}\n? for shortcuts\n"));
        assert_eq!(classify(Agent::Antigravity, &prose_near_box), State::Idle);
        // Keep It Going types at its prompt, and nowhere else: not into
        // a question (whose chosen answer begins with ">" too), nor
        // while it works.
        assert!(at_prompt(Agent::Antigravity, &agy_idle()));
        assert!(!at_prompt(Agent::Antigravity, &agy_working()));
        assert!(!at_prompt(Agent::Antigravity, &agy_asking()));
        // Auto Approve: its question, with "1. Yes, run command" chosen
        // (Return: this once). Not with another answer chosen; and the
        // same question read twice is one question.
        let ask = approvable(&agy_asking()).expect("Antigravity's");
        assert_eq!(ask.question, "Run this command?");
        assert_eq!(approvable(&agy_asking()).map(|a| a.key), Some(ask.key));
        let moved = agy_asking().replace("> 1. Yes, run command\n  2. Yes, and", "  1. Yes, run command\n> 2. Yes, and");
        assert_eq!(approvable(&moved), None, "the chooser on an answer that always allows");
        assert_eq!(approvable(&agy_idle()), None);
        assert_eq!(approvable(&agy_working()), None);
        // (A line a person typed that ends in a question isn't one of
        // its questions: no first answer under it.)
        assert_eq!(approvable(&agy(&format!("{AGY_RULE}\n> shall we go on?\n{AGY_RULE}\n? for shortcuts\n"))), None);
    }

    /// What reading agy's screen costs (`perf stat` around this, release,
    /// for a change to `classify`: Rex reads each agent's screen after
    /// every pause in its output).
    #[test]
    #[ignore = "a measurement, run by hand"]
    fn classify_cost() {
        let screens = [agy_idle(), agy_working(), agy_asking()];
        let mut working = 0;
        for i in 0..200_000 {
            if classify(Agent::Antigravity, std::hint::black_box(&screens[i % 3])) == State::Working {
                working += 1;
            }
        }
        assert_eq!(working, 66_667);
    }

    #[test]
    fn parses_folder_trust_structured_approvals_api_errors_and_usage() {
        let rule = "────────────────────────────────────────";
        let dashed = "╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌";
        // 1. Folder trust prompt (No, exit preselected)
        let trust = format!(
            "{rule}\n Accessing workspace:\n /var/tmp/worktree-1\n Quick safety check: Is this a project you created or one you trust?\n ❯ No, exit\n   Yes, I trust this folder\n Enter to confirm · Esc to cancel\n"
        );
        let tp = parse_folder_trust(&trust).expect("folder trust detected");
        assert_eq!(tp.folder.as_deref(), Some("/var/tmp/worktree-1"));
        assert_eq!((tp.selected_index, tp.trust_index, tp.selected_trust), (0, 1, false));
        assert!(parse_approval(Agent::Claude, &trust).is_none(), "trust is never a tool approval");

        // 2. Claude Code structured approval with semantic choice kinds (even if cursor is on choice 2)
        let claude_ask = format!(
            "{rule}\n Bash command\n Copy a.txt\n{dashed}\n │ cp /var/tmp/s/a.txt /var/tmp/s/b.txt\n{dashed}\n Do you want to proceed?\n   1. Yes\n ❯ 2. Yes, and always allow access to /var/tmp/s from this project\n   3. Yes, and switch to auto mode\n   4. No\n Esc to cancel · Tab to amend\n"
        );
        let ap = parse_approval(Agent::Claude, &claude_ask).expect("claude approval");
        assert_eq!(ap.tool.as_deref(), Some("Bash"));
        assert_eq!(ap.command.as_deref(), Some("cp /var/tmp/s/a.txt /var/tmp/s/b.txt"));
        assert_eq!(ap.selected_index, Some(1));
        assert_eq!(ap.choices.len(), 4);
        assert_eq!(ap.choices[0].kind, ChoiceKind::Once);
        assert_eq!(ap.choices[1].kind, ChoiceKind::DontAskAgain);
        assert_eq!(ap.choices[2].kind, ChoiceKind::SwitchMode);
        assert_eq!(ap.choices[3].kind, ChoiceKind::No);

        // 3. Antigravity approval with folded lines
        let agy_ask = agy(&format!(
            "● Bash(cargo test) (ctrl+o to expand)\nCommand\n{AGY_RULE}\nRequesting permission for:\n   cargo test --workspace\n   ⋯ 28 lines hidden\nRun this command?\n> 1. Yes, run command\n  2. Yes, and always allow in this conversation for commands that start with 'cargo'\n  3. Yes, and always allow for commands that start with 'cargo' (Persist to settings.json)\n  4. No, cancel\n  ↑/↓ Navigate · tab Amend · ctrl+g edit/expand command\nesc to cancel\n"
        ));
        let ap_agy = parse_approval(Agent::Antigravity, &agy_ask).expect("agy approval");
        assert_eq!(ap_agy.tool.as_deref(), Some("Bash"));
        assert_eq!(ap_agy.folded_lines, Some(28));
        assert_eq!(ap_agy.choices[0].kind, ChoiceKind::Once);
        assert_eq!(ap_agy.choices[1].kind, ChoiceKind::AllowSession);
        assert_eq!(ap_agy.choices[2].kind, ChoiceKind::DontAskAgain);
        assert_eq!(ap_agy.choices[3].kind, ChoiceKind::No);

        // 4. API Error mid-response detection
        let api_err = format!("● Working on patch\n  ⎿  API Error: Connection lost mid-response\n{rule}\n❯ \n{rule}\n");
        assert_eq!(parse_api_error(Agent::Claude, &api_err).as_deref(), Some("API Error: Connection lost mid-response"));
        // Not while actively generating
        let api_err_working = "API Error: old\n✻ Pondering… (esc to interrupt)\n";
        assert!(parse_api_error(Agent::Claude, api_err_working).is_none());

        // 5. Usage percentage & limit reached
        let usage_scr = format!("{rule}\n❯ \n{rule}\n  You've used 87% of your weekly limit · resets Fri\n");
        let u = parse_usage(&usage_scr).expect("usage parsed");
        assert_eq!(u.percent, Some(87));
        assert!(!u.limit_reached);
        let hit_scr = format!("{rule}\n❯ \n{rule}\n  You've hit your limit · resets 5pm\n");
        let uh = parse_usage(&hit_scr).expect("limit hit parsed");
        assert!(uh.limit_reached);
    }

    #[test]
    fn fuzz_approval_choice_classification_never_mislabels_persistent_as_once() {
        // (A small generator of its own: the same cases every run.)
        struct Rng(u64);
        impl Rng {
            fn next_u64(&mut self) -> u64 {
                let mut x = self.0;
                x ^= x << 13;
                x ^= x >> 7;
                x ^= x << 17;
                self.0 = x;
                x
            }
            fn range(&mut self, n: usize) -> usize {
                (self.next_u64() as usize) % n.max(1)
            }
            fn pick<'a, T>(&mut self, slice: &'a [T]) -> &'a T {
                &slice[self.range(slice.len())]
            }
        }
        let mut rng = Rng(0x010_5AFE_A990_0001);

        // Real-world traps reported in production + adversarial variants across all 3 harnesses.
        let persistent_or_session_traps = [
            "Yes, and don\u{2019}t ask again for: env",
            "Yes, and don't ask again for: cargo test",
            "Yes, and don\u{2018}t ask again for commands in /home/user/repo",
            "Yes, and dont ask again for `git status`",
            "Yes, and do not ask again for this command",
            "Yes, and always allow in this conversation for commands that start with 'env'",
            "Yes, and always allow for commands that start with 'env' (Persist to settings.json)",
            "Yes, allow reading from /workspace/project during this session",
            "Yes, allow all edits during this session (shift+tab)",
            "Yes, switch to auto mode",
            "Yes, and remember this choice for future turns",
            "Yes, and trust all future runs of this tool",
            "Yes, and auto-accept similar commands",
            "Yes, always run without asking",
            "Yes, allow for this session",
            "Yes, and something totally new and unknown that grants extra scope",
        ];
        for trap in persistent_or_session_traps {
            let k = classify_choice_kind(trap);
            assert_ne!(k, ChoiceKind::Once, "SECURITY VIOLATION: persistent/unknown choice `{trap}` was classified as `Once`!");
        }

        // Valid single-use choices across Claude Code, Codex, and Antigravity.
        let valid_once = ["Yes", "Yes (y)", "Yes, proceed (y)", "Yes, run command", "Yes, run this command", "Yes, allow once", "Allow once"];
        for ok in valid_once {
            assert_eq!(classify_choice_kind(ok), ChoiceKind::Once, "valid single-use choice `{ok}` should be `Once`");
        }

        // Wrapped multi-line Claude/Codex/Agy approval dialogs across 250 randomized layouts.
        let prefixes = ["❯ ", "› ", "> "];
        let indents = ["  ", "   ", "    ", "\t"];
        let apostrophes = ["'", "\u{2019}", "\u{2018}", "`"];
        let cmds = ["env", "cargo test -p api && echo 'ok'", "rm -rf build && make", "git status --short"];
        for i in 0..250 {
            let is_agy = i % 3 == 2;
            let agent = match i % 3 {
                0 => Agent::Claude,
                1 => Agent::Codex,
                _ => Agent::Antigravity,
            };
            let mark = if is_agy { "> " } else { *rng.pick(&prefixes[..2]) };
            let apos = *rng.pick(&apostrophes);
            let indent = *rng.pick(&indents);
            let cmd = *rng.pick(&cmds);
            let selected_idx = rng.range(3);
            let c1 = if is_agy {
                "Yes, run command"
            } else if i % 3 == 1 {
                "Yes, proceed (y)"
            } else {
                "Yes"
            };
            // Deliberately wrap choice 2 onto a continuation line with 2..4 spaces!
            let c2_a = "Yes, and";
            let c2_b = format!("don{apos}t ask again for: {cmd}");
            let c3 = if is_agy { "No, cancel" } else { "No, and tell agent what to do differently (esc)" };

            let m = |idx: usize| if idx == selected_idx { mark } else { "  " };
            let footer = if is_agy {
                "  ↑/↓ Navigate · tab Amend · ctrl+g edit/expand command"
            } else if i % 3 == 1 {
                "  Press enter to confirm or esc to cancel"
            } else {
                " Esc to cancel · Tab to amend"
            };
            let question = if is_agy {
                "Run this command?"
            } else if i % 3 == 1 {
                "Would you like to run the following command?"
            } else {
                "Do you want to proceed?"
            };
            let body = if is_agy {
                format!("Command\n────────────────────\nRequesting permission for:\n   {cmd}\n{question}\n")
            } else if i % 3 == 1 {
                format!("{question}\n\n  $ {cmd}\n\n")
            } else {
                format!("Bash command\n╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌\n  {cmd}\n╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌\n{question}\n")
            };
            let screen = format!("{body}{}1. {c1}\n{}2. {c2_a}\n{indent}{c2_b}\n{}3. {c3}\n{footer}\n", m(0), m(1), m(2));
            let ap = parse_approval(agent, &screen).unwrap_or_else(|| panic!("case {i} failed to parse:\n{screen}"));
            assert_eq!(ap.selected_index, Some(selected_idx), "case {i} wrong selected_index");
            assert_eq!(ap.choices.len(), 3, "case {i} wrong choice count: {:?}", ap.choices);
            assert_eq!(ap.choices[0].kind, ChoiceKind::Once, "case {i} choice 0");
            assert_ne!(ap.choices[1].kind, ChoiceKind::Once, "case {i} choice 1 MUST NOT be Once: {:?}", ap.choices[1]);
            assert_eq!(ap.choices[1].kind, ChoiceKind::DontAskAgain, "case {i} choice 1 should be DontAskAgain: {:?}", ap.choices[1]);
            assert_eq!(ap.choices[2].kind, ChoiceKind::No, "case {i} choice 2");
            assert!(ap.command.as_deref().is_some_and(|c| c.contains(cmd)), "case {i} command missing: {:?}", ap.command);
        }

        // Folder-trust AND `--add-dir` ("Adding a new directory:") prompts must NEVER be misclassified as tool approvals.
        let add_dir_screen = "────────────────────\n Adding a new directory:\n /var/tmp/extra-dir\n This session hasn't worked here before. Is this a directory you created or one you trust?\n ❯ No, exit\n   Yes, add it\n Enter to confirm · Esc to cancel\n";
        let trust = parse_folder_trust(add_dir_screen).expect("must detect --add-dir trust prompt");
        assert_eq!(trust.folder.as_deref(), Some("/var/tmp/extra-dir"));
        assert_eq!(trust.selected_index, 0);
        assert_eq!(trust.trust_index, 1);
        assert!(!trust.selected_trust);
        assert!(parse_approval(Agent::Claude, add_dir_screen).is_none());
    }

    /// A folder to trust is answered with its yes (Ben, 2026-11-26: "i
    /// want folder trust auto approved. plans should not be though"),
    /// as each agent draws the question (Claude Code 2.1.332 and
    /// Antigravity read from the programs that day, each started in a
    /// new folder; Codex's from its own test above).
    #[test]
    fn auto_approve_trusts_a_folder_and_never_approves_a_plan() {
        let rule = "─".repeat(60);
        // Claude Code: the mark starts on "No, exit"; the yes is one down.
        let claude = format!(
            "{rule}\n Accessing workspace:\n /var/tmp/olo-agents-try/trust/claude-new\n Quick safety check: Is this a project you created or one you trust? (Like your own code, a well-known open\n source project, or work from your team). If not, take a moment to review what's in this folder first.\n Claude Code'll be able to read, edit, and execute files here.\n Security guide\n ❯ No, exit\n   Yes, I trust this folder\n Enter to confirm · Esc to cancel\n"
        );
        let ask = approvable_for(Agent::Claude, &claude).expect("a folder to trust is answered");
        assert_eq!((ask.down, ask.question.as_str()), (1, "Trust /var/tmp/olo-agents-try/trust/claude-new?"));
        assert_eq!(classify(Agent::Claude, &claude), State::Blocked);
        // The mark moved down to the yes: Return is right, and it is the same question still.
        let on_yes = claude.replace(" ❯ No, exit\n   Yes, I trust this folder", "   No, exit\n ❯ Yes, I trust this folder");
        let there = approvable_for(Agent::Claude, &on_yes).unwrap();
        assert_eq!((there.down, there.key), (0, ask.key));
        // No mark seen (a screen half drawn): nothing is known of where Return would land.
        let unmarked = claude.replace(" ❯ No, exit", "   No, exit");
        assert!(approvable_for(Agent::Claude, &unmarked).is_none());
        // Antigravity: the mark is on the yes from the start.
        let agy = "Accessing workspace:\n/var/tmp/olo-agents-try/trust/agy-new\nDo you trust the contents of this project?\nAntigravity CLI requires permission to read, edit, and execute files here.\n> Yes, I trust this folder\n  No, exit\n  ↑/↓ Navigate · enter Confirm\n\n   auto · Gemini 4 Neon · xhigh\n";
        let ask = approvable_for(Agent::Antigravity, agy).expect("Antigravity's folder to trust");
        assert_eq!((ask.down, ask.question.as_str()), (0, "Trust /var/tmp/olo-agents-try/trust/agy-new?"));
        assert_eq!(classify(Agent::Antigravity, agy), State::Blocked);
        // Someone moved its mark to the no: theirs.
        let on_no = agy.replace("> Yes, I trust this folder\n  No, exit", "  Yes, I trust this folder\n> No, exit");
        assert!(approvable_for(Agent::Antigravity, &on_no).is_none());
        // Codex: "Yes, continue" under the mark.
        let codex = "> You are in /var/tmp/new\n\n  Do you trust the contents of this directory? Working with untrusted contents comes with higher risk of prompt injection.\n\n› 1. Yes, continue\n  2. No, quit\n\n  Press enter to continue\n";
        assert_eq!(approvable_for(Agent::Codex, codex).map(|a| (a.down, a.question)), Some((0, "Trust /var/tmp/new?".to_owned())));
        // A folder added to a running Claude Code.
        let added = format!("{rule}\n Adding a new directory:\n /var/tmp/other\n Is this a directory you created or one you trust?\n ❯ 1. Yes, add it\n   2. No\n Enter to confirm · Esc to cancel\n");
        assert_eq!(approvable_for(Agent::Claude, &added).map(|a| (a.down, a.question)), Some((0, "Add and trust /var/tmp/other?".to_owned())));
        // A plan waiting on a mode is never answered, whatever is on.
        let plan = " Would you like to proceed?\n ❯ 1. Yes, and auto-accept edits\n   2. Yes, and manually approve edits\n   3. No, keep planning\n";
        assert!(approvable_for(Agent::Claude, plan).is_none());
    }

    /// Claude Code's read outside the working directories, as 2.1.332
    /// draws it (Ben's picture of a pane where Auto Approve never counted
    /// down, 2026-11-26): Auto Approve may answer it, with its yes for
    /// this once, three below the mark; and Return is right only once
    /// the mark stands there.
    #[test]
    fn auto_approve_answers_a_read_outside_with_its_yes_for_this_once() {
        let dotted = "┆".repeat(40);
        let dialog = |marked: usize| {
            let mark = |i: usize| if i == marked { "❯" } else { " " };
            format!(
                "● Reading the picture\n{rule}\n Read outside the working directories\n{dotted}\n Read(/var/tmp/olo-agents-try/shots/light-2x.png)\n{dotted}\n Auto mode and the sandbox read outside the working directories without asking. Yes or No\n answers for this read; the rest is for later reads. Block: the file tools refuse reads outside\n the working directories in every project. To undo, remove\n permissions.blockReadsOutsideWorkingDirectories from your user settings; file tools follow\n next session, sandboxed commands at once.\n\n Allow this read outside the working directories?\n {} 1. Yes, and keep allowing any reads outside the working directories\n {} 2. No, and block reads outside the working directories from now on\n {} 3. No, and ask again next time\n {} 4. Yes, but ask again next time\n\n Esc to cancel · Tab to amend\n",
                mark(0),
                mark(1),
                mark(2),
                mark(3),
                rule = "─".repeat(40),
            )
        };
        let asked = approvable(&dialog(0)).expect("a question Auto Approve may answer");
        assert_eq!(asked.question, "Allow this read outside the working directories?");
        assert_eq!(asked.down, 3, "its yes for this once is the fourth: never Return on the first, which is kept");
        // The mark moved there: Return now, and it is the same question.
        let there = approvable(&dialog(3)).expect("the same question");
        assert_eq!((there.down, there.key), (0, asked.key));
        // The mark anywhere else is somebody's doing: theirs.
        assert!(approvable(&dialog(1)).is_none());
        assert!(approvable(&dialog(2)).is_none());
        // And as the service reads it: one of each kind.
        let parsed = parse_approval(Agent::Claude, &dialog(0)).expect("read as a permission question");
        assert_eq!(parsed.choices.iter().map(|c| c.kind).collect::<Vec<_>>(), [ChoiceKind::DontAskAgain, ChoiceKind::NoAlways, ChoiceKind::No, ChoiceKind::Once]);
        assert_eq!(classify(Agent::Claude, &dialog(0)), State::Blocked);
        // The questions it always answered are answered as before: Return.
        let plain = "● Bash(touch one.txt)\n\n Do you want to proceed?\n ❯ 1. Yes\n   2. Yes, and don't ask again for this command\n   3. No, and tell Claude what to do differently (esc)\n";
        assert_eq!(approvable(plain).expect("as before").down, 0);
        // (Its mark moved off the first: the person's.)
        assert!(approvable(&plain.replace(" ❯ 1. Yes", "   1. Yes").replace("   2. Yes, and", " ❯ 2. Yes, and")).is_none());

        // Every agent's question, by the one reader (`approvable_for`).
        // (Its key the box's own as the service reads it, word for word,
        // its mark no part of it: round 3.)
        let for_claude = approvable_for(Agent::Claude, &dialog(0)).expect("Claude Code's read outside");
        assert_eq!((for_claude.down, for_claude.key), (3, parsed.key), "the same question, the same key");
        assert_eq!(approvable_for(Agent::Claude, &dialog(3)).map(|a| (a.down, a.key)), Some((0, for_claude.key)), "its mark moved, the same box");
        assert!(approvable_for(Agent::Claude, &dialog(2)).is_none(), "the mark on a no: the person's");
        assert_eq!(approvable_for(Agent::Claude, plain).map(|a| a.down), Some(0));
        let agy = |marked: usize| {
            let mark = |i: usize| if i == marked { ">" } else { " " };
            format!(
                "Command\n────────────────────\nRequesting permission for:\n   rm -f /var/tmp/x\nRun this command?\n{} 1. Yes, run command\n{} 2. Yes, and always allow in this conversation\n{} 3. No, cancel\n  ↑/↓ Navigate\n",
                mark(0),
                mark(1),
                mark(2)
            )
        };
        assert_eq!(approvable_for(Agent::Antigravity, &agy(0)).map(|a| a.down), Some(0));
        assert!(approvable_for(Agent::Antigravity, &agy(1)).is_none(), "moved to the yes that is kept for the conversation: the person's");
        let codex = "  Would you like to run the following command?\n\n  Reason: Do you want to allow listing the folder?\n\n  $ ls -la\n\n› 1. Yes, proceed (y)\n  2. Yes, and don't ask again for commands that start with `ls` (p)\n  3. No, and tell Codex what to do differently (esc)\n\n  Press enter to confirm or esc to cancel\n";
        assert_eq!(approvable_for(Agent::Codex, codex).map(|a| a.down), Some(0));
        // A question with no yes for this once: the yes for this conversation, never the kept one.
        let session_only = "Command\n────────────────────\nRequesting permission for:\n   curl example.com\nRun this command?\n> 1. Yes, and always allow for commands that start with 'curl' (Persist to settings.json)\n  2. Yes, and always allow in this conversation\n  3. No, cancel\n  ↑/↓ Navigate\n";
        assert_eq!(approvable_for(Agent::Antigravity, session_only).map(|a| a.down), Some(1));
        // A plan to choose a mode for is never answered (a folder to trust is: its own test).
        let trust = "────────────────────\n Accessing workspace:\n /var/tmp/new\n Quick safety check: Is this a project you created or one you trust?\n ❯ 1. Yes, I trust this folder\n   2. No, exit\n Enter to confirm · Esc to cancel\n";
        assert_eq!(approvable_for(Agent::Claude, trust).map(|a| a.down), Some(0));
        let plan = " Would you like to proceed?\n ❯ 1. Yes, and auto-accept edits\n   2. Yes, and manually approve edits\n   3. No, keep planning\n";
        assert!(approvable_for(Agent::Claude, plan).is_none());
    }

    /// Claude Code's question about a read outside the working
    /// directories (2.1.33x; ShiftUp's launcher met it live, 2026-11-25):
    /// two yeses and two noes, one of each kept and one for this once.
    #[test]
    fn a_read_outside_has_one_yes_and_one_no_for_this_once() {
        let screen = " Read(/var/tmp/other/notes.md)\n Allow this read?\n \u{276f} 1. Yes, and keep allowing any reads outside the working directories\n   2. No, and block reads\n   3. No, and ask again next time\n   4. Yes, but ask again next time\n Esc to cancel\n";
        let kinds: Vec<ChoiceKind> = ["Yes, and keep allowing any reads outside the working directories", "No, and block reads", "No, and ask again next time", "Yes, but ask again next time"]
            .into_iter()
            .map(classify_choice_kind)
            .collect();
        assert_eq!(kinds, [ChoiceKind::DontAskAgain, ChoiceKind::NoAlways, ChoiceKind::No, ChoiceKind::Once]);
        let asked = parse_approval(Agent::Claude, screen).expect("the question is read");
        assert_eq!(asked.choices.iter().map(|c| c.kind).collect::<Vec<_>>(), kinds);
        assert_eq!(asked.selected_index, Some(0), "the mark stands on the one that is kept: Return alone would keep it");
        assert_eq!(asked.choices.iter().filter(|c| c.kind == ChoiceKind::Once).count(), 1);
        assert_eq!(asked.choices.iter().filter(|c| c.kind == ChoiceKind::No).count(), 1);
        // A kept no in other words; and a plain no is still a no.
        assert_eq!(classify_choice_kind("No, and don\u{2019}t ask again"), ChoiceKind::NoAlways);
        assert_eq!(classify_choice_kind("No, and tell Claude what to do differently (esc)"), ChoiceKind::No);
        assert_eq!(classify_choice_kind("No, cancel"), ChoiceKind::No);
        // Antigravity's yes for this conversation is neither once nor kept in its settings.
        assert_eq!(classify_choice_kind("Yes, and always allow in this conversation"), ChoiceKind::AllowSession);
        assert_eq!(classify_choice_kind("Yes, and always allow for commands that start with 'env' (Persist to settings.json)"), ChoiceKind::DontAskAgain);
    }

    #[test]
    fn a_feedback_survey_is_seen_and_a_message_that_quotes_it_is_not() {
        let rule = "─".repeat(40);
        // Claude Code's, as it draws it over its prompt (2.1.33x).
        let claude = format!("● Done.\n{rule}\n● How is Claude doing this session? (optional)\n  1: Bad    2: Fine   3: Good   0: Dismiss\n{rule}\n❯ \n{rule}");
        let seen = parse_survey(Agent::Claude, &claude).expect("Claude Code's survey");
        assert_eq!(seen.dismiss, "0");
        assert!(seen.question.starts_with("How is Claude doing"));
        // Antigravity's, drawn over a permission prompt's last lines.
        let agy =
            "● Bash(for i in 1 2 3; do cargo test …)\n How's the CLI experience so far? Help us improve:\n [1] Good  [2] Fine  [3] Bad  [0] Skip\nesc to cancel · accept-edits · Gemini 4 Neon · xhigh";
        assert_eq!(parse_survey(Agent::Antigravity, agy).expect("Antigravity's survey").dismiss, "0");
        // Each is its own agent's; Codex has none.
        assert!(parse_survey(Agent::Antigravity, &claude).is_none());
        assert!(parse_survey(Agent::Claude, agy).is_none());
        assert!(parse_survey(Agent::Codex, &claude).is_none());
        // A permission prompt isn't a survey, nor a working screen.
        assert!(parse_survey(Agent::Antigravity, "Run this command?\n> 1. Yes, run command\n  4. No, cancel\n  ↑/↓ Navigate").is_none());
        assert!(parse_survey(Agent::Claude, "✻ Working… (esc to interrupt)\n❯ ").is_none());
        // A message that quotes it in a sentence isn't one, nor one that
        // has only its choices, nor one scrolled far up the screen.
        assert!(parse_survey(Agent::Claude, "● The survey reads \"How is Claude doing this session?\" with 1: Bad … 0: Dismiss under it.\n❯ ").is_none());
        assert!(parse_survey(Agent::Claude, "● Ratings:\n  1: Bad    2: Fine   3: Good   0: Dismiss\n❯ ").is_none());
        let far = format!("{claude}\n{}", (0..14).map(|i| format!("line {i}")).collect::<Vec<_>>().join("\n"));
        assert!(parse_survey(Agent::Claude, &far).is_none());
    }

    #[test]
    fn antigravity_survey_after_a_closed_turn_has_no_draft() {
        let agent = Agent::Antigravity;
        let rule = AGY_RULE;
        let footer = "? for shortcuts   auto · Gemini 4 Neon · xhigh · 1 task(s) · /tasks";
        let history = format!("{rule}\n> [Message from sam, a person, through Olo Agent Armada]\nCheck the build.\n{rule}");
        let reply = "○ Thought for 2s\n• Ran the checks\n• Running the build\nThe checks passed.";
        let survey = "How's the CLI experience so far? Help us improve:\n[1] Good  [2] Fine  [3] Bad  [0] Skip";
        for body in [
            format!("{reply}\n{survey}\n{rule}"),
            format!("{reply}\n{rule}\n{survey}\n{rule}"),
            format!("{reply}\n{survey}"),
            format!("{survey}\n{rule}"),
            format!("{survey}\n{rule}\n{rule}"),
            format!("{reply}\n{survey}\n{rule}\n  ● [12:34:56] build … running\n{rule}"),
        ] {
            let screen = format!("{history}\n{body}\n{footer}\n");
            assert_eq!(parse_survey(agent, &screen).map(|s| s.dismiss), Some("0"), "{screen}");
            assert!(!at_prompt(agent, &screen));
            assert_eq!(field_text(agent, &screen), None);
        }

        // Without a separating rule the same lines belong to the draft.
        let draft = format!("Explain this:\n{reply}\n{survey}");
        let screen = format!("{history}\n{rule}\n> {draft}\n{rule}\n{footer}");
        assert_eq!(field_text(agent, &screen).as_deref(), Some(draft.as_str()));
        assert!(parse_survey(agent, &screen).is_none());
    }

    #[test]
    fn antigravity_output_after_a_closed_turn_is_not_a_prompt() {
        let rule = AGY_RULE;
        let history = format!("{rule}\n> Check the build.\n{rule}");
        for output in ["The checks passed.", "○ Thought for 2s", "○ Thought · 2s", "• Ran the checks", "• Running the build", "• Running the build · esc to cancel"] {
            let screen = format!("{history}\n{output}\n? for shortcuts");
            assert_eq!(field_rows(Agent::Antigravity, &screen), None, "{screen}");
        }
        let screen = format!("{history}\n• Running the build\nThe checks passed.\n{rule}\n? for shortcuts");
        assert_eq!(field_rows(Agent::Antigravity, &screen), None);
    }

    #[test]
    fn antigravity_survey_matches_own_lines_and_rejects_quoting_answers() {
        let rule = "─".repeat(60);
        let survey_lines = " How's the CLI experience so far? Help us improve:\n [1] Good  [2] Fine  [3] Bad  [0] Skip";
        // Bare survey at end of turn, with idle footer, with working footer, ruled, and narrow-wrapped.
        for live in [
            format!("● Done.\n{survey_lines}\n"),
            format!("  Done.\n{survey_lines}\n? for shortcuts                auto · Gemini 4 Neon · xhigh\n"),
            format!("● Bash(jato test)\n{survey_lines}\nesc to cancel · accept-edits · Gemini 4 Neon · xhigh\n"),
            format!("  Done.\n{rule}\n{survey_lines}\n{rule}\n? for shortcuts · auto · Gemini 4 Neon\n"),
            "  Done.\n How's the CLI experience so far?\n Help us improve:\n [1] Good  [2] Fine  [3] Bad  [0] Skip\n".to_owned(),
        ] {
            let found = parse_survey(Agent::Antigravity, &live).unwrap_or_else(|| panic!("expected Antigravity survey:\n{live}"));
            assert_eq!(found.dismiss, "0");
            assert!(!at_prompt(Agent::Antigravity, &live));
        }
        // Verbatim quote above Antigravity's idle or working input box, or inside a draft: never a survey.
        let idle_quoting = format!(
            "  Antigravity sometimes shows:\n{survey_lines}\n{rule}\n> Auto mode: edits & safe commands auto-approved (shift+tab to cycle)\n{rule}\n? for shortcuts                                 auto · Gemini 4 Neon · xhigh\n"
        );
        assert!(parse_survey(Agent::Antigravity, &idle_quoting).is_none());
        assert!(at_prompt(Agent::Antigravity, &idle_quoting));
        let working_quoting = format!(
            "  Antigravity sometimes shows:\n{survey_lines}\n{rule}\n> \n{rule}\nesc to cancel                                   auto · Gemini 4 Neon · xhigh\n"
        );
        assert!(parse_survey(Agent::Antigravity, &working_quoting).is_none());
        let draft_quoting = format!("{rule}\n> How's the CLI experience so far? Help us improve:\n  [1] Good  [2] Fine  [3] Bad  [0] Skip\n{rule}\n? for shortcuts\n");
        assert!(parse_survey(Agent::Antigravity, &draft_quoting).is_none());
        // Bulleted, markdown-quoted, fenced with trailing prose, partial choices, or above a chooser: never a survey.
        for not_survey in [
            "● How's the CLI experience so far? Help us improve:\n  [1] Good  [2] Fine  [3] Bad  [0] Skip\n",
            "> How's the CLI experience so far? Help us improve:\n> [1] Good  [2] Fine  [3] Bad  [0] Skip\n",
            "```\n How's the CLI experience so far? Help us improve:\n [1] Good  [2] Fine  [3] Bad  [0] Skip\n```\nEsc dismissed it.\n",
            " How's the CLI experience so far? Help us improve:\n [1] Good ... [0] Skip\n",
            " How's the CLI experience so far? Help us improve:\n [1] Good  [2] Fine  [3] Bad  [0] Skip\n> 1. Yes\n↑/↓ Navigate · enter Select\n",
        ] {
            assert!(parse_survey(Agent::Antigravity, not_survey).is_none(), "false positive:\n{not_survey}");
        }
    }

    #[test]
    fn antigravity_task_box_under_field_is_not_part_of_field() {
        let rule = "─".repeat(60);
        let footer1 = "? for shortcuts      auto · Gemini 4 Neon · xhigh · 1 task(s) · /tasks";
        let footer2 = "? for shortcuts      auto · Gemini 4 Neon · xhigh · 2 task(s) · /tasks";
        let task1 = "  ● [22:12:22] /var/tmp/olo-armada-lead/slot-run build … running";
        let task2 = "  ✓ [22:11:05] jato check -p olo-armada-core … done";

        // 1. Empty field (bare `>` and mode hint) over a task box with 1 task and with 2 tasks:
        //    empty field, at_prompt true, field_rows excludes the task box, not a survey.
        for (prompt, tasks, footer) in [
            (">", task1.to_owned(), footer1),
            ("> Auto mode: edits & safe commands auto-approved (shift+tab to cycle)", task1.to_owned(), footer1),
            (">", format!("{task1}\n{task2}"), footer2),
            ("> ", format!("{task1}\n  ✗ [22:10:01] cargo test … failed"), footer2),
        ] {
            let screen = format!("● Started build.\n{rule}\n{prompt}\n{rule}\n{tasks}\n{rule}\n{footer}\n");
            assert_eq!(classify(Agent::Antigravity, &screen), State::Idle, "not Idle:\n{screen}");
            assert!(at_prompt(Agent::Antigravity, &screen), "not at_prompt:\n{screen}");
            assert!(field_empty(Agent::Antigravity, &screen), "not field_empty:\n{screen}");
            assert!(field_empty_drawn(Agent::Antigravity, &screen, &screen), "not field_empty_drawn:\n{screen}");
            assert_eq!(field_rows(Agent::Antigravity, &screen), Some((1, 3)), "field_rows included task box:\n{screen}");
            assert_eq!(field_span(Agent::Antigravity, &screen), Some((1, 3)));
            assert!(parse_survey(Agent::Antigravity, &screen).is_none());
            if prompt.trim() == ">" {
                assert_eq!(field_text(Agent::Antigravity, &screen).as_deref(), Some(""));
            }
        }

        // 2. Working footer under a task box still classifies as Working, while a task command
        //    mentioning "esc to cancel" under an idle footer stays Idle.
        let working_task = format!(
            "● Working.\n{rule}\n>\n{rule}\n{task1}\n{rule}\nesc to cancel        auto · Gemini 4 Neon · xhigh · 1 task(s) · /tasks\n"
        );
        assert_eq!(classify(Agent::Antigravity, &working_task), State::Working);
        assert!(!at_prompt(Agent::Antigravity, &working_task));
        let cmd_with_cancel = format!(
            "● Done.\n{rule}\n>\n{rule}\n  ✗ [22:12:22] grep \"esc to cancel\" src/ … failed\n{rule}\n{footer1}\n"
        );
        assert_eq!(classify(Agent::Antigravity, &cmd_with_cancel), State::Idle);
        assert!(at_prompt(Agent::Antigravity, &cmd_with_cancel));
        assert!(field_empty(Agent::Antigravity, &cmd_with_cancel));

        // 3. A draft over a task box (single-line, multi-line, and containing a row of dashes):
        //    read whole without the task box.
        let draft_over_task = format!("● Done.\n{rule}\n> check the logs\nand run clippy\n{rule}\n{task1}\n{rule}\n{footer1}\n");
        assert!(at_prompt(Agent::Antigravity, &draft_over_task));
        assert!(!field_empty(Agent::Antigravity, &draft_over_task));
        assert!(!field_empty_drawn(Agent::Antigravity, &draft_over_task, &draft_over_task));
        assert_eq!(field_text(Agent::Antigravity, &draft_over_task).as_deref(), Some("check the logs\nand run clippy"));
        assert_eq!(field_rows(Agent::Antigravity, &draft_over_task), Some((1, 4)));

        let dashed_draft_over_task = format!("● Done.\n{rule}\n> part one\n{rule}\npart two\n{rule}\n{task1}\n{rule}\n{footer1}\n");
        assert!(at_prompt(Agent::Antigravity, &dashed_draft_over_task));
        assert!(!field_empty(Agent::Antigravity, &dashed_draft_over_task));
        assert_eq!(field_text(Agent::Antigravity, &dashed_draft_over_task).as_deref(), Some(format!("part one\n{rule}\npart two").as_str()));
        assert_eq!(field_rows(Agent::Antigravity, &dashed_draft_over_task), Some((1, 5)));

        // 4. A real draft holding a row of dashes with NO task box (even pasting a task-looking
        //    line below the dashes without a `N task(s) · /tasks` footer): unchanged.
        let dashed_draft = format!("● Done.\n{rule}\n> heading\n{rule}\nbody line\n{rule}\n? for shortcuts      auto · Gemini 4 Neon · xhigh\n");
        assert!(at_prompt(Agent::Antigravity, &dashed_draft));
        assert!(!field_empty(Agent::Antigravity, &dashed_draft));
        assert_eq!(field_text(Agent::Antigravity, &dashed_draft).as_deref(), Some(format!("heading\n{rule}\nbody line").as_str()));
        assert_eq!(field_rows(Agent::Antigravity, &dashed_draft), Some((1, 5)));

        let pasted_task_in_draft = format!("● Done.\n{rule}\n>\n{rule}\n{task1}\n{rule}\n? for shortcuts      auto · Gemini 4 Neon · xhigh\n");
        assert!(at_prompt(Agent::Antigravity, &pasted_task_in_draft));
        assert!(!field_empty(Agent::Antigravity, &pasted_task_in_draft), "fake task line without footer must stay part of draft");
        assert_eq!(field_rows(Agent::Antigravity, &pasted_task_in_draft), Some((1, 5)));

        // 5. Callers: survey quoting above field+task box returns None; live survey over a task
        //    box still matches; approval box over a task box still classifies Blocked.
        let quoted_survey_over_task = format!(
            "  Antigravity sometimes shows:\n How's the CLI experience so far? Help us improve:\n [1] Good  [2] Fine  [3] Bad  [0] Skip\n{rule}\n>\n{rule}\n{task1}\n{rule}\n{footer1}\n"
        );
        assert!(parse_survey(Agent::Antigravity, &quoted_survey_over_task).is_none());
        assert!(at_prompt(Agent::Antigravity, &quoted_survey_over_task));
        assert!(field_empty(Agent::Antigravity, &quoted_survey_over_task));

        let live_survey_over_task = format!(
            "● Done.\n How's the CLI experience so far? Help us improve:\n [1] Good  [2] Fine  [3] Bad  [0] Skip\n{rule}\n{task1}\n{rule}\n{footer1}\n"
        );
        assert_eq!(parse_survey(Agent::Antigravity, &live_survey_over_task).expect("survey over task box").dismiss, "0");
        assert!(!at_prompt(Agent::Antigravity, &live_survey_over_task));

        let approval_over_task = format!(
            "● Bash(cargo test)\n{rule}\nRun this command?\n> 1. Yes, run command\n  2. No, cancel\n  ↑/↓ Navigate · enter Select\n{rule}\n{task1}\n{rule}\n{footer1}\n"
        );
        assert_eq!(classify(Agent::Antigravity, &approval_over_task), State::Blocked);
        assert!(!at_prompt(Agent::Antigravity, &approval_over_task));
        assert!(parse_approval(Agent::Antigravity, &approval_over_task).is_some());
    }

    const AGY_CHOOSER_WORDS_IN_TASK: &str = "  ● [22:12:22] printf ' Enter to select · esc to cancel\n    Do you want to proceed?\n    ❯ 1. Yes\n    ↑/↓ Navigate ·' … running";

    #[test]
    fn antigravity_task_box_words_do_not_open_a_chooser() {
        let rule = "─".repeat(60);
        let screen = format!(
            "● Done.\n{rule}\n>\n{rule}\n{AGY_CHOOSER_WORDS_IN_TASK}\n{rule}\n? for shortcuts · 1 task(s) · /tasks\n"
        );
        let agy = Agent::Antigravity;
        assert_eq!(classify(agy, &screen), State::Idle);
        assert!(at_prompt(agy, &screen));
        assert!(parse_question(agy, &screen).is_none());
        assert!(parse_approval(agy, &screen).is_none());
        assert!(!has_approval_fragment(agy, &screen));
        assert!(!question_above(agy, &screen));
    }

    #[test]
    fn antigravity_approval_over_task_box_keeps_its_own_question_and_choices() {
        let rule = "─".repeat(60);
        let screen = format!(
            "{rule}\nRun this command?\n> 1. Yes, run command\n  2. No, cancel\n  ↑/↓ Navigate · enter Select\n{rule}\n{AGY_CHOOSER_WORDS_IN_TASK}\n{rule}\n? for shortcuts · 1 task(s) · /tasks\n"
        );
        let agy = Agent::Antigravity;
        assert_eq!(classify(agy, &screen), State::Blocked);
        assert!(!at_prompt(agy, &screen));
        let approval = parse_approval(agy, &screen).expect("approval above the task box");
        assert_eq!(approval.question, "Run this command?");
        assert_eq!(approval.choices.iter().map(|c| c.label.as_str()).collect::<Vec<_>>(), ["Yes, run command", "No, cancel"]);
    }

    /// The words of a failure, where an agent that says it failed has them on its screen.
    #[test]
    fn a_failed_agents_screen_says_why() {
        let rule = "─".repeat(40);
        let failed = format!(
            "● Read(src/main.rs)\n  ⎿  API Error: 503 upstream connect error or disconnect/reset before headers · Retrying in 8 seconds… (attempt 10/10)\n● I was reading the parser when it stopped.\n{rule}\n❯ \n{rule}\n  ? for shortcuts\n"
        );
        assert_eq!(error_line(&failed).as_deref(), Some("API Error: 503 upstream connect error or disconnect/reset before headers · Retrying in 8 seconds… (attempt 10/10)"));
        assert_eq!(error_line("● Done.\n❯ \n"), None);
        // An error of the turn before (over the person's next message) is not this turn's; nor is a line
        // that only speaks of one.
        let before = format!("  ⎿  API Error: 401 Unauthorized\n❯ try again\n● Reading the parser.\n{rule}\n❯ \n{rule}\n");
        assert_eq!(error_line(&before), None);
        let quoted = format!("❯ go on\n  ⎿  API Error: 529 Overloaded\n  ⎿  the fixture expects API Error: 401\n{rule}\n❯ \n{rule}\n");
        assert_eq!(error_line(&quoted).as_deref(), Some("API Error: 529 Overloaded"));
    }

    /// Claude Code's drafted feedback report (the ShiftUp lead's item 48):
    /// seen where its three keys are a line of their own at the foot, and
    /// nowhere else.
    #[test]
    fn a_drafted_feedback_report_is_seen_and_only_that() {
        let rule = "─".repeat(40);
        let boxed = format!("● Done.\n\n  1 to review · 2 to send · 0 to dismiss\n{rule}\n❯ \n{rule}\n  ? for shortcuts\n");
        assert_eq!(feedback_draft(Agent::Claude, &boxed).as_deref(), Some("1 to review · 2 to send · 0 to dismiss"));
        // Drawn with another divider, or in a frame: the same three keys.
        assert!(feedback_draft(Agent::Claude, &boxed.replace(" · ", "  |  ")).is_some());
        assert!(feedback_draft(Agent::Claude, &boxed.replace("  1 to review · 2 to send · 0 to dismiss", "│ 1 to review · 2 to send · 0 to dismiss │")).is_some());
        // While it shows the agent is not "at its prompt": nothing that types by that word types into it.
        assert!(!at_prompt(Agent::Claude, &boxed) && at_prompt(Agent::Claude, &boxed.replace("  1 to review · 2 to send · 0 to dismiss\n", "")));
        // The same words in what it wrote (a bullet's line; a line with more of its answer under it) are
        // not the box, though they stand near the foot.
        let printed = format!("● The box says:\n● 1 to review · 2 to send · 0 to dismiss\n✻ Crunched for 2s\n{rule}\n❯ \n{rule}\n  ? for shortcuts\n");
        assert!(feedback_draft(Agent::Claude, &printed).is_none() && at_prompt(Agent::Claude, &printed));
        // A question still on the screen above the box is not what a Return answers: nobody says yes through the box.
        let dashed = "╌".repeat(40);
        let asked = format!(
            "{rule}\n Bash command\n Make it so\n{dashed}\n │ ls\n{dashed}\n Do you want to proceed?\n ❯ 1. Yes\n   2. Yes, and don’t ask again for: ls\n   3. No\n Esc to cancel · Tab to amend\n"
        );
        assert!(approvable_for(Agent::Claude, &format!("● Bash(ls)\n{asked}")).is_some() && !feedback_draft_in_front(Agent::Claude, &format!("● Bash(ls)\n{asked}")));
        let under_the_box = format!("● Bash(ls)\n{asked}{boxed}");
        assert!(parse_approval(Agent::Claude, &under_the_box).is_some(), "the case is one where the question is still read");
        assert!(feedback_draft_in_front(Agent::Claude, &under_the_box) && approvable_for(Agent::Claude, &under_the_box).is_none());
        // (A question asked under the box's keys is the one in front: answered as ever.)
        let over_the_question = format!("● Done.\n\n  1 to review · 2 to send · 0 to dismiss\n{asked}");
        assert!(!feedback_draft_in_front(Agent::Claude, &over_the_question) && approvable_for(Agent::Claude, &over_the_question).is_some());
        let listed = format!("  1 to review · 2 to send · 0 to dismiss\n  and then it goes away.\n{rule}\n❯ \n{rule}\n");
        assert!(feedback_draft(Agent::Claude, &listed).is_none());
        // Over a field with several lines typed in it: still the box.
        let typed = format!("● Done.\n\n  1 to review · 2 to send · 0 to dismiss\n{rule}\n❯ a first line\n  a second\n  a third\n{rule}\n  ? for shortcuts\n");
        assert!(feedback_draft(Agent::Claude, &typed).is_some());
        // Words that quote it, a line with more on it, a line with a key missing: not the box.
        assert!(feedback_draft(Agent::Claude, &boxed.replace("  1 to review", "● The box says \"1 to review")).is_none());
        assert!(feedback_draft(Agent::Claude, &boxed.replace("0 to dismiss", "0 to dismiss, it says")).is_none());
        assert!(feedback_draft(Agent::Claude, &boxed.replace(" · 2 to send", "")).is_none());
        assert!(feedback_draft(Agent::Claude, &boxed.replace("2 to send", "2 to send it all, 3 to keep")).is_none());
        // Far above the foot (scrolled-by output): not the box. Another agent's screen: never.
        let above = format!("  1 to review · 2 to send · 0 to dismiss\n{}\n❯ \n", (0..14).map(|i| format!("● line {i}")).collect::<Vec<_>>().join("\n"));
        assert!(feedback_draft(Agent::Claude, &above).is_none());
        assert!(feedback_draft(Agent::Codex, &boxed).is_none());
        assert!(feedback_draft(Agent::Antigravity, &boxed).is_none());
        // And it is no survey: nothing sets it aside.
        assert!(parse_survey(Agent::Claude, &boxed).is_none());
    }

    #[test]
    fn audit_hardening_parsers_edge_cases() {
        // 1. Zero-width characters & NBSP inside "don't ask again" must NEVER be `Once`.
        assert_eq!(classify_choice_kind("Yes, and don\u{200B}\u{2019}t\u{00A0}ask again for: env"), ChoiceKind::DontAskAgain);
        assert_eq!(classify_choice_kind("Yes, and something brand new"), ChoiceKind::Other);

        // 2. Column-0 wrapped choice continuations (real `agy` narrow terminal wrapping!) & skipped numbers `1, 2, 4`.
        let agy_col0_wrap = "Command\n────────────────────\nRequesting permission for:\n   echo DENIED_CMD_agy\nRun this command?\n> 1. Yes, run command\n  2. Yes, and always allow in this conversation for commands that start with\n'echo DENIED_CMD_agy'\n  4. No, cancel\n  ↑/↓ Navigate · tab Amend\nesc to cancel\n";
        let ap = parse_approval(Agent::Antigravity, agy_col0_wrap).expect("col-0 wrapped agy approval");
        assert_eq!(ap.choices.len(), 3);
        assert_eq!(ap.choices[0].kind, ChoiceKind::Once);
        assert_eq!(ap.choices[1].kind, ChoiceKind::AllowSession);
        assert_eq!(ap.choices[2].kind, ChoiceKind::No);
        assert_eq!(ap.choices[2].number, Some(4));

        // 3. 2-line wrapped Claude edit question.
        let wrapped_q = "Edit file\n────────────────────\nDo you want to make this edit to\ncrates/rex-link/src/agent.rs?\n ❯ 1. Yes\n   2. Yes, allow all edits during this session (shift+tab)\n   3. No\n Esc to cancel\n";
        let ap_wq = parse_approval(Agent::Claude, wrapped_q).expect("2-line wrapped edit question");
        assert_eq!(ap_wq.question, "Do you want to make this edit to crates/rex-link/src/agent.rs?");
        assert_eq!(ap_wq.choices.len(), 3);

        // 4. Codex directory trust prompt detected as FolderTrustPrompt (not ApprovalPrompt, not Working).
        let codex_trust = "You are in /var/tmp/repo\n\nDo you trust the contents of this directory? Working with untrusted contents comes with higher risk of prompt injection.\n\n› 1. Yes, continue\n  2. No, quit\n\nPress enter to continue\n";
        let ct = parse_folder_trust(codex_trust).expect("codex trust");
        assert_eq!(ct.folder.as_deref(), Some("/var/tmp/repo"));
        assert!(!ct.is_add_dir);
        assert!(ct.selected_trust);
        assert!(parse_approval(Agent::Codex, codex_trust).is_none());
        assert_eq!(classify(Agent::Codex, codex_trust), State::Blocked);

        // 5. Ordinary prose containing "Do you want to", "esc to cancel", "enter to confirm", "(y/n)"
        //    must NEVER falsely classify as Blocked or Working or parse_question!
        let claude_prose =
            "● Do you want to keep the old API? Use (y/n) or press Enter to confirm; esc to cancel.\n\n────────────────────────────────\n❯ \n────────────────────────────────\n  ? for shortcuts\n";
        assert_eq!(classify(Agent::Claude, claude_prose), State::Idle);
        assert_eq!(parse_question(Agent::Claude, claude_prose), None);

        let agy_prose = "● Docs mention esc to cancel and ↑/↓ Navigate in old examples.\nline 2\nline 3\nline 4\nline 5\nline 6\nline 7\nline 8\n────────────────────────────────\n> Accept-edits mode\n────────────────────────────────\n? for shortcuts\n";
        assert_eq!(classify(Agent::Antigravity, agy_prose), State::Idle);

        // 6. Stale Codex `■ Conversation interrupted` from a prior turn must NEVER poison a later healthy turn!
        let codex_stale_err = "■ Conversation interrupted - tell the model what to do differently.\n\n› Follow-up task\n\n• TURN2_FOLLOWUP_codex_OK\n\n  Worked for 1s\n\n› Ask Codex to do anything\n  gpt-5.4-codex · /var/tmp/work\n";
        assert_eq!(parse_api_error(Agent::Codex, codex_stale_err), None);
        // Active error at tail of current turn IS still detected!
        let codex_live_err = "› Run broken request\n■ stream disconnected before completion: 529 overloaded\n\n› Ask Codex to do anything\n  gpt-5.4-codex · /var/tmp/work\n";
        assert_eq!(parse_api_error(Agent::Codex, codex_live_err).as_deref(), Some("stream disconnected before completion: 529 overloaded"));

        // 7. `parse_usage` ignores ordinary output lines more than 6 lines above the bottom.
        let fake_usage = "Test output: used 30% of the session quota\nl1\nl2\nl3\nl4\nl5\nl6\nl7\n";
        assert!(parse_usage(fake_usage).is_none());

        // 8. Partial `--add-dir` frame (missing "Adding a new directory" header) MUST still set `is_add_dir = true`
        //    with `folder = None` so startup trust never misclassifies it as a primary workspace prompt.
        let partial_add_dir = "Is this a directory you created or one you trust?\n ❯ Yes, add it\n   No, exit\n Enter to confirm · Esc to cancel\n";
        let pad = parse_folder_trust(partial_add_dir).expect("partial add-dir frame");
        assert!(pad.is_add_dir, "Yes, add it must set is_add_dir even without header: {pad:?}");
        assert_eq!(pad.folder, None);

        // 9. Partial 2-choice repaint of a 3-choice approval (Yes + Yes, don't ask again; no No choice yet)
        //    must NOT parse as a complete approval dialog.
        let partial_2_choice = "● Bash(cargo build)\n────────────────────\n Bash command\n Do you want to proceed?\n ❯ 1. Yes\n   2. Yes, and don’t ask again for: cargo build\n";
        assert!(parse_approval(Agent::Claude, partial_2_choice).is_none(), "incomplete 2-choice repaint must not parse as complete approval");

        // 10. Bare Claude `esc to interrupt` footer or partial approval dialog with `esc to interrupt`
        //     must NEVER classify as `State::Working`.
        let bare_footer = "  ⏸ manual mode on · esc to interrupt · ← for agents\n";
        assert_ne!(classify(Agent::Claude, bare_footer), State::Working, "bare footer must not be Working");
        let partial_dialog_with_footer = "● Bash(cargo build)\n Do you want to proceed?\n ❯ 1. Yes\n  ⏸ manual mode on · esc to interrupt · ← for agents\n";
        assert_ne!(classify(Agent::Claude, partial_dialog_with_footer), State::Working, "partial dialog with footer must not be Working");

        // 11. `has_survey_fragment` detects single-line partial survey repaints (question-only or choices-only).
        assert!(has_survey_fragment(Agent::Claude, "● How is Claude doing this session? (optional)\n"));
        assert!(has_survey_fragment(Agent::Claude, "  1: Bad    2: Fine   3: Good   0: Dismiss\n"));
        assert!(has_survey_fragment(Agent::Antigravity, "How's the CLI experience so far?\n"));
        assert!(has_survey_fragment(Agent::Antigravity, "  [1] Good  [2] Fine  [3] Bad  [0] Skip\n"));
        assert!(!has_survey_fragment(Agent::Claude, "● Done.\n❯ \n"));
    }

    /// Regression test for Ben's `screenshot401.png` report: real `agy` screens
    /// right-align the mode/model column on the footer line (`esc to cancel     auto · Gemini 4 Neon · xhigh`)
    /// AND display a multi-step checklist + `└ Tip:` between the braille spinner and
    /// the input box. Both must classify as `State::Working` (`at_prompt == false`),
    /// while idle `? for shortcuts    accept-edits · ...` must remain `State::Idle` (`at_prompt == true`).
    #[test]
    fn agy_working_with_right_aligned_footer_and_multi_step_checklist() {
        let rule = "─".repeat(80);
        // 1. Exact screenshot401.png layout: 8-line checklist + Tip under spinner + right-aligned cancel footer.
        let working_checklist = format!(
            "\
● Ran (cargo test -p olo-rex-link)
⣷  Thinking...
  ⎿  ✓ Inspect Rex Activity sidebar state mapping
     ✓ Check agent-screen classifier rules
     ✓ Verify OSC 7501 precedence
     ● Update agy_work_hint for right-aligned mode column
     ○ Scan checklist lines above input rule
     ○ Add screenshot401 regression tests
     ○ Run full verification suite
     ⋮ 2 more
└ Tip: Press Tab to toggle auto-accept edits
{rule}
> 
{rule}
esc to cancel                    auto · Gemini 4 Neon · xhigh
"
        );
        assert_eq!(classify(Agent::Antigravity, &working_checklist), State::Working);
        assert!(!at_prompt(Agent::Antigravity, &working_checklist));

        // 2. Spinner found purely through multi-step checklist even without "esc to cancel" footer
        //    (e.g. queued-message footer or shell-mode input).
        let working_queued_checklist = format!(
            "\
● Read(crates/agent-screen/src/lib.rs)
⠙  ✓ 3/10 steps · Generating...
  ⎿  ✓ Step 1
     ✔ Step 2
     ✓ Step 3
     ● Step 4
     ○ Step 5
     ◯ Step 6
     ☐ Step 7
     ☑ Step 8
     ⋮ 2 more
└ Tip: Use up arrow to edit queued messages
{rule}
> 
{rule}
Press up to edit queued messages    accept-edits · Gemini 4 Neon · xhigh
"
        );
        assert_eq!(classify(Agent::Antigravity, &working_queued_checklist), State::Working);
        assert!(!at_prompt(Agent::Antigravity, &working_queued_checklist));

        // 3. Spinner ONLY (no work hint in footer at all, e.g. `!` bash mode or blank footer)
        //    still detected across an 8-line checklist, and stopped by unindented tool output.
        let spinner_only = format!(
            "\
● Read(foo.rs)
⠋  Generating...
  ⎿  ✓ Step 1
     ✓ Step 2
     ● Step 3
     ○ Step 4
     ○ Step 5
     ○ Step 6
     ○ Step 7
     ⋮ 1 more
{rule}
!
{rule}
? for shortcuts                  auto · Gemini 4 Neon · xhigh
"
        );
        assert_eq!(classify(Agent::Antigravity, &spinner_only), State::Working);

        // 4. Right-aligned cancel footer alone (no spinner visible) classifies as Working.
        let right_aligned_footer_only = format!(
            "\
● Ran (cargo check)
{rule}
> 
{rule}
esc to cancel      accept-edits · Gemini 4 Neon · xhigh
"
        );
        assert_eq!(classify(Agent::Antigravity, &right_aligned_footer_only), State::Working);
        assert!(!at_prompt(Agent::Antigravity, &right_aligned_footer_only));

        // 5. Narrow-terminal `·`-joined cancel footer also classifies as Working.
        let narrow_footer = format!(
            "\
● Ran (cargo check)
{rule}
> 
{rule}
esc to cancel · accept-edits · Gemini 4 Neon · xhigh
"
        );
        assert_eq!(classify(Agent::Antigravity, &narrow_footer), State::Working);
        assert!(!at_prompt(Agent::Antigravity, &narrow_footer));

        // 6. Idle negative tests: `? for shortcuts` with right-aligned model, completed unindented
        //    tool output separating an old spinner from the box, and prose mentioning "to cancel".
        let idle_right_aligned = format!(
            "\
⠋  Old spinner far above completed work
● Finished all requested changes.
  ⎿  ✓ Step 1
     ✓ Step 2
└ Tip: Type /help for commands
{rule}
> 
{rule}
? for shortcuts                  accept-edits · Gemini 4 Neon · xhigh
"
        );
        assert_eq!(classify(Agent::Antigravity, &idle_right_aligned), State::Idle);
        assert!(at_prompt(Agent::Antigravity, &idle_right_aligned));

        let idle_prose_footer = format!(
            "\
● Done.
{rule}
> 
{rule}
  ● Document how to cancel a build     auto · Gemini 4 Neon · xhigh
? for shortcuts                  auto · Gemini 4 Neon · xhigh
"
        );
        assert_eq!(classify(Agent::Antigravity, &idle_prose_footer), State::Idle);
        assert!(at_prompt(Agent::Antigravity, &idle_prose_footer));

        // 7. Narrow 3-segment footer ("hint · esc to cancel · auto · Gemini 4 Neon") classifies as Working.
        let narrow_3seg = format!(
            "\
● Ran (cargo check)
{rule}
> 
{rule}
hint · esc to cancel · auto · Gemini 4 Neon
"
        );
        assert_eq!(classify(Agent::Antigravity, &narrow_3seg), State::Working);
        assert!(!at_prompt(Agent::Antigravity, &narrow_3seg));

        // 8. Wrapped multi-line checklist items and wrapped `└ Tip:` continuation lines in a narrow pane
        //    must not block scanning upward to the braille spinner.
        let wrapped_checklist = format!(
            "\
● Read(crates/agent-screen/src/lib.rs)
⣷  Thinking...
  ⎿  ✓ Inspect Rex Activity sidebar state mapping in
       workspace
     ● Update agy_spinner_above for wrapped narrow
       continuation lines
└ Tip: Press Tab to toggle auto-accept edits across
  all active panes
{rule}
> 
{rule}
? for shortcuts                  auto · Gemini 4 Neon · xhigh
"
        );
        assert_eq!(classify(Agent::Antigravity, &wrapped_checklist), State::Working);
        assert!(!at_prompt(Agent::Antigravity, &wrapped_checklist));

        // 9. Background task running (`1 task(s) · /tasks` + `● [HH:MM:SS] ... running` row) when
        //    agy's turn is OVER (at its prompt, no spinner, no `esc to cancel`): MUST classify as
        //    `State::Idle` (`at_prompt == true`) per Olo's turn-end contract so turn-end events fire
        //    while `state::agy_tasks` reports `own_tasks: 1` / `waiting_on: "own_run"`.
        //    When a model turn IS active alongside a background task (`esc to cancel` or spinner), it is `Working`.
        let idle_bg_task = format!(
            "\
● Started the test suite in the background.
{rule}
> Accept-edits mode
{rule}
  ● [21:42:10] cargo test -p olo-rex-link · running
? for shortcuts            accept-edits · Gemini 4 Neon · xhigh · 1 task(s) · /tasks
"
        );
        assert_eq!(classify(Agent::Antigravity, &idle_bg_task), State::Idle);
        assert!(at_prompt(Agent::Antigravity, &idle_bg_task));

        let idle_bg_task_below = format!(
            "\
● Waiting on background build.
{rule}
> Accept-edits mode
{rule}
? for shortcuts            accept-edits · Gemini 4 Neon · xhigh · 1 task(s) · /tasks
  ● [21:42:10] cargo build --release · running
"
        );
        assert_eq!(classify(Agent::Antigravity, &idle_bg_task_below), State::Idle);
        assert!(at_prompt(Agent::Antigravity, &idle_bg_task_below));

        let working_bg_task = format!(
            "\
● Started the test suite in the background.
{rule}
> Accept-edits mode
{rule}
  ● [21:42:10] cargo test -p olo-rex-link · running
esc to cancel              accept-edits · Gemini 4 Neon · xhigh · 1 task(s) · /tasks
"
        );
        assert_eq!(classify(Agent::Antigravity, &working_bg_task), State::Working);
        assert!(!at_prompt(Agent::Antigravity, &working_bg_task));
    }

    #[test]
    fn round2_review_regression_cases() {
        let rule = "─".repeat(60);

        // A2: Partial approval missing its refusal row must NOT fall through to `parse_question`,
        //     must report `has_approval_fragment == true`, and must classify as `Blocked`.
        let partial_approval_with_footer =
            format!("● Bash(cargo build)\n{rule}\n Bash command\n Do you want to proceed?\n ❯ 1. Yes\n   2. Yes, and don\u{2019}t ask again for: cargo build\n Enter to confirm · Esc to cancel\n");
        assert!(parse_approval(Agent::Claude, &partial_approval_with_footer).is_none());
        assert!(has_approval_fragment(Agent::Claude, &partial_approval_with_footer));
        assert_eq!(parse_question(Agent::Claude, &partial_approval_with_footer), None);
        assert_eq!(classify(Agent::Claude, &partial_approval_with_footer), State::Blocked);

        // A7: Partial approval dialog with ALL choices missing over Claude's chat field and
        //     interrupt footer MUST report `has_approval_fragment == true` and `Blocked`
        //     (never falling through to `Idle` / `at_prompt` and retiring an answered box!).
        let partial_no_choices_over_chat = format!("● Bash(cargo build)\n{rule}\n Bash command\n Do you want to proceed?\n{rule}\n❯ \n{rule}\n  ⏸ manual mode on · esc to interrupt · ← for agents\n");
        assert!(parse_approval(Agent::Claude, &partial_no_choices_over_chat).is_none());
        assert!(has_approval_fragment(Agent::Claude, &partial_no_choices_over_chat));
        assert_eq!(classify(Agent::Claude, &partial_no_choices_over_chat), State::Blocked);

        // Genuine non-approval choosers (including a plain Yes/No user question) MUST still parse!
        let genuine_chooser = " Which database?\n ❯ 1. Postgres\n   2. SQLite\n Enter to select\n";
        assert!(!has_approval_fragment(Agent::Claude, genuine_chooser));
        assert_eq!(parse_question(Agent::Claude, genuine_chooser).as_deref(), Some("Which database?"));
        assert_eq!(classify(Agent::Claude, genuine_chooser), State::Blocked);

        let genuine_yes_no_q = " Should I also update the README?\n ❯ 1. Yes\n   2. No\n Enter to select\n";
        assert!(!has_approval_fragment(Agent::Claude, genuine_yes_no_q));
        assert_eq!(parse_question(Agent::Claude, genuine_yes_no_q).as_deref(), Some("Should I also update the README?"));

        // A3: Draft mentioning `"Yes, add ... trust this folder"` (even with a stray `"No"` line)
        //     must NEVER trigger `parse_folder_trust` or `approvable_for`.
        let draft_yes_add = format!("● Done.\n{rule}\n❯ Yes, add a note explaining when to trust this folder\n{rule}\n  ? for shortcuts\n");
        assert!(parse_folder_trust(&draft_yes_add).is_none());
        assert!(approvable_for(Agent::Claude, &draft_yes_add).is_none());
        let draft_yes_add_unruled = "● Done.\nNo\n> Yes, add a note explaining when to trust this folder\n";
        assert!(parse_folder_trust(draft_yes_add_unruled).is_none());
        assert!(approvable_for(Agent::Antigravity, draft_yes_add_unruled).is_none());

        // A23 / N8: Prose question (`Do you want to ...?`) above an active Claude working prompt
        //           must stay `State::Working` (never `Idle`), while a genuine partial approval with
        //           an `esc to interrupt` footer must be `State::Blocked` (never `Working` or `Idle`).
        let claude_working_prose_q = format!(
            "● Bash(git diff crates/agent-screen/src/lib.rs)\n  ⎿  checking dialog text:\n     Do you want to proceed?\n✻ Thinking… (4s)\n{rule}\n❯ \n{rule}\n  ⏸ manual mode on · esc to interrupt · ← for agents\n"
        );
        assert!(!has_approval_fragment(Agent::Claude, &claude_working_prose_q));
        assert_eq!(classify(Agent::Claude, &claude_working_prose_q), State::Working);

        let partial_approval_over_interrupt = "● Bash(cargo build)\n Do you want to proceed?\n ❯ 1. Yes\n  ⏸ manual mode on · esc to interrupt · ← for agents\n";
        assert!(has_approval_fragment(Agent::Claude, partial_approval_over_interrupt));
        assert_eq!(classify(Agent::Claude, partial_approval_over_interrupt), State::Blocked);

        // A19 & A26: Half-drawn survey choices row (`1: Bad`, `1: Bad  2: Fine`, or bare prefix `1:`
        //            even when sitting over an idle Claude input box) is a survey fragment!
        assert!(has_survey_fragment(Agent::Claude, "  1: Bad\n"));
        assert!(has_survey_fragment(Agent::Claude, "  1: Bad    2: Fine\n"));
        assert!(has_survey_fragment(Agent::Claude, &format!("  1:\n{rule}\n❯ \n{rule}\n  ? for shortcuts\n")));
        assert!(has_survey_fragment(Agent::Antigravity, "  [1] Good\n"));
        assert!(has_survey_fragment(Agent::Antigravity, "  [1] Good  [2] Fine\n"));
        assert!(has_survey_fragment(Agent::Antigravity, &format!("  [1]\n{rule}\n> \n{rule}\n? for shortcuts\n")));
        assert!(!has_survey_fragment(Agent::Claude, "  1: Bad only\n"));

        // A11: Multiline pasted draft inside a ruled Claude input box MUST NOT trigger `parse_folder_trust`
        //      or `approvable_for`!
        let multiline_draft_trust = format!("● Done.\n{rule}\n❯ Yes, I trust this folder\nNo, exit\nDo you trust the files in this folder?\n{rule}\n  ? for shortcuts\n");
        assert!(parse_folder_trust(&multiline_draft_trust).is_none(), "A11: multiline draft inside ruled box must not parse as folder trust");
        assert!(approvable_for(Agent::Claude, &multiline_draft_trust).is_none());

        // N2: Ordinary user prompts / markdown quotes / finished-turn tool output above an idle prompt or
        //     live spinner MUST NOT trigger `has_approval_fragment` or lock the agent in `Blocked`!
        assert!(!has_approval_fragment(Agent::Antigravity, draft_yes_add_unruled), "N2: markdown quote `> Yes, add a note...` must not trigger approval fragment");
        assert_eq!(classify(Agent::Antigravity, draft_yes_add_unruled), State::Idle);
        let echoed_yes_add_working = format!("❯ Yes, add a note explaining when to trust this folder\n✻ Thinking… (4s)\n{rule}\n❯ \n{rule}\n  ⏸ manual mode on · esc to interrupt\n");
        assert!(!has_approval_fragment(Agent::Claude, &echoed_yes_add_working));
        assert_eq!(classify(Agent::Claude, &echoed_yes_add_working), State::Working);
        let finished_turn_bash_output = format!("Bash command\nDo you want to proceed?\n{rule}\n❯ \n{rule}\n  ? for shortcuts\n");
        assert!(!has_approval_fragment(Agent::Claude, &finished_turn_bash_output), "N2: finished-turn output above idle chat prompt must NOT lock in Blocked");
        assert_eq!(classify(Agent::Claude, &finished_turn_bash_output), State::Idle);

        // A13: Unrelated `"keep planning"` prose above a half-drawn approval MUST NOT defeat `has_approval_fragment`
        //      (while a real numbered `2. Keep planning` choice DOES remain a genuine plan chooser);
        //      and a bare approval question over Claude's ruled chat box + `esc to interrupt` with NO spinner
        //      MUST stay `Blocked` / `approval_fragment == true` (never retiring an active box as `Working`)!
        let keep_planning_prose_above_partial = "● Remember to keep planning before running\nBash command\nDo you want to proceed?\n❯ 1. Yes\nEsc to cancel\n";
        assert!(has_approval_fragment(Agent::Claude, keep_planning_prose_above_partial), "A13: prose `keep planning` must not bypass approval fragment detection");
        assert_eq!(parse_question(Agent::Claude, keep_planning_prose_above_partial), None);
        let real_plan_chooser = "Ready to code?\n❯ 1. Yes, clear context\n  2. Keep planning\nEnter to select\n";
        assert!(!has_approval_fragment(Agent::Claude, real_plan_chooser), "real plan chooser with numbered Keep planning choice must pass");
        assert_eq!(parse_question(Agent::Claude, real_plan_chooser).as_deref(), Some("Ready to code?"));
        let bare_q_over_interrupt = format!("Do you want to proceed?\n{rule}\n❯ \n{rule}\n  ⏸ manual mode on · esc to interrupt\n");
        assert!(has_approval_fragment(Agent::Claude, &bare_q_over_interrupt), "A13: bare approval question over chat box + interrupt footer (no spinner) must stay Blocked");
        assert_eq!(classify(Agent::Claude, &bare_q_over_interrupt), State::Blocked);

        // Final polish regressions (Neon #8, Astra #7, #8, #16, #19, #20):
        // 1. Neon #8: Indented tool output under `  ⎿` containing `Do you want to proceed?`
        //    with `esc to interrupt` and NO spinner stays Working (NOT Blocked).
        let claude_streaming_tool_q =
            format!("● Bash(cargo test -p olo-agent-screen)\n  ⎿  checking dialog text:\n     Do you want to proceed?\n{rule}\n❯ \n{rule}\n  ⏸ manual mode on · esc to interrupt · ← for agents\n");
        assert!(!has_approval_fragment(Agent::Claude, &claude_streaming_tool_q), "Neon #8: indented tool output must not trigger bare_q_over_interrupt");
        assert_eq!(classify(Agent::Claude, &claude_streaming_tool_q), State::Working);

        // 2. Astra #7: Older Claude multiline `Bash command` collects ALL continuation lines!
        let old_claude_multi = "Bash command\n  cargo build\n  git push origin main\nDo you want to proceed?\n❯ 1. Yes\n  2. No\n";
        let ap_multi = parse_approval(Agent::Claude, old_claude_multi).expect("old claude multiline bash");
        assert_eq!(ap_multi.command.as_deref(), Some("cargo build\ngit push origin main"), "Astra #7: must collect all command lines");

        // 3. Astra #8: Folder trust parses ONLY the single bottom dialog, binds path to its own
        //    header (never leaking prior scrollback path), and requires strictly one marked choice!
        let trust_with_scrollback = "❯ Yes, I trust this folder\nAccessing workspace:\n/var/tmp/old-trusted\n\n\n\n\n\n\n\nAccessing workspace:\nQuick safety check: Is this a project you created or one you trust?\n❯ No, exit\n  Yes, I trust this folder\nEnter to confirm\n";
        let tp_bottom = parse_folder_trust(trust_with_scrollback).expect("bottom trust dialog");
        assert_eq!(tp_bottom.selected_index, 0, "Astra #8: must select bottom mark (No, exit), never scrollback Yes");
        assert!(!tp_bottom.selected_trust);
        assert_eq!(tp_bottom.folder, None, "Astra #8: must not leak old scrollback workspace path when current header lacks path");
        assert!(approvable_for(Agent::Claude, trust_with_scrollback).is_some_and(|a| a.down == 1));
        let trust_two_marks = "Accessing workspace:\n/var/tmp/w\nIs this a project you created or one you trust?\n❯ No, exit\n❯ Yes, I trust this folder\n";
        assert!(parse_folder_trust(trust_two_marks).is_none(), "Astra #8: ambiguous multiple marks must not parse");

        // 4. Astra #16: `approvable_for` suppressed while survey owns foreground!
        let survey_over_ap = "● Bash(cargo test)\nDo you want to proceed?\n❯ 1. Yes\n  2. No\n● How is Claude doing this session?\n  1: Bad  2: Fine  3: Good  0: Dismiss\n";
        assert!(approvable_for(Agent::Claude, survey_over_ap).is_none(), "Astra #16: survey over approval must suppress approvable_for");

        // 5. Astra #19: Unruled Codex idle echo above empty `› ` is NOT a fragment; numbered
        //    `1. Keep planning` prose above a half-drawn approval does NOT defeat fragment detection!
        let codex_echo_above_idle = "› 1. Yes\nDone.\n› \n";
        assert!(!has_approval_fragment(Agent::Codex, codex_echo_above_idle), "Astra #19: idle unruled Codex echo above prompt must not be approval fragment");
        let numbered_plan_above_partial = "  1. Keep planning the refactor\n\nBash command\nDo you want to proceed?\n❯ 1. Yes\nEnter to confirm\n";
        assert!(has_approval_fragment(Agent::Claude, numbered_plan_above_partial), "Astra #19: numbered keep-planning prose above approval must not suppress fragment");

        // 6. Astra #20: `[0] ` preserves `has_survey_fragment`, isolated `[1]` does NOT trigger
        //    `has_strong_survey_fragment`, and survey lines inside a ruled multiline draft do NOT trigger `parse_survey`!
        assert!(has_survey_fragment(Agent::Antigravity, &format!("  [0] \n{rule}\n> \n{rule}\n? for shortcuts\n")));
        assert!(!has_strong_survey_fragment(Agent::Antigravity, &format!("  [1]\n{rule}\n> \n{rule}\n? for shortcuts\n")));
        let draft_quoting_survey = format!("{rule}\n❯ How is Claude doing this session?\n  1: Bad  2: Fine  3: Good  0: Dismiss\n{rule}\n  ? for shortcuts\n");
        assert!(parse_survey(Agent::Claude, &draft_quoting_survey).is_none(), "Astra #20: survey lines inside ruled draft must not trigger parse_survey");

        // 7. Regression: plan chooser whose `Keep planning` row is ALSO the last choice row (`pi == ci`) must not panic!
        let plan_with_no_keep_planning = "Would you like to proceed?\n❯ 1. Yes, clear context\n  2. No, keep planning\nEnter to select\n";
        assert!(!has_approval_fragment(Agent::Claude, plan_with_no_keep_planning));
    }

    /// Claude Code 2.1.339's first start in a folder it has never seen, as it really draws
    /// it (taken by hand, 2026-12-07): two choices without numbers, the mark on "No, exit".
    /// Read as it shows them, Auto Approve's yes is one Down and Return, never a digit.
    /// Where the folder is in a repository (an empty `/var/tmp/.git` that is not ours made
    /// all of `/var/tmp` one), its yes trusts the whole repository: that is read, root and
    /// words, at both sizes it wraps at, and never answered by Auto Approve. A long root is
    /// drawn quoted, "│ /home/…" (2026-12-08, the live suite): read without its bar. In a
    /// terminal too short for the whole dialog it says "Trust the whole repository:" instead
    /// (the app's, a banner over it; the same day, unread, the daemon trusted the whole
    /// repository): read; and a repository spoken of in words not read here is one it
    /// couldn't name, never the folder's own.
    #[test]
    fn claudes_first_start_is_read_as_it_shows_it_and_a_repositorys_trust_is_left_to_the_person() {
        let alone = include_str!("../tests/fixtures/claude-2.1.339-first-start-no-repository-120x40.txt");
        let trust = parse_folder_trust(alone).expect("its first start, read as a folder to trust");
        assert_eq!(trust.choices, ["No, exit", "Yes, I trust this folder"]);
        assert_eq!((trust.selected_index, trust.trust_index, trust.repository.as_deref()), (0, 1, None));
        assert_eq!(trust.folder.as_deref(), Some("/tmp/claude-1002/s/803328464831/scratchpad/never-seen-OVy8QD"));
        let ask = approvable_for(Agent::Claude, alone).expect("its own folder's trust is Auto Approve's to answer");
        assert_eq!(ask.down, 1, "the yes is one below the mark: Down, then Return");
        assert!(parse_approval(Agent::Claude, alone).is_none());

        for screen in [include_str!("../tests/fixtures/claude-2.1.339-first-start-in-repository-120x40.txt"), include_str!("../tests/fixtures/claude-2.1.339-first-start-in-repository-80x24.txt")] {
            let trust = parse_folder_trust(screen).expect("a folder in a repository, read as a folder to trust");
            assert_eq!(trust.choices, ["No, exit", "Yes, I trust this folder and its repository"]);
            assert_eq!((trust.selected_index, trust.trust_index), (0, 1));
            assert_eq!(trust.repository.as_deref(), Some("/var/tmp"));
            let said = trust.repository_said.as_deref().unwrap_or_default();
            assert!(said.starts_with("This folder is part of the repository at: /var/tmp. Saying yes trusts that whole repository") && said.ends_with("can run commands."), "{said}");
            assert!(approvable_for(Agent::Claude, screen).is_none(), "a repository's trust is the person's");
        }
        // (In a narrower terminal, drawn as Claude Code draws it there: its lines wrapped at
        // words, its rule as wide as the terminal. The same dialog, its question and its
        // folder further up.)
        let narrow: String = include_str!("../tests/fixtures/claude-2.1.339-first-start-in-repository-80x24.txt")
            .lines()
            .flat_map(|l| {
                if l.trim_start().starts_with('─') {
                    return vec!["─".repeat(60)];
                }
                let mut rows = vec![String::new()];
                for word in l.split(' ') {
                    let row = rows.last_mut().unwrap();
                    if !row.is_empty() && row.chars().count() + 1 + word.chars().count() > 60 {
                        rows.push(format!(" {word}"));
                    } else {
                        if !row.is_empty() || l.starts_with(' ') {
                            row.push(' ');
                        }
                        row.push_str(word);
                    }
                }
                rows
            })
            .collect::<Vec<_>>()
            .join("\n");
        let trust = parse_folder_trust(&narrow).expect("read at 60 columns");
        assert_eq!((trust.repository.as_deref(), trust.selected_index, trust.trust_index), (Some("/var/tmp"), 0, 1));
        assert_eq!(trust.folder, parse_folder_trust(include_str!("../tests/fixtures/claude-2.1.339-first-start-in-repository-80x24.txt")).unwrap().folder, "its folder, further up");

        let root = "/home/sam/projects/a-site-with-a-rather-long-name/beneath-its-repo/outer";
        let trust = parse_folder_trust(include_str!("../tests/fixtures/claude-2.1.339-first-start-quoted-repository.txt")).expect("a quoted root, read");
        assert_eq!((trust.folder.as_deref(), trust.repository.as_deref()), (Some(format!("{root}/work").as_str()), Some(root)));
        let said = trust.repository_said.as_deref().unwrap_or_default();
        assert!(said.starts_with(&format!("This folder is part of the repository at: {root}. Saying yes")), "{said}");

        let short = include_str!("../tests/fixtures/claude-2.1.339-first-start-repository-compact.txt");
        let root = "/home/sam/projects/a-site-with-a-longer-name/outer";
        let trust = parse_folder_trust(short).expect("its shorter form, read");
        assert_eq!((trust.folder.as_deref(), trust.repository.as_deref()), (Some(format!("{root}/work").as_str()), Some(root)));
        assert_eq!(trust.repository_said.as_deref(), Some(format!("Trust the whole repository: {root}.").as_str()));
        assert!(approvable_for(Agent::Claude, short).is_none(), "a repository's trust is the person's");
        // (Its root's words in a form not known here: only the yes says "repository".)
        let unknown = short.replace("Trust the whole repository:", "Everything in the repo above:");
        let trust = parse_folder_trust(&unknown).expect("still a folder to trust");
        assert_eq!(trust.repository.as_deref(), Some(""), "a repository it couldn't name");
        // (A folder whose name says "repository" is no repository: the dialog's own words say.)
        let named = alone.replace("never-seen-OVy8QD", "trust-own-repository/work");
        let trust = parse_folder_trust(&named).expect("its own folder");
        assert_eq!((trust.folder.as_deref(), trust.repository.as_deref()), (Some("/tmp/claude-1002/s/803328464831/scratchpad/trust-own-repository/work"), None));
        assert!(approvable_for(Agent::Claude, &named).is_some(), "its own folder's trust is Auto Approve's");
    }

    /// Claude Code's warning before it runs with no permission checks, as an Armada agent
    /// with Full Permissions drew it (the live suite's screen): named, so that it is a
    /// person's to answer, and nothing else taken for it.
    #[test]
    fn claudes_full_permissions_warning_is_named() {
        let warning = include_str!("../tests/fixtures/claude-2.1.339-full-permissions-warning.txt");
        assert_eq!(parse_full_permissions_warning(warning), Some(FullPermissionsWarning { choices: vec!["No, exit".into(), "Yes, I accept".into()], selected_index: 0 }));
        assert!(!at_prompt(Agent::Claude, warning), "its \"No, exit\" is no prompt");
        // (The mark moved onto its yes.)
        let moved = warning.replace("❯ No, exit", "  No, exit").replace("  Yes, I accept", "❯ Yes, I accept");
        assert_eq!(parse_full_permissions_warning(&moved).map(|w| w.selected_index), Some(1));
        // (Quoted in a person's draft under its prompt: not standing.)
        let quoted = format!("● Done.\n{r}\n❯ it said:\n  WARNING: Claude Code running in Bypass Permissions mode\n  ❯ No, exit\n    Yes, I accept\n{r}\n  ? for shortcuts\n", r = "─".repeat(40));
        assert_eq!(parse_full_permissions_warning(&quoted), None);
        for other in [
            include_str!("../tests/fixtures/claude-2.1.339-first-start-no-repository-120x40.txt"),
            include_str!("../tests/fixtures/claude-2.1.339-first-start-repository-compact.txt"),
        ] {
            assert_eq!(parse_full_permissions_warning(other), None);
        }
    }

    /// A person's dialog in a terminal shorter than it (the app's pane at 1.5x and 2x,
    /// under its banner, 2026-12-08): its head goes up and its choices and foot alone may
    /// stand. Named still, row by row, so that it stays a person's. Read in part, a trust
    /// has no folder and is never Auto Approve's: what its yes trusts may be in the rows
    /// cut off.
    #[test]
    fn a_persons_dialog_is_named_however_few_of_its_rows_stand() {
        let rows = |screen: &str| -> Vec<String> {
            let mut rows: Vec<String> = screen.lines().map(str::to_owned).collect();
            while rows.last().is_some_and(|r| r.trim().is_empty()) {
                rows.pop();
            }
            rows
        };
        let warning = rows(include_str!("../tests/fixtures/claude-2.1.339-full-permissions-warning.txt"));
        let choices = warning.iter().position(|r| r.contains("No, exit")).unwrap();
        for top in 0..=choices {
            let cut = warning[top..].join("\n");
            assert_eq!(parse_full_permissions_warning(&cut).map(|w| w.selected_index), Some(0), "not named:\n{cut}");
        }
        for trust in [
            include_str!("../tests/fixtures/claude-2.1.339-first-start-no-repository-120x40.txt"),
            include_str!("../tests/fixtures/claude-2.1.339-first-start-in-repository-120x40.txt"),
            include_str!("../tests/fixtures/claude-2.1.339-first-start-in-repository-80x24.txt"),
            include_str!("../tests/fixtures/claude-2.1.339-first-start-repository-compact.txt"),
        ] {
            let trust = rows(trust);
            let choices = trust.iter().position(|r| r.contains("No, exit")).unwrap();
            let asks = trust.iter().rposition(|r| r.to_ascii_lowercase().contains("is this a project you created or one you trust")).unwrap();
            for top in 0..=choices {
                let cut = trust[top..].join("\n");
                let read = parse_folder_trust(&cut).unwrap_or_else(|| panic!("not named:\n{cut}"));
                assert_eq!(read.whole, top <= asks, "{cut}");
                if !read.whole {
                    assert_eq!(read.folder, None, "{cut}");
                    assert!(approvable_for(Agent::Claude, &cut).is_none(), "read in part, and Auto Approve's:\n{cut}");
                }
            }
        }
    }

    /// Claude Code at work with a person's words in its field reads at work, and its
    /// turn's end reads idle, their words kept in it all through: 2.1.339's own screens of
    /// a turn woken under a draft, whose foot says nothing of work. (Read idle, no turn's
    /// end was ever told: the live suite's `draft-kept`, 2026-12-08.) A figure and a word
    /// ending "…" set in from the edge, as the model's own words are, is not its spinner.
    #[test]
    fn claude_at_work_under_a_persons_draft_reads_at_work() {
        let working = include_str!("../tests/fixtures/claude-2.1.339-at-work-under-a-draft.txt");
        let done = include_str!("../tests/fixtures/claude-2.1.339-done-under-a-draft.txt");
        assert!(!working.contains("esc to interrupt"));
        assert_eq!(classify(Agent::Claude, working), State::Working);
        let turning = working.replace("· Simmering… (0s · ↓ 23 tokens · thinking)", "* Determining…");
        assert_eq!(classify(Agent::Claude, &turning), State::Working);
        assert_eq!(classify(Agent::Claude, done), State::Idle);
        assert_eq!(field_text(Agent::Claude, working).as_deref(), Some("half typed words, theirs"));
        let said = working.replace("· Simmering… (0s · ↓ 23 tokens · thinking)", "  · Simmering…");
        assert_eq!(classify(Agent::Claude, &said), State::Idle);
    }

    /// Claude Code's field is its last mark under a rule, with its lower rule and only its
    /// footer beneath: a person's draft there is read as theirs, word for word, and the
    /// prompts its transcript quotes above it are not its field, nor is a frame of it left
    /// above by an earlier draw (a quoted prompt between two rules) while the real one is
    /// below. A screen of 2.1.339's after three of D's roads (a tool's end, a held stop, the
    /// typed line), "half typed words" in its field. (The lead's review of C, 2026-12-08:
    /// any "❯" under a rule in the rows read was taken for it; what types by itself typed
    /// into a quoted prompt's place.)
    #[test]
    fn claudes_field_is_its_own_last_row_and_a_quoted_prompt_is_never_it() {
        let screen = include_str!("../tests/fixtures/claude-2.1.339-draft-after-hooked-turns.txt");
        assert!(at_prompt(Agent::Claude, screen));
        assert_eq!(field_text(Agent::Claude, screen).as_deref(), Some("half typed words"));
        assert!(!field_empty(Agent::Claude, screen), "a person's draft read as an empty field");
        let rule = "─".repeat(80);
        let lines: Vec<&str> = screen.lines().collect();
        let field = lines.iter().rposition(|l| l.starts_with('❯')).unwrap();
        // (An earlier frame of it left above, its own prompt quoted between two rules.)
        let framed = format!("{rule}\n❯ Say hi.\n{rule}\n{screen}");
        assert_eq!(field_text(Agent::Claude, &framed).as_deref(), Some("half typed words"));
        // (Its field below the rows read: no field, whatever is quoted between rules above.)
        let cut = format!("{rule}\n❯ Say hi.\n{rule}\n{}", lines[..field - 1].join("\n"));
        assert!(!at_prompt(Agent::Claude, &cut), "a quoted prompt read as its field");
        assert_eq!(field_text(Agent::Claude, &cut), None);
        // (The field emptied: its own, empty.)
        let emptied = screen.replace("❯\u{a0}half typed words", "❯\u{a0}");
        assert!(field_empty(Agent::Claude, &emptied) && field_text(Agent::Claude, &emptied).as_deref() == Some(""));
    }

    /// A message Codex or Antigravity took is echoed in its history above its field, and its
    /// field is empty again; one it didn't take is still in its field. Each is read by its
    /// field alone. Main's send said "not submitted" when any of the screen's last four rows
    /// held the message: an echo of a short one over an empty prompt did, and a lead told
    /// so sent it again (eleven times on 2026-12-08). And Codex 0.174's own screen: its
    /// empty field, a rule and its model's line under it, read as a draft, so nothing that
    /// waits for an empty field was ever typed into it.
    #[test]
    fn codex_and_antigravity_are_read_by_their_field_never_the_echo_above_it() {
        let codex = include_str!("../tests/fixtures/codex-0.174.0-after-compact.txt");
        let field = codex.rfind("› Ask Codex to do anything").expect("its empty field, with its hint");
        assert!(codex[..field].contains("› Say olo-mock-ok"), "no echo above its field");
        let held = format!("{}› Say olo-mock-ok{}", &codex[..field], &codex[field + "› Ask Codex to do anything".len()..]);
        let agy_with = |field: &str| agy(&format!("> Say olo-ok\n  olo-ok\n{AGY_RULE}\n> {field}\n{AGY_RULE}\n? for shortcuts\n"));
        let agy_taken = agy_with("Accept-edits mode: file edits auto-approved (shift+tab to cycle)");
        let agy_held = agy_with("Say olo-ok");
        for (agent, taken, held, words) in [(Agent::Codex, codex.to_owned(), held, "Say olo-mock-ok"), (Agent::Antigravity, agy_taken, agy_held, "Say olo-ok")] {
            assert!(at_prompt(agent, &taken), "{agent:?}: not at its prompt:\n{taken}");
            assert!(field_empty(agent, &taken) && field_empty_drawn(agent, &taken, &taken), "{agent:?}: the echo above its empty field read as in it:\n{taken}");
            assert_ne!(field_text(agent, &taken).as_deref(), Some(words), "{agent:?}");
            assert!(!field_empty(agent, &held), "{agent:?}: words left in its field read as taken:\n{held}");
            assert_eq!(field_text(agent, &held).as_deref(), Some(words), "{agent:?}");
        }
    }

    #[test]
    fn astra_footer_tracks_work_and_keeps_drafts_and_warnings_out_of_the_prompt() {
        let agent = Agent::Codex;
        let busy = include_str!("../tests/fixtures/codex-0.177.1-persistent.txt");
        let idle = include_str!("../tests/fixtures/codex-0.177.1-idle.txt");
        let ultra = include_str!("../tests/fixtures/codex-0.177.1-ultra.txt");
        let ruled = include_str!("../tests/fixtures/codex-0.177.1-astra.txt");
        for (screen, effort, state) in [(busy, "persistent", State::Working), (idle, "persistent", State::Idle), (ultra, "ultra", State::Idle), (ruled, "xhigh", State::Idle)] {
            assert_eq!(codex_model_now(screen), Some(("gpt-6.3-astra".into(), effort.into())));
            assert_eq!(classify(agent, screen), state);
            assert!(field_empty(agent, screen));
            assert_eq!(parse_question(agent, screen), None);
            assert!(parse_approval(agent, screen).is_none());
            let draft = screen.replace("Ask Codex to do anything", "Check the draft");
            assert!(!field_empty(agent, &draft));
            assert_eq!(field_text(agent, &draft).as_deref(), Some("Check the draft"));
            let quoted = screen.replace("Ask Codex to do anything", "\n  GPT-6.3-Astra high · ~/draft");
            assert!(!field_empty(agent, &quoted));
            assert!(field_text(agent, &quoted).unwrap().contains("~/draft"));
        }
        assert_eq!(parse_api_error(agent, &format!("■ Stream disconnected\n» Try again\n{ultra}")), None);
        assert_eq!(classify(agent, &busy.replace("2s •", "25h 03m 11s •")), State::Working);
        assert_eq!(codex_model_now(&ruled.replace(" · ~/work", " · ~/work · Ready")), Some(("gpt-6.3-astra".into(), "xhigh".into())));
        let warnings = include_str!("../tests/fixtures/codex-0.177.1-warnings.txt");
        assert!(!at_prompt(agent, &format!("› Previous request\n{warnings}")));
        let approval = "Would you like to run the following command?\n  $ printf hello\n› 1. Yes, proceed (y)\n  2. No (esc)\n  Press enter to confirm or esc to cancel     ⚠ 1 warning · f2 to view";
        assert!(parse_approval(agent, approval).is_some());
    }

    /// Codex 0.174, as its screens were seen on the mock: at its prompt only once a sign
    /// of its session's being ready stands under its field (a Return before it was lost, its
    /// words left in the field), whatever its model is named and whatever the account's
    /// status line shows; its folder's trust read in 0.174's words; and its four screens
    /// that are a person's named, with their words, and nothing else taken for them.
    #[test]
    fn codex_0174_is_at_its_prompt_once_ready_and_its_persons_screens_are_named() {
        let prompt = include_str!("../tests/fixtures/codex-0.174.0-at-prompt.txt");
        let lock = include_str!("../tests/fixtures/codex-0.174.0-open-elsewhere.txt");
        let review = include_str!("../tests/fixtures/codex-0.174.0-hooks-review.txt");
        let page = include_str!("../tests/fixtures/codex-0.174.0-hooks-review-page.txt");
        let access = include_str!("../tests/fixtures/codex-0.174.0-folder-access.txt");
        let quota = include_str!("../tests/fixtures/codex-0.174.0-usage-limit.txt");
        let center = include_str!("../tests/fixtures/codex-0.174.0-command-center.txt");
        let switch = include_str!("../tests/fixtures/codex-0.174.0-rate-limit-switch.txt");
        // (Ready, as drawn with a model whose name holds no digit, with a status line of the
        // account's that names no folder (`tui.status_line=["git-branch"]`, outside a
        // repository: none at all), and with one whose folder comes first.)
        let no_digit = include_str!("../tests/fixtures/codex-0.174.0-model-without-digit.txt");
        let bare = include_str!("../tests/fixtures/codex-0.174.0-status-line-empty.txt");
        let folder_first = include_str!("../tests/fixtures/codex-0.174.0-status-line-folder-first.txt");

        for ready in [prompt, no_digit, bare, folder_first] {
            assert!(at_prompt(Agent::Codex, ready), "ready, not read so:\n{ready}");
        }
        // (Before its session is ready: its field, and "? for shortcuts" alone under it.)
        let unready: String = prompt.lines().filter(|l| !l.contains("GPT-5.5 default")).map(|l| if l.contains("← for agents") { "  ? for shortcuts" } else { l }).collect::<Vec<_>>().join("\n");
        assert!(!at_prompt(Agent::Codex, &unready), "its field drawn, its session not ready:\n{unready}");
        for persons in [access, lock, review, page, center, switch] {
            assert!(!at_prompt(Agent::Codex, persons), "{persons}");
        }

        assert_eq!(codex_open_elsewhere(lock).as_deref(), Some("This conversation is open in another app Close it there and press R to continue here."));
        assert_eq!(codex_hooks_review(review).as_deref(), Some("Hooks need review 5 hooks are new or changed. Hooks can run outside the sandbox after you trust them."));
        assert_eq!(codex_hooks_review(page).as_deref(), Some("5 hooks need review before they can run."));
        assert!(codex_command_center(center));
        assert_eq!(codex_rate_limit_switch(switch), Some(CodexRateLimitMenu::KeepCurrentModel));
        for other in [prompt, access, quota, no_digit, bare] {
            assert_eq!((codex_open_elsewhere(other), codex_hooks_review(other), codex_command_center(other), codex_rate_limit_switch(other)), (None, None, false, None), "{other}");
        }
        assert!(!codex_command_center(switch) && codex_rate_limit_switch(center).is_none());

        let trust = parse_folder_trust(access).expect("0.174's folder access, read");
        assert_eq!(trust.folder.as_deref(), Some("/var/tmp/olo-test/work"));
        assert_eq!((trust.selected_index, trust.trust_index), (0, 0));
        assert!(parse_approval(Agent::Codex, access).is_none(), "a folder's trust is never a tool's approval");
    }

    #[test]
    fn codex_dialogs_quoted_above_its_prompt_or_work_are_history() {
        let lock = include_str!("../tests/fixtures/codex-0.174.0-open-elsewhere.txt");
        let review = include_str!("../tests/fixtures/codex-0.174.0-hooks-review.txt");
        let page = include_str!("../tests/fixtures/codex-0.174.0-hooks-review-page.txt");
        let command = "  Would you like to run the following command?\n\n  $ make pears\n\n› 1. Yes, proceed (y)\n  2. No, and tell Codex what to do differently (esc)\n\n  Press enter to confirm or esc to cancel";
        let work = "◦ Working (42s • esc to interrupt)";
        let field = "──────────────────\n› Ask Codex to do anything\n──────────────────\n  GPT-5.5 default · ~/orchard";
        let mut mistaken = Vec::new();
        for (name, quote) in [("lock", lock), ("hooks", review), ("page", page), ("command", command)] {
            for (place, below, state) in [("work", work, State::Working), ("field", field, State::Idle), ("unruled", "› ", State::Idle)] {
                let screen = format!("• The manual shows this example.\n{quote}\n{below}");
                if codex_open_elsewhere(&screen).is_some()
                    || codex_hooks_review(&screen).is_some()
                    || parse_approval(Agent::Codex, &screen).is_some()
                    || has_approval_fragment(Agent::Codex, &screen)
                    || parse_question(Agent::Codex, &screen).is_some()
                    || classify(Agent::Codex, &screen) != state
                    || (state == State::Idle && !at_prompt(Agent::Codex, &screen))
                {
                    mistaken.push((name, place));
                }
            }
        }
        assert!(mistaken.is_empty(), "quoted Codex dialogs read as live: {mistaken:?}");
        let live = format!("{work}\n{command}");
        assert_eq!(parse_approval(Agent::Codex, &live).unwrap().command.as_deref(), Some("make pears"));
    }

    /// Antigravity at its prompt under its notice of auto mode ("esc to dismiss") asks
    /// nothing: 28 questions and 2 approvals were raised so with no one asking (builder-3,
    /// 1.5.25).
    #[test]
    fn antigravity_at_its_prompt_under_its_auto_notice_asks_nothing() {
        let screen = include_str!("../tests/fixtures/agy-1.5.26-auto-notice-at-prompt.txt");
        assert_eq!(classify(Agent::Antigravity, screen), State::Idle);
        assert!(parse_approval(Agent::Antigravity, screen).is_none());
        assert!(parse_folder_trust(screen).is_none());
        assert!(at_prompt(Agent::Antigravity, screen));
    }

    /// Claude Code's menu at its account's usage limit (2.1.339, as a live run kept it) is
    /// named by either of its signs: its `/rate-limit-options` above its box, whatever its
    /// choices; or its own choices, whatever stands above (two kinds, or one with its line
    /// in sight). Its words are its limit's line, else its question. The same box under
    /// another command with other choices, and a model's question offering one kind of
    /// them, are ordinary questions; the screen quoted by a turn (its prose, a tool's
    /// output) or in a draft, its prompt under it, is no menu. Its line alone, the menu
    /// gone, over its prompt, is read; quoted, it isn't.
    #[test]
    fn claude_codes_limit_menu_is_named_by_either_sign() {
        let menu = include_str!("../tests/fixtures/claude-2.1.339-rate-limit-options.txt");
        let line = "You've hit your weekly limit · resets Dec 14, 12am (UTC)";
        assert_eq!(claude_limit_menu(menu).as_deref(), Some(line));
        assert!(!at_prompt(Agent::Claude, menu));
        // (Its line out of sight: the menu still, said by its question.)
        let unlined: String = menu.lines().filter(|l| !l.contains("hit your")).map(|l| format!("{l}\n")).collect();
        assert_eq!(claude_limit_menu(&unlined).as_deref(), Some("What do you want to do?"));
        // (Its command alone, its choices another version's; its choices alone, under
        // another command.)
        let new_choices = menu.replace("Stop and wait for limit to reset", "Go on later").replace("Wait here, then continue automatically at Dec 14, 12am", "Keep it").replace("Switch to usage credits", "Something new");
        assert!(claude_limit_menu(&new_choices).is_some(), "{new_choices}");
        let other_command = menu.replace("❯ /rate-limit-options", "❯ /usage");
        assert!(claude_limit_menu(&other_command).is_some(), "{other_command}");
        // (The same box under another command, other choices: a question like any.)
        let model = new_choices.replace("❯ /rate-limit-options", "❯ /model");
        assert_eq!(claude_limit_menu(&model), None);
        assert_eq!(classify(Agent::Claude, &model), State::Blocked);
        // (A model's own question offering one kind of its choices (two of one kind are one),
        // no line above: a question, never out of quota. Its line in sight above: the menu.
        // Funds offered: the menu by that alone, as at a trial's end.)
        let models = |screen: &str| {
            screen
                .replace("❯ /rate-limit-options", "● Which model should I go on with?")
                .replace("Stop and wait for limit to reset", "Switch to Opus 5.5")
                .replace("Wait here, then continue automatically at Dec 14, 12am", "Switch to Haiku 5.5")
                .replace("Switch to usage credits", "Stay on Sonnet 5.5")
        };
        let asked = models(&unlined);
        assert_eq!(claude_limit_menu(&asked), None, "{asked}");
        assert_eq!(classify(Agent::Claude, &asked), State::Blocked);
        assert_eq!(claude_limit_menu(&models(menu)).as_deref(), Some(line));
        assert!(claude_limit_menu(&asked.replace("Switch to Opus 5.5", "Add funds to continue with usage credits").replace("Switch to Haiku 5.5", "Not now")).is_some());
        // (Quoted: in the model's prose, in a tool's output, in a draft, its prompt under it.)
        let field = "\n────────────────────────────────────────\n❯ \n────────────────────────────────────────\n  ? for shortcuts\n";
        let quoted: String = menu.lines().skip(4).map(|l| format!("  {l}\n")).collect();
        let prose = format!("● Claude Code showed this:\n{quoted}{field}");
        let output = format!("● Bash(cat screen.txt)\n  ⎿ {}{field}", quoted.trim_start());
        let draft = format!("● Done.\n\n────────────────────────────────────────\n❯ {}\n────────────────────────────────────────\n  ? for shortcuts\n", menu.lines().skip(8).collect::<Vec<_>>().join("\n  "));
        for screen in [&prose, &output, &draft] {
            assert_eq!(claude_limit_menu(screen), None, "{screen}");
            assert_eq!(claude_limit_line(screen), None, "{screen}");
        }
        assert!(at_prompt(Agent::Claude, &prose) && at_prompt(Agent::Claude, &output));
        assert_eq!((classify(Agent::Claude, &prose), classify(Agent::Claude, &output)), (State::Idle, State::Idle));
        // (A chooser an older Claude Code drew in a box: its chosen row is no field, and its
        // marks a box's, as before the field's history was read.)
        let boxed = "╭──────────────────────────────────────╮\n│ Which model should I go on with?     │\n│                                      │\n│ ❯ 1. Opus 5.5                        │\n│   2. Sonnet 5.5                      │\n╰──────────────────────────────────────╯\n  Enter to confirm · Esc to cancel\n";
        assert_eq!(classify(Agent::Claude, boxed), State::Blocked);
        // (The menu gone: its line over its prompt, its command and what it said under it
        // passed over; the line in a tool's output, under its call, isn't it.)
        let head: String = menu.lines().take(7).map(|l| format!("{l}\n")).collect();
        let left = format!("{head}\n❯ /rate-limit-options\n  ⎿  Waiting for the limit to reset{field}");
        assert_eq!(claude_limit_line(&left).as_deref(), Some(line));
        assert_eq!(claude_limit_line(&format!("{head}{field}")).as_deref(), Some(line));
        let tool = format!("● Bash(cat limit.txt)\n  ⎿  {line}\n{field}");
        assert_eq!(claude_limit_line(&tool), None);
        // (Its line wrapped by a narrow terminal: read whole, its zone with it.)
        let narrow = menu.replace("resets Dec 14, 12am (UTC)", "resets Dec 14,\n     12am (UTC)");
        assert_eq!(claude_limit_menu(&narrow).as_deref(), Some(line));
        let narrow_head: String = narrow.lines().take(8).map(|l| format!("{l}\n")).collect();
        assert_eq!(claude_limit_line(&format!("{narrow_head}{field}")).as_deref(), Some(line));
    }

    #[test]
    fn codex_cybersecurity_filter_anchors_complete_banner_above_field_and_rejects_superseded() {
        let banner = "\
ⓘ This content can't be shown
  We take extra care with some cybersecurity requests. If you're doing authorized security work, apply for Daybreak to get broader access.
  Learn more: https://help.openai.com/en/articles/20001326
  Apply for Daybreak: https://chatgpt.com/admin/status-and-access";
        let ruled = "\
────────────────────────────────────────────────────────────────────────────────
› Ask Codex to do anything
────────────────────────────────────────────────────────────────────────────────
  GPT-5.5 default · /made-up/work
  ← for agents · ? for shortcuts";
        let unruled = "\
› Ask Codex to do anything
  100% context left · ? for shortcuts";
        let single_rule_unruled = "\
────────────────────────────────────────────────────────────────────────────────
› Ask Codex to do anything
  100% context left · ? for shortcuts";

        // 1. Intact banner directly above ruled prompt (with and without blank gap) and unruled prompts.
        for (name, screen) in [
            ("ruled with gap", format!("› run cargo test\n\n{banner}\n\n{ruled}")),
            ("ruled tight against upper border", format!("{banner}\n{ruled}")),
            ("ruled after tall gap", format!("{banner}\n\n\n\n\n{ruled}")),
            ("unruled with gap", format!("› run cargo test\n\n{banner}\n\n{unruled}")),
            ("unruled tight against prompt", format!("{banner}\n{unruled}")),
            ("single top rule unruled", format!("{banner}\n\n{single_rule_unruled}")),
            ("curly apostrophes", format!("{}\n\n{ruled}", banner.replace('\'', "’"))),
            (
                "wrapped narrow rows and URL",
                format!(
                    "\
ⓘ This content can’t
  be shown
  We take extra care with some
  cybersecurity requests. If
  you’re doing authorized
  security work, apply for
  Daybreak to get broader
  access.
  Learn more: https://help.opena
  i.com/en/articles/20001326
  Apply for Daybreak: https://ch
  atgpt.com/admin/status-and-acc
  ess

{ruled}"
                ),
            ),
            (
                "hard-wrapped URL at column 0",
                format!(
                    "\
ⓘ This content can't be shown
  We take extra care with some cybersecurity requests. If you're doing authorized security work, apply for Daybreak to get broader access.
  Learn more: https://help.openai.com/en/art
icles/20001326
  Apply for Daybreak: https://chatgpt.com/ad
min/status-and-access

{ruled}"
                ),
            ),
        ] {
            let found = codex_cybersecurity_filter(&screen);
            assert!(
                found.as_deref().is_some_and(|s| s.contains("This content can't be shown") && s.contains("cybersecurity")),
                "{name}: expected match, got {found:?}\nscreen:\n{screen}"
            );
        }

        // 2. Ben's screenshot fixture: already-superseded notice with subsequent prompt, reply, tool call, and Working.
        let bens_screenshot = format!(
            "\
{banner}

› please continue

• I'll continue with the current work on this branch and pick up where the last check stopped.

  ▸ Ran export PATH=\"$HOME/.local/bin:$PATH\" && git status -sb

• Working (14s • esc to interrupt)

{ruled}"
        );
        assert_eq!(codex_cybersecurity_filter(&bens_screenshot), None, "Ben's superseded screenshot must not match");

        // 3. Negative fixtures: superseded (even idle), scrolled-back, clipped, quoted, drafted, dialog, and ordinary refusal.
        let negatives: &[(&str, String)] = &[
            ("superseded by user prompt and reply (idle)", format!("{banner}\n\n› please continue\n\n• Done.\n  Worked for 2s • 12:25\n\n{ruled}")),
            ("superseded by tool call", format!("{banner}\n\n  ▸ Ran cargo check\n\n{ruled}")),
            ("superseded by Working line", format!("{banner}\n\n• Working (2s • esc to interrupt)\n\n{ruled}")),
            ("superseded by error line", format!("{banner}\n\n■ Conversation interrupted\n\n{ruled}")),
            (
                "clipped top (header scrolled off)",
                format!(
                    "\
  We take extra care with some cybersecurity requests. If you're doing authorized security work, apply for Daybreak to get broader access.
  Learn more: https://help.openai.com/en/articles/20001326
  Apply for Daybreak: https://chatgpt.com/admin/status-and-access

{ruled}"
                ),
            ),
            (
                "clipped bottom (Daybreak URL cut off)",
                format!(
                    "\
ⓘ This content can't be shown
  We take extra care with some cybersecurity requests. If you're doing authorized security work, apply for Daybreak to get broader access.
  Learn more: https://help.openai.com/en/articles/20001326

{ruled}"
                ),
            ),
            (
                "quoted in assistant reply (indented)",
                format!("• Codex showed this banner earlier:\n{}\n\n{ruled}", banner.lines().map(|l| format!("  {l}")).collect::<Vec<_>>().join("\n")),
            ),
            (
                "quoted in fenced code block",
                format!("• Banner text:\n  ```\n{banner}\n  ```\n\n{ruled}"),
            ),
            (
                "quoted in unclosed code fence",
                format!("```\n{banner}\n\n{ruled}"),
            ),
            (
                "quoted in blockquote",
                format!(">{}\n\n{ruled}", banner.lines().collect::<Vec<_>>().join("\n>")),
            ),
            (
                "pasted as draft inside ruled field_span",
                format!(
                    "\
• Done.

────────────────────────────────────────────────────────────────────────────────
› {banner}
────────────────────────────────────────────────────────────────────────────────
  GPT-5.5 default · /made-up/work
  ← for agents · ? for shortcuts"
                ),
            ),
            (
                "ordinary explicit refusal",
                format!("• I can't help with bypassing authentication or exploiting that vulnerability.\n  Worked for 3s • 12:30\n\n{ruled}"),
            ),
            (
                "no prompt below banner (unruled)",
                format!("› run cargo test\n\n{banner}"),
            ),
            (
                "banner under standing approval dialog",
                format!("{banner}\n\nWould you like to run the following command?\n$ git status\n› 1. Yes, proceed (y)\n  2. No\n  Press enter to confirm or esc to cancel"),
            ),
        ];
        for (name, screen) in negatives {
            assert_eq!(codex_cybersecurity_filter(screen), None, "{name}: false positive on:\n{screen}");
        }
    }
}
