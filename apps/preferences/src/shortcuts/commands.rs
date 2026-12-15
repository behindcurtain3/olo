//! Commands in Keyboard > Shortcuts. Only the editor needs the program
//! and its arguments. The list and shortcut help show names and keys.
use std::time::Duration;

use olo_kit::{
    Child, Cx, ParentElement as _, Styled as _, div, metrics as m, px,
    widgets::{Button, StringView, TextControl, TextField},
    words::tr,
};
use olo_protocol::{Chord, Client, ClientError, KeyboardProfile, Keys, Reply, Request, shortcuts::{self, CommandShortcut}};

use crate::{PanelMsg, PanelView, form::{self, Ui}, keyboard, server::Server};

#[derive(Default)]
pub(super) struct Commands {
    pub rows: Vec<CommandShortcut>,
    pub loaded: bool,
    pub busy: bool,
    pub error: Option<String>,
    pub editor: Option<Editor>,
}

pub(super) struct Editor {
    index: Option<usize>,
    name: Child<TextField>,
    program: Child<TextField>,
    keys: Vec<String>,
    recording: Option<Part>,
}

#[derive(Clone, Copy)]
enum Part {
    First,
    Second(Chord),
}

fn state(view: &mut PanelView) -> &mut Commands {
    &mut keyboard::state_of(view).expect("keyboard panel").shortcuts.commands
}

impl Commands {
    pub fn stop_recording(&mut self) {
        if let Some(edit) = &mut self.editor {
            edit.recording = None;
        }
    }

    pub fn recording(&self) -> bool {
        self.editor.as_ref().is_some_and(|e| e.recording.is_some())
    }

    pub fn open(&mut self, index: Option<usize>, cx: &mut Cx<PanelView>) {
        let row = index.and_then(|i| self.rows.get(i)).cloned().unwrap_or_default();
        let name = form::text_field(cx, |f| f.name("Name:").with_text(row.name));
        let program = form::text_field(cx, |f| f.name("Program:").with_text(row.command));
        name.update(cx, |f, cx| {
            f.select_all_text(cx);
            cx.focus();
        });
        self.editor = Some(Editor { index, name, program, keys: row.keys, recording: None });
        self.error = None;
        cx.notify();
    }

    /// Use a dedicated connection. A server from before Commands can
    /// drop the request without disturbing the panel's settings writer.
    pub fn request(&mut self, cx: &mut Cx<PanelView>, next: Option<Vec<CommandShortcut>>) {
        if self.busy {
            return;
        }
        let old = self.rows.clone();
        let pane = cx.messenger();
        self.error = None;
        self.busy = true;
        let started = std::thread::Builder::new().name("preferences-commands".into()).spawn(move || {
            let result = exchange(&old, next);
            pane.send(PanelMsg::Commands(result));
        });
        if started.is_err() {
            self.busy = false;
            self.loaded = true;
            self.error = Some(tr(UNAVAILABLE).into());
        }
    }
}

const UNAVAILABLE: &str = "Olo couldn’t read command shortcuts. Check that the desktop is up to date.";
const FAILED: &str = "Olo couldn’t save the change. Check the program and its arguments.";

fn exchange(old: &[CommandShortcut], next: Option<Vec<CommandShortcut>>) -> Result<Vec<CommandShortcut>, String> {
    let unavailable = || tr(UNAVAILABLE).to_owned();
    let mut client = Client::connect().map_err(|_| unavailable())?.answers_within(Duration::from_secs(10));
    let Ok(Reply::Commands { commands }) = client.request(&Request::Commands) else { return Err(unavailable()) };
    let Some(rows) = next else { return Ok(commands) };
    if old != commands {
        return Err(tr("The commands changed. Cancel and open the shortcut again.").into());
    }
    // A lost reply could mean the server already saved the command.
    // Do not repeat the write or display an error containing arguments.
    let request = Request::SetCommands { commands: rows };
    match client.request(&request) {
        Ok(Reply::Ok) => {
            let Request::SetCommands { commands } = request else { unreachable!() };
            Ok(commands)
        }
        Err(ClientError::Server(s)) if s.ends_with("its program isn't installed or can't be run.") => Err(tr("Olo can’t run this program. Check the name and permissions.").into()),
        _ => Err(tr(FAILED).into()),
    }
}

enum Conflict {
    Reserved,
    Command(String),
    Other(String),
}

fn conflict(rows: &[CommandShortcut], editing: Option<usize>, keys: &[String], profile: &KeyboardProfile) -> Option<Conflict> {
    let mut taken = None;
    for text in keys {
        let Ok(key) = text.parse::<Keys>() else { return Some(Conflict::Reserved) };
        if shortcuts::refuse_command_keys(&key, profile).is_some() {
            return Some(Conflict::Reserved);
        }
        for (i, other) in rows.iter().enumerate() {
            if Some(i) != editing && other.keys.iter().filter_map(|k| k.parse::<Keys>().ok()).any(|k| k.clashes(&key)) {
                return Some(Conflict::Command(other.name.clone()));
            }
        }
        if let Some(entry) = shortcuts::entries().find(|e| e.keys(profile).iter().any(|k| k.clashes(&key))) {
            taken = Some(Conflict::Other(tr(entry.title).to_owned()));
        }
    }
    taken
}

pub(super) fn editor(ui: &mut Ui, server: &Server, st: &mut Commands) {
    let Some(edit) = &mut st.editor else { return };
    if let Some(part) = edit.recording
        && let Some(recorded) = server.take_recorded()
    {
        edit.recording = None;
        if let Some(text) = recorded {
            let keys = text.parse::<Chord>().ok().map(|key| match part {
                Part::First => Keys::from(key),
                Part::Second(first) => Keys { first, then: Some(key) },
            });
            if let Some(keys) = keys {
                if edit.keys.is_empty() {
                    edit.keys.push(keys.to_string());
                } else {
                    edit.keys[0] = keys.to_string();
                }
            } else if !edit.keys.is_empty() && matches!(part, Part::First) {
                edit.keys.remove(0);
            }
        }
    }
    let editing = edit.index;
    let profile = &ui.s.keyboard.profile;
    let issue = match conflict(&st.rows, editing, &edit.keys, profile) {
        // Saving a new name or program keeps the existing keys.
        Some(Conflict::Other(_)) if editing.is_some_and(|i| st.rows[i].keys == edit.keys) => None,
        other => other,
    };
    let keys: Vec<Keys> = edit.keys.iter().filter_map(|k| k.parse().ok()).collect();
    let second = keys.first().and_then(Keys::single);
    let waiting = edit.recording.is_some();
    let busy = st.busy || waiting;
    let name = edit.name.read(ui.cx).text().trim().to_owned();
    let command = edit.program.read(ui.cx).text().trim().to_owned();
    let ok = !busy && !name.is_empty() && !command.is_empty() && !keys.is_empty() && !matches!(issue, Some(Conflict::Reserved | Conflict::Command(_)));
    let recorded = if waiting { tr("Type the keys…").to_owned() } else if keys.is_empty() { tr("None").to_owned() } else { Keys::labels(&keys, profile.platform) };
    let divider = form::divider_for(&["Name:", "Program:", "Keys:"]);
    ui.bbox_with_reset("Commands", false, |ui| {
        for (field, label) in [(&edit.name, "Name:"), (&edit.program, "Program:")] {
            field.update(ui.cx, |field, cx| field.set_enabled(!busy, cx));
            ui.add(TextControl::new(ui.cx, field).label(label).divider(divider));
        }
        ui.note("Enter a program and its arguments. Put quotes around names with spaces.");
        let capture = |part| {
            let server = server.clone();
            ui.on_click_view(move |view, cx| {
                let st = state(view);
                st.error = None;
                if let Some(edit) = &mut st.editor {
                    edit.recording = Some(part);
                    server.take_recorded();
                    server.record_shortcut(true);
                }
                cx.notify();
            })
        };
        let first_click = capture(Part::First);
        let next_click = capture(second.map_or(Part::First, Part::Second));
        ui.row_gap(m::TEXT_INSET, |ui| {
            ui.add(div().w(px(divider)).child(StringView::new("Keys:")));
            ui.add(StringView::new(recorded));
        });
        ui.row(|ui| {
            ui.add(Button::new("Record").enabled(!busy).on_click(first_click));
            ui.add(Button::new("Add a Second Key").enabled(!busy && second.is_some()).on_click(next_click));
        });
        if waiting {
            ui.note("Type the keys. Esc cancels; ⌫ removes them.");
        } else if let Some(problem) = &st.error {
            ui.problem_note(problem.clone());
        } else {
            match &issue {
                Some(Conflict::Reserved) => ui.problem_note("Olo keeps these keys for typing or desktop shortcuts. Choose other keys."),
                Some(Conflict::Command(other)) => ui.problem_note(olo_kit::tr!("“{}” already uses these keys. Choose other keys.", other)),
                Some(Conflict::Other(other)) => ui.note(olo_kit::tr!("These keys will run this command instead of “{}”.", other)),
                None => ui.note("Command shortcuts work in every keyboard profile."),
            }
        }
    });
    let save = ui.on_click_view(move |view, cx| {
        let st = state(view);
        let Some(edit) = &st.editor else { return };
        let row = CommandShortcut { name: name.clone(), command: command.clone(), keys: edit.keys.clone() };
        let mut next = st.rows.clone();
        if let Some(i) = editing { next[i] = row; } else { next.push(row); }
        st.request(cx, Some(next));
        cx.notify();
    });
    let server = server.clone();
    let cancel = ui.on_click_view(move |view, cx| {
        let st = state(view);
        if st.recording() { server.record_shortcut(false); }
        st.editor = None;
        st.request(cx, None);
        cx.notify();
    });
    let remove = ui.on_click_view(move |view, cx| {
        let st = state(view);
        if let Some(i) = editing {
            let mut next = st.rows.clone();
            next.remove(i);
            st.request(cx, Some(next));
        }
        cx.notify();
    });
    let label = if matches!(issue, Some(Conflict::Other(_))) { "Replace Shortcut" } else { "Save" };
    ui.add(div().flex().flex_row().gap(px(m::SPACING))
        .children(editing.map(|_| Button::new("Remove").enabled(!busy).on_click(remove)))
        .child(div().flex_1())
        .child(Button::new("Cancel").enabled(!st.busy).on_click(cancel))
        .child(Button::new(label).default(true).enabled(ok).on_click(save)));
}
