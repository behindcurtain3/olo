//! What each window shows, for agents. Every view says what it is (its
//! role, its name, its value, where it is), and that is kept in the
//! window's tree: the tree agents read *is* the window's own, there
//! whether or not the window has drawn lately. The socket agents and
//! the command palette read apps through (`olo_kit_base::commands`)
//! answers from it: each window's looper is asked, and says what it has.
//! Its frame times too, and the menu commands the app takes.

use std::{
    path::PathBuf,
    time::{Duration, Instant},
};

use olo_interface::{Bounds, Pixels, SharedString, WindowCx, px};
use olo_kit_base::commands::{self, FieldLabel, FrameMark, FrameTimes, Menus, Query, UiNode, WindowReview, WindowTree};

pub use olo_interface::agent::Node;

/// How long a window's looper has to answer (one that's busy is left
/// out: an agent isn't kept waiting on it).
const WAIT: Duration = Duration::from_millis(1000);

type ExtendTree = std::rc::Rc<dyn Fn(&mut WindowCx, TreeReply)>;

/// What the kit keeps with a window for agents.
#[derive(Default)]
struct Shown {
    /// A layer surface's namespace ("deskbar").
    layer: Option<String>,
    /// The file or folder the window shows.
    path: Option<PathBuf>,
    /// What it says of itself for an assistant, asked for when wanted
    /// ([`about_from`]).
    about: Option<std::rc::Rc<dyn Fn(&mut WindowCx) -> Option<String>>>,
    extend: Option<ExtendTree>,
    reply: Option<std::sync::mpsc::Sender<bool>>,
}

/// Keep a window off the commands socket while it shows private data.
/// A popup shares its owner's flag. If opened while protected, it stays
/// protected until it closes, even if its owner changes documents.
#[derive(Default, Clone)]
pub(crate) struct Privacy {
    owner: std::rc::Rc<std::cell::Cell<bool>>,
    epoch: std::rc::Rc<std::cell::Cell<u64>>,
    inherited: bool,
}

pub fn protect(cx: &mut WindowCx, protected: bool) {
    let privacy = cx.window_state::<Privacy>();
    if privacy.owner.replace(protected) != protected {
        privacy.epoch.set(privacy.epoch.get().wrapping_add(1));
    }
}

fn protected(cx: &mut WindowCx) -> bool {
    let privacy = cx.window_state::<Privacy>();
    privacy.inherited || privacy.owner.get()
}

pub(crate) fn popup_privacy(cx: &mut WindowCx) -> Privacy {
    let mut privacy = cx.window_state::<Privacy>().clone();
    privacy.inherited |= privacy.owner.get();
    privacy
}

/// Says a part of a drawing is something (a key of a drawn keypad), for
/// agents: kept with the drawing.
pub fn record(g: &mut olo_interface::Painter, node: Node) {
    g.agent(node);
}

/// The window is a layer surface, `namespace` ("deskbar"): agents and
/// app_server's hints tell it from windows by it.
pub(crate) fn set_layer(cx: &mut WindowCx, namespace: &str) {
    cx.window_state::<Shown>().layer = Some(namespace.to_owned());
}

/// Say which file or folder the window shows now: a document once saved
/// or opened, None when it has none. app_server asks (`{"path":ID}`) for
/// its tab's menu (Open in Tracker).
pub fn set_path(cx: &mut WindowCx, path: Option<PathBuf>) {
    cx.window_state::<Shown>().path = path;
}

/// What the window says of itself for an assistant asked a question
/// from it (the palette's /ask with this window in front:
/// `{"about":ID}`, `olo_kit_base::commands::about`): `about` is asked each
/// time, and answers a few plain lines of what the person is in the
/// middle of here, as things are then (Terminal: the shell, its folder,
/// what's running, what's selected), or None. Said once for a window
/// ([`has_about`]), not at every body. Only what the person would expect
/// a question asked from this window to carry: never what's merely on
/// screen.
pub fn about_from(cx: &mut WindowCx, about: impl Fn(&mut WindowCx) -> Option<String> + 'static) {
    cx.window_state::<Shown>().about = Some(std::rc::Rc::new(about));
}

/// Whether the window says anything of itself ([`about_from`]).
pub fn has_about(cx: &mut WindowCx) -> bool {
    cx.window_state::<Shown>().about.is_some()
}

/// Supply extra nodes from an embedded document on request. The owner
/// can ask a worker for the nodes and finish on a later looper turn.
/// The socket has a deadline. Dropping the reply omits this window.
pub fn tree_from(cx: &mut WindowCx, extend: impl Fn(&mut WindowCx, TreeReply) + 'static) {
    cx.window_state::<Shown>().extend = Some(std::rc::Rc::new(extend));
}

pub struct TreeReply {
    tree: WindowTree,
    send: std::sync::mpsc::Sender<WindowTree>,
    privacy: Privacy,
    epoch: u64,
}

impl TreeReply {
    pub fn nodes(&mut self) -> &mut Vec<UiNode> {
        &mut self.tree.nodes
    }

    /// Discard an answer if the owner showed private data in the meantime.
    pub fn finish(mut self, cx: &mut WindowCx) {
        if !protected(cx) && std::rc::Rc::ptr_eq(&cx.window_state::<Privacy>().owner, &self.privacy.owner) && self.epoch == self.privacy.epoch.get() {
            for node in &mut self.tree.nodes {
                if node.role == "PasswordInput" {
                    node.value = None;
                    node.options.clear();
                }
            }
            let _ = self.send.send(self.tree);
        }
    }
}

/// Read the window's native controls after drawing. A protected window
/// returns an empty tree. The owner can attach a document separately.
pub fn tree(cx: &mut WindowCx) -> WindowTree {
    if protected(cx) {
        return WindowTree::default();
    }
    let size = cx.viewport_size();
    let (w, h) = (f32::from(size.width), f32::from(size.height));
    let title = cx.window_title().to_string();
    let mut nodes = vec![UiNode { id: 1, role: "Window".into(), name: Some(title.clone()), width: w, height: h, enabled: true, ..Default::default() }];
    // Text cut short to fit is read whole: a node named by what shows of
    // it ("Quarterly rep…") has its whole name, and one no node names is
    // a label of its own.
    let mut cuts: Vec<(Bounds<Pixels>, SharedString, bool)> = cx.cut_texts().into_iter().map(|(b, full)| (b, full, false)).collect();
    for (i, n) in cx.agent_nodes().into_iter().enumerate() {
        let text = |s: &Option<SharedString>| s.as_ref().map(|s| s.trim().to_string()).filter(|s| !s.is_empty());
        // What shows of it: its bounds in what clips it (a scroll view's,
        // which stays).
        let at = n.bounds;
        let shown = n.clip.map_or(at, |c| at.intersect(&c));
        let offscreen = n.bounds.size.width > px(0.0) && n.bounds.size.height > px(0.0) && (shown.size.width <= px(0.0) || shown.size.height <= px(0.0));
        let b = if offscreen { at } else { shown };
        // A clipped password must not come back as a separate full label.
        let password = n.role == "PasswordInput";
        let name = if password {
            for (_, _, named) in cuts.iter_mut().filter(|(b, ..)| b.intersects(&at)) {
                *named = true;
            }
            text(&n.name)
        } else {
            whole_name(text(&n.name), at, &mut cuts)
        };
        nodes.push(UiNode {
            id: i as u64 + 2,
            parent: Some(1),
            role: n.role.into(),
            name,
            value: if password { None } else { text(&n.value) },
            x: f32::from(b.origin.x),
            y: f32::from(b.origin.y),
            width: f32::from(b.size.width),
            height: f32::from(b.size.height),
            offscreen,
            enabled: n.enabled,
            clickable: n.clickable,
            focused: n.focused,
            checked: n.checked,
            selected: n.selected,
            minimized: n.minimized,
            ..Default::default()
        });
    }
    for (b, full, _) in cuts.into_iter().filter(|(.., named)| !named) {
        let id = nodes.len() as u64 + 1;
        nodes.push(UiNode {
            id,
            parent: Some(1),
            role: "Label".into(),
            name: Some(full.trim().to_string()),
            x: f32::from(b.origin.x),
            y: f32::from(b.origin.y),
            width: f32::from(b.size.width),
            height: f32::from(b.size.height),
            enabled: true,
            ..Default::default()
        });
    }
    let active = cx.is_window_active();
    let surface = cx.surface_id();
    let shown = cx.window_state::<Shown>();
    WindowTree { title, width: w as u32, height: h as u32, active, nodes, layer: shown.layer.clone(), surface, path: shown.path.clone(), ..Default::default() }
}

/// A node's name, whole where it's a text cut short (`cuts`, each marked
/// once some node names it): "Quarterly rep…" over a cut of "Quarterly
/// report.pdf" is "Quarterly report.pdf".
fn whole_name(name: Option<String>, at: Bounds<Pixels>, cuts: &mut [(Bounds<Pixels>, SharedString, bool)]) -> Option<String> {
    let mut name = name;
    for (_, full, named) in cuts.iter_mut().filter(|(b, ..)| b.intersects(&at)) {
        match &name {
            Some(s) if s == full.trim() => *named = true,
            Some(s) if s.strip_suffix('…').is_some_and(|head| full.starts_with(head.trim_end())) => {
                name = Some(full.trim().to_string());
                *named = true;
            }
            _ => {}
        }
    }
    name
}

/// Every window's tree. (Each looper shows what changed first, so the
/// tree is the window as it would be drawn now.)
fn trees() -> Vec<WindowTree> {
    trees_within(WAIT)
}

fn trees_within(wait: Duration) -> Vec<WindowTree> {
    olo_interface::ask_windows_with(wait, |cx, reply| {
        cx.flush_then(move |cx| {
            if !protected(cx) {
                let tree = tree(cx);
                if let Some(extend) = cx.window_state::<Shown>().extend.clone() {
                    let privacy = cx.window_state::<Privacy>().clone();
                    extend(cx, TreeReply { tree, send: reply, epoch: privacy.epoch.get(), privacy });
                } else {
                    let _ = reply.send(tree);
                }
            }
        });
    })
}

fn field_labels(surface: u32) -> Option<Vec<FieldLabel>> {
    olo_interface::ask_windows_with(WAIT, move |cx, reply| {
        if cx.surface_id() == Some(surface) {
            cx.flush_then(move |cx| {
                if protected(cx) || !cx.is_window_active() || cx.surface_id() != Some(surface) {
                    return;
                }
                let viewport = Bounds { origin: olo_interface::point(px(0.), px(0.)), size: cx.viewport_size() };
                let fields = cx
                    .agent_nodes()
                    .into_iter()
                    .filter_map(|n| {
                        let shown = n.clip.map_or(n.bounds, |clip| n.bounds.intersect(&clip)).intersect(&viewport);
                        (n.enabled && matches!(n.role, "TextInput" | "PasswordInput" | "MultilineTextInput") && shown.size.width > px(0.) && shown.size.height > px(0.)).then(|| FieldLabel {
                            role: n.role.into(),
                            name: n.name.map(|name| name.trim().to_owned()),
                            focused: n.focused,
                        })
                    })
                    .collect();
                let _ = reply.send(fields);
            });
        }
    })
    .into_iter()
    .next()
}

fn frames() -> Vec<FrameTimes> {
    // (Through each window's looper, so how long the answer takes is how
    // long the app would keep a person waiting.)
    let titles = olo_interface::ask_windows(WAIT, |cx| (!protected(cx)).then(|| (cx.window_id(), cx.window_title().to_string())));
    olo_interface::take_frame_stats()
        .into_iter()
        .map(|w| {
            let title = titles.iter().find(|(id, _)| *id == w.id).map(|(_, t)| t.clone()).unwrap_or_default();
            let adapter = w.gpu.map(|g| format!("{} ({})", g.device_name, g.driver_name)).unwrap_or_default();
            let stats = w.stats;
            let marks = stats
                .marks
                .iter()
                .zip(stats.scrolls.iter().map(Some).chain(std::iter::repeat(None)))
                .map(|(&(at_us, ui_us, us), scrolls)| FrameMark { at_us, us, ui_us, submit_us: us.saturating_sub(ui_us), scrolls: scrolls.cloned().unwrap_or_default(), ..Default::default() })
                .collect();
            FrameTimes { title, frames: stats.frames, slowest_us: stats.slowest_us, total_us: stats.total_us, adapter, marks }
        })
        .collect()
}

/// The layout review of each window (each asked on its own looper), and
/// of each menu showing where `menus` says, marked `menu`. A menu isn't
/// a window's layout (`NotReviewed`): the plain review leaves it out, as
/// a menu open while a window's layout was looked at was taken for one
/// of the app's windows (50a5733a3, 2026-11-11); asked for
/// (`{"review_menus":true}`), it is reviewed as any view is, by the same
/// checks but a window's inset from its edges, for the layout lint's look
/// at what a tab whose click opens a menu offers (Telegram's More).
pub(crate) fn reviews(menus: bool) -> Vec<WindowReview> {
    let dark = crate::theme::palette().mode != olo_theme::ThemeMode::Light;
    olo_interface::ask_windows_with(Duration::from_millis(3000), move |cx, reply| {
        let menu = cx.window_state::<crate::review::NotReviewed>().0;
        if protected(cx) || (menu && !menus) {
            return;
        }
        crate::review::when_drawn(cx, move |cx, parts| {
            if protected(cx) {
                return;
            }
            let mut review = crate::review::review_parts(cx, dark, parts).0;
            // (A menu is a list along its window's edges, which sets its own insets (its pad,
            // `menu.rs`), as the window-edge check leaves a list's be: Telegram's More, its
            // first row 10 points under its top, was "inset it" at every scale, 2026-12-09.)
            if menu {
                review.findings.retain(|f| f.kind != "window-edge");
            }
            let _ = reply.send(WindowReview { menu, ..review });
        });
    })
}

/// Answers a question from the socket (on its thread: each window is
/// asked on its own looper, and none is waited on for long).
fn answer(query: Query) {
    match query {
        Query::Tree(reply) => {
            let _ = reply.send(trees());
        }
        Query::TreeAfterInput(reply) => {
            let guard = commands::INPUT_TREE_HANG_GUARD;
            let deadline = Instant::now() + guard;
            let answer = olo_interface::wait_for_display_input(guard).then(|| trees_within(deadline.saturating_duration_since(Instant::now())));
            let _ = reply.send(answer);
        }
        Query::WindowPicture(surface, reply) => {
            let _ = reply.send(olo_interface::wait_for_surface_picture(surface, WAIT, Duration::from_millis(400)));
        }
        Query::FieldLabels(surface, reply) => {
            let _ = reply.send(field_labels(surface));
        }
        // app_server's keyboard hints: the windows it names by surface,
        // what can be picked in each.
        Query::Hints(ids, reply) => {
            let _ = reply.send(trees().into_iter().filter(|t| t.surface.is_some_and(|s| ids.contains(&s))).map(|t| t.pickable()).collect());
        }
        Query::Frames(reply) => {
            let _ = reply.send(frames());
        }
        Query::Review(reply) => {
            let _ = reply.send(reviews(false));
        }
        Query::ReviewMenus(reply) => {
            let _ = reply.send(reviews(true));
        }
        Query::About(surface, reply) => {
            let found = olo_interface::ask_windows(WAIT, move |cx| {
                (cx.surface_id() == Some(surface) && !protected(cx)).then(|| {
                    let about = cx.window_state::<Shown>().about.clone();
                    about.and_then(|f| f(cx))
                })
            });
            let _ = reply.send(found.into_iter().flatten().next());
        }
        Query::Path(surface, reply) => {
            let found = olo_interface::ask_windows(WAIT, move |cx| (cx.surface_id() == Some(surface) && !protected(cx)).then(|| cx.window_state::<Shown>().path.clone())).into_iter().next().flatten();
            let _ = reply.send(found);
        }
        // The menus of the window with the keyboard (else the first that
        // has any), or of the one app_server names.
        Query::Menus(reply) => {
            let _ = reply.send(menus(None));
        }
        Query::MenusIn(surface, reply) => {
            let _ = reply.send(menus(Some(surface)));
        }
        Query::Invoke(command, reply) => {
            if let Some(result) = invoke(command, None) {
                let _ = reply.send(result);
            }
        }
        Query::InvokeIn(ask, reply) => {
            if let Some(result) = invoke(ask.command, Some(ask.surface)) {
                let _ = reply.send(result);
            }
        }
        // A test of a driver reset (debug builds only): the device is
        // marked lost.
        Query::LoseGpu(reply) => {
            let lose = cfg!(debug_assertions);
            if lose {
                olo_interface::lose_gpu_device();
            }
            let _ = reply.send(lose);
        }
        // app_server says one of the app's windows, being moved, is over
        // another of its windows, or was let go there: the strip there
        // marks the place, or takes its tabs.
        Query::WindowOver(at) => crate::widgets::strip::window_over(at.onto, olo_interface::point(olo_interface::px(at.x as f32), olo_interface::px(at.y as f32))),
        Query::WindowDropped(at) => {
            let point = olo_interface::point(olo_interface::px(at.x as f32), olo_interface::px(at.y as f32));
            match at.onto {
                Some(onto) => crate::widgets::strip::window_dropped(at.window, onto, point),
                None => crate::widgets::strip::window_over(None, point),
            }
        }
        // app_server's keyboard hints picked a text field, a slider or a
        // scroll bar (a click would change it): it gets the keyboard. A
        // tree's ids are its window's: by surface, else the window with
        // the keyboard.
        Query::Focus(node) => {
            let mut windows = olo_interface::ask_windows(WAIT, |cx| Some((cx.is_window_active(), cx.window_id())));
            windows.sort_by_key(|(active, _)| !*active);
            if let Some((_, id)) = windows.first().copied() {
                olo_interface::ask_windows(WAIT, move |cx| (cx.window_id() == id).then(|| focus_node(cx, node)));
            }
        }
        Query::FocusIn(ask, reply) => {
            let taken = olo_interface::ask_windows(WAIT, move |cx| (cx.surface_id() == Some(ask.surface)).then(|| focus_node(cx, ask.node)));
            let _ = reply.send(taken.into_iter().any(|t| t));
        }
        Query::Move(to, reply) => crate::upgrade::move_to(to, reply),
    }
}

/// Gives the keyboard to the widget with tree id `node` ([`tree`]: 1 is
/// the window, its agent nodes follow from 2; labels after those take
/// no keyboard). Whether anything took it.
fn focus_node(cx: &mut WindowCx, node: u64) -> bool {
    // A press can change what this index names. Decline a held request
    // instead of applying it later to a different field.
    node >= 2 && !protected(cx) && cx.flush_now() && !protected(cx) && cx.focus_agent_node((node - 2) as usize)
}

/// A window's menus, flattened for the command palette: the window
/// app_server names by its surface, else the one with the keyboard, else
/// the first that has any.
fn menus(surface: Option<u32>) -> Menus {
    let app_id = olo_interface::app_id().to_owned();
    let mut found = olo_interface::ask_windows(WAIT, move |cx| {
        if surface.is_some_and(|s| cx.surface_id() != Some(s)) {
            return None;
        }
        if protected(cx) {
            return Some((cx.is_window_active(), Vec::new()));
        }
        let menus = crate::menu::window_menus(cx);
        (!menus.is_empty()).then(|| (cx.is_window_active(), menus))
    });
    found.sort_by_key(|(active, _)| !*active);
    let entries = found.into_iter().next().map(|(_, menus)| menus.iter().flat_map(|menu| menu.entries(&app_id).entries).collect()).unwrap_or_default();
    Menus { app_id, entries }
}

/// Which window takes a menu command, of the windows that answered
/// (whether each has the keyboard, it, its surface): the one with
/// `surface` alone where one is named (`invoke_in`: never another of
/// the app's windows, the one in front least of all); else the one with
/// the keyboard, else the first.
fn taker<W>(mut windows: Vec<(bool, W, Option<u32>)>, surface: Option<u32>) -> Option<W> {
    if let Some(surface) = surface {
        return windows.into_iter().find(|(.., s)| *s == Some(surface)).map(|(_, w, _)| w);
    }
    windows.sort_by_key(|(active, ..)| !*active);
    windows.into_iter().next().map(|(_, w, _)| w)
}

/// Gives `command` to the window that takes it ([`taker`]).
fn invoke(command: String, surface: Option<u32>) -> Option<bool> {
    // Skip menu popups (`NotReviewed`): a popup is active while open, so
    // targeting it instead of its owner attaches any opened alert/dialog to
    // the popup, which then closes the alert when the popup dismisses.
    let windows = olo_interface::ask_windows(WAIT, |cx| (!cx.window_state::<crate::review::NotReviewed>().0).then(|| (cx.is_window_active(), cx.window_id(), cx.surface_id())));
    let Some(id) = taker(windows, surface) else { return Some(false) };
    let page = commands::page_key(&command).is_some();
    let wait = if page { commands::PAGE_ACTION_WAIT } else { WAIT };
    let deadline = page.then(|| Instant::now() + wait);
    olo_interface::ask_windows_with(wait, move |cx, reply| {
        if cx.window_id() == id {
            if protected(cx) || deadline.is_some_and(|due| Instant::now() >= due) {
                let _ = reply.send(false);
                return;
            }
            cx.window_state::<Shown>().reply = Some(reply);
            INVOKING.with(|i| i.set(true));
            // (About, Keyboard Shortcuts, a settings item: the kit's own.)
            let taken = crate::app_menu::run(&command, cx) || cx.command(&command);
            INVOKING.with(|i| i.set(false));
            if let Some(reply) = cx.window_state::<Shown>().reply.take() {
                let _ = reply.send(taken);
            }
        }
    })
    .into_iter()
    .next()
}

thread_local! {
    /// The command this looper is running came through the commands
    /// socket ([`invoking`]).
    static INVOKING: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Whether the menu command being run now (`View::command`, on this
/// looper) was asked for through the commands socket (an agent's
/// `invoke`, the command palette), not chosen by a hand on this display
/// (a click, a key). For the few commands a program must not give itself:
/// Terminal's Auto Approve, which answers its agent's questions for it,
/// asks the person first when it's turned on this way.
pub fn invoking() -> bool {
    INVOKING.with(|i| i.get())
}

/// Take responsibility for the result of this socket command. Return the
/// worker's answer through this sender before the caller's timeout. A
/// dropped sender leaves a page action unconfirmed. The looper never waits.
pub fn defer_invocation(cx: &mut WindowCx) -> Option<std::sync::mpsc::Sender<bool>> {
    cx.window_state::<Shown>().reply.take()
}

/// Starts answering on the app's socket.
pub(crate) fn init() {
    // (Kept for as long as the program runs: dropping it removes the
    // socket.)
    if let Some(listening) = commands::listen(answer) {
        std::mem::forget(listening);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use olo_interface::{point, size};

    #[cfg(feature = "lint")]
    #[test]
    fn an_open_menu_follows_its_window_off_the_commands_socket() {
        use crate::{
            Child, Cx, Element, InteractiveElement as _, Menu, MenuBar, ParentElement as _, Styled as _, View, WindowOptions, div,
            lint::{Lint, on},
            widgets::{TextControl, TextField, text_field},
        };

        struct Form(Child<TextField>);

        impl View for Form {
            type Message = ();

            fn command(&mut self, command: &str, _: &mut Cx<Self>) -> bool {
                command == "show-ticket"
            }

            fn body(&mut self, cx: &mut Cx<Self>) -> Element {
                let bar = MenuBar::of(self, cx, |_, _| vec![Menu::new("Tickets").item("Show Ticket", "show-ticket")]);
                div().size_full().flex().flex_col().child(bar).child(TextControl::new(cx, &self.0)).child(div().h(px(25.)).agent("PasswordInput", "Passcode").agent_value("private test value"))
            }
        }

        let _program = Lint::new();
        let window = crate::open_window(WindowOptions::new("Travel plans", 400., 280.), |cx| Form(text_field(cx, |f| f.name("Destination").with_text("Canberra"))));
        let visible = |title: &str| trees().iter().any(|t| t.title == title);
        on(&window, |cx| {
            cx.headless_active(true);
            tree_from(cx, |cx, mut reply| {
                reply.nodes().push(UiNode { id: 100, role: "Label".into(), name: Some("Gate 3".to_owned()), ..Default::default() });
                reply.nodes().push(UiNode { id: 101, role: "PasswordInput".into(), value: Some("secret field".to_owned()), ..Default::default() });
                reply.finish(cx);
            });
        })
        .unwrap();
        let shown = trees().into_iter().find(|t| t.title == "Travel plans").unwrap();
        assert!(shown.nodes.iter().any(|n| n.name.as_deref() == Some("Gate 3")));
        let passwords: Vec<_> = shown.nodes.iter().filter(|n| n.role == "PasswordInput").collect();
        assert_eq!(passwords.len(), 2);
        assert!(passwords.iter().all(|n| n.value.is_none()));
        assert!(on(&window, |cx| tree(cx).nodes.iter().all(|n| n.role != "PasswordInput" || n.value.is_none())).unwrap());
        let field = shown.nodes.iter().find(|n| n.name.as_deref() == Some("Destination")).unwrap().id;
        assert_eq!(on(&window, move |cx| focus_node(cx, field)), Some(true));
        assert_eq!(invoke("show-ticket".into(), None), Some(true));
        assert!(!menus(None).entries.is_empty());

        let popup = on(&window, |cx| {
            let menu = Menu::new("Trip options").item("Show Ticket", "show-ticket");
            crate::menu::context_menu(cx, menu, point(px(30.), px(40.)), |_, _| {}).map(|popup| popup.id())
        })
        .flatten()
        .unwrap();
        assert!(visible("Trip options"));
        assert!(reviews(true).iter().any(|r| r.title == "Trip options"));

        on(&window, |cx| protect(cx, true)).unwrap();
        assert!(!visible("Travel plans") && !visible("Trip options"));
        let text = serde_json::to_string(&trees()).unwrap();
        assert!(!text.contains("Canberra") && !text.contains("Destination") && !text.contains("Gate 3"));
        assert!(menus(None).entries.is_empty());
        assert!(!reviews(true).iter().any(|r| matches!(r.title.as_str(), "Trip options" | "Travel plans")));
        assert!(!frames().iter().any(|f| matches!(f.title.as_str(), "Trip options" | "Travel plans")));
        assert_eq!(on(&window, move |cx| focus_node(cx, field)), Some(false));
        assert_eq!(invoke("show-ticket".into(), None), Some(false));

        olo_interface::ask_windows(WAIT, move |cx| (cx.window_id() == popup).then(|| cx.close_window()));
        on(&window, |cx| protect(cx, false)).unwrap();
        assert!(visible("Travel plans"));
        assert_eq!(invoke("show-ticket".into(), None), Some(true));
        window.close();
    }

    /// A node named by what shows of a cut text reads whole; one named
    /// whole already marks the cut named; a cut no node names is left
    /// for a label of its own.
    #[test]
    fn cut_text_read_whole() {
        let b = |x: f32, w: f32| Bounds { origin: point(px(x), px(0.0)), size: size(px(w), px(20.0)) };
        let mut cuts = vec![(b(0.0, 100.0), SharedString::from("Quarterly report 2026.pdf"), false), (b(200.0, 100.0), SharedString::from("Unclaimed and long"), false)];
        assert_eq!(whole_name(Some("Quarterly rep…".into()), b(0.0, 100.0), &mut cuts).as_deref(), Some("Quarterly report 2026.pdf"));
        assert!(cuts[0].2 && !cuts[1].2);
        // Elsewhere, or another text: as it was.
        assert_eq!(whole_name(Some("Quarterly rep…".into()), b(400.0, 50.0), &mut cuts).as_deref(), Some("Quarterly rep…"));
        assert_eq!(whole_name(Some("Other…".into()), b(200.0, 100.0), &mut cuts).as_deref(), Some("Other…"));
        assert!(!cuts[1].2);
        assert_eq!(whole_name(Some("Unclaimed and long".into()), b(210.0, 10.0), &mut cuts).as_deref(), Some("Unclaimed and long"));
        assert!(cuts[1].2);
    }

    /// A command for one window (`invoke_in`, by its surface) is that
    /// window's alone, another of the app's in front or not; one for the
    /// app goes to the window with the keyboard, else the first.
    #[test]
    fn a_command_for_one_window_is_its_alone() {
        // (Two documents of one app: sample.txt behind, empty.txt in
        // front. Asked to close sample.txt, empty.txt closed: QA,
        // 2026-11-28.)
        let windows = || vec![(false, "sample.txt", Some(5)), (true, "empty.txt", Some(7))];
        assert_eq!(taker(windows(), Some(5)), Some("sample.txt"));
        assert_eq!(taker(windows(), Some(7)), Some("empty.txt"));
        assert_eq!(taker(windows(), Some(9)), None, "a surface it hasn't: no window");
        assert_eq!(taker(windows(), None), Some("empty.txt"), "the app's: the one in front");
        assert_eq!(taker(vec![(false, "a", None), (false, "b", None)], None), Some("a"), "none in front: the first");
    }
}
