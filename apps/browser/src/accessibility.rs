//! A screen reader receives native controls and the active document.
//! The AT-SPI connection and tree diff run off the window looper.
//! Each update replaces any pending one. Closing the channel removes
//! the window, including its action handles, from the accessibility bus.

use crate::{
    Browser, Msg, next_id,
    semantics::{Snapshot, Text},
};
use accesskit::{
    Action, ActionData, ActionHandler, ActionRequest, ActivationHandler, DeactivationHandler, Invalid, Live, Node, NodeId, Rect, Role, TextPosition, TextSelection, TreeId, TreeInfo, TreeUpdate,
};
use accesskit_unix::Adapter;
use olo_kit::{
    Cx, Messenger, agent,
    commands::{UiNode, WindowTree},
};
use std::{
    collections::HashMap,
    sync::{
        Arc, Mutex, RwLock,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
};

pub enum Event {
    Listen(bool),
    Page(String, u8, String),
    Field(u64, String),
}

#[derive(Clone)]
enum Target {
    Page(String, bool),
    Field(u64, String),
}

#[derive(Default)]
struct Targets {
    by_id: HashMap<NodeId, Target>,
    runs: HashMap<NodeId, (NodeId, usize, usize)>,
}

impl Targets {
    fn offset(&self, owner: NodeId, position: TextPosition) -> Option<usize> {
        let &(node, base, len) = self.runs.get(&position.node)?;
        (node == owner && position.character_index <= len).then_some(base + position.character_index)
    }

    fn event(&self, request: ActionRequest) -> Option<Event> {
        let id = request.target_node;
        let target = self.by_id.get(&id)?;
        match target {
            Target::Field(index, name) => matches!(request.action, Action::Focus | Action::Click).then(|| Event::Field(*index, name.clone())),
            Target::Page(key, choice) => {
                let (action, value) = match (request.action, request.data) {
                    (Action::Focus, _) => (5, String::new()),
                    (Action::Click, _) => (1, String::new()),
                    (Action::ScrollIntoView, _) => (4, String::new()),
                    (Action::SetValue, Some(ActionData::Value(text))) if text.len() <= 8192 => (if *choice { 3 } else { 2 }, text.into_string()),
                    (Action::SetTextSelection, Some(ActionData::SetTextSelection(range))) => {
                        let anchor = self.offset(id, range.anchor)?;
                        let focus = self.offset(id, range.focus)?;
                        (9, format!("{anchor},{focus}"))
                    }
                    _ => return None,
                };
                Some(Event::Page(key.clone(), action, value))
            }
        }
    }
}

#[derive(Clone)]
struct Listener {
    sink: Messenger<Msg>,
    session: u64,
    accepting: Arc<AtomicBool>,
    targets: Arc<RwLock<Targets>>,
}

impl Listener {
    fn send(&self, event: Event) {
        if self.accepting.load(Ordering::Acquire) {
            self.sink.send(Msg::Accessibility(self.session, event));
        }
    }
}

impl ActivationHandler for Listener {
    fn request_initial_tree(&mut self) -> Option<TreeUpdate> {
        self.send(Event::Listen(true));
        None
    }
}

impl DeactivationHandler for Listener {
    fn deactivate_accessibility(&mut self) {
        self.send(Event::Listen(false));
    }
}

impl ActionHandler for Listener {
    fn do_action(&mut self, request: ActionRequest) {
        if let Some(event) = self.targets.read().unwrap().event(request) {
            self.send(event);
        }
    }
}

pub struct Reader {
    pub session: u64,
    pub active: bool,
    accepting: Arc<AtomicBool>,
    latest: Arc<Mutex<Option<Update>>>,
    wake: mpsc::SyncSender<()>,
}

struct Update {
    window: WindowTree,
    document: Option<Arc<Snapshot>>,
    page_focus: bool,
    origin: (f32, f32),
    scale: f32,
    initial: bool,
}

impl Reader {
    pub fn start(cx: &mut Cx<Browser>) -> Option<Self> {
        let session = next_id();
        let accepting = Arc::new(AtomicBool::new(true));
        let handler = Listener { sink: cx.messenger(), session, accepting: accepting.clone(), targets: Arc::default() };
        let latest: Arc<Mutex<Option<Update>>> = Arc::default();
        let pending = latest.clone();
        let (wake, receiver) = mpsc::sync_channel(1);
        std::thread::Builder::new()
            .name("Browser AT-SPI".into())
            .spawn(move || {
                let mut adapter = Adapter::new(handler.clone(), handler.clone(), handler.clone());
                let mut state = State::default();
                while receiver.recv().is_ok() {
                    let Some(update) = pending.lock().unwrap().take() else { continue };
                    if !handler.accepting.load(Ordering::Acquire) {
                        break;
                    }
                    if update.initial {
                        state = State::default();
                    }
                    let window = &update.window;
                    let bounds = Rect::new(0., 0., window.width as f64, window.height as f64);
                    adapter.set_root_window_bounds(bounds, bounds);
                    adapter.update_window_focus_state(window.active);
                    adapter.update_if_active(|| {
                        let (change, targets) = state.build(update);
                        *handler.targets.write().unwrap() = targets;
                        change
                    });
                }
            })
            .ok()?;
        Some(Self { session, active: false, accepting, latest, wake })
    }

    pub fn publish(&self, cx: &mut Cx<Browser>, document: Option<Arc<Snapshot>>, page_focus: bool, origin: (f32, f32), scale: f32, initial: bool) {
        if !self.active {
            return;
        }
        let window = agent::tree(cx);
        if window.nodes.is_empty() {
            return;
        }
        let mut pending = self.latest.lock().unwrap();
        let initial = initial || pending.as_ref().is_some_and(|u| u.initial);
        *pending = Some(Update { window, document, page_focus, origin, scale, initial });
        drop(pending);
        let _ = self.wake.try_send(());
    }
}

impl Drop for Reader {
    fn drop(&mut self) {
        self.accepting.store(false, Ordering::Release);
        self.latest.lock().unwrap().take();
    }
}

fn role(node: &UiNode) -> Role {
    match node.role.as_str() {
        "Window" => Role::Window,
        "Document" => Role::Document,
        "Label" | "StaticText" => Role::Label,
        "TextInput" => Role::TextInput,
        "PasswordInput" => Role::PasswordInput,
        "MultilineTextInput" => Role::MultilineTextInput,
        "Button" | "Clickable" => Role::Button,
        "Link" => Role::Link,
        "Image" => Role::Image,
        "Heading" => Role::Heading,
        "Paragraph" => Role::Paragraph,
        "Tab" => Role::Tab,
        "TabList" => Role::TabList,
        "List" => Role::List,
        "ListItem" => Role::ListItem,
        "ListBox" => Role::ListBox,
        "ListBoxOption" => Role::ListBoxOption,
        "ComboBox" => Role::ComboBox,
        "CheckBox" => Role::CheckBox,
        "RadioButton" => Role::RadioButton,
        "Switch" => Role::Switch,
        "SpinButton" => Role::SpinButton,
        "Slider" => Role::Slider,
        "Table" => Role::Table,
        "Row" => Role::Row,
        "Cell" => Role::Cell,
        "ColumnHeader" => Role::ColumnHeader,
        "RowHeader" => Role::RowHeader,
        "MenuBar" => Role::MenuBar,
        "MenuItem" => Role::MenuItem,
        "Form" => Role::Form,
        "Iframe" => Role::Iframe,
        "Main" => Role::Main,
        "Navigation" => Role::Navigation,
        "Dialog" => Role::Dialog,
        "Status" => Role::Status,
        "Alert" => Role::Alert,
        _ => Role::Group,
    }
}

#[derive(Default)]
struct State {
    ids: HashMap<String, NodeId>,
    nodes: HashMap<NodeId, Node>,
    serial: u64,
}

impl State {
    fn id(&mut self, previous: &mut HashMap<String, NodeId>, key: String) -> NodeId {
        let id = previous.remove(&key).unwrap_or_else(|| {
            self.serial += 1;
            NodeId(self.serial)
        });
        self.ids.insert(key, id);
        id
    }

    fn build(&mut self, update: Update) -> (TreeUpdate, Targets) {
        let mut targets = Targets::default();
        let mut previous = std::mem::take(&mut self.ids);
        let mut nodes = HashMap::new();
        let mut ids = HashMap::new();
        let mut depths = HashMap::new();
        let mut root = NodeId(0);
        let mut page = NodeId(0);
        let mut focus = None;
        let mut order = Vec::new();
        let document = update.document.as_deref();
        for (native, row) in update.window.nodes.iter().map(|n| (true, n)).chain(document.into_iter().flat_map(|t| &t.nodes).map(|n| (false, n))) {
            let role = role(row);
            let editable = matches!(role, Role::TextInput | Role::MultilineTextInput);
            let mut item = Node::new(role);
            let parent = match row.parent {
                Some(0) if !native => Some(page),
                Some(id) => ids.get(&id).copied(),
                _ => None,
            };
            let depth = parent.and_then(|id| depths.get(&id)).copied().unwrap_or(0usize);
            if depth > 96 || (role != Role::Window && parent.is_none()) {
                continue;
            }
            let key = match row.command.as_deref() {
                Some(key) if !native => key.to_owned(),
                _ => format!("{}.{}", row.id, row.role),
            };
            let id = self.id(&mut previous, key);
            if let Some(parent) = parent {
                let Some(parent): Option<&mut Node> = nodes.get_mut(&parent) else { continue };
                parent.push_child(id);
            } else {
                root = id;
            }
            ids.insert(row.id, id);
            depths.insert(id, depth + 1);
            if native && role == Role::Document {
                page = id;
            }
            if row.focused && (native || update.page_focus) {
                focus = Some(id);
            }
            let (x, y, w, h) = if native {
                (row.x, row.y, row.width, row.height)
            } else {
                let scale = update.scale;
                (update.origin.0 + row.x * scale, update.origin.1 + row.y * scale, row.width * scale, row.height * scale)
            };
            let bounds = Rect::new(x as f64, y as f64, (x + w) as f64, (y + h) as f64);
            item.set_bounds(bounds);
            if !row.enabled {
                item.set_disabled();
            }
            if row.busy {
                item.set_busy();
            }
            if let Some(checked) = row.checked {
                item.set_toggled(checked.into());
            }
            if let Some(selected) = row.selected {
                item.set_selected(selected);
            }
            if role == Role::Status {
                item.set_live(Live::Polite);
            }
            if role == Role::Alert {
                item.set_live(Live::Assertive);
            }
            if role != Role::PasswordInput {
                let details = document.and_then(|t| t.text.get(&row.id));
                if let Some(info) = details {
                    if info.required {
                        item.set_required();
                    }
                    if info.invalid {
                        item.set_invalid(Invalid::True);
                    }
                    if let Some(text) = &info.description {
                        item.set_description(text.clone());
                    }
                }
                if role == Role::Label {
                    item.set_value(row.name.as_deref().or(row.value.as_deref()).unwrap_or_default());
                } else {
                    if let Some(name) = &row.name {
                        item.set_label(name.clone());
                    }
                    if let Some(value) = &row.value {
                        item.set_value(value.clone());
                    }
                }
                if row.enabled && row.covered.is_none() {
                    if let Some(key) = row.command.as_ref().filter(|_| !native) {
                        if row.clickable {
                            item.add_action(Action::Click);
                            item.add_action(Action::Focus);
                        }
                        item.add_action(Action::ScrollIntoView);
                        if editable || role == Role::ComboBox {
                            item.add_action(Action::SetValue);
                        }
                        if editable {
                            item.add_action(Action::SetTextSelection);
                        }
                        targets.by_id.insert(id, Target::Page(key.clone(), role == Role::ComboBox));
                    } else if native
                        && editable
                        && let Some(name) = &row.name
                    {
                        item.add_action(Action::Focus);
                        targets.by_id.insert(id, Target::Field(row.id, name.clone()));
                    }
                }
                order.push(id);
                if editable || role == Role::Label {
                    let text = item.value().unwrap_or_default().to_owned();
                    let mut builder = Runs { owner: id, start: 0, selection: details, bounds, order: &mut order, targets: &mut targets, nodes: &mut nodes };
                    builder.attach(&text, &mut item, |n| self.id(&mut previous, format!("run.{}.{}", id.0, n)));
                }
            } else {
                // A custom widget must not smuggle a value or label to Orca.
                order.push(id);
            }
            nodes.insert(id, item);
        }
        let focus = focus.unwrap_or_else(|| if update.page_focus && page != NodeId(0) { page } else { root });
        let first = self.nodes.is_empty();
        let mut changed = Vec::new();
        for id in order {
            let node = &nodes[&id];
            if self.nodes.get(&id) != Some(node) {
                changed.push((id, node.clone()));
            }
        }
        self.nodes = nodes;
        let tree = first.then(|| TreeInfo::new(root));
        (TreeUpdate { nodes: changed, tree, tree_id: TreeId::ROOT, focus }, targets)
    }
}

struct Runs<'a> {
    owner: NodeId,
    start: usize,
    selection: Option<&'a Text>,
    bounds: Rect,
    order: &'a mut Vec<NodeId>,
    targets: &'a mut Targets,
    nodes: &'a mut HashMap<NodeId, Node>,
}

impl Runs<'_> {
    fn attach(&mut self, text: &str, parent: &mut Node, mut id_for: impl FnMut(usize) -> NodeId) {
        let info = self.selection;
        let mut anchor = None;
        let mut focus = None;
        let mut rest = text;
        loop {
            let mut bytes = 0;
            let mut words = Vec::new();
            let mut lengths = Vec::new();
            let mut space = false;
            for ch in rest.chars().take(255) {
                if space && !ch.is_whitespace() {
                    words.push(lengths.len() as u8);
                }
                space = ch.is_whitespace();
                lengths.push(ch.len_utf8() as u8);
                bytes += ch.len_utf8();
                if ch == '\n' {
                    break;
                }
            }
            let id = id_for(self.start);
            let mut run = Node::new(Role::TextRun);
            run.set_value(&rest[..bytes]);
            run.set_bounds(self.bounds);
            let end = self.start + lengths.len();
            self.targets.runs.insert(id, (self.owner, self.start, lengths.len()));
            run.set_character_lengths(lengths);
            run.set_word_starts(words);
            parent.push_child(id);
            if let Some(info) = info
                && let Some(caret) = info.caret
            {
                let other = if info.start == Some(caret) { info.end } else { info.start };
                let position = |offset: i32| {
                    let offset = offset.max(0) as usize;
                    (self.start..=end).contains(&offset).then(|| TextPosition { node: id, character_index: offset - self.start })
                };
                focus = focus.or_else(|| position(caret));
                anchor = anchor.or_else(|| position(other.unwrap_or(caret)));
            }
            self.order.push(id);
            self.nodes.insert(id, run);
            rest = &rest[bytes..];
            if rest.is_empty() {
                break;
            }
            self.start = end;
        }
        if let (Some(anchor), Some(focus)) = (anchor, focus) {
            parent.set_text_selection(TextSelection { anchor, focus });
        }
    }
}
