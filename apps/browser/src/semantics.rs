//! Page nodes are scoped to one screen, window, tab, live document and
//! frame. WebContent checks the target again after the browser gives it
//! focus. A command never turns back into a mouse coordinate.

use super::{Browser, Life, Msg, next_id};
use olo_browser_engine::{Action, Identity};
use olo_kit::{
    Cx, TimerId,
    agent::{self, TreeReply},
    commands::UiNode,
};
use serde::Deserialize;
use serde_json::json;
use std::{
    collections::{HashMap, VecDeque},
    sync::{Arc, mpsc::Sender},
    time::{Duration, Instant},
};

const MAX_BYTES: usize = 8 << 20;
const MAX_NODES: usize = 16_384;
const FOCUSED: u32 = 1;
const DISABLED: u32 = 2;
const EDITABLE: u32 = 4;
const SELECTED: u32 = 8;
const SENSITIVE: u32 = 16;
const MULTILINE: u32 = 32;
const FOCUSABLE: u32 = 64;
const COVERED: u32 = 128;
const REQUIRED: u32 = 256;
const INVALID: u32 = 512;

type Key = (u64, u64);

#[derive(Default, Deserialize)]
#[serde(default)]
struct Node {
    id: i64,
    parent: i64,
    role: String,
    name: String,
    value: Option<String>,
    description: Option<String>,
    x: i32,
    y: i32,
    w: i32,
    h: i32,
    flags: u32,
    checked: Option<bool>,
    options: Vec<String>,
    start: Option<i32>,
    end: Option<i32>,
    caret: Option<i32>,
    child_space: u64,
    child_serial: u64,
    left: i32,
    top: i32,
}

impl Node {
    fn role(&self) -> &'static str {
        if self.has(SENSITIVE) {
            return "PasswordInput";
        }
        if self.has(MULTILINE) {
            return "MultilineTextInput";
        }
        match self.role.as_str() {
            "document" | "web_area" | "webArea" => "Document",
            "text" | "statictext" | "StaticText" => "Label",
            "link" => "Link",
            "button" => "Button",
            "textbox" | "searchbox" => "TextInput",
            "checkbox" => "CheckBox",
            "radio" => "RadioButton",
            "switch" => "Switch",
            "tab" => "Tab",
            "iframe" => "Iframe",
            "heading" => "Heading",
            "img" | "image" => "Image",
            "paragraph" => "Paragraph",
            "option" => "ListBoxOption",
            "listbox" => "ListBox",
            "combobox" => "ComboBox",
            "spinbutton" => "SpinButton",
            "slider" => "Slider",
            "row" => "Row",
            "cell" => "Cell",
            "table" => "Table",
            "columnheader" => "ColumnHeader",
            "rowheader" => "RowHeader",
            "list" => "List",
            "listitem" => "ListItem",
            "navigation" => "Navigation",
            "form" => "Form",
            "main" => "Main",
            "dialog" => "Dialog",
            "alert" => "Alert",
            "status" => "Status",
            _ if self.has(EDITABLE) => "TextInput",
            _ if self.has(FOCUSABLE) => "Clickable",
            _ => "Group",
        }
    }

    fn has(&self, flags: u32) -> bool {
        self.flags & flags != 0
    }

    fn child(&self) -> Key {
        (self.child_space, self.child_serial)
    }
}

#[derive(Deserialize)]
struct Document {
    width: i32,
    height: i32,
    nodes: Vec<Node>,
}

pub struct Part {
    pub request: u64,
    pub document: Key,
    pub frame: Key,
    pub parent: Key,
    pub accepted: bool,
    bytes: usize,
    data: Option<Document>,
}

impl Part {
    /// Called on the profile's event thread. The window never parses a
    /// renderer-supplied JSON tree.
    pub fn read(request: u64, document: Key, frame: Key, parent: Key, accepted: bool, result: String) -> Self {
        let bytes = result.len();
        let data =
            if accepted && bytes > 0 && bytes <= MAX_BYTES { serde_json::from_str::<Document>(&result).ok().filter(|d| d.width > 0 && d.height > 0 && d.nodes.len() <= MAX_NODES) } else { None };
        Self { request, document, frame, parent, accepted, bytes, data }
    }
}

struct Read {
    id: Identity,
    viewport: olo_browser_engine::Viewport,
    count: Option<usize>,
    bytes: usize,
    parts: HashMap<Key, Part>,
    replies: Vec<TreeReply>,
    timeout: TimerId,
}

#[derive(Clone)]
struct Check {
    document: Key,
    node: i64,
    operation: u8,
    value: String,
}

impl Check {
    fn query(&self) -> Action {
        Action::DocumentQuery { operation: self.operation, space: self.document.0, serial: self.document.1, node_id: self.node, value: self.value.clone() }
    }
}

// Give the kit time to report the result. All the enclosing frame
// checks and the final action share this one deadline.
const ACTION_WAIT: Duration = Duration::from_millis(1500);

struct Invocation {
    id: Identity,
    reply: Sender<bool>,
    steps: VecDeque<Check>,
    deadline: Instant,
    timeout: TimerId,
}

#[derive(Default)]
pub struct Bridge {
    reader: Option<crate::accessibility::Reader>,
    watching: Option<(Identity, olo_browser_engine::Viewport, u64)>,
    dirty: bool,
    reads: HashMap<u64, Read>,
    current: Option<(Identity, Arc<Snapshot>)>,
    actions: HashMap<u64, Invocation>,
}

struct Target {
    document: Key,
    node: i64,
    name: String,
    ancestors: Vec<Check>,
}

/// Text ranges use offsets in Unicode scalar values, as in AT-SPI.
pub struct Text {
    pub start: Option<i32>,
    pub end: Option<i32>,
    pub caret: Option<i32>,
    pub description: Option<String>,
    pub required: bool,
    pub invalid: bool,
}

#[derive(Default)]
pub struct Snapshot {
    pub nodes: Vec<UiNode>,
    pub text: HashMap<u64, Text>,
    targets: HashMap<String, Target>,
}

#[derive(Clone, Copy)]
struct Rect {
    x: f32,
    y: f32,
    w: f32,
    h: f32,
}

impl Rect {
    fn clipped(self, to: Self) -> Option<Self> {
        let x = self.x.max(to.x);
        let y = self.y.max(to.y);
        let w = (self.x + self.w).min(to.x + to.w) - x;
        let h = (self.y + self.h).min(to.y + to.h) - y;
        (w > 0. && h > 0.).then_some(Self { x, y, w, h })
    }
}

struct FrameBounds {
    viewport: Rect,
    clip: Rect,
}

struct Parent {
    document: Key,
    node: i64,
    name: String,
    child: Key,
    x: f32,
    y: f32,
}

impl Snapshot {
    fn build(id: Identity, mut parts: HashMap<Key, Part>) -> Option<Self> {
        let mut roots = parts.values().filter(|part| part.parent == (0, 0));
        let root = roots.next()?.frame;
        if roots.next().is_some() {
            return None;
        }
        let data = parts.get(&root)?.data.as_ref()?;
        let viewport = Rect { x: 0., y: 0., w: data.width as f32, h: data.height as f32 };
        let mut snapshot = Self::default();
        snapshot.visit(id, &mut parts, root, 0, FrameBounds { viewport, clip: viewport }, &mut Vec::new());
        Some(snapshot)
    }

    fn visit(&mut self, id: Identity, parts: &mut HashMap<Key, Part>, frame: Key, owner: u64, FrameBounds { viewport, clip }: FrameBounds, parents: &mut Vec<Parent>) {
        if parents.len() >= 32 {
            return;
        }
        let Some(part) = parts.remove(&frame) else { return };
        let Some(data) = part.data else { return };
        let mut ids = HashMap::new();
        for node in data.nodes {
            if self.nodes.len() >= MAX_NODES {
                return;
            }
            if node.id == 0 || ids.contains_key(&node.id) {
                continue;
            }
            let uid = self.nodes.len() as u64 + (1 << 40);
            let parent = ids.get(&node.parent).copied().unwrap_or(owner);
            ids.insert(node.id, uid);
            let area = Rect { x: viewport.x + node.x as f32, y: viewport.y + node.y as f32, w: node.w.max(0) as f32, h: node.h.max(0) as f32 };
            let visible = area.clipped(clip);
            let rect = visible.unwrap_or(area);
            let role = node.role();
            let enabled = !node.has(DISABLED | SENSITIVE);
            let clickable = enabled && (node.has(FOCUSABLE | EDITABLE) || matches!(role, "Link" | "Button" | "CheckBox" | "RadioButton" | "Switch" | "ComboBox"));
            let key = format!("web {}.{}.{}.{} {}.{} {}.{} {}", id.profile, id.window, id.tab, id.generation, frame.0, frame.1, part.document.0, part.document.1, node.id);
            if enabled && node.id > 0 {
                let ancestors = parents
                    .iter()
                    .map(|p| Check {
                        document: p.document,
                        node: p.node,
                        operation: 6,
                        value: json!({"name":p.name, "child_space":p.child.0, "child_serial":p.child.1,
                        "x":(rect.x + rect.w * 0.5 - p.x).floor() as i32, "y":(rect.y + rect.h * 0.5 - p.y).floor() as i32})
                        .to_string(),
                    })
                    .collect();
                self.targets.insert(key.clone(), Target { document: part.document, node: node.id, name: node.name.clone(), ancestors });
            }
            let child = node.child();
            if !node.has(SENSITIVE) && (node.caret.is_some() || node.start.is_some() || node.description.is_some() || node.has(REQUIRED | INVALID)) {
                self.text.insert(uid, Text { start: node.start, end: node.end, caret: node.caret, description: node.description.clone(), required: node.has(REQUIRED), invalid: node.has(INVALID) });
            }
            self.nodes.push(UiNode {
                id: uid,
                parent: Some(parent),
                role: role.to_owned(),
                name: (!node.name.is_empty() && !node.has(SENSITIVE)).then(|| node.name.clone()),
                value: (!node.has(SENSITIVE)).then(|| node.value.clone()).flatten(),
                enabled,
                clickable,
                focused: node.has(FOCUSED),
                checked: node.checked,
                selected: matches!(role, "Tab" | "ListBoxOption" | "Row").then_some(node.has(SELECTED)),
                covered: node.has(COVERED).then(|| "page overlay".into()),
                x: rect.x,
                y: rect.y,
                width: rect.w,
                height: rect.h,
                offscreen: visible.is_none(),
                command: Some(key),
                options: node.options,
                ..Default::default()
            });
            if child != (0, 0)
                && let Some(child_data) = parts.get(&child).filter(|p| p.parent == frame).and_then(|p| p.data.as_ref())
            {
                let bounds = Rect { x: area.x + node.left as f32, y: area.y + node.top as f32, w: child_data.width as f32, h: child_data.height as f32 };
                parents.push(Parent { document: part.document, node: node.id, name: node.name, child, x: bounds.x, y: bounds.y });
                let child_clip = bounds.clipped(clip).unwrap_or(Rect { w: 0., h: 0., ..bounds });
                self.visit(id, parts, child, uid, FrameBounds { viewport: bounds, clip: child_clip }, parents);
                parents.pop();
            }
        }
    }
}

impl Browser {
    pub fn register_page_tree(cx: &mut Cx<Self>) {
        let view = cx.view_ref();
        agent::tree_from(cx, move |cx, reply| {
            view.update(cx, move |browser, cx| browser.ask_tree(reply, cx));
        });
    }

    fn readable(&self, id: Identity) -> bool {
        self.tab().id == id && self.showing_page() && self.tab().life == Life::Active && self.tab().requested && self.tab().view != 0 && !self.profile.private
    }

    fn ask_tree(&mut self, mut reply: TreeReply, cx: &mut Cx<Self>) {
        let id = self.tab().id;
        let Some(viewport) = self.page.viewport.filter(|_| self.profile.agent && self.readable(id)) else {
            reply.finish(cx);
            return;
        };
        if let Some(wrapper) = reply.nodes().iter_mut().find(|n| n.role == "Document") {
            wrapper.busy = self.tab().state.loading;
            wrapper.value = Some(format!("{} · {}{}", self.tab().origin(), self.tab().life.label(), if self.tab().state.muted { " · Muted" } else { "" }));
        }
        if let Some(read) = self.semantics.reads.values_mut().find(|r| r.id == id && r.viewport == viewport) {
            if read.replies.len() < 8 {
                read.replies.push(reply);
            } else {
                reply.finish(cx);
            }
            return;
        }
        self.start_read(id, viewport, Some(reply), cx);
    }

    fn start_read(&mut self, id: Identity, viewport: olo_browser_engine::Viewport, reply: Option<TreeReply>, cx: &mut Cx<Self>) {
        if self.semantics.reads.len() >= 4 {
            if let Some(reply) = reply {
                reply.finish(cx);
            }
            return;
        }
        let request = next_id();
        let action = Action::DocumentQuery { operation: if reply.is_some() { 0 } else { 7 }, space: 0, serial: 0, node_id: 0, value: String::new() };
        if self.tab().post(&self.profile, request, action).is_err() {
            if let Some(reply) = reply {
                reply.finish(cx);
            }
            return;
        }
        let timeout = cx.after_do(Duration::from_millis(800), move |v, cx| {
            if let Some(read) = v.semantics.reads.remove(&request) {
                if read.replies.is_empty() && v.readable(read.id) && std::mem::take(&mut v.semantics.dirty) {
                    v.reader_changed(read.id, cx);
                }
                for mut reply in read.replies {
                    if let Some(n) = reply.nodes().iter_mut().find(|n| n.role == "Document") {
                        n.busy = true;
                    }
                    reply.finish(cx);
                }
            }
        });
        self.semantics.reads.insert(request, Read { id, viewport, count: None, bytes: 0, parts: HashMap::new(), replies: reply.into_iter().collect(), timeout });
    }

    pub fn count_documents(&mut self, id: Identity, request: u64, count: u32, cx: &mut Cx<Self>) {
        if let Some(read) = self.semantics.reads.get_mut(&request).filter(|r| r.id == id) {
            if count > 64 || read.count.is_some() {
                return;
            }
            read.count = Some(count as usize);
            self.collected(request, cx);
        } else if count == 0
            && let Some(invocation) = self.semantics.actions.remove(&request)
        {
            cx.cancel(invocation.timeout);
            let _ = invocation.reply.send(false);
        }
    }

    pub fn document_reply(&mut self, id: Identity, part: Part, cx: &mut Cx<Self>) {
        let request = part.request;
        if request == 0 {
            self.reader_changed(id, cx);
            return;
        }
        if let Some(read) = self.semantics.reads.get_mut(&request).filter(|r| r.id == id) {
            if read.parts.len() == 64 || read.bytes + part.bytes > MAX_BYTES || read.parts.contains_key(&part.frame) {
                return;
            }
            read.bytes += part.bytes;
            read.parts.insert(part.frame, part);
            self.collected(request, cx);
        } else if let Some(mut call) = self.semantics.actions.remove(&request) {
            cx.cancel(call.timeout);
            if !part.accepted || call.id != id || call.steps.pop_front().is_none_or(|step| step.document != part.document) {
                let _ = call.reply.send(false);
            } else if call.steps.is_empty() {
                let _ = call.reply.send(true);
            } else {
                self.run_step(call.id, call.steps, call.reply, call.deadline, cx);
            }
        }
    }

    fn collected(&mut self, request: u64, cx: &mut Cx<Self>) {
        let Some(read) = self.semantics.reads.get_mut(&request) else { return };
        if read.count != Some(read.parts.len()) {
            return;
        }
        let id = read.id;
        let parts = std::mem::take(&mut read.parts);
        let target = cx.messenger();
        let _ = std::thread::Builder::new().name("Browser document".into()).spawn(move || {
            let snapshot = Snapshot::build(id, parts).map(Arc::new);
            target.send(Msg::Snapshot(request, snapshot));
        });
    }

    pub fn tree_ready(&mut self, request: u64, snapshot: Option<Arc<Snapshot>>, cx: &mut Cx<Self>) {
        let Some(read) = self.semantics.reads.remove(&request) else { return };
        cx.cancel(read.timeout);
        if !self.readable(read.id) || self.page.viewport != Some(read.viewport) {
            for reply in read.replies {
                reply.finish(cx);
            }
            return;
        }
        self.semantics.current = snapshot.clone().map(|s| (read.id, s));
        if read.replies.is_empty() {
            self.reader_update(false, cx);
            if std::mem::take(&mut self.semantics.dirty) {
                self.reader_changed(read.id, cx);
            }
            return;
        }
        let origin = self.page.origin();
        let scale = self.tab().state.zoom.clamp(0.25, 8.) as f32;
        for mut reply in read.replies {
            if let Some(tree) = snapshot.as_ref() {
                let owner = reply.nodes().iter().find(|n| n.role == "Document").map(|n| n.id).unwrap_or(1);
                reply.nodes().extend(tree.nodes.iter().cloned().map(|mut node| {
                    if node.parent == Some(0) {
                        node.parent = Some(owner);
                    }
                    node.x = f32::from(origin.x) + node.x * scale;
                    node.y = f32::from(origin.y) + node.y * scale;
                    node.width *= scale;
                    node.height *= scale;
                    node
                }));
            }
            reply.finish(cx);
        }
    }

    pub fn invoke_node(&mut self, command: &str, cx: &mut Cx<Self>) -> bool {
        if !self.profile.agent || !agent::invoking() || !cx.is_window_active() {
            return false;
        }
        let mut args = command.splitn(3, '\t');
        let Some(key) = args.next() else { return false };
        let operation = match args.next() {
            None | Some("click") => 1,
            Some("set") => 2,
            Some("select") => 3,
            Some("scroll") => 4,
            Some("focus") => 5,
            _ => return false,
        };
        let value = args.next().unwrap_or_default();
        if value.len() > 8192 || (operation != 2 && operation != 3 && !value.is_empty()) {
            return false;
        }
        let Some((id, steps)) = self.checked_steps(key, operation, value) else {
            return false;
        };
        let Some(reply) = agent::defer_invocation(cx) else { return false };
        self.page.focus.focus(cx);
        self.run_step(id, steps, reply, Instant::now() + ACTION_WAIT, cx);
        true
    }

    fn checked_steps(&self, key: &str, operation: u8, value: &str) -> Option<(Identity, VecDeque<Check>)> {
        let (id, tree) = self.semantics.current.as_ref()?;
        if !self.readable(*id) {
            return None;
        }
        let target = tree.targets.get(key)?;
        let mut steps = VecDeque::from(target.ancestors.clone());
        let values = if operation == 9 {
            let (a, b) = value.split_once(',')?;
            json!({"name":target.name,"anchor":a.parse::<u32>().ok()?,"focus":b.parse::<u32>().ok()?})
        } else {
            json!({"name":target.name,"value":value})
        };
        steps.push_back(Check { document: target.document, node: target.node, operation, value: values.to_string() });
        Some((*id, steps))
    }

    fn run_step(&mut self, id: Identity, steps: VecDeque<Check>, reply: Sender<bool>, deadline: Instant, cx: &mut Cx<Self>) {
        let Some(step) = steps.front() else { return };
        if Instant::now() >= deadline || !self.readable(id) || !cx.is_window_active() || step.value.len() > 16384 || self.semantics.actions.len() >= 8 {
            let _ = reply.send(false);
            return;
        }
        let request = next_id();
        if self.tab().post(&self.profile, request, step.query()).is_err() {
            return;
        }
        let timeout = cx.after_do(deadline.saturating_duration_since(Instant::now()), move |v, _| {
            v.semantics.actions.remove(&request);
        });
        self.semantics.actions.insert(request, Invocation { id, reply, steps, deadline, timeout });
    }
}

impl Browser {
    pub fn reader_visibility(&mut self, protected: bool, cx: &mut Cx<Self>) {
        if protected || !self.shown || self.profile.agent || self.profile.private {
            if self.semantics.reader.take().is_some() {
                self.unwatch(cx);
            }
        } else if self.semantics.reader.is_none() {
            self.semantics.reader = crate::accessibility::Reader::start(cx);
        }
    }

    fn unwatch(&mut self, cx: &mut Cx<Self>) {
        let Some((id, _, _)) = self.semantics.watching.take() else { return };
        if let Some(tab) = self.tabs.iter().find(|t| t.id == id) {
            let _ = tab.post(&self.profile, next_id(), Action::DocumentQuery { operation: 8, space: 0, serial: 0, node_id: 0, value: String::new() });
        }
        self.semantics.current = None;
        self.semantics.dirty = false;
        for (_, read) in self.semantics.reads.drain() {
            cx.cancel(read.timeout);
            for reply in read.replies {
                reply.finish(cx);
            }
        }
        for (_, call) in self.semantics.actions.drain() {
            cx.cancel(call.timeout);
        }
    }

    pub fn reader_event(&mut self, session: u64, event: crate::accessibility::Event, cx: &mut Cx<Self>) {
        use crate::accessibility::Event;
        let Some(reader) = self.semantics.reader.as_mut().filter(|r| r.session == session) else { return };
        if let Event::Listen(active) = event {
            reader.active = active;
            self.unwatch(cx);
            if active {
                self.reader_update(true, cx);
            }
            return;
        }
        if !reader.active || !cx.is_window_active() {
            return;
        }
        match event {
            Event::Page(key, operation, value) => {
                // AccessKit's callback has no synchronous return channel.
                // The page still has to validate every ancestor before it edits.
                if let Some((id, steps)) = self.checked_steps(&key, operation, &value) {
                    self.page.focus.focus(cx);
                    let (reply, _) = std::sync::mpsc::channel();
                    self.run_step(id, steps, reply, Instant::now() + ACTION_WAIT, cx);
                }
            }
            Event::Field(key, name) if key >= 2 => {
                let tree = agent::tree(cx);
                if tree.nodes.iter().any(|n| n.id == key && n.enabled && n.name.as_deref() == Some(&name) && matches!(n.role.as_str(), "TextInput" | "MultilineTextInput")) {
                    cx.focus_agent_node((key - 2) as usize);
                }
            }
            _ => {}
        }
    }

    pub fn reader_after_draw(&self, cx: &mut Cx<Self>) {
        if self.semantics.reader.as_ref().is_some_and(|r| r.active) {
            let view = cx.view_ref();
            cx.after_flush(move |cx| {
                view.update(cx, |window, cx| window.reader_update(false, cx));
            });
        }
    }

    fn reader_update(&mut self, initial: bool, cx: &mut Cx<Self>) {
        if !self.semantics.reader.as_ref().is_some_and(|r| r.active) {
            return;
        }
        let id = self.tab().id;
        let expected = self.page.viewport.filter(|_| cx.is_window_active() && self.readable(id)).map(|viewport| (id, viewport, self.tab().generation));
        if self.semantics.watching != expected {
            self.unwatch(cx);
            self.semantics.watching = expected;
            if let Some((id, viewport, _)) = expected {
                self.start_read(id, viewport, None, cx);
            }
        }
        let snapshot = self.semantics.current.as_ref().filter(|(owner, _)| id == *owner && expected.is_some()).map(|(_, tree)| tree.clone());
        let page_focus = self.page.focus.is_focused(cx);
        let origin = self.page.origin();
        let scale = self.tab().state.zoom.clamp(0.25, 8.) as f32;
        if let Some(reader) = self.semantics.reader.as_ref() {
            reader.publish(cx, snapshot, page_focus, (f32::from(origin.x), f32::from(origin.y)), scale, initial);
        }
    }

    pub fn reader_changed(&mut self, id: Identity, cx: &mut Cx<Self>) {
        if let Some((watch, viewport, generation)) = self.semantics.watching
            && watch == id
            && self.readable(id)
            && self.tab().generation == generation
            && cx.is_window_active()
        {
            if self.semantics.reads.is_empty() {
                self.start_read(id, viewport, None, cx);
            } else {
                self.semantics.dirty = true;
            }
        }
    }
}
