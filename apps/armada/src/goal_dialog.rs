use std::sync::Arc;

use olo_armada_proto::{AgentView, CliKind, GoalAction, GoalReceipt, GoalStatus, Request, ResponseData};
use olo_kit::widgets::{Button, DEFAULT_RING, StringView, TextControl, TextField, TextFieldEvent, button_row, button_width, inline_error};
use olo_kit::{Child, Cx, Element, IntoElement as _, ParentElement as _, Styled as _, View, WindowOptions, div, metrics as m, open_window, px, tr};

use crate::transport::ArmadaConn;

pub(crate) struct GoalDialog {
    conn: Arc<ArmadaConn>,
    agent: AgentView,
    field: Child<TextField>,
    last: Option<GoalReceipt>,
    error: Option<String>,
    busy: bool,
}

#[derive(Clone)]
pub(crate) enum Msg {
    Ask(GoalAction),
    Reply(Result<GoalReceipt, String>),
    Close,
}

impl GoalDialog {
    pub(crate) fn open(conn: Arc<ArmadaConn>, agent: AgentView) {
        let footer =
            ["Refresh", "Clear Goal", "Close", "Replace", "Set"].into_iter().map(|label| button_width(label, false)).sum::<f32>() + 4.0 * (m::SPACING + 2.0) + 2.0 * (m::WINDOW_INSET + DEFAULT_RING);
        let opts = WindowOptions { fixed: true, ..WindowOptions::new("Goal", 480.0_f32.max(footer), 1.0).dialog().child() };
        open_window(opts, move |cx| {
            let field = cx.new_view(|_| TextField::new().name("Goal"));
            field.focus(cx);
            cx.subscribe(&field, |_: &mut Self, _: &TextFieldEvent, cx| cx.invalidate());
            let mut dialog = Self { conn, agent, field, last: None, error: None, busy: false };
            dialog.message(Msg::Ask(GoalAction::Show), cx);
            dialog
        });
    }
}

impl View for GoalDialog {
    type Message = Msg;

    fn message(&mut self, msg: Msg, cx: &mut Cx<Self>) {
        match msg {
            Msg::Ask(action) if !self.busy => {
                self.busy = true;
                self.error = None;
                let request = Request::VerbGoal { tree_id: self.agent.tree_id.clone(), handle: self.agent.handle.clone(), expected_pty: self.agent.pty_id.clone(), action };
                let conn = self.conn.clone();
                let tell = cx.messenger();
                olo_kit::app_kit::pool::run(move || {
                    let answer = match conn.call(request) {
                        Ok(ResponseData::Goal(last)) => Ok(last),
                        Ok(_) => Err(tr!("Unexpected reply from the host.").into()),
                        Err(why) => Err(why),
                    };
                    tell.send(Msg::Reply(answer));
                })
                .detach();
            }
            Msg::Reply(answer) => {
                self.busy = false;
                match answer {
                    Ok(last) => self.last = Some(last),
                    Err(why) => self.error = Some(why),
                }
            }
            Msg::Close => cx.close_window(),
            _ => {}
        }
        cx.invalidate();
    }

    fn body(&mut self, cx: &mut Cx<Self>) -> Element {
        let cli = self.agent.cli;
        let text = self.field.read(cx).text().to_owned();
        let ready = !self.busy && self.last.as_ref().is_some_and(|r| r.status != GoalStatus::Queued);
        let valid = GoalAction::valid_text(&text);
        let mut body = div()
            .flex()
            .flex_col()
            .w_full()
            .gap(px(m::SPACING))
            .p(px(m::WINDOW_INSET))
            .child(StringView::new(tr!("{} · {}", self.agent.handle, cli.display_name())).bold(true).wrap(true))
            .child(
                StringView::new(if cli == CliKind::Codex { "Set asks before replacing a goal. Replace confirms the change for you." } else { "Setting a goal replaces the current one." }).wrap(true),
            )
            .child(TextControl::new(cx, &self.field).label("Goal").divider(TextControl::label_room("Goal")));
        if !valid && !text.is_empty() {
            body = body.child(inline_error(tr!("Enter one line of up to 512 bytes. Avoid goal commands.")));
        }
        if let Some(why) = &self.error {
            body = body.child(inline_error(why.clone()));
        } else if self.busy {
            body = body.child(StringView::new("Checking…").dim(true));
        } else if let Some(last) = &self.last {
            if let Some(action) = &last.request {
                let status = match last.status {
                    GoalStatus::Unknown => tr!("Unknown"),
                    GoalStatus::Queued => tr!("Queued"),
                    GoalStatus::Sent => tr!("Sent"),
                    GoalStatus::Confirmed => tr!("Replacement confirmed"),
                    GoalStatus::NeedsConfirmation => tr!("Check the agent’s terminal."),
                    GoalStatus::Refused => tr!("Failed"),
                };
                body = body
                    .child(StringView::new(format!("{} · {status}", tr!("Last request"))).dim(true).wrap(true))
                    .child(StringView::new(action.text().unwrap_or(tr!("Clear Goal")).to_owned()).wrap(true));
            }
            if last.active {
                body = body.child(StringView::new("The terminal shows an active goal.").wrap(true));
            }
        }
        let mut actions = button_row().child(Button::new("Refresh").enabled(!self.busy).on_click(cx.msg(Msg::Ask(GoalAction::Show))));
        if GoalAction::can_clear(cli) {
            actions = actions.child(Button::new("Clear Goal").enabled(ready).on_click(cx.msg(Msg::Ask(GoalAction::Clear))));
        }
        actions = actions.child(Button::new("Close").on_click(cx.msg(Msg::Close)));
        if cli == CliKind::Codex {
            actions = actions.child(Button::new("Replace").enabled(ready && valid).on_click(cx.msg(Msg::Ask(GoalAction::Update { text: text.clone() }))));
        }
        body.child(actions.child(Button::new("Set").enabled(ready && valid).on_click(cx.msg(Msg::Ask(GoalAction::Set { text }))))).into_element()
    }
}
