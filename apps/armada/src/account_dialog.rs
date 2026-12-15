//! Review the host's affected work before asking it to use a preview.
//! A pin change consumes the preview, so the next pin needs another one.
use super::*;
use crate::provider_accounts::{Event, eligibility, event, label, mode_name, percentage, reading, time, why};
use olo_armada_proto::provider_accounts::{Account, Action, Command, Conflict, Period, Preview, Program, REVISION, Source, Window};
use olo_kit::words::{count, tr};

fn sample(w: &Window) -> String {
    let source = tr(match w.source {
        Source::Rollout => "Rollout",
        Source::Footer => "Footer",
        Source::Status => "Status line",
        Source::Transcript => "Transcript",
        Source::StopFailure => "Stop failure",
        Source::Screen => "Program screen",
        Source::Native => "Usage check",
    });
    let reset = w.reset.map_or_else(|| tr("Reset unknown").to_owned(), |at| olo_kit::tr!("Resets {}", time(at)));
    format!("{source} · {} · {reset}", time(w.observed))
}

pub(super) fn summary(a: &Account) -> String {
    let Some(w) = a.windows.iter().min_by(|a,b| a.remaining.total_cmp(&b.remaining)) else { return reading(a).to_owned() };
    format!("{} · {} · {}", reading(a), percentage(w.remaining), sample(w))
}

struct Line {
    name: String,
    detail: String,
    pin: Option<(String, String)>,
}

pub(super) struct Dialog {
    title: String,
    detail: String,
    rows: Vec<Line>,
    list: ListModel,
    review: Option<(Preview, u64, olo_kit::Messenger<Msg>)>,
    consent: bool,
}

#[derive(Clone)]
pub(super) enum Choice {
    Pick,
    Consent(bool),
    Accept,
    Clear(String, String),
    Close,
}

fn show(title: String, detail: String, rows: Vec<Line>, review: Option<(Preview, u64, olo_kit::Messenger<Msg>)>) -> olo_kit::WindowHandle<Dialog> {
    let opts = WindowOptions { fixed: true, ..WindowOptions::new(title.clone(), 640., 1.).dialog().child().fits_content() };
    open_window(opts, move |_| {
        let list = ListModel::new(false);
        if let Some(i) = rows.iter().position(|r| r.pin.is_some()) { list.select_row(i); }
        Dialog { title, detail, rows, list, review, consent: false }
    })
}

pub(super) fn details(p: &Program, selected: Option<&Account>) {
    let mut rows = Vec::new();
    for w in &p.waiting {
        rows.push(Line { name: format!("{}/{}", w.tree, w.handle), detail: tr("Waiting for handoff").into(), pin: None });
    }
    for a in p.accounts.iter().filter(|a| selected.is_none_or(|s| s.id == a.id)) {
        rows.push(Line { name: label(a).to_owned(), detail: format!("{} · {}", eligibility(a), reading(a)), pin: None });
        for w in &a.windows {
            let period = match w.period {
                Period::FiveHours => tr("5 hours"),
                Period::Week => tr("Week"),
                Period::Model | Period::Account => &w.bucket,
            };
            rows.push(Line { name: format!("{period} · {}", percentage(w.remaining)), detail: sample(w), pin: None });
        }
    }
    let mut detail = why(p).unwrap_or_else(|| crate::provider_accounts::phase(p));
    if let Some(at) = p.expected_reset {
        detail.push_str(&format!("\n{}", olo_kit::tr!("Expected reset at {}", time(at))));
    }
    show(olo_kit::tr!("{} accounts", p.cli.display_name()), detail, rows, None);
}

pub(super) fn review(p: Preview, account: Option<String>, visit: u64, to: olo_kit::Messenger<Msg>) -> Option<olo_kit::WindowHandle<Dialog>> {
    let program = p.cli.display_name();
    let (title, detail) = match p.action {
        Action::Mode => (
            olo_kit::tr!("Change how {} signs in?", program),
            olo_kit::tr!("{} will use {} in every project on this host. Running agents will pause and start fresh sessions.", program, tr(mode_name(p.target?))),
        ),
        Action::Change => (
            olo_kit::tr!("Change the account for {}?", program),
            olo_kit::tr!("Running agents will pause and start fresh sessions with {}.", account.or_else(|| p.next_account.clone()).unwrap_or_default()),
        ),
        Action::StopNow => (
            olo_kit::tr!("Stop {} now?", program),
            olo_kit::tr!("{}. Armada will stop the agents and their jobs without waiting for the remaining handoffs.",
                count(p.missing as u64, "1 handoff is missing", "{n} handoffs are missing")),
        ),
        _ => return None,
    };
    let mut rows = Vec::new();
    for a in &p.affected {
        let missing = p.waiting.iter().any(|w| w.tree == a.tree && w.handle == a.handle);
        let mut reasons = Vec::new();
        let mut pin = None;
        if missing { reasons.push(tr("Missing handoff")); }
        if matches!(p.action, Action::Mode) {
            for conflict in &a.conflicts {
                reasons.push(tr(match conflict {
                    Conflict::Pin => { pin = Some((a.tree.clone(), a.handle.clone())); "Pinned account" }
                    Conflict::OptOut => "Pool disabled for this agent",
                    Conflict::Override => "Check program settings and API keys",
                    Conflict::Unconfirmed => "Verify the current session",
                }));
            }
        }
        if reasons.is_empty() { reasons.push(tr(if a.running { "Running" } else { "Stopped" })); }
        rows.push(Line { name: format!("{}/{}", a.tree, a.handle), detail: reasons.join(" · "), pin });
        for job in &a.jobs {
            rows.push(Line { name: olo_kit::tr!("Job for {}", a.handle), detail: job.clone(), pin: None });
        }
    }
    rows.sort_by_key(|r| r.pin.is_none());
    Some(show(title, detail, rows, Some((p, visit, to))))
}

impl Dialog {
    fn blocked(&self) -> bool {
        self.review.as_ref().is_some_and(|(p, ..)| matches!(p.action, Action::Mode) && p.affected.iter().any(|a| !a.conflicts.is_empty()))
    }

    fn pin(&self) -> Option<&(String,String)> {
        self.rows.get(self.list.selected_row()?)?.pin.as_ref()
    }
}

impl View for Dialog {
    type Message = Choice;

    fn message(&mut self, msg: Choice, cx: &mut Cx<Self>) {
        match msg {
            Choice::Close => cx.close_window(),
            Choice::Consent(on) => { self.consent = on; cx.invalidate(); }
            Choice::Pick => cx.invalidate(),
            _ => {
                let Some((p, visit, to)) = &self.review else { return };
                let (cli, operation, revision) = (p.cli, p.operation.clone(), REVISION);
                let command = match msg {
                    Choice::Accept if !self.blocked() && (self.consent || matches!(p.action, Action::StopNow)) =>
                        Command::Confirm { revision, cli, operation, consent: true },
                    Choice::Clear(tree, handle) if self.pin().is_some_and(|pair| pair.0 == tree && pair.1 == handle) =>
                        Command::ClearPin { revision, cli, operation, tree, handle },
                    _ => return,
                };
                let request = match (&command, p.target) {
                    (Command::ClearPin { .. }, Some(target)) => Event::Clear(*visit, command, target),
                    (Command::ClearPin { .. }, None) => return,
                    _ => Event::Request(*visit, command),
                };
                to.send(event(request));
                self.review = None;
                cx.close_window();
            }
        }
    }

    fn body(&mut self, cx: &mut Cx<Self>) -> Element {
        let mut body = vec![StringView::new(self.detail.clone()).wrap(true).into_element()];
        if !self.rows.is_empty() {
            let cols = vec![Column::new("Agent", 191.).no_sort(), Column::new("Details", 326.).no_sort()];
            let list = ColumnListView::new(cx, "account-work", &self.list, cols, self.rows.len(), |this: &Self, cell, g| {
                let row = &this.rows[cell.row];
                cell.text(g, if cell.column == 0 { row.name.clone() } else { row.detail.clone() });
            }).no_header().on_select(cx.msg(Choice::Pick));
            body.push(div().w_full().h(px(olo_kit::widgets::list_height(self.rows.len().min(8), m::LIST_ROW, false))).child(list).into_element());
        }
        let (icon, accent, buttons) = if let Some((p, ..)) = &self.review {
            let buttons = if self.blocked() {
                if let Some((tree, handle)) = self.pin() {
                    body.push(StringView::new(olo_kit::tr!("Clear the pin for {}/{}? Other pins will stay in place.", tree, handle)).wrap(true).into_element());
                    keep_or_go(cx, Button::new("Clear Pin").on_click(cx.msg(Choice::Clear(tree.clone(),handle.clone()))), "Cancel", Choice::Close)
                } else {
                    body.push(StringView::new("Resolve the listed conflicts before changing the sign-in mode.").wrap(true).into_element());
                    button_row().child(Button::new("Close").default(true).on_click(cx.msg(Choice::Close)))
                }
            } else {
                let stop = matches!(p.action, Action::StopNow);
                if !stop {
                    body.push(CheckBox::new("Share these agents’ transcripts across accounts", self.consent)
                        .on_toggle(cx.msg_with(|on: &bool| Choice::Consent(*on))).into_element());
                }
                let button = if stop { "Stop Now" } else if matches!(p.action, Action::Change) { "Change Account" } else { "Change Mode" };
                keep_or_go(cx, Button::new(button).enabled(self.consent || stop).on_click(cx.msg(Choice::Accept)), "Cancel", Choice::Close)
            };
            ("warning", WARNING_AMBER, buttons)
        } else {
            ("info", theme::palette().keyboard_navigation, button_row().child(Button::new("Close").default(true).on_click(cx.msg(Choice::Close))))
        };
        let card = beos_alert_card("account-review", icon, accent, self.title.clone(), body, buttons);
        let content = div().w_full().p(px(m::WINDOW_INSET)).child(card).into_element();
        dialog_csd_wrap(&self.title, "account-dialog", content, cx)
    }
}
