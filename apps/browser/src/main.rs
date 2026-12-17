//! Browser. The application looper owns windows and profiles. Each window
//! owns its page tabs and sends engine work through its profile.

mod about;
mod accessibility;
mod capture;
mod closing;
mod commands;
mod downloads;
mod events;
mod favicon;
mod fullscreen;
mod inspector;
mod location;
mod media;
mod memory;
mod notices;
mod page;
mod passkeys;
mod passwords;
mod player;
mod preferences;
mod printing;
mod profile;
mod prompt;
mod semantics;
mod session;
mod share;
mod spelling;
mod tabs;
mod tasks;
#[cfg(any(debug_assertions, feature = "development"))]
mod trace;
mod ui;
mod upload;
mod watchdog;

use olo_browser_engine::{Action, Event, HistoryEntry, Identity, Viewport};
use olo_kit::{
    Child, Cx, Element, ExternalMemory, SightEvent, TimerId, View, WindowHandle, WindowOptions,
    instance::{self, Launch},
    widgets::{TextField, TextFieldEvent, text_field},
    words::tr,
};
use page::Page;
use profile::{Presentation, Profile};
use prompt::Prompt;
use session::{Library, Record, Store, Window};
use std::{
    collections::{BTreeMap, VecDeque},
    sync::{
        Arc, OnceLock, Weak,
        atomic::{AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};
use tabs::{Life, Tab};

const APP: &str = "olo.browser";
const PAGE_TIMEOUT: Duration = Duration::from_millis(4500);

/// Reserve the low bits for requests in this run. Tab and window IDs also
/// survive an upgrade and must not collide with a subsequent process.
fn next_id() -> u64 {
    static NEXT: OnceLock<AtomicU64> = OnceLock::new();
    NEXT.get_or_init(|| {
        use std::hash::BuildHasher as _;
        let seed = std::collections::hash_map::RandomState::new().hash_one(std::process::id());
        AtomicU64::new((seed & 0x3fff_ffff_0000_0000) + 1)
    })
    .fetch_add(1, Ordering::Relaxed)
}

enum Open {
    New(Vec<String>, Option<olo_browser_engine::Verification>),
    Restore(Window),
    Moved(Box<Tab>),
}

enum AppEvent {
    Preferences,
    StopCapture(Option<u64>),
    Video(Weak<Profile>, u64, media::Event),
    PlayerDone(Identity, u64, bool),
    DisplayEnded(Identity, u64, u64),
    Pressure(watchdog::Pressure),
    Open(Arc<Profile>, Open),
    Private,
    Tasks(Arc<Profile>),
    Task(Identity, u64, tasks::Task),
    Closed(u64, u64, bool),
    Library(Arc<Library>),
    LibraryStopped,
    Quit(closing::Exit),
}

fn app(event: AppEvent) {
    olo_kit::proxy().send(event);
}

struct Application {
    videos: media::Scheduler,
    watch: Arc<watchdog::Watch>,
    ordinary: Option<Arc<Profile>>,
    private: Weak<Profile>,
    windows: BTreeMap<u64, WindowHandle<Browser>>,
    managers: BTreeMap<u64, WindowHandle<tasks::Manager>>,
    library: Arc<Library>,
    home: profile::Home,
}

impl Application {
    fn profile(&mut self, private: bool) -> Arc<Profile> {
        if private {
            if let Some(profile) = self.private.upgrade() {
                return profile;
            }
            let profile = Profile::new(true, &self.home, None, self.watch.clone());
            self.private = Arc::downgrade(&profile);
            return profile;
        }
        self.ordinary
            .get_or_insert_with(|| {
                let root = self.home.root.clone();
                Profile::new(false, &self.home, Some(Store::open(root)), self.watch.clone())
            })
            .clone()
    }

    fn launch(launch: Launch) -> (bool, Open) {
        let private = launch.args.iter().any(|s| s == "--private");
        let urls = launch.args.iter().filter(|s| !s.starts_with('-')).filter_map(|s| session::launch_address(s, launch.cwd.as_deref())).collect();
        (private, Open::New(urls, None))
    }

    fn open(&mut self, profile: Arc<Profile>, open: Open) {
        let id = match &open {
            Open::Restore(w) if !self.windows.contains_key(&w.window) => w.window,
            _ => next_id(),
        };
        let library = if profile.private { Arc::default() } else { self.library.clone() };
        let title = if profile.private { tr("Browser (Private)") } else { tr("Browser") };
        // The title changes with navigation. Only the ordinary session
        // restores an ID. A new private window gets a fresh key.
        let options = WindowOptions::new(title, 1024., 692.).min_size(320., 184.).restore_key(format!("window-{id}"));
        let window = olo_kit::open_window(options, move |cx| Browser::new(id, profile, open, library, cx));
        self.windows.insert(id, window);
    }

    fn message(&mut self, message: Box<dyn std::any::Any + Send>) {
        let message = match message.downcast::<Launch>() {
            Ok(launch) => {
                let (private, open) = Self::launch(*launch);
                let profile = self.profile(private);
                return self.open(profile, open);
            }
            Err(other) => other,
        };
        let Ok(event) = message.downcast::<AppEvent>() else { return };
        match *event {
            AppEvent::Preferences => {
                for handle in self.windows.values() {
                    handle.messenger().send(Msg::Preferences);
                }
            }
            AppEvent::DisplayEnded(id, generation, ticket) => {
                for handle in self.windows.values() {
                    handle.update(move |browser, cx| browser.display_choice(id, generation, ticket, None, cx));
                }
            }
            AppEvent::PlayerDone(owner, view, back) => {
                for handle in self.windows.values() {
                    handle.update(move |browser, cx| browser.player_done(owner, view, back, cx));
                }
            }
            AppEvent::Video(owner, engine, event) => self.videos.update(&self.watch, owner, engine, event),
            AppEvent::StopCapture(target) => {
                for handle in self.windows.values() {
                    handle.messenger().send(Msg::StopCapture(target));
                }
            }
            AppEvent::Open(profile, open) => self.open(profile, open),
            AppEvent::Pressure(action) => {
                if action == watchdog::Pressure::Trim {
                    for owner in self.ordinary.iter().cloned().chain(self.private.upgrade()) {
                        let _ = owner.send(None, 0, next_id(), Action::Processes);
                        let _ = owner.send(None, 0, next_id(), Action::Trim);
                    }
                }
                for (&id, handle) in &self.windows {
                    if !matches!(action, watchdog::Pressure::Discard(target) | watchdog::Pressure::Measured(target) if target.window != id) {
                        handle.messenger().send(Msg::Pressure(action));
                    }
                }
            }
            AppEvent::Private => {
                let profile = self.profile(true);
                self.open(profile, Open::New(Vec::new(), None));
            }
            AppEvent::Tasks(profile) => {
                if let Some(manager) = self.managers.get(&profile.number).filter(|m| m.is_open()) {
                    manager.with(|cx| cx.activate_window());
                } else {
                    let number = profile.number;
                    let handle = olo_kit::open_window(tasks::Manager::options(), move |cx| tasks::Manager::new(&profile, cx));
                    self.managers.insert(number, handle);
                }
            }
            AppEvent::Task(id, document, action) => {
                if let Some(window) = self.windows.get(&id.window) {
                    window.update(move |browser, cx| browser.task(id, document, action, cx));
                }
            }
            AppEvent::Closed(id, number, quitting) => {
                self.windows.remove(&id);
                if !self.watch.has_windows(number)
                    && let Some(manager) = self.managers.remove(&number)
                {
                    manager.close();
                }
                if !quitting
                    && self.watch.has_windows(number)
                    && let Some(profile) = &self.ordinary
                    && profile.number == number
                    && let Some(store) = &profile.store
                {
                    store.checkpoint(id, None);
                }
            }
            AppEvent::Library(library) => {
                self.library = library;
                for handle in self.windows.values() {
                    handle.messenger().send(Msg::Library(self.library.clone()));
                }
            }
            AppEvent::LibraryStopped => {
                for handle in self.windows.values() {
                    handle.update(|browser, cx| {
                        if !browser.profile.private {
                            browser.status.clear();
                            cx.invalidate();
                        }
                    });
                }
            }
            AppEvent::Quit(exit) => {
                for handle in self.windows.values() {
                    handle.messenger().send(Msg::Quit(exit.clone()));
                }
            }
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Panel {
    Engine,
    Print,
    Bookmarks,
    History,
    Site,
    Downloads,
    Recovery,
    Suggestions,
}

enum Msg {
    EngineCheck(Weak<()>, about::Status),
    Accessibility(u64, accessibility::Event),
    Preferences,
    VideoBudget,
    Inspect(Identity, u64, Box<inspector::Event>),
    InspectorClosed(u64),
    DocumentReply(Identity, Box<semantics::Part>),
    Snapshot(u64, Option<Arc<semantics::Snapshot>>),
    Print(u64, Box<printing::Update>),
    FilePanel(Identity, u64, Box<olo_kit::file_panel::FilePanel>),
    ChosenFiles(Identity, u64, Vec<std::path::PathBuf>),
    PreparingFiles(Identity, u64, u8),
    Upload(Identity, u64, std::io::Result<Action>),
    StopCapture(Option<u64>),
    Passwords(u64, passwords::Reply),
    Passkey(u64, Option<Box<olo_keychain::Response>>),
    LoginChecked(u64, Option<passwords::Decision>),
    LoginSaved(Identity, u64, bool),
    OpenedPasswords,
    PickLogin(u64, usize),
    FieldMenuClosed(u64),
    Code(passwords::Message),
    Scanned(u64),
    Pressure(watchdog::Pressure),
    Command(String),
    OpenFile(url::Url),
    Display(Identity, u64, u64, share::Choice),
    Clipboard(Identity, u64, u64, String),
    ChooseDownload(u64, String, std::path::PathBuf),
    Geometry(u64, Viewport, bool),
    Present(Identity, u64, Presentation),
    Rejected(Identity, u64, ExternalMemory, Viewport),
    Checking(u8),
    Ready,
    Event(Box<Event>),
    Lost(String),
    Library(Arc<Library>),
    StoreError(String),
    DownloadsChanged(bool),
    Sight(u64, SightEvent),
    CloseWindow,
    Quit(closing::Exit),
}

struct Browser {
    language: &'static str,
    id: u64,
    profile: Arc<Profile>,
    tabs: Vec<Tab>,
    selected: usize,
    first_visible_tab: usize,
    closed: VecDeque<Record>,
    shown: bool,
    fullscreen: Option<fullscreen::Mode>,
    closing: Option<closing::Closing>,
    quitting: bool,
    page: Page,
    semantics: semantics::Bridge,
    address: Child<TextField>,
    search: Child<TextField>,
    response: Child<TextField>,
    editing: bool,
    finding: bool,
    matches: Option<(usize, usize)>,
    panel: Option<Panel>,
    engine_check: Option<about::Check>,
    suggestion: usize,
    scroll: olo_kit::ScrollHandle,
    status: String,
    checking: Option<u8>,
    library: Arc<Library>,
    downloads: downloads::List,
    prompt: Option<Prompt>,
    credentials: Option<passwords::Popup>,
    files: Option<olo_kit::LocalWindow<olo_kit::file_panel::PanelView>>,
    upload: Option<upload::Upload>,
    preview: Option<printing::Preview>,
    timer: Option<(Instant, TimerId)>,
    check_due: Option<(Instant, TimerId)>,
}

impl Browser {
    fn new(id: u64, profile: Arc<Profile>, open: Open, library: Arc<Library>, cx: &mut Cx<Self>) -> Self {
        let (mut tabs, selected) = match open {
            Open::Restore(window) => {
                if let Some(store) = &profile.store {
                    store.edit(session::Edit::Resumed(window.window));
                }
                let tabs = window.tabs.into_iter().map(|record| Tab::new(profile.number, id, record)).collect();
                (tabs, window.selected)
            }
            Open::Moved(mut tab) => {
                if tab.capture.display.as_ref().is_some_and(|s| s.window.is_none()) {
                    tab.stop_display(&profile);
                }
                if tab.requested {
                    let _ = tab.post(&profile, next_id(), Action::Transfer { window: id });
                }
                tab.id.window = id;
                tab.visible_frame = false;
                (vec![*tab], 0)
            }
            Open::New(urls, mut check) => {
                let mut tabs = Vec::new();
                for url in urls.into_iter().take(512) {
                    let mut tab = Tab::blank(profile.number, id);
                    tab.verification = check.take();
                    // Only the selected tab gets a view. Keep safe addresses for
                    // unopened tabs so an upgrade can restore them without a GET.
                    if !tabs.is_empty()
                        && let Some(saved) = session::SavedUrl::new(&url)
                    {
                        tab.record.entries.push(session::Entry { url: saved, x: 0, y: 0 });
                        tab.life = Life::Discarded;
                    } else {
                        tab.pending_url = Some(url);
                    }
                    tabs.push(tab);
                }
                if tabs.is_empty() {
                    tabs.push(Tab::blank(profile.number, id));
                }
                (tabs, 0)
            }
        };
        olo_kit::agent::protect(cx, profile.private);
        if profile.agent && !profile.private {
            Self::register_page_tree(cx);
        }
        let target = cx.messenger();
        olo_kit::app_menu::on_about(cx, move |_| {
            target.send(Msg::Command("about-engine".into()));
        });
        profile.register(id, cx.messenger());
        let downloads = profile.transfers.snapshot();
        let shown = cx.is_window_shown();
        for (i, tab) in tabs.iter_mut().enumerate() {
            tab.visibility(&profile, i == selected && shown);
        }
        let current = &tabs[selected];
        // A pasted address and Return can arrive before the error panel redraws.
        // Keep Return in the field even while Reload is the default button.
        let address = text_field(cx, |f| f.name("Address").hint("Enter an address or search").max_len(8192).with_text(current.url()).keeps_enter());
        let search = text_field(cx, |f| f.name("Find").hint("Find on this page").max_len(2048).keeps_enter());
        let response = text_field(cx, |f| f.name("Response").max_len(4096));
        cx.subscribe(&address, |v, e: &TextFieldEvent, cx| match e {
            TextFieldEvent::Changed => {
                v.suggestion = 0;
                v.editing = true;
                v.show_panel(Some(Panel::Suggestions), cx);
            }
            TextFieldEvent::Entered => v.enter(cx),
            _ => {}
        });
        cx.subscribe(&search, |v, e: &TextFieldEvent, cx| match e {
            TextFieldEvent::Changed => v.find(cx),
            TextFieldEvent::Entered => v.action(Action::Next, cx),
            _ => {}
        });
        cx.subscribe(&response, |v, e: &TextFieldEvent, cx| {
            if matches!(e, TextFieldEvent::Entered) {
                v.accept(cx);
            }
        });
        let editing = current.start_page();
        let page = Page::default();
        if editing {
            address.focus(cx);
        } else {
            page.focus.focus(cx);
        }
        let browser = Self {
            language: olo_kit::words::current().code,
            id,
            profile,
            tabs,
            selected,
            first_visible_tab: 0,
            closed: VecDeque::new(),
            shown,
            fullscreen: None,
            closing: None,
            quitting: false,
            page,
            semantics: Default::default(),
            address,
            search,
            response,
            editing,
            finding: false,
            matches: None,
            panel: None,
            engine_check: None,
            suggestion: 0,
            scroll: Default::default(),
            status: String::new(),
            checking: None,
            library,
            downloads,
            prompt: None,
            credentials: None,
            files: None,
            upload: None,
            preview: None,
            timer: None,
            check_due: None,
        };
        browser.profile.watch.publish(id, &browser.tabs);
        browser.update_title(cx);
        browser
    }

    fn tab(&self) -> &Tab {
        &self.tabs[self.selected]
    }
    fn tab_mut(&mut self) -> &mut Tab {
        &mut self.tabs[self.selected]
    }

    fn snapshot(&self) -> Window {
        Window { window: self.id, selected: self.selected, tabs: self.tabs.iter().map(|tab| tab.record.durable()).collect() }
    }

    fn can_write_library(&self) -> bool {
        self.profile.store.as_ref().is_some_and(|store| store.failure().is_none())
    }

    fn library_writer(&mut self, cx: &mut Cx<Self>) -> Option<Store> {
        let store = self.profile.store.as_ref()?;
        if store.failure().is_some() {
            self.status.clear();
            cx.invalidate();
            return None;
        }
        Some(store.clone())
    }

    fn checkpoint(&self) {
        if let Some(store) = &self.profile.store
            && store.failure().is_none()
        {
            store.checkpoint(self.id, Some(self.snapshot()));
        }
    }

    fn update_title(&self, cx: &mut Cx<Self>) {
        let app = if self.profile.private { tr("Browser (Private)") } else { tr("Browser") };
        let title = if self.profile.private || self.tab().start_page() { app.to_owned() } else { format!("{} · {app}", self.tab().label()) };
        if cx.window_title().as_str() != title {
            cx.set_window_title(title);
        }
    }

    fn clear_surface(&mut self, cx: &mut Cx<Self>) {
        if self.tab().visible_frame {
            cx.set_external_buffer(self.tab().surface, None);
            // Stage caches the last placement. A page can replace an
            // initial blank frame without changing the window layout.
            self.tab_mut().surface = next_id();
            self.tab_mut().visible_frame = false;
            cx.invalidate();
        }
    }

    fn file_panel_open(&self, cx: &Cx<Self>) -> bool {
        self.files.is_some_and(|panel| panel.is_open(cx))
    }

    fn close_file_panels(&mut self, cx: &mut Cx<Self>) {
        if let Some(panel) = self.files.take() {
            panel.close(cx);
        }
        self.cancel_upload(cx);
        self.cancel_print(cx);
        if self.panel == Some(Panel::Print) {
            self.panel = None;
        }
    }

    fn resume_document(&mut self, cx: &mut Cx<Self>) {
        if self.showing_page() {
            // A static page can answer without painting again. Ask for
            // its current frame once we know where it fits.
            self.page.reset();
            self.page.redisplay = true;
            if !self.editing && !self.finding {
                self.page.focus.focus(cx);
            }
        }
        cx.invalidate();
    }

    fn stalled(&mut self, cx: &mut Cx<Self>) {
        self.cancel_input(cx);
        self.tab_mut().hung = true;
        self.clear_surface(cx);
        cx.invalidate();
    }

    fn showing_page(&self) -> bool {
        self.shown && self.panel.is_none() && self.prompt.is_none() && !self.tab().start_page() && self.tab().error.is_none() && self.tab().state.certificate_error.is_none() && !self.tab().hung
    }

    fn show_panel(&mut self, panel: Option<Panel>, cx: &mut Cx<Self>) {
        if self.panel != panel {
            if self.panel == Some(Panel::Print) {
                self.cancel_print(cx);
            }
            self.cancel_input(cx);
            self.clear_surface(cx);
            self.engine_check = None;
            if self.panel == Some(Panel::Suggestions) {
                self.suggestion = 0;
            }
            self.panel = panel;
            if self.panel != Some(Panel::Suggestions) && !self.editing {
                self.page.focus.focus(cx);
            }
            let visible = self.showing_page();
            self.tabs[self.selected].visibility(&self.profile, visible);
            if visible {
                self.page.reset();
            }
            self.reschedule(cx);
            self.watch_input(cx);
        }
        cx.invalidate();
    }

    fn action(&mut self, action: Action, cx: &mut Cx<Self>) {
        // A menu or agent command can arrive without a key or pointer
        // event. Watch for the Hub to take it, even on a slow connection.
        if matches!(action, Action::Navigate { .. } | Action::Back | Action::Forward | Action::Reload { .. } | Action::Stop) {
            if !matches!(action, Action::Navigate { .. }) {
                self.end_address_edit(cx);
            }
            // A Browser command starts a separate visit, even on the same site.
            self.end_passwords(cx);
            if self.tab().view != 0 && self.showing_page() {
                return self.input(action, cx);
            }
        }
        if self.tab().requested && self.tab().post(&self.profile, next_id(), action).is_err() {
            self.status = tr("The page is not responding.").into();
            cx.invalidate();
        }
    }

    fn input(&mut self, action: Action, cx: &mut Cx<Self>) {
        if !self.showing_page() || !self.tab().requested {
            return;
        }
        let request = next_id();
        // Bound the queue even if a page stops answering while a device
        // keeps sending events. Pointer motion never enters this queue.
        if self.tab().awaiting.len() >= 4096 || self.tab().post(&self.profile, request, action).is_err() {
            self.stalled(cx);
            return;
        }
        let pending = &mut self.tab_mut().awaiting;
        pending.push_back((request, Instant::now()));
        if pending.len() == 1 {
            self.watch_input(cx);
        }
    }

    fn watch_input(&mut self, cx: &mut Cx<Self>) {
        let due = self.tab().awaiting.front().filter(|_| self.showing_page()).map(|(_, time)| *time + PAGE_TIMEOUT);
        // While events overlap, keep one timer. Recheck the oldest
        // unanswered request when it fires.
        if let Some((time, timer)) = self.check_due {
            if due.is_some_and(|next| time <= next) {
                return;
            }
            self.check_due = None;
            cx.cancel(timer);
        }
        if let Some(due) = due {
            let left = due.saturating_duration_since(Instant::now());
            if left.is_zero() {
                self.stalled(cx);
                return;
            }
            let timer = cx.after_do(left, |v, cx| {
                v.check_due = None;
                v.watch_input(cx);
            });
            self.check_due = Some((due, timer));
        }
    }

    fn reschedule(&mut self, cx: &mut Cx<Self>) {
        self.profile.watch.publish(self.id, &self.tabs);
        let due = self.tabs.iter().filter_map(Tab::deadline).min();
        if self.timer.map(|(when, _)| when) == due {
            return;
        }
        if let Some((_, timer)) = self.timer.take() {
            cx.cancel(timer);
        }
        if let Some(due) = due {
            let timer = cx.after_do(due.saturating_duration_since(Instant::now()), |v, cx| {
                v.timer = None;
                let now = Instant::now();
                for tab in &mut v.tabs {
                    tab.advance(&v.profile, now);
                }
                v.reschedule(cx);
                cx.invalidate();
            });
            self.timer = Some((due, timer));
        }
    }

    fn geometry(&mut self, tab: u64, viewport: Viewport, dark: bool, cx: &mut Cx<Self>) {
        if !self.showing_page() || self.tab().id.tab != tab {
            return;
        }
        let hz = cx.display_refresh_hz().unwrap_or(60.);
        let moved = std::mem::replace(&mut self.page.hz, hz) != hz;
        let resized = self.page.viewport.replace(viewport) != Some(viewport);
        let recolor = std::mem::replace(&mut self.page.dark, dark) != dark;
        if self.tab().requested {
            if moved {
                self.action(Action::Display { hz }, cx);
            }
            if resized {
                self.action(Action::Resize(viewport), cx);
                // The canvas reports its size after the frame. Refresh the
                // document even if focus stays put and the page is static.
                self.reader_after_draw(cx);
            }
            if recolor {
                self.action(Action::Theme { dark }, cx);
            }
            if std::mem::take(&mut self.page.redisplay) {
                self.action(Action::Visibility { visible: true }, cx);
            }
            return;
        }
        self.tabs[self.selected].open(&self.profile, viewport, dark, hz, true);
        self.reschedule(cx);
        cx.invalidate();
    }
}

impl View for Browser {
    type Message = Msg;

    fn takes_drops(&self) -> bool {
        true
    }

    fn drop_over(&mut self, offer: Option<&olo_kit::DropOffer>, at: olo_kit::Point<olo_kit::Pixels>, _: &mut Cx<Self>) -> Option<olo_kit::DropAccept> {
        self.file_offer(offer?, at)
    }

    fn dropped(&mut self, dropped: olo_kit::Dropped, cx: &mut Cx<Self>) {
        self.offer_files(dropped, cx);
    }

    fn body(&mut self, cx: &mut Cx<Self>) -> Element {
        let language = olo_kit::words::current().code;
        if self.language != language {
            self.language = language;
            self.address.update(cx, |field, cx| field.set_hint("Enter an address or search", cx));
            self.search.update(cx, |field, cx| field.set_hint("Find on this page", cx));
            self.update_title(cx);
        }
        self.sync_fullscreen(cx);
        self.check_suggestions(cx);
        self.sync_protection(cx);
        self.reader_after_draw(cx);
        self.window(cx)
    }

    fn message(&mut self, msg: Msg, cx: &mut Cx<Self>) {
        match msg {
            Msg::EngineCheck(ticket, status) => self.checked_engine(ticket, status, cx),
            Msg::Inspect(id, session, event) => {
                if let Some(handle) = self.tabs.iter().find(|t| t.id == id).and_then(|t| t.inspector.as_ref()) {
                    handle.receive(session, event);
                }
            }
            Msg::InspectorClosed(session) => {
                if let Some(tab) = self.tabs.iter_mut().find(|t| t.inspector.as_ref().is_some_and(|i| i.session == session)) {
                    tab.inspector.take();
                    self.reschedule(cx);
                }
            }
            Msg::DocumentReply(id, part) => self.document_reply(id, *part, cx),
            Msg::Snapshot(request, snapshot) => self.tree_ready(request, snapshot, cx),
            Msg::Print(id, update) => self.print_update(id, *update, cx),
            Msg::FilePanel(tab, request, panel) => self.show_files(tab, request, *panel, cx),
            Msg::ChosenFiles(tab, request, paths) => self.files(tab, request, paths, cx),
            Msg::PreparingFiles(tab, request, percent) => self.upload_progress(tab, request, percent, cx),
            Msg::Upload(tab, request, result) => self.upload_ready(tab, request, result, cx),
            Msg::Accessibility(session, event) => self.reader_event(session, event, cx),
            Msg::Preferences => self.preferences_changed(cx),
            Msg::VideoBudget => cx.invalidate(),
            Msg::StopCapture(target) => self.stop_capture(target, cx),
            Msg::Display(id, generation, ticket, choice) => self.display_choice(id, generation, ticket, Some(choice), cx),
            Msg::Passwords(id, reply) => self.password_reply(id, reply, cx),
            Msg::LoginChecked(id, decision) => self.login_checked(id, decision, cx),
            Msg::LoginSaved(id, generation, saved) => {
                if self.tab().id == id && self.tab().generation == generation {
                    self.status = if saved { tr("Passwords saved this login.") } else { tr("Passwords couldn’t save this login.") }.into();
                    cx.invalidate();
                }
            }
            Msg::OpenedPasswords => {}
            Msg::FieldMenuClosed(id) => self.field_menu_closed(id, cx),
            Msg::PickLogin(ticket, row) => self.pick_login(ticket, row, cx),
            Msg::Code(message) => self.receive_code(message, cx),
            Msg::Scanned(id) => self.scan_finished(id),
            Msg::Passkey(id, result) => self.passkey_reply(id, result, cx),
            Msg::Pressure(action) => {
                match action {
                    watchdog::Pressure::Trim => {
                        for tab in &mut self.tabs {
                            if tab.requested && tab.hidden.is_some() && !matches!(tab.life, Life::Discarded | Life::Sleeping) {
                                tab.change_life(&self.profile, false);
                            }
                        }
                    }
                    watchdog::Pressure::Discard(target) => {
                        if let Some(tab) = self.tabs.iter_mut().find(|t| t.id == target) {
                            tab.change_life(&self.profile, true);
                        }
                    }
                    watchdog::Pressure::Measured(target) => {
                        if self.tab().id == target
                            && self.showing_page()
                            && let Some(viewport) = self.page.viewport
                        {
                            self.tabs[self.selected].open(&self.profile, viewport, self.page.dark, self.page.hz, false);
                            cx.invalidate();
                        }
                    }
                    watchdog::Pressure::Exhausted => {
                        self.status = tr("Memory is low. Save your work before closing a tab.").into();
                        cx.invalidate();
                    }
                }
                self.reschedule(cx);
            }
            Msg::Clipboard(id, generation, request, mut text) => {
                if self.tab().id != id
                    || self.tab().generation != generation
                    || !self.showing_page()
                    || !cx.is_window_active()
                    || preferences::options().blocks.clipboard
                    || capture::locked()
                    || text.len() > 16000
                {
                    text.clear();
                }
                if let Some(tab) = self.tabs.iter().find(|t| t.id == id) {
                    let _ = tab.post(&self.profile, request, Action::Clipboard { text });
                }
            }
            Msg::ChooseDownload(request, name, folder) => self.download_path(request, name, folder, cx),
            Msg::OpenFile(url) => self.navigate(url.to_string(), cx),
            Msg::Command(command) => {
                self.command(&command, cx);
            }
            Msg::Geometry(tab, viewport, dark) => self.geometry(tab, viewport, dark, cx),
            Msg::Event(event) => self.event(*event, cx),
            Msg::Present(id, view, presentation) => {
                if self.tab().id != id || self.tab().view != view || !self.showing_page() {
                    return;
                }
                if self.page.viewport != Some(presentation.viewport) {
                    // The viewport can change after the adapter sends a frame.
                    // Release the previous store even when we skip its replacement.
                    self.clear_surface(cx);
                    return;
                }
                if let Some(inspector) = &self.tab().inspector {
                    inspector.presented();
                }
                self.tab_mut().visible_frame = true;
                #[cfg(any(debug_assertions, feature = "development"))]
                if let Some(ticket) = presentation.ticket {
                    ticket.mark("ready");
                }
                cx.present_external(self.tab().surface, presentation.frame);
            }
            Msg::Rejected(id, view, memory, viewport) => {
                if id != self.tab().id || view != self.tab().view || !self.showing_page() || self.page.viewport != Some(viewport) {
                    return;
                }
                self.clear_surface(cx);
                if memory == ExternalMemory::DmaBuf {
                    self.tab_mut().bitmap = true;
                    self.action(Action::Fallback, cx);
                } else {
                    self.tab_mut().error = Some(tabs::PageError::Failed(tr("Browser could not display the page bitmap.").into()));
                }
                cx.invalidate();
            }
            Msg::Checking(percent) => {
                self.checking = (percent < 100).then_some(percent);
                if self.tab().state.loading && self.tab().view == 0 {
                    cx.invalidate();
                }
            }
            Msg::Ready => {
                self.checking = None;
                self.tab_mut().bitmap = !self.profile.gpu.load(Ordering::Acquire);
                cx.invalidate();
            }
            Msg::Lost(error) => {
                self.close_file_panels(cx);
                self.checking = None;
                self.clear_surface(cx);
                self.dismiss_prompt(cx);
                for tab in &mut self.tabs {
                    if tab.requested {
                        let address = tab.url().to_owned();
                        tab.retire(&self.profile);
                        tab.pending_url = Some(address);
                        tab.error = Some(tabs::PageError::Failed(error.clone()));
                    }
                }
                // The engine can disconnect while its close check is in
                // flight. No document remains to answer that request.
                if let Some(exit) = self.closing.take().and_then(|batch| batch.exit) {
                    self.finish_exit(exit, cx);
                    return;
                }
                self.reschedule(cx);
                self.watch_input(cx);
                cx.invalidate();
            }
            Msg::Library(library) => {
                if !self.profile.private {
                    self.library = library;
                    cx.invalidate();
                }
            }
            Msg::StoreError(error) => {
                if !self.profile.private {
                    self.status = error;
                    cx.invalidate();
                }
            }
            Msg::DownloadsChanged(status_changed) => {
                let previous = std::mem::replace(&mut self.downloads, self.profile.transfers.snapshot());
                if status_changed
                    && self.showing_page()
                    && cx.is_window_active()
                    && preferences::options().show_downloads
                    && self.downloads.iter().any(|(key, item)| !item.restored && item.status <= 1 && !previous.contains_key(key))
                {
                    self.show_panel(Some(Panel::Downloads), cx);
                } else if self.panel == Some(Panel::Downloads) || status_changed || matches!(self.prompt.as_ref().map(|p| &p.question), Some(prompt::Question::QuitDownloads(_))) {
                    cx.invalidate();
                }
            }
            Msg::Sight(id, event) => self.sight(id, event, cx),
            Msg::CloseWindow => self.begin_close(closing::Exit::default(), cx),
            Msg::Quit(exit) => self.begin_close(exit, cx),
        }
    }

    fn command(&mut self, command: &str, cx: &mut Cx<Self>) -> bool {
        if command.starts_with("web ") { self.invoke_node(command, cx) } else { self.perform(command, cx) }
    }

    fn window_activated(&mut self, active: bool, cx: &mut Cx<Self>) {
        self.reader_after_draw(cx);
        if active {
            self.profile.activate(self.id);
            self.return_to_field(cx);
        } else {
            self.cancel_input(cx);
            if self.tab().login.in_field_menu() {
                return;
            }
            self.blur_passwords(cx);
        }
        self.action(Action::Focus { focused: active && self.page.focus.is_focused(cx) }, cx);
        self.sync_protection(cx);
    }

    fn window_shown(&mut self, shown: bool, cx: &mut Cx<Self>) {
        self.shown = shown;
        self.sync_protection(cx);
        if !shown {
            self.exit_fullscreen(None, cx);
            self.cancel_close(cx);
            self.cancel_upload(cx);
            self.end_passwords(cx);
            self.cancel_input(cx);
            self.clear_surface(cx);
            self.dismiss_prompt(cx);
        } else {
            self.page.reset();
        }
        let visible = self.showing_page() || (shown && self.tab().start_page());
        self.tabs[self.selected].visibility(&self.profile, visible);
        if shown {
            self.resume_close(cx);
        }
        self.reschedule(cx);
        self.watch_input(cx);
        cx.invalidate();
    }

    fn close_requested(&mut self, cx: &mut Cx<Self>) -> bool {
        self.begin_close(closing::Exit::default(), cx);
        false
    }

    fn window_closing(&mut self, cx: &mut Cx<Self>) {
        self.close_file_panels(cx);
        self.end_passwords(cx);
        self.dismiss_prompt(cx);
        self.clear_surface(cx);
        self.checkpoint();
        for tab in &mut self.tabs {
            tab.retire(&self.profile);
        }
        self.profile.watch.publish(self.id, &[]);
        self.profile.unregister(self.id);
        app(AppEvent::Closed(self.id, self.profile.number, self.quitting));
    }

    fn save_state(&mut self, _: &mut Cx<Self>) -> Option<String> {
        if self.profile.private {
            return None;
        }
        serde_json::to_string(&self.snapshot()).ok()
    }
}

fn main() {
    olo_crash::install();
    let args: Vec<String> = std::env::args().skip(1).collect();
    let home = match profile::Home::current() {
        Ok(home) => home,
        Err(e) => {
            eprintln!("Browser could not open the screen profile. {e}");
            return;
        }
    };
    if instance::forward(APP, &args) {
        return;
    }
    let _version = profile::pin_engine();
    let (private, mut open) = Application::launch(Launch::new(args, std::env::current_dir().ok()));
    // Check the package while the kit sets up the first window. A blank
    // Start Page reads no engine files. The selected tab still needs a
    // viewport and a memory reservation before it can start a worker.
    if let Open::New(urls, check) = &mut open
        && !urls.is_empty()
    {
        *check = olo_browser_engine::Verification::begin(profile::engine_directory(), (!private).then(|| home.root.join("Profile"))).ok();
    }
    olo_kit::run(APP, move |cx| {
        instance::listen(APP, olo_kit::proxy());
        preferences::listen();
        capture::watch_lock();
        olo_kit::on_upgrade(|windows| {
            let saved = windows.iter().filter_map(|s| serde_json::from_str::<Window>(s).ok()).filter(Window::valid).collect::<Vec<_>>();
            serde_json::to_string(&saved).ok()
        });
        let mut application = Application {
            videos: media::Scheduler::default(),
            watch: Arc::default(),
            ordinary: None,
            private: Weak::new(),
            windows: BTreeMap::new(),
            managers: BTreeMap::new(),
            library: Arc::default(),
            home,
        };
        if let Some(saved) = olo_kit::restored_state().and_then(|text| serde_json::from_str::<Vec<Window>>(&text).ok()) {
            for window in saved.into_iter().filter(Window::valid).take(64) {
                let profile = application.profile(false);
                application.open(profile, Open::Restore(window));
            }
        }
        if application.windows.is_empty() {
            let profile = application.profile(private);
            application.open(profile, open);
        }
        olo_kit::message_handler(cx, move |message, _| application.message(message));
    });
}
