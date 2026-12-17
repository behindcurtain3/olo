//! One protected window per inspected tab. The Hub subscribes only while
//! this window is shown. Neither the command channel nor the profile
//! database receives console text.

use crate::{Browser, Msg, Profile, memory::MIB, next_id};
use olo_browser_engine::{Action, Identity};
use olo_kit::{
    Child, Cx, Element, Messenger, ParentElement as _, SharedString, Styled as _, TimerId, View, WindowHandle, WindowOptions, agent, div, metrics as m, px,
    widgets::{Button, Column, ColumnListView, ListModel, MenuField, StringView, TabView, TextControl, TextField, TextFieldEvent, heading, text_field},
    words::tr,
};
use serde_json::Value;
use std::{
    collections::{BTreeMap, VecDeque},
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};

type Document = (u64, u64);
const DOM: usize = 0;
const CSS: usize = 1;
const CONSOLE: usize = 2;
const NETWORK: usize = 3;
const PERFORMANCE: usize = 4;
const LIMIT: usize = 512;

pub struct Handle {
    pub session: u64,
    window: WindowHandle<Inspector>,
    frames: Arc<AtomicU64>,
    target: Target,
}

impl Handle {
    pub fn receive(&self, session: u64, message: Box<Event>) {
        if self.session == session {
            self.window.messenger().send(Message::Event(message));
        }
    }

    pub fn presented(&self) {
        self.frames.fetch_add(1, Ordering::Relaxed);
    }
}

impl Drop for Handle {
    fn drop(&mut self) {
        self.target.send(0, (0, 0), 0, String::new());
        self.window.close();
    }
}

#[derive(Clone)]
struct Target {
    profile: Arc<Profile>,
    id: Identity,
    view: u64,
    session: u64,
}

impl Target {
    fn send(&self, operation: u8, (space, serial): Document, node_id: i64, value: String) -> bool {
        self.profile.send(Some(self.id), self.view, next_id(), Action::Inspect { session: self.session, operation, space, serial, node_id, value }).is_ok()
    }
}

impl Browser {
    pub fn can_inspect(&self) -> bool {
        !self.profile.private && !self.profile.agent && self.tab().view != 0 && self.tab().requested && self.tab().error.is_none() && self.prompt.is_none()
    }

    pub fn open_inspector(&mut self, cx: &mut Cx<Self>) {
        if !self.can_inspect() || agent::invoking() || !cx.is_window_active() {
            return;
        }
        if let Some(handle) = self.tab().inspector.as_ref().filter(|i| i.window.is_open()) {
            handle.window.with(|cx| cx.activate_window());
            return;
        }
        let session = next_id();
        let target = Target { profile: self.profile.clone(), id: self.tab().id, view: self.tab().view, session };
        let frames = Arc::new(AtomicU64::new(0));
        let back = cx.messenger();
        let options = WindowOptions::new(tr("Web Inspector"), 820., 538.).min_size(312., 182.).keep_size("browser-inspector");
        let window = olo_kit::open_window(options, {
            let frames = frames.clone();
            let target = target.clone();
            move |cx| Inspector::new(target, frames, back, cx)
        });
        self.tab_mut().inspector = Some(Handle { session, window, frames, target });
        self.reschedule(cx);
    }
}

struct Node {
    id: i64,
    name: String,
    style: String,
    element: bool,
}

fn narrow(s: &str, limit: usize) -> String {
    s.chars().take(limit).map(|c| if c.is_control() { ' ' } else { c }).collect()
}

fn tree(value: &Value, depth: usize, rows: &mut Vec<Node>) {
    if depth >= 56 || rows.len() >= 16_384 {
        return;
    }
    let kind = value["type"].as_str().unwrap_or_default();
    let element = kind == "element";
    let id = value["id"].as_i64().unwrap_or_default();
    let name = value["name"].as_str().unwrap_or_default();
    let mut line = if element {
        let mut line = format!("<{}", narrow(name, 256).to_ascii_lowercase());
        if let Some(attrs) = value["attributes"].as_object() {
            for (k, v) in attrs {
                if k.eq_ignore_ascii_case("value") || k.eq_ignore_ascii_case("nonce") || k.starts_with("on") {
                    continue;
                }
                if let Some(v) = v.as_str() {
                    line.push_str(&format!(" {}=\"{}\"", narrow(k, 128), narrow(v, 256)));
                }
                if line.len() > 512 {
                    break;
                }
            }
        }
        line.push('>');
        line
    } else if matches!(kind, "text" | "comment") {
        narrow(value[if kind == "text" { "text" } else { "data" }].as_str().unwrap_or_default().trim(), 512)
    } else {
        narrow(name, 256)
    };
    if !line.is_empty() {
        line.insert_str(0, &"  ".repeat(depth.min(16)));
        rows.push(Node { id, name: line, style: value["display"].as_str().map(|s| narrow(s, 80)).unwrap_or_default(), element });
    }
    if let Some(children) = value["children"].as_array() {
        for child in children {
            tree(child, depth + 1, rows);
        }
    }
}

struct Request {
    id: u64,
    name: String,
    status: String,
    size: String,
    total: String,
    timing: String,
}

enum Update {
    Navigate,
    Tree(Vec<Node>),
    Style(u64, Vec<(String, String)>),
    Line(&'static str, String),
    Request(Request),
    Status(u64, String),
    Complete(u64, bool, u64, [u64; 4]),
    Warning(&'static str),
}

pub struct Event {
    document: Document,
    update: Update,
}

impl Event {
    /// Parse the largest replies away from either window's looper. Only
    /// the visible rows are measured when the window draws.
    pub fn read(document: Document, channel: &str, resource: u64, payload: String) -> Self {
        let json = || serde_json::from_str::<Value>(&payload).unwrap_or_default();
        let update = match channel {
            "navigate" => Update::Navigate,
            "dom" => {
                let mut rows = Vec::new();
                tree(&json(), 0, &mut rows);
                if rows.is_empty() { Update::Warning(tr("Browser couldn’t read the document tree.")) } else { Update::Tree(rows) }
            }
            "css" => {
                let data = json();
                let properties = data.as_object().into_iter().flatten().filter_map(|(k, v)| Some((narrow(k, 192), narrow(v.as_str()?, 1024)))).take(16384).collect();
                Update::Style(resource, properties)
            }
            "request" => {
                let data = json();
                let value = |k: &str| narrow(data[k].as_str().unwrap_or_default(), 1024);
                Update::Request(Request {
                    id: resource,
                    name: format!("{} {}", value("method"), value("location")),
                    status: tr("Waiting").to_owned(),
                    size: String::new(),
                    total: String::new(),
                    timing: String::new(),
                })
            }
            "headers" => Update::Status(resource, narrow(&payload, 4)),
            "complete" => {
                let data = json();
                let get = |k: &str| data[k].as_u64().unwrap_or_default();
                Update::Complete(resource, data["failed"].as_bool().unwrap_or_default(), get("bytes"), [get("dns"), get("connect"), get("wait"), get("receive")])
            }
            "error" => Update::Line(tr("Error"), narrow(&payload, 4096)),
            "warn" => Update::Line(tr("Warning"), narrow(&payload, 4096)),
            "log" => Update::Line(tr("Log"), narrow(&payload, 4096)),
            "result" => Update::Line(tr("Result"), narrow(&payload, 4096)),
            "stale" => Update::Warning(tr("The page changed. Inspect it again.")),
            "limited" => Update::Warning(tr("The page sent too many messages. Some are missing.")),
            _ => Update::Warning(tr("This reply is too large to display.")),
        };
        Self { document, update }
    }
}

struct Reading {
    when: Instant,
    ticks: BTreeMap<(u32, u64), u64>,
    frames: u64,
    pss: Option<u64>,
    shared: bool,
}

impl Reading {
    fn sample(target: &Target, frames: u64) -> Self {
        let (usage, entries) = target.profile.watch.inspect(target.id.profile);
        let when = Instant::now();
        let mut ticks = BTreeMap::new();
        let mut pss = None;
        let mut shared = false;
        if let Some(entry) = entries.iter().find(|e| e.id == target.id) {
            let mut total = (!entry.pids.is_empty()).then_some(0u64);
            for pid in &entry.pids {
                shared |= entries.iter().any(|other| other.id != target.id && other.pids.contains(pid));
                let Some(process) = usage.processes.get(pid) else {
                    total = None;
                    continue;
                };
                ticks.insert((*pid, process.born), process.ticks);
                total = total.zip(process.pss).map(|(a, b)| a.saturating_add(b));
            }
            pss = total;
        }
        Self { when, ticks, frames, pss, shared }
    }

    fn interval(&self, previous: &Self, started: Instant) -> [String; 4] {
        let elapsed = self.when.saturating_duration_since(previous.when).as_secs_f64().max(0.001);
        let cpu = if self.ticks.is_empty() || !self.ticks.keys().eq(previous.ticks.keys()) {
            tr("Unknown").into()
        } else {
            let delta = self.ticks.iter().map(|(pid, t)| t.saturating_sub(previous.ticks[pid])).sum::<u64>();
            format!("{:.1}%", 100. * delta as f64 / rustix::param::clock_ticks_per_second() as f64 / elapsed)
        };
        let frames = self.frames.saturating_sub(previous.frames) as f64 / elapsed;
        [
            format!("{:.1} s", self.when.saturating_duration_since(started).as_secs_f64()),
            cpu,
            self.pss.map_or_else(|| tr("Unknown").to_owned(), |n| format!("{:.1} MiB", n as f64 / MIB as f64)),
            format!("{frames:.1}"),
        ]
    }
}

struct Inspector {
    target: Target,
    frames: Arc<AtomicU64>,
    owner: Messenger<Msg>,
    shown: bool,
    document: Document,
    panel: usize,
    list: ListModel,
    console: Child<TextField>,
    rows: Vec<Node>,
    element: i64,
    properties: Vec<(String, String)>,
    lines: VecDeque<(&'static str, String)>,
    requests: VecDeque<Request>,
    samples: VecDeque<[String; 4]>,
    previous: Option<Reading>,
    started: Instant,
    warning: Option<&'static str>,
    measuring: bool,
    alarm: Option<TimerId>,
}

enum Message {
    Event(Box<Event>),
    Panel(usize),
    Refresh,
    Clear,
    Run,
    Selected,
    Measure,
    Sample(Reading),
}

impl Inspector {
    fn new(target: Target, frames: Arc<AtomicU64>, owner: Messenger<Msg>, cx: &mut Cx<Self>) -> Self {
        agent::protect(cx, true);
        let console = text_field(cx, |f| f.name("JavaScript").hint("Evaluate in this page").max_len(4096));
        cx.subscribe(&console, |v, event: &TextFieldEvent, cx| {
            if matches!(event, TextFieldEvent::Entered) {
                v.evaluate(cx);
            }
        });
        let mut inspector = Self {
            target,
            frames,
            owner,
            shown: false,
            document: (0, 0),
            panel: DOM,
            list: ListModel::new(false),
            console,
            rows: Vec::new(),
            element: 0,
            properties: Vec::new(),
            lines: VecDeque::new(),
            requests: VecDeque::new(),
            samples: VecDeque::new(),
            previous: None,
            started: Instant::now(),
            warning: None,
            measuring: false,
            alarm: None,
        };
        inspector.window_shown(cx.is_window_shown(), cx);
        inspector
    }

    fn listen(&mut self, operation: u8, node: i64, value: String, cx: &mut Cx<Self>) {
        if !self.target.send(operation, self.document, node, value) {
            cx.close_window();
        }
    }

    fn append(&mut self, level: &'static str, text: String, cx: &mut Cx<Self>) {
        if self.lines.len() >= LIMIT {
            self.lines.pop_front();
        }
        self.lines.push_back((level, text));
        if self.panel == CONSOLE {
            self.list.scroll_to_end(cx);
        }
    }

    fn change(&mut self, panel: usize, cx: &mut Cx<Self>) {
        if self.panel == panel {
            return;
        }
        self.panel = panel;
        self.list = ListModel::new(false);
        self.warning = None;
        if panel == CONSOLE {
            self.console.focus(cx);
            self.list.scroll_to_end(cx);
        }
        self.schedule(cx);
        cx.invalidate();
    }

    fn selected(&mut self, cx: &mut Cx<Self>) {
        if self.panel == DOM
            && let Some(row) = self.list.selected_row().and_then(|i| self.rows.get(i))
        {
            let node = row.id;
            if node > 0 && row.element {
                self.element = node;
                self.properties.clear();
                self.listen(3, node, String::new(), cx);
                self.change(CSS, cx);
            } else {
                self.listen(5, 0, String::new(), cx);
            }
        }
        cx.invalidate();
    }

    fn evaluate(&mut self, cx: &mut Cx<Self>) {
        if self.panel != CONSOLE || agent::invoking() || !self.shown || self.document == (0, 0) || !cx.is_window_active() {
            return;
        }
        let source = self.console.read(cx).text().trim().to_owned();
        if source.is_empty() {
            return;
        }
        self.console.update(cx, |field, cx| field.set_text("", cx));
        self.append(tr("Input"), source.clone(), cx);
        self.listen(4, 0, source, cx);
        self.console.focus(cx);
        cx.invalidate();
    }

    fn schedule(&mut self, cx: &mut Cx<Self>) {
        if let Some(timer) = self.alarm.take() {
            cx.cancel(timer);
        }
        if self.shown && self.panel == PERFORMANCE {
            if !self.measuring {
                cx.send(Message::Measure);
            }
        } else {
            self.previous = None;
        }
    }

    fn measure(&mut self, cx: &mut Cx<Self>) {
        if self.panel != PERFORMANCE || !self.shown || self.measuring {
            return;
        }
        self.measuring = true;
        let target = self.target.clone();
        let frames = self.frames.load(Ordering::Relaxed);
        let _ = target.profile.send(None, 0, next_id(), Action::Processes);
        cx.work(move || Reading::sample(&target, frames), Message::Sample);
    }

    fn measured(&mut self, sample: Reading, cx: &mut Cx<Self>) {
        self.measuring = false;
        if self.panel != PERFORMANCE || !self.shown {
            return;
        }
        if let Some(previous) = &self.previous {
            if self.samples.len() >= 120 {
                self.samples.pop_front();
            }
            self.samples.push_back(sample.interval(previous, self.started));
            self.list.scroll_to_end(cx);
        }
        self.previous = Some(sample);
        self.alarm = Some(cx.after_do(Duration::from_secs(1), |v, cx| {
            v.alarm = None;
            v.measure(cx);
        }));
        cx.invalidate();
    }

    fn update(&mut self, event: Event, cx: &mut Cx<Self>) {
        if !self.shown {
            return;
        }
        let Event { document, update } = event;
        let network = matches!(update, Update::Request(_) | Update::Status(..) | Update::Complete(..));
        if !network && document != self.document && !matches!(update, Update::Navigate) {
            return;
        }
        let show = match update {
            Update::Navigate => {
                self.warning = None;
                if self.document != document {
                    self.console.update(cx, |field, cx| field.set_text("", cx));
                    self.lines.clear();
                    self.document = document;
                }
                self.rows.clear();
                self.properties.clear();
                self.element = 0;
                if self.panel == DOM || self.panel == CSS {
                    self.list = ListModel::new(false);
                }
                true
            }
            Update::Tree(rows) => {
                self.rows = rows;
                self.panel == DOM
            }
            Update::Style(node, properties) => {
                if node != self.element as u64 {
                    return;
                }
                self.properties = properties;
                self.panel == CSS
            }
            Update::Line(label, line) => {
                self.append(label, line, cx);
                self.panel == CONSOLE
            }
            Update::Warning(warning) => {
                self.warning = Some(warning);
                true
            }
            Update::Request(request) => {
                if self.requests.len() >= LIMIT {
                    self.requests.pop_front();
                }
                self.requests.push_back(request);
                self.panel == NETWORK
            }
            Update::Status(id, status) => {
                if let Some(request) = self.requests.iter_mut().rev().find(|r| r.id == id) {
                    request.status = status;
                }
                self.panel == NETWORK
            }
            Update::Complete(id, failed, bytes, us) => {
                if let Some(request) = self.requests.iter_mut().rev().find(|r| r.id == id) {
                    if failed {
                        request.status = tr("Failed").to_owned();
                    }
                    request.size = format!("{bytes} B");
                    let ms = us.map(|u| u as f64 / 1000.);
                    request.total = format!("{:.1} ms", ms.iter().sum::<f64>());
                    request.timing = olo_kit::tr!("DNS {} · Connect {} · Wait {} · Receive {} ms", format!("{:.1}", ms[0]), format!("{:.1}", ms[1]), format!("{:.1}", ms[2]), format!("{:.1}", ms[3]));
                }
                self.panel == NETWORK
            }
        };
        if show {
            cx.invalidate();
        }
    }
}

impl Inspector {
    fn table(&self, width: f32, cx: &Cx<Self>) -> ColumnListView<Self> {
        let room = (width - 20.).max(220.);
        let narrow = room < 480.;
        let (columns, rows, empty) = match self.panel {
            DOM => {
                let cols = if narrow { vec![Column::new("Node", room)] } else { vec![Column::new("Node", room - 141.), Column::new("display", 141.)] };
                (cols, self.rows.len(), tr("Refresh to read this document."))
            }
            CSS => {
                let name = (room * 0.44).min(270.);
                (vec![Column::new("Property", name), Column::new("Computed value", room - name)], self.properties.len(), tr("Select an element in DOM."))
            }
            CONSOLE => (vec![Column::new("Type", 86.), Column::new("Message", room - 86.)], self.lines.len(), tr("The page hasn’t logged a message.")),
            NETWORK => {
                let mut cols = vec![Column::new("Request", room - if narrow { 88. } else { 296. }), Column::new("Status", 88.)];
                if !narrow {
                    cols.extend([Column::new("Received", 114.).right(), Column::new("Time", 94.).right()]);
                }
                (cols, self.requests.len(), tr("Reload the page to see its requests."))
            }
            _ => {
                let share = room / 4.;
                (vec![Column::new("Time", share), Column::new("CPU", share).right(), Column::new("PSS", share).right(), Column::new("FPS", share).right()], self.samples.len(), tr("Measuring…"))
            }
        };
        ColumnListView::new(cx, format!("inspector-{}", self.panel), &self.list, columns, rows, |v: &Self, cell, g| {
            let row = cell.row;
            let c = cell.column;
            let text = match v.panel {
                DOM => v.rows.get(row).map(|node| if c == 0 { node.name.as_str() } else { node.style.as_str() }),
                CSS => v.properties.get(row).map(|(key, value)| if c == 0 { key.as_str() } else { value.as_str() }),
                CONSOLE => v.lines.get(row).map(|(level, text)| if c == 0 { *level } else { text.as_str() }),
                NETWORK => v.requests.get(row).map(|r| {
                    match c {
                        0 => &r.name,
                        1 => &r.status,
                        2 => &r.size,
                        _ => &r.total,
                    }
                    .as_str()
                }),
                _ => v.samples.get(row).and_then(|v| v.get(c)).map(String::as_str),
            };
            if let Some(text) = text {
                cell.text(g, text.to_owned());
            }
        })
        .empty_text(empty)
        .on_select(cx.msg_with(|_| Message::Selected))
    }

    fn detail(&self) -> String {
        if let Some(warning) = self.warning {
            return warning.to_owned();
        }
        let at = self.list.selected_row();
        match self.panel {
            DOM => olo_kit::words::count(self.rows.len() as u64, "1 node", "{n} nodes"),
            CSS => self.rows.iter().find(|r| r.id == self.element).map(|r| r.name.trim().to_owned()).unwrap_or_default(),
            NETWORK => at.and_then(|i| self.requests.get(i)).map(|r| r.timing.clone()).unwrap_or_else(|| olo_kit::words::count(self.requests.len() as u64, "1 request", "{n} requests")),
            PERFORMANCE if self.previous.as_ref().is_some_and(|v| v.shared) => tr("Includes renderers shared with other tabs.").into(),
            PERFORMANCE => tr("Renderer processes and page frames sent to the display.").into(),
            _ => String::new(),
        }
    }

    fn content(&self, cx: &Cx<Self>, width: f32) -> Element {
        let mut panel = div().flex().flex_col().flex_1().min_h_0().gap(px(m::SPACING)).child(div().flex_1().min_h_0().child(self.table(width, cx)));
        let mut row = div().flex().items_center().gap(px(m::TIGHT));
        if self.panel == CONSOLE {
            row = row.child(div().flex_1().min_w_0().child(TextControl::new(cx, &self.console))).child(Button::new("Run").enabled(self.document != (0, 0)).on_click(cx.msg_with(|_| Message::Run)));
        } else {
            row = row.child(div().flex_1().min_w_0().child(StringView::new(self.detail()).cut(true).dim(true)));
        }
        if self.panel == DOM || self.panel == CSS || self.panel == NETWORK {
            let label = if self.panel == NETWORK {
                tr("Reload Page")
            } else if self.panel == CSS {
                tr("Show DOM")
            } else {
                tr("Refresh")
            };
            row = row.child(Button::new(label).on_click(cx.msg_with(|_| Message::Refresh)));
        }
        if self.panel >= CONSOLE {
            row = row.child(Button::new("Clear").on_click(cx.msg_with(|_| Message::Clear)));
        }
        panel = panel.child(row);
        panel
    }
}

impl View for Inspector {
    type Message = Message;

    fn message(&mut self, msg: Message, cx: &mut Cx<Self>) {
        match msg {
            Message::Event(event) => self.update(*event, cx),
            Message::Panel(i) => self.change(i, cx),
            Message::Run => self.evaluate(cx),
            Message::Selected => self.selected(cx),
            Message::Refresh => {
                if self.panel == NETWORK {
                    let _ = self.target.profile.send(Some(self.target.id), self.target.view, next_id(), Action::Reload { bypass: false });
                } else {
                    self.change(DOM, cx);
                    self.listen(5, 0, String::new(), cx);
                    self.listen(2, 0, String::new(), cx);
                }
            }
            Message::Clear => {
                match self.panel {
                    CONSOLE => self.lines.clear(),
                    NETWORK => self.requests.clear(),
                    PERFORMANCE => {
                        self.samples.clear();
                        self.started = Instant::now();
                        self.previous = None;
                    }
                    _ => return,
                }
                self.warning = None;
                self.list = ListModel::new(false);
                cx.invalidate();
            }
            Message::Measure => self.measure(cx),
            Message::Sample(sample) => self.measured(sample, cx),
        }
    }

    fn window_shown(&mut self, shown: bool, cx: &mut Cx<Self>) {
        if self.shown == shown {
            return;
        }
        self.shown = shown;
        self.listen(u8::from(shown), 0, String::new(), cx);
        self.schedule(cx);
    }

    fn window_closing(&mut self, cx: &mut Cx<Self>) {
        self.window_shown(false, cx);
        self.owner.send(Msg::InspectorClosed(self.target.session));
    }

    fn command(&mut self, command: &str, cx: &mut Cx<Self>) -> bool {
        if command != "close" || agent::invoking() {
            return false;
        }
        cx.close_window();
        true
    }

    fn body(&mut self, cx: &mut Cx<Self>) -> Element {
        let title = tr("Web Inspector");
        if cx.window_title().as_str() != title {
            cx.set_window_title(title.to_owned());
            self.console.update(cx, |field, cx| field.set_hint("Evaluate in this page", cx));
        }
        let width = f32::from(cx.viewport_size().width) - 2. * m::WINDOW_INSET;
        let mut body = div().flex().flex_col().size_full().p(px(m::WINDOW_INSET)).gap(px(m::SPACING));
        let labels = ["DOM", "CSS", tr("Console"), tr("Network"), tr("Performance")].map(SharedString::from).to_vec();
        if width < 520. {
            let field = MenuField::new("inspector-panel", labels, self.panel).name("Panel").on_change(cx.msg_with(|i: &usize| Message::Panel(*i)));
            body = body.child(div().flex().items_center().child(field)).child(self.content(cx, width));
        } else {
            if f32::from(cx.viewport_size().height) > 350. {
                let mut line = div().flex().items_center().gap(px(m::SPACING)).child(heading(tr("Web Inspector")));
                if let Some(warning) = self.warning {
                    line = line.child(div().flex_1().min_w_0().child(StringView::new(warning).cut(true)));
                }
                body = body.child(line);
            }
            body =
                body.child(
                    div().flex_1().min_h_0().flex().flex_col().child(
                        TabView::new("inspector-panel", labels, self.panel).grows().on_select(cx.msg_with(|i: &usize| Message::Panel(*i))).child(self.content(cx, width - 2. * m::WINDOW_INSET)),
                    ),
                );
        }
        body
    }
}
