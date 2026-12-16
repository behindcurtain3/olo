//! Each frame owns its current drawing request. The worker can skip
//! superseded requests, and a late picture cannot replace a newer one.

mod tips;
use super::*;
use crate::{theme, twitcher};
use olo_theme::deco::BORDER;
use panel::{Layout, Panel, Strip};
use smithay::reexports::calloop::channel;
use std::{
    cell::RefCell,
    rc::Rc,
    sync::{Arc, OnceLock, Weak, mpsc},
};
use tiny_skia::Pixmap;

type Icons = RefCell<BTreeMap<(String, u32), Option<Arc<Pixmap>>>>;

#[derive(Clone, Copy, Default, PartialEq)]
pub(super) struct Look {
    theme: u64,
    language: &'static str,
    apps: u64,
}

fn look() -> Look {
    Look { theme: theme::generation(), language: olo_kit_base::words::current().code, apps: twitcher::app_generation() }
}

#[derive(PartialEq)]
struct Label {
    name: String,
    suffix: Option<String>,
    app: Option<String>,
    number: u64,
    count: usize,
    attention: bool,
}

impl Label {
    fn strip(&self) -> Strip<'_> {
        Strip { name: &self.name, distinguish: self.suffix.as_deref(), number: self.number, count: self.count, has_icon: self.app.is_some(), attention: self.attention }
    }
}

pub(super) struct Scene {
    pub panel: Panel,
    pub layout: Layout,
    frame: Frame,
    members: Vec<u64>,
    label: Label,
    look: Look,
    size: (i32, i32),
    scale: f64,
    tab: i32,
    open: bool,
    pictures: OnceLock<Pictures>,
}

struct Pictures {
    cuts: panel::Cuts,
    tab_cut: bool,
    tabs: [twitcher::Picture; 2],
    body: Option<twitcher::Picture>,
}

impl Scene {
    // Compare before filtering. Every row in the previous picture must
    // still have exactly the same permitted words in the same order.
    fn still_permitted(&self, rows: &[Row]) -> bool {
        let mut available = rows.iter();
        self.panel.rows.iter().all(|old| available.any(|row| row == old))
    }

    fn draw(&self, icons: &Icons) -> Option<Pictures> {
        let palette = theme::palette();
        let icon = |app: &str, px: u32| {
            let mut icons = icons.borrow_mut();
            icons
                .entry((app.to_owned(), px))
                .or_insert_with(|| {
                    let name = twitcher::app_details(app).1;
                    olo_xdg::load_icon(&name, px).or_else(|| olo_xdg::load_icon("application", px)).and_then(twitcher::to_pixmap).map(Arc::new)
                })
                .clone()
        };
        let mut cuts = panel::Cuts::default();
        let body = if self.open {
            let mut pm = Pixmap::new(self.size.0 as u32, self.size.1 as u32)?;
            cuts = self.layout.paint(&mut pm, &palette, &self.panel, icon);
            Some(twitcher::gpu(&pm))
        } else {
            None
        };
        let image = self.label.app.as_deref().and_then(|app| icon(app, (16.0 * self.scale).round() as u32));
        let tabs = [false, true].map(|on| twitcher::gpu(&self.label.strip().paint(&palette, self.tab, self.scale, on, image.clone())));
        Some(Pictures { tabs, body, cuts, tab_cut: self.label.strip().cut(self.tab, self.scale) })
    }
}

pub(crate) struct Face {
    pub width: i32,
    pub backdrop: smithay::backend::renderer::element::Id,
    // A parked decoration still guards the client against input. It
    // can lose its picture without losing that guard.
    scene: RefCell<Option<Arc<Scene>>>,
    previous: RefCell<Option<Arc<Scene>>>,
    tip: RefCell<Option<Arc<tips::Tip>>>,
}

impl Face {
    fn painted(&self) -> Option<Arc<Scene>> {
        if self.ready() {
            self.previous.take();
            self.scene.borrow().clone()
        } else {
            self.previous.borrow().clone()
        }
    }

    pub(crate) fn panel_name(&self) -> Option<String> {
        self.scene.borrow().as_ref().map(|s| s.panel.name.clone())
    }

    pub fn layout(&self) -> std::cell::Ref<'_, Layout> {
        std::cell::Ref::map(self.scene.borrow(), |s| &s.as_ref().unwrap().layout)
    }

    pub fn ready(&self) -> bool {
        self.scene.borrow().as_ref().is_some_and(|s| s.pictures.get().is_some())
    }

    pub fn tab(&self, focused: bool) -> Option<twitcher::Picture> {
        Some(self.painted()?.pictures.get()?.tabs[usize::from(focused)].clone())
    }

    pub fn body(&self) -> Option<twitcher::Picture> {
        self.painted()?.pictures.get()?.body.clone()
    }

    pub fn scale(&self) -> f64 {
        self.scene.borrow().as_ref().map_or(1., |s| s.scale)
    }
}

impl Bundles {
    // A share or a regroup can arrive before the next group sync.
    pub(super) fn discard_previous_panels(&mut self) {
        for face in self.pending.drain(..).filter_map(|f| f.upgrade()) {
            face.previous.take();
        }
    }
}

enum Work {
    #[cfg(test)]
    Pause(mpsc::Receiver<()>),
    Language(String),
    Paint(Weak<Scene>),
    Tip(Weak<tips::Tip>),
}

pub(super) struct Painter(mpsc::Sender<Work>);

impl<B: Backend + 'static> AnvilState<B> {
    // A grab can start while the painter is busy. Check outside the
    // input callback, which still holds the seat lock. Only frames
    // waiting for a replacement picture need a look.
    pub(crate) fn check_previous_panels(&mut self) {
        if self.bundles.pending.is_empty() {
            return;
        }
        let mut pending = std::mem::take(&mut self.bundles.pending);
        pending.retain(|weak| {
            let Some(face) = weak.upgrade() else { return false };
            if face.previous.borrow().is_none() {
                return false;
            }
            let scene = face.scene.borrow();
            let Some(frame) = scene.as_ref().map(|s| &s.frame) else { return false };
            if face.ready() || self.window_by_id(frame.front).and_then(|w| self.frame_for_tabs(&w, TabRead::Picture)).as_ref() != Some(frame) {
                face.previous.take();
                return false;
            }
            true
        });
        self.bundles.pending = pending;
    }

    // An app setting reaches other frames, even on parked workspaces.
    // Revoke the old picture before queuing a replacement. A worker
    // finishing a superseded request can no longer publish its result.
    pub(super) fn restrict_panels(&mut self, app: Option<&str>, bundle: Option<u64>) {
        self.bundles.discard_previous_panels();
        let affected = |s: &Scene| app.is_some_and(|app| s.frame.tabs.iter().any(|t| t.app == app));
        let mut windows = BTreeSet::new();
        for r in &mut self.bundles.records {
            if Some(r.bundle.id) == bundle || r.view.shown.as_deref().is_some_and(affected) {
                windows.extend(r.bundle.places.keys().copied());
                r.view.shown = None;
                r.view.release_order();
            }
        }
        for w in self.space.elements().chain(self.parked.0.borrow().iter()) {
            if let Some(slot) = &w.decoration().bundle {
                let mut scene = slot.face.scene.borrow_mut();
                if windows.contains(&w.id()) || scene.as_deref().is_some_and(affected) {
                    slot.face.tip.take();
                    scene.take();
                }
            }
        }
        self.refresh_panels(true);
        self.backend_data.wake(None);
    }

    pub(crate) fn bundle_language(&mut self, language: &str) {
        self.queue_paint(Work::Language(language.to_owned()));
    }

    #[cfg(test)]
    pub(crate) fn pause_bundle_painter(&mut self) -> mpsc::Sender<()> {
        let (tx, rx) = mpsc::channel();
        self.queue_paint(Work::Pause(rx));
        tx
    }

    fn queue_paint(&mut self, work: Work) {
        let painter = self.bundles.painter.get_or_insert_with(|| {
            let (tx, rx) = mpsc::channel::<Work>();
            let (wake, events) = channel::channel();
            self.handle
                .insert_source(events, |event, _, state| {
                    if let channel::Event::Msg(()) = event {
                        state.backend_data.wake(None);
                    }
                })
                .unwrap();
            std::thread::Builder::new()
                .name("bundle painter".into())
                .spawn(move || {
                    let icons = Icons::default();
                    let mut generation = None;
                    for request in rx {
                        match request {
                            #[cfg(test)]
                            Work::Pause(rx) => {
                                let _ = rx.recv();
                            }
                            Work::Language(language) => olo_kit_base::words::start(&language),
                            Work::Tip(request) => {
                                let Some(tip) = request.upgrade() else { continue };
                                tip.draw();
                                if tip.picture.get().is_none() {
                                    continue;
                                }
                            }
                            Work::Paint(request) => {
                                let Some(scene) = request.upgrade() else { continue };
                                if generation != Some(scene.look) || icons.borrow().len() > 256 {
                                    icons.borrow_mut().clear();
                                    generation = Some(scene.look);
                                }
                                let Some(pictures) = scene.draw(&icons) else { continue };
                                let _ = scene.pictures.set(pictures);
                            }
                        }
                        let _ = wake.send(());
                    }
                })
                .unwrap();
            Painter(tx)
        });
        let _ = painter.0.send(work);
    }

    fn panel_geometry(&self, front: &WindowElement) -> (f64, (i32, i32)) {
        let scale = self.window_output(front).map_or(1., |o| o.current_scale().fractional_scale());
        let content = front.content_size();
        let px = |v: i32| (v as f64 * scale).round().max(1.) as i32;
        (scale, (px(content.w), px(content.h)))
    }

    pub(super) fn refresh_panels(&mut self, changed: bool) {
        let now = look();
        let all = changed || self.bundles.look != now;
        self.bundles.look = now;
        // WindowInfo omits geometry. A client can commit its new size
        // after the last arrangement notification. The strip also has
        // to fit while an exposed tab is in front.
        let fronts: Vec<_> = self
            .groups
            .stacks()
            .filter_map(|g| {
                let front = g.last()?;
                if all {
                    self.bundles.of(front.id())?;
                } else {
                    let previous = {
                        let d = front.decoration();
                        let scene = d.bundle.as_ref()?.face.scene.borrow();
                        let Some(scene) = scene.as_ref() else { return Some(front.clone()) };
                        (scene.scale, scene.size)
                    };
                    if previous == self.panel_geometry(front) {
                        return None;
                    }
                }
                Some(front.clone())
            })
            .collect();
        for front in fronts {
            self.attach_tabs(&front);
        }
    }

    pub(super) fn attach_tabs(&mut self, w: &WindowElement) {
        let Some(record) = self.bundles.record(w.id()) else { return };
        let mates = self.groups.mates(w);
        // A click or shortcut can raise a tab between two group syncs.
        // The caller supplies the window that will carry the panel.
        if !mates.contains(w) {
            return;
        }
        let front = w;
        let b = &record.bundle;
        let content = front.content_size();
        let width = content.w + 2 * BORDER;
        if b.count() == 0 {
            if !mates.iter().any(WindowElement::has_bundle) {
                return;
            }
            for m in &mates {
                m.decoration().bundle = None;
            }
            self.lay_tabs(&mates, smithay::utils::Rectangle::from_size((width, content.h).into()));
            return;
        }
        let frame = self.known_stack(record.place.clone(), &mates).frame;
        if !frame.same_group(b) {
            return;
        }
        let (scale, size) = self.panel_geometry(front);
        let px = |v: i32| (v as f64 * scale).round() as i32;
        let duplicate = !b.custom.is_empty() && self.bundles.records.iter().any(|r| r.bundle.id != b.id && r.bundle.custom == b.custom);
        let suffix = duplicate.then(|| b.automatic_name(twitcher::app_label));
        let name = if b.custom.is_empty() { b.automatic_name(twitcher::app_label) } else { b.custom.clone() };
        let label = Label {
            name,
            suffix,
            app: match &b.automatic {
                Kind::Mixed => None,
                Kind::App(app) => Some(app.clone()),
            },
            number: b.numbers[&b.automatic],
            count: b.count(),
            attention: mates.iter().any(|m| b.contains(m.id()) && m.meta().unread_strength() > 0.),
        };
        let tabs = groups::in_tab_order(&mates);
        let widths = crate::shell::deco::tab_widths(tabs.iter().filter(|m| !b.contains(m.id())));
        let heading = label.strip().full_name();
        let slots = label.strip().slots(&widths, width, scale);
        let take = slots[0].1;
        let tab = if take == width { size.0 + 2 * px(BORDER) } else { px(take).max(1) };
        let open = b.target() == Target::Bundle;
        let mut rows = if open {
            let windows: BTreeMap<_, _> = mates.iter().map(|m| (m.id(), m)).collect();
            b.rows(&frame, &self.bundles.session, twitcher::app_label, |id| (windows[&id].window_label(), windows[&id].decoration().mark.clone()))
        } else {
            Vec::new()
        };
        let members: Vec<_> = b.members(&frame).collect();
        let prior = front.decoration().bundle.as_ref().map(|s| s.face.clone());
        let look = look();
        // Twitcher counts lookups for every app. A lookup can change
        // an icon, so repaint even if the text hasn't changed. The old
        // picture can stay until then if its rows are still permitted.
        let fits = |s: &Scene| {
            s.look.theme == look.theme
                && s.look.language == look.language
                && s.open == open
                && s.size == size
                && s.scale == scale
                && s.tab == tab
                && s.label == label
                && s.frame == frame
                && s.members == members
        };
        let record = self.bundles.record_mut(w.id()).unwrap();
        let b = &record.bundle;
        let view = &mut record.view;
        if open {
            let d = front.decoration();
            view.arrange(&mut rows, d.hover == crate::shell::deco::Part::Panel || d.pressed == crate::shell::deco::Part::Panel);
        }
        if !open {
            view.navigation.end_edit();
        }
        let previous = prior.as_ref().and_then(|f| f.painted()).filter(|s| fits(s) && s.still_permitted(&rows));
        let (panel, layout) = view.navigation.view(heading, label.app.is_none(), rows, size, scale);
        let old = view.shown.as_ref().filter(|s| s.look.apps == look.apps && fits(s) && s.panel == panel);
        let paint = old.is_none();
        let scene = old.cloned().unwrap_or_else(|| Arc::new(Scene { frame, members, label, panel, layout, look, size, scale, tab, open, pictures: OnceLock::new() }));
        view.shown = Some(scene.clone());
        let reused = prior.filter(|f| f.width == take && f.scene.borrow().as_ref().is_some_and(|s| Arc::ptr_eq(&scene, s)));
        let track = reused.is_none() && previous.is_some();
        let face = if let Some(face) = reused {
            if previous.is_none() {
                face.previous.take();
            }
            face
        } else {
            Rc::new(Face { width: take, tip: RefCell::default(), scene: RefCell::new(Some(scene.clone())), previous: RefCell::new(previous), backdrop: smithay::backend::renderer::element::Id::new() })
        };
        let mut exposed = slots.into_iter().skip(1);
        for m in tabs {
            let hidden = b.contains(m.id());
            let (x, width) = if hidden { (0, 0) } else { exposed.next().unwrap() };
            let mut d = m.decoration();
            d.tab_width = Some(width);
            d.tab_offset = x;
            d.bundle = Some(Slot { hidden, panel: open && &m == front, face: face.clone() });
        }
        if track {
            self.bundles.pending.push(Rc::downgrade(&face));
        }
        if paint {
            self.queue_paint(Work::Paint(Arc::downgrade(&scene)));
        }
        self.bundle_tip(front);
    }
}
