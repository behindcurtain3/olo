//! AI and Token Pool share a feature list. An app opens the same
//! controls directly, with the data it shares and what needs approval.

use olo_kit::{
    ParentElement as _, SharedString, Styled as _, div, metrics as m, px,
    widgets::{Button, Column, ColumnListView, ListModel, MenuField, SCROLL_BAR, StringView, divider_for, list_height},
    words,
};
use olo_protocol::{AI_EFFORTS, AI_MODELS, AiFeature, AiSettings, CLAUDE_MODELS, Settings, shortcuts};

use crate::{PanelView, form::Ui};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Part {
    Ask,
    Emoji,
    Weather,
    Calendar,
    Mail,
    Screens,
    ClaudeCode,
}

/// The Token Pool page leaves screen history alone.
pub const SPENT: &[Part] = &[Part::Ask, Part::Emoji, Part::Weather, Part::Calendar, Part::Mail, Part::ClaudeCode];

pub fn page_size(parts: &[Part]) -> (u32, u32) {
    match parts {
        [Part::Screens] => (378, 203),
        [_] => (493, 300),
        _ => (673, 320),
    }
}

pub fn ui(ui: &mut Ui) {
    inspector(ui, true);
}

pub fn ui_of(ui: &mut Ui, parts: &[Part]) {
    ui.small_notes(true);
    match parts {
        [Part::Screens] => history(ui),
        [part] => assistant(ui, *part, true),
        _ => inspector(ui, false),
    }
}

struct Inspector {
    list: ListModel,
    show_claude: bool,
}

impl Default for Inspector {
    fn default() -> Self {
        let list = ListModel::new(false);
        list.select_row(0);
        Self { list, show_claude: false }
    }
}

impl Part {
    pub(super) fn name(self) -> &'static str {
        match self {
            Self::Ask => "Ask",
            Self::Emoji => "Emoji",
            Self::Weather => "Weather",
            Self::Calendar => "Calendar",
            Self::Mail => "Mail",
            Self::Screens => "Agent Screens",
            Self::ClaudeCode => "Claude Code",
        }
    }

    fn feature(self, a: &AiSettings) -> &AiFeature {
        match self {
            Self::Ask => &a.ask,
            Self::Emoji => &a.emoji,
            Self::Weather => &a.weather,
            Self::Calendar => &a.calendar,
            Self::Mail => &a.mail,
            Self::Screens | Self::ClaudeCode => unreachable!("only assistants have an on switch"),
        }
    }
}

pub(super) const FEATURES: [Part; 5] = [Part::Ask, Part::Emoji, Part::Weather, Part::Calendar, Part::Mail];

/// The palette and Preferences both pass the English group, even when
/// the row and its controls have translated labels.
pub(super) fn show_group(cx: &mut olo_kit::WindowCx, group: &str) {
    let state = cx.window_state::<Inspector>();
    state.show_claude = group == Part::ClaudeCode.name();
    if let Some(i) = FEATURES.iter().position(|part| part.name() == group) {
        state.list.select_row(i);
    }
}

fn inspector(ui: &mut Ui, show_history: bool) {
    ui.small_notes(true);
    ui.ruled_section("Assistants", |ui| {
        ui.note("Olo uses the Codex accounts in Token Pool order.");
        // The order never depends on the current models or enabled flags.
        let rows = FEATURES;
        let list = ui.cx.window_state::<Inspector>().list.clone();
        if list.selected_row().is_none() {
            list.select_row(0);
        }
        let selected = rows[list.selected_row().unwrap_or(0)];
        let names = rows.map(|p| words::of(p.name()));
        let models = rows.map(|p| SharedString::new(p.feature(&ui.s.ai).model_name()));
        let features = Column::new("Feature", 124.0).no_sort().fits_title();
        let model = Column::new("Model", 100.0).no_sort().fits_title();
        // The list always reserves its vertical scroll bar. Without that
        // width a horizontal bar covers half of the last row.
        let width = features.width + model.width + SCROLL_BAR + list_height(0, 0., false);
        let table = ColumnListView::new(ui.cx, "ai-features", &list, vec![features, model], rows.len(), move |_: &PanelView, cell, g| {
            let column = if cell.column == 0 { &names } else { &models };
            cell.text(g, column[cell.row].clone());
        })
        .type_select(move |_, i| words::of(rows[i].name()))
        .row_height(m::CONTROL_HEIGHT + m::TIGHT)
        .on_select(ui.on_view(|_, _, cx| cx.notify()));
        let height = list_height(rows.len(), m::CONTROL_HEIGHT + m::TIGHT, true);
        let details = ui.collect(|ui| assistant(ui, selected, false));
        ui.add(
            div()
                .flex()
                .flex_row()
                .items_start()
                .gap(px(m::SECTION))
                .child(div().w(px(width)).h(px(height)).flex_shrink_0().child(table))
                .child(div().relative().flex_1().min_w_0().flex().flex_col().gap(px(m::STACK)).child(crate::security::section_group(selected.name())).children(details)),
        );
    });
    ui.ruled_section("Other tasks", |ui| {
        let c = &ui.s.ai.claude_code;
        let model = CLAUDE_MODELS.iter().position(|(id, _)| *id == c.model).unwrap_or(0);
        let expanded = ui.cx.window_state::<Inspector>().show_claude;
        let toggle = ui.on_click_view(|_, cx| {
            let state = cx.window_state::<Inspector>();
            state.show_claude = !state.show_claude;
            cx.notify();
        });
        ui.action_row(
            olo_kit::tr!("DiskBackup agent setup · Claude Code, {}", CLAUDE_MODELS[model].1),
            Button::new(if expanded { "Collapse" } else { "Model & Thinking…" }).id("show-claude").on_click(toggle),
        );
        if expanded {
            let details = ui.collect(|ui| {
                ui.note("When Olo starts Claude Code for a task (DiskBackup’s Agent Setup), in a Terminal window you can follow, it uses this model.");
                let models = CLAUDE_MODELS.iter().map(|(_, name)| SharedString::from(*name)).collect();
                let effort = effort_index(&c.effort);
                let divider = divider_for(&["Model:", "Thinking:"]);
                ui.menu("claude-code-model", models, model, |f| field(f, "Model:", divider), |s, i| s.ai.claude_code.model = CLAUDE_MODELS[i].0.into());
                ui.menu("claude-code-effort", efforts(), effort, |f| field(f, "Thinking:", divider), |s, i| s.ai.claude_code.effort = AI_EFFORTS[i].0.into());
                reset_if_changed(ui, Part::ClaudeCode);
            });
            ui.add(div().relative().flex().flex_col().gap(px(m::STACK)).child(crate::security::section_group(Part::ClaudeCode.name())).children(details));
        }
        if show_history {
            let (size, age) = history_choices(&ui.s.ai);
            ui.action_row(
                olo_kit::tr!("Agent Screens · {}, {}", words::tr(HISTORY_MB[size].1), words::tr(HISTORY_DAYS[age].1)),
                Button::new("History…").on_click(|_, _| crate::prefs().handle_args(&["screens".into(), "--tab".into(), "History".into()])),
            );
        }
    });
    ui.apart_last(m::SECTION, m::SPACING);
}

fn assistant(ui: &mut Ui, part: Part, alone: bool) {
    let controls = |ui: &mut Ui| {
        let f = part.feature(&ui.s.ai);
        match part {
            Part::Ask => feature(ui, "ask", f, "Answer questions in the command palette", |s| &mut s.ai.ask),
            Part::Emoji => feature(ui, "emoji", f, "Suggest emoji for a description", |s| &mut s.ai.emoji),
            Part::Weather => feature(ui, "weather", f, "Answer questions about the forecast", |s| &mut s.ai.weather),
            Part::Calendar => feature(ui, "calendar", f, "Answer questions about your calendars", |s| &mut s.ai.calendar),
            Part::Mail => feature(ui, "mail", f, "Answer questions about your mail", |s| &mut s.ai.mail),
            _ => unreachable!(),
        }
    };
    let disclosure = |ui: &mut Ui| match part {
        Part::Ask => ui.note("In the command palette, type /ask and a question: the answer shows there with code to copy (its number, then Return). Space asks a follow-up."),
        Part::Emoji => {
            let profile = &ui.s.keyboard.profile;
            let keys = shortcuts::by_id("emoji-picker").map(|i| shortcuts::keys_for(i, profile)).unwrap_or_default();
            if let Some(k) = keys.first() {
                ui.note(olo_kit::tr!("In the emoji picker ({}), describe what you want to say and press ⌘↩ for five emoji that say it.", k.label(profile.platform)));
            } else {
                ui.note("In the emoji picker, describe what you want to say and press ⌘↩ for five emoji that say it.");
            }
        }
        Part::Weather | Part::Mail | Part::Calendar => {
            let data = match part {
                Part::Mail => "Mail shares stored account data and the open conversation.",
                Part::Calendar => "Calendar shares events from the calendars you show.",
                _ => "Weather shares every layer of the forecast for the selected place, hour by hour.",
            };
            if alone {
                ui.add(StringView::new(data).wrap(true));
            } else {
                ui.note(data);
            }
            if part == Part::Mail {
                ui.note("Mail asks before it sends a reply or makes a change.");
            } else if part == Part::Calendar {
                ui.note("You approve new events and changes before Calendar saves them.");
            }
        }
        _ => unreachable!(),
    };
    if alone {
        ui.ruled_section("Assistant", |ui| {
            controls(ui);
            reset_if_changed(ui, part);
        });
        ui.ruled_section("What the assistant sees", disclosure);
        ui.apart_last(m::SECTION, m::SPACING);
    } else {
        controls(ui);
        disclosure(ui);
        reset_if_changed(ui, part);
    }
}

/// Reset in an inspector belongs to the displayed feature. Defaults and
/// Revert at the foot of the window still apply to the whole page.
fn reset_if_changed(ui: &mut Ui, part: Part) {
    let a = &ui.s.ai;
    let defaults = AiSettings::default();
    let changed = match part {
        Part::Screens => (a.screen_history_mb, a.screen_history_days) != (defaults.screen_history_mb, defaults.screen_history_days),
        Part::ClaudeCode => a.claude_code != defaults.claude_code,
        _ => part.feature(a) != part.feature(&defaults),
    };
    if changed {
        ui.section_reset(part.name(), move |s| reset(&[part], s, &Settings::default()));
    }
}

pub fn reset(parts: &[Part], settings: &mut Settings, from: &Settings) {
    let (a, f) = (&mut settings.ai, &from.ai);
    for part in parts {
        match part {
            Part::Ask => a.ask.clone_from(&f.ask),
            Part::Emoji => a.emoji.clone_from(&f.emoji),
            Part::Weather => a.weather.clone_from(&f.weather),
            Part::Calendar => a.calendar.clone_from(&f.calendar),
            Part::Mail => a.mail.clone_from(&f.mail),
            Part::Screens => (a.screen_history_mb, a.screen_history_days) = (f.screen_history_mb, f.screen_history_days),
            Part::ClaudeCode => a.claude_code.clone_from(&f.claude_code),
        }
    }
}

const HISTORY_MB: [(u32, &str); 5] = [(128, "128 MB"), (256, "256 MB"), (512, "512 MB"), (1024, "1 GB"), (2048, "2 GB")];
const HISTORY_DAYS: [(u32, &str); 5] = [(1, "A day"), (7, "A week"), (30, "A month"), (90, "Three months"), (0, "For ever")];

fn history_choices(a: &AiSettings) -> (usize, usize) {
    (HISTORY_MB.iter().position(|&(mb, _)| mb == a.screen_history_mb).unwrap_or(2), HISTORY_DAYS.iter().position(|&(d, _)| d == a.screen_history_days).unwrap_or(2))
}

fn history(ui: &mut Ui) {
    ui.ruled_section("Replay and video history", |ui| {
        let (size, age) = history_choices(&ui.s.ai);
        let divider = divider_for(&["Per screen:", "Keep for:"]);
        let sizes = HISTORY_MB.iter().map(|(_, n)| SharedString::from(*n)).collect();
        ui.menu("screen-history-size", sizes, size, |f| field(f, "Per screen:", divider), |s, i| s.ai.screen_history_mb = HISTORY_MB[i].0);
        let ages = HISTORY_DAYS.iter().map(|(_, n)| SharedString::from(*n)).collect();
        ui.menu("screen-history-age", ages, age, |f| field(f, "Keep for:", divider), |s, i| s.ai.screen_history_days = HISTORY_DAYS[i].0);
        ui.note("Olo removes the oldest frames and actions first.");
        reset_if_changed(ui, Part::Screens);
    });
}

fn field(menu: MenuField, title: &'static str, divider: f32) -> MenuField {
    let menu = menu.label(title).divider(divider);
    let width = menu.natural_width().max(310.);
    menu.width(width)
}

fn effort_index(id: &str) -> usize {
    AI_EFFORTS.iter().position(|(known, _)| *known == id).unwrap_or(1)
}

fn efforts() -> Vec<SharedString> {
    AI_EFFORTS.iter().map(|(_, name)| SharedString::from(*name)).collect()
}

fn feature(ui: &mut Ui, id: &str, f: &AiFeature, label: &'static str, of: fn(&mut Settings) -> &mut AiFeature) {
    ui.check_wrapped(label, f.enabled, move |s, v| of(s).enabled = v);
    ui.enabled_if(f.enabled, |ui| {
        let divider = divider_for(&["Model:", "Thinking:"]);
        let models = AI_MODELS.iter().map(|(_, name)| SharedString::from(*name)).collect();
        let m = AI_MODELS.iter().position(|(id, _)| *id == f.model_id()).unwrap_or(0);
        ui.menu(&format!("{id}-model"), models, m, |f| field(f, "Model:", divider), move |s, i| of(s).model = AI_MODELS[i].0.into());
        ui.menu(&format!("{id}-effort"), efforts(), effort_index(&f.effort), |f| field(f, "Thinking:", divider), move |s, i| of(s).effort = AI_EFFORTS[i].0.into());
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::panel::Panel;
    use olo_kit::{WindowHandle, WindowOptions, lint::Lint, open_window};

    fn click(window: &WindowHandle<PanelView>, role: &'static str, name: &'static str) -> Vec<olo_kit::commands::UiNode> {
        const HANG_GUARD: std::time::Duration = std::time::Duration::from_secs(75);
        let (tx, rx) = std::sync::mpsc::channel();
        window.with(move |cx| {
            cx.refresh();
            cx.flush_then(move |cx| {
                let nodes = cx.agent_nodes();
                let bounds = nodes.iter().find(|n| n.role == role && n.name.as_ref().is_some_and(|text| text.starts_with(words::tr(name)))).unwrap_or_else(|| panic!("missing {role} {name}")).bounds;
                tx.send([true, false].map(|down| cx.headless_button(bounds.center(), olo_kit::MouseButton::Left, down))).unwrap();
            });
        });
        for queued in rx.recv_timeout(HANG_GUARD).unwrap() {
            queued.recv_timeout(HANG_GUARD).unwrap();
        }
        // The display acknowledges a click when queued. Read after the looper takes it.
        olo_kit::lint::nodes(window)
    }

    #[test]
    fn choosing_mail_changes_nothing_until_edited_and_reset_leaves_the_other_features_alone() {
        let _lint = Lint::new();
        for panel in [Panel::Ai, Panel::Pool, Panel::Mail] {
            let mut settings = Settings::default();
            settings.ai.ask.enabled = false;
            settings.ai.screen_history_days = 7;
            crate::set_for_tests(crate::Prefs { settings: Some(settings.clone()), ..crate::lint::fresh_prefs() });
            let section = usize::from(panel == Panel::Mail);
            let opened = settings.clone();
            let window = open_window(WindowOptions::new(panel.window_title(), 860.0, 600.0), move |cx| PanelView::at(panel, section, opened, cx));
            if panel != Panel::Mail {
                let nodes = click(&window, "Row", "Mail");
                let heights: Vec<_> = nodes.iter().filter(|n| n.role == "Row").map(|n| n.height).collect();
                assert_eq!(heights.len(), 5);
                assert!(heights.iter().all(|h| (h - heights[0]).abs() < 0.01), "a partially hidden feature: {heights:?}");
                assert_eq!(crate::prefs().settings.as_ref().unwrap().ai, settings.ai);
            }
            click(&window, "CheckBox", "Answer questions about your mail");
            let mut edited = settings.ai.clone();
            edited.mail.enabled = false;
            assert_eq!(crate::prefs().settings.as_ref().unwrap().ai, edited);
            click(&window, "Button", "Reset");
            assert_eq!(crate::prefs().settings.as_ref().unwrap().ai, settings.ai);
            crate::prefs().undo_redo(false);
            assert_eq!(crate::prefs().settings.as_ref().unwrap().ai, edited);
            window.close();
        }
    }
}
