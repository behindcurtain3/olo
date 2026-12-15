//! Status, Ports. Only the selected forward can open a browser.

use super::*;
use olo_armada_proto::ports::{Forward, FromApp};
use olo_kit::words::tr;

pub(super) struct Pane {
    ticket: String,
    worker: Option<ports::Worker>,
    rows: Vec<Forward>,
    addresses: HashMap<String, Option<u16>>,
    list: ListModel,
    selected: Option<String>,
}

impl Default for Pane {
    fn default() -> Self {
        Self { ticket: String::new(), worker: None, rows: vec![], addresses: HashMap::new(), list: ListModel::new(false), selected: None }
    }
}

#[derive(Clone)]
pub(super) enum Action {
    Address(u64, String, ports::Address),
    Select,
    New,
    Open,
    Copy,
    Stop,
    Done(u64, String, Result<(), String>),
}

impl ArmadaApp {
    pub(super) fn ports_changed(&mut self, ticket: String, forwards: Vec<Forward>, cx: &mut Cx<Self>) {
        let Some(conn) = self.conn.clone() else { return };
        self.account_ticket(&conn, &ticket);
        if self.ports.ticket != ticket {
            self.ports = Pane { ticket: ticket.clone(), ..Default::default() };
        }
        let pane = &mut self.ports;
        pane.addresses.retain(|id, _| pane.rows.iter().any(|f| f.id == *id && forwards.contains(f)));
        pane.rows = forwards;
        if pane.rows.is_empty() {
            pane.worker = None;
        } else {
            if pane.worker.is_none() {
                let visit = self.connect_generation;
                let to = cx.messenger();
                match ports::Worker::start(conn, ticket.clone(), move |addr| {
                    to.send(Msg::Ports(Action::Address(visit, ticket.clone(), addr)));
                }) {
                    Ok(worker) => pane.worker = Some(worker),
                    Err(why) => {
                        self.say(why, true, cx);
                        return;
                    }
                }
            }
            if let Some(worker) = &pane.worker {
                worker.update(pane.rows.clone());
            }
        }
        cx.invalidate();
    }

    fn project_ports(&self) -> impl Iterator<Item = &Forward> {
        self.ports.rows.iter().filter(|r| Some(&r.tree_id) == self.active_tree.as_ref())
    }

    fn selected_port(&self) -> Option<&Forward> {
        self.project_ports().find(|f| Some(&f.id) == self.ports.selected.as_ref())
    }

    pub(super) fn port_action(&mut self, action: Action, cx: &mut Cx<Self>) {
        let ticket = self.ports.ticket.clone();
        let visit = self.connect_generation;
        match action {
            Action::Address(n, ..) | Action::Done(n, ..) if n != visit => return,
            Action::Address(_, from, (id, rev, local)) => {
                if from == ticket && self.ports.rows.iter().any(|f| f.id == id && f.revision == rev) {
                    self.ports.addresses.insert(id, local);
                }
            }
            Action::Select => {
                let id = self.ports.list.selected_row().and_then(|i| self.project_ports().nth(i)).map(|f| f.id.clone());
                self.ports.selected = id;
            }
            Action::New => {
                let (Some(tree_id), Some(conn)) = (self.active_tree.clone(), self.conn.clone()) else { return };
                let to = cx.messenger();
                let submit = move |port| {
                    let change = FromApp::Add { tree_id, port };
                    std::thread::spawn(move || {
                        let result = conn.call(Request::AppPort { ticket: ticket.clone(), change }).map(|_| ());
                        to.send(Msg::Ports(Action::Done(visit, ticket, result)));
                    });
                };
                open_window(WindowOptions::new(tr("Forward Port"), 390.0, 1.0).dialog().child().fits_content(), move |cx| Add::new(Box::new(submit), cx));
            }
            Action::Stop => {
                let (Some(row), Some(conn)) = (self.selected_port(), self.conn.clone()) else { return };
                let request = Request::AppPort { ticket: ticket.clone(), change: FromApp::Stop { tree_id: row.tree_id.clone(), id: row.id.clone() } };
                cx.work(move || conn.call(request).map(|_| ()), move |answer| Msg::Ports(Action::Done(visit, ticket, answer)));
            }
            Action::Done(_, from, result) => {
                if from == ticket
                    && let Err(why) = result
                {
                    self.say(olo_kit::words::of_said(&why), true, cx);
                }
            }
            Action::Copy | Action::Open => {
                let Some(Some(port)) = self.selected_port().and_then(|f| self.ports.addresses.get(&f.id)) else { return };
                let address = format!("127.0.0.1:{port}");
                if matches!(action, Action::Copy) {
                    olo_kit::clipboard::write(olo_kit::ClipboardItem::new_string(address));
                } else {
                    crate::provider_login_dialog::open_url_in_browser(format!("http://{address}/"));
                }
            }
        }
        cx.invalidate();
    }

    pub(super) fn build_ports(&self, cx: &mut Cx<Self>, width: f32, height: f32) -> Element {
        let pane = &self.ports;
        let rows = self.project_ports().count();
        let picked = self.project_ports().position(|f| Some(&f.id) == pane.selected.as_ref());
        let available = self.selected_port().and_then(|f| pane.addresses.get(&f.id)).is_some_and(Option::is_some);
        let body_height = height - m::CONTROL_HEIGHT - m::SPACING;
        let body = if rows == 0 {
            let hint = if self.status.as_ref().is_some_and(|s| s.ports != olo_armada_proto::ports::VERSION) {
                olo_armada_proto::ports::UPDATE
            } else {
                "Forward a port to use an app on the host from this computer."
            };
            armada_empty_well_for("network", "No Ports Forwarded", hint, body_height)
        } else {
            if pane.list.selected_row() != picked {
                if let Some(index) = picked {
                    pane.list.state_mut().select(index);
                } else {
                    pane.list.state_mut().selected.clear();
                }
            }
            let room = width - 4.0 - olo_kit::widgets::SCROLL_BAR;
            let cols = fit_titles(vec![Column::new("Host Port", 92.0).no_sort(), Column::new("Local Address", 158.0).no_sort(), Column::new("Added By", room - 250.0).no_sort()], 2, 60.0);
            let has_people = self.project_ports().any(|f| f.creator.starts_with('@'));
            ColumnListView::new(cx, "ports", &pane.list, cols, rows, move |this: &Self, cell: &mut Cell, g: &mut Painter| {
                let Some(f) = this.project_ports().nth(cell.row) else { return };
                let value = match cell.column {
                    0 => f.port.to_string(),
                    1 => match this.ports.addresses.get(&f.id) {
                        Some(Some(port)) => format!("127.0.0.1:{port}"),
                        Some(None) => tr("Cannot open this port").to_owned(),
                        None => tr("Opening…").to_owned(),
                    },
                    _ => {
                        let person = f.creator.strip_prefix('@').map(|h| this.people.named(h, None));
                        return crate::activity_tab::who_cell(g, cell, person, &f.creator, has_people);
                    }
                };
                cell.text(g, value);
            })
            .on_select(cx.msg(Msg::Ports(Action::Select)))
            .into_element()
        };
        let mut footer = div()
            .w_full()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(m::TIGHT))
            .flex_shrink_0()
            .child(Button::new("Forward Port…").enabled(!pane.ticket.is_empty() && self.active_tree.is_some()).on_click(cx.msg(Msg::Ports(Action::New))))
            .child(div().flex_1().min_w_0());
        let need: f32 = ["Forward Port…", "Copy Address", "Open in Browser", "Stop"].iter().map(|s| olo_kit::widgets::button_width(s, false) + m::TIGHT).sum();
        if width >= need {
            footer = footer
                .child(Button::new("Stop").enabled(picked.is_some()).on_click(cx.msg(Msg::Ports(Action::Stop))))
                .child(Button::new("Copy Address").enabled(available).on_click(cx.msg(Msg::Ports(Action::Copy))))
                .child(Button::new("Open in Browser").enabled(available).on_click(cx.msg(Msg::Ports(Action::Open))));
        } else {
            let actions = Menu::new("Actions").item("Open in Browser", "open").enabled(available).item("Copy Address", "copy").enabled(available).item("Stop", "stop").enabled(picked.is_some());
            let view = cx.view_ref();
            footer = footer.child(Button::new("Actions").id("port-actions").menu().enabled(picked.is_some()).on_click(move |_: &olo_kit::ClickEvent, wcx| {
                let bounds = wcx.listener_bounds();
                olo_kit::menu::popup(wcx, actions.clone(), bounds, olo_kit::Corner::BottomLeft, move |cmd, win| {
                    view.send(
                        win,
                        Msg::Ports(match cmd {
                            "open" => Action::Open,
                            "copy" => Action::Copy,
                            "stop" => Action::Stop,
                            _ => return,
                        }),
                    );
                });
            }));
        }
        div().flex().flex_col().gap(px(m::SPACING)).size_full().child(div().flex_1().min_h_0().w_full().child(body)).child(footer).into_element()
    }
}

struct Add {
    field: Child<TextField>,
    submit: Option<Box<dyn FnOnce(u16)>>,
}

#[derive(Clone)]
enum Input {
    Typed,
    Submit,
    Cancel,
}

impl Add {
    fn new(submit: Box<dyn FnOnce(u16)>, cx: &mut Cx<Self>) -> Self {
        let field = cx.new_view(|_| TextField::new().name("Host Port").hint("1024 to 65535"));
        cx.subscribe(&field, |this, e: &TextFieldEvent, cx| this.message(if matches!(e, TextFieldEvent::Entered) { Input::Submit } else { Input::Typed }, cx));
        field.focus(cx);
        Self { field, submit: Some(submit) }
    }

    fn port(&self, cx: &Cx<Self>) -> Option<u16> {
        self.field.read(cx).text().trim().parse().ok().filter(|p| *p >= 1024)
    }
}

impl View for Add {
    type Message = Input;

    fn message(&mut self, msg: Input, cx: &mut Cx<Self>) {
        match msg {
            Input::Typed => cx.invalidate(),
            Input::Cancel => cx.close_window(),
            Input::Submit => {
                if let Some(port) = self.port(cx)
                    && let Some(send) = self.submit.take()
                {
                    send(port);
                    cx.close_window();
                }
            }
        }
    }

    fn body(&mut self, cx: &mut Cx<Self>) -> Element {
        let ok = self.port(cx).is_some();
        let form = div()
            .w_full()
            .flex()
            .flex_col()
            .gap(px(m::STACK))
            .p(px(m::WINDOW_INSET))
            .child(TextControl::new(cx, &self.field).label("Port:").divider(divider_for(&["Port:"])))
            .child(button_row().child(Button::new("Cancel").on_click(cx.msg(Input::Cancel))).child(Button::new("Forward Port").default(true).enabled(ok).on_click(cx.msg(Input::Submit))));
        crate::dialog_csd_wrap(tr("Forward Port"), "port-frame", form.into_element(), cx)
    }
}
