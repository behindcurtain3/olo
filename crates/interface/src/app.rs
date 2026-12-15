//! The program: its looper, its windows' loopers, and how it ends.
//!
//! BeOS's `BApplication` took over the main thread and gave every
//! window a thread of its own. Here [`run`] does: the main thread runs
//! the app's looper (what happens to the program as a whole: a launch
//! forwarded from another copy, the display's news), each window opened
//! with [`AppCx::open_window`] runs on a looper of its own, so one
//! window working never holds another up, and the display thread
//! (`crate::display`) reads input and draws for them all.

use std::{
    marker::PhantomData,
    sync::{
        OnceLock,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
};

use olo_app::{Looper, LooperHandle, Messenger};
use olo_sync::Mutex;

use crate::{
    Bounds, Cx, Pixels, SharedString, Size, View, WindowBackgroundAppearance, WindowDecorations, WindowId, WindowKind, WindowParams,
    display::{DisplayEvent, display},
    point, px, size,
    window::{WindowCx, with_window},
};

struct Shared {
    app_id: String,
    main: LooperHandle,
    windows: AtomicUsize,
    /// Stays running with no windows (a service, Deskbar).
    resident: AtomicBool,
    /// `close_all_and_quit` asked every window to close, and the program
    /// was resident before it: one refused, so it stays so.
    was_resident: AtomicBool,
    quitting: AtomicBool,
    /// Every window's looper, to end with the program.
    loopers: Mutex<Vec<LooperHandle>>,
}

static SHARED: OnceLock<Shared> = OnceLock::new();

type Hook = std::sync::Arc<dyn Fn() + Send + Sync>;

/// What the program does when app_server's connection is lost, and
/// when a display comes or goes.
static LOST: Mutex<Option<Hook>> = Mutex::new(None);
static DISPLAYS_CHANGED: Mutex<Vec<Hook>> = Mutex::new(Vec::new());

/// What the program does when its connection to app_server is gone (it
/// restarted in place, or the GPU device was lost): `f` runs on the
/// app's looper. Without it, the program ends.
pub fn on_compositor_lost(f: impl Fn() + Send + Sync + 'static) {
    *LOST.lock().unwrap_or_else(|e| e.into_inner()) = Some(std::sync::Arc::new(f));
}

/// Has `f` run (on the app's looper) whenever a display comes, goes or
/// changes: [`displays`] lists them then.
pub fn on_displays_changed(f: impl Fn() + Send + Sync + 'static) {
    DISPLAYS_CHANGED.lock().unwrap_or_else(|e| e.into_inner()).push(std::sync::Arc::new(f));
}

/// Whether there's a compositor to show windows on (not a headless
/// run: the layout lint; nor a program that runs no app: a unit test,
/// whose display never connects to one).
pub fn has_compositor() -> bool {
    !crate::display::display().headless
}

/// Every display's bounds, in points, as app_server last said.
pub fn displays() -> Vec<Bounds<Pixels>> {
    crate::display::display().displays()
}

/// Every display's name (its output's: "eDP-1"), in [`displays`]' order:
/// what a layer surface is put on by (`LayerShellOptions::output`).
pub fn display_names() -> Vec<Option<String>> {
    crate::display::display().display_names()
}

/// Every display's name and the number this program gave it as it
/// arrived, in [`displays`]' order. A display unplugged and plugged back
/// in under the same name comes with a new number (0 where none is kept).
pub fn display_arrivals() -> Vec<(Option<String>, u64)> {
    crate::display::display().display_arrivals()
}

/// The modifiers the compositor takes dmabufs of format `fourcc` with
/// (empty: another program's pictures can't be shown from the GPU,
/// `WindowCx::set_external_buffer`). Asked of the display thread once,
/// as a view that shows such pictures starts.
pub fn external_modifiers(fourcc: u32) -> Vec<u64> {
    use crate::platform::LinuxClient as _;
    crate::display::display().ask(move |on| on.client.wayland().map(|c| c.external_modifiers(fourcc)).unwrap_or_default()).unwrap_or_default()
}

/// Who hears of the session lock, on the app's looper.
struct LockHandler(std::rc::Rc<std::cell::RefCell<dyn FnMut(crate::SessionLockEvent, &mut AppCx)>>);

/// Locks the session (ext-session-lock; app_server lets only its lock
/// screen): `on_event` hears, on the app's looper, when it's locked
/// (then a window with `WindowSpec::session_lock_output` is opened on
/// each of [`display_names`]), when outputs change while it is (cover
/// the new ones), and when app_server ends or refuses it.
pub fn lock_session(app: &mut AppCx, on_event: impl FnMut(crate::SessionLockEvent, &mut AppCx) + 'static) -> anyhow::Result<()> {
    app.looper.set_state(LockHandler(std::rc::Rc::new(std::cell::RefCell::new(on_event))));
    display().lock_session()
}

/// Ends the session lock (the lock screen was answered): app_server has
/// been told by the time this returns, so the program may end.
pub fn unlock_session() {
    display().unlock_session()
}

/// Whether the program is ending.
pub fn is_quitting() -> bool {
    shared().is_some_and(|s| s.quitting.load(Ordering::Acquire))
}

fn shared() -> Option<&'static Shared> {
    SHARED.get()
}

/// The program's id (`olo.tracker`).
pub fn app_id() -> &'static str {
    shared().map(|s| s.app_id.as_str()).unwrap_or("")
}

pub(crate) fn window_opened() {
    if let Some(shared) = shared() {
        shared.windows.fetch_add(1, Ordering::AcqRel);
    }
}

pub(crate) fn window_closed() {
    let Some(shared) = shared() else { return };
    let left = shared.windows.fetch_sub(1, Ordering::AcqRel).saturating_sub(1);
    if left == 0 && !shared.resident.load(Ordering::Acquire) {
        quit();
    }
}

/// A window said no to closing (`View::close_requested`): a program
/// resident before `close_all_and_quit` stays so. (A window that asks
/// first and closes itself after counts as a no: a program whose windows
/// do that quits by a handler of its own, `olo_kit::on_quit_requested`,
/// and a debug build says so when one doesn't.)
pub(crate) fn close_refused() {
    if let Some(shared) = shared()
        && shared.was_resident.swap(false, Ordering::AcqRel)
    {
        shared.resident.store(true, Ordering::Release);
        if cfg!(debug_assertions) {
            tracing::warn!("{}: a window refused to close when asked to quit, so the app runs on; an app whose windows ask first quits by its own handler (olo_kit::on_quit_requested)", shared.app_id);
        }
    }
}

/// How many windows the program has open.
pub fn window_count() -> usize {
    shared().map(|s| s.windows.load(Ordering::Acquire)).unwrap_or(0)
}

/// Ends the program: every looper finishes what it's taking and stops.
/// From any thread.
pub fn quit() {
    let Some(shared) = shared() else { return };
    if shared.quitting.swap(true, Ordering::AcqRel) {
        return;
    }
    shared.main.quit();
}

/// Has `f` run on every window the program has, each on its looper, one
/// being drawn offscreen too (a look changed, a picture come: it is drawn
/// as it says). From any thread.
pub fn all_windows(f: impl Fn(&mut WindowCx) + Send + Sync + 'static) {
    let Some(shared) = shared() else { return };
    let f = std::sync::Arc::new(f);
    for looper in shared.loopers.lock().unwrap_or_else(|e| e.into_inner()).iter() {
        let f = f.clone();
        looper.post(move |looper| crate::window::each(looper, false, |cx| f(cx)));
    }
}

/// Asks every window the program has for something, each on its
/// looper, and waits for them all (those that answer within `wait`:
/// a window whose looper is busy is left out). A view being drawn
/// offscreen is no window of the program's here: nobody sees it.
/// For a worker or a service's thread, never a looper: it blocks.
pub fn ask_windows<T: Send + 'static>(wait: std::time::Duration, f: impl Fn(&mut WindowCx) -> Option<T> + Send + Sync + 'static) -> Vec<T> {
    ask_windows_with(wait, move |cx, reply| {
        if let Some(answer) = f(cx) {
            let _ = reply.send(answer);
        }
    })
}

/// Like [`ask_windows`], but a window can send its answer after a
/// pending draw. A window that closes drops its sender.
pub fn ask_windows_with<T: Send + 'static>(wait: std::time::Duration, f: impl Fn(&mut WindowCx, std::sync::mpsc::Sender<T>) + Send + Sync + 'static) -> Vec<T> {
    let Some(shared) = shared() else { return Vec::new() };
    debug_assert!(!Looper::on_looper_thread(), "a looper must not wait on the others");
    let f = std::sync::Arc::new(f);
    let (tx, rx) = std::sync::mpsc::channel();
    let loopers: Vec<LooperHandle> = shared.loopers.lock().unwrap_or_else(|e| e.into_inner()).iter().filter(|l| !l.is_gone()).cloned().collect();
    for looper in loopers {
        let (f, tx) = (f.clone(), tx.clone());
        looper.post(move |looper| crate::window::each(looper, true, |cx| f(cx, tx.clone())));
    }
    drop(tx);
    let deadline = std::time::Instant::now() + wait;
    let mut all = Vec::new();
    while let Ok(answer) = rx.recv_timeout(deadline.saturating_duration_since(std::time::Instant::now())) {
        all.push(answer);
    }
    all
}

/// Order a subsequent window query after pointer events the compositor has sent.
/// For the lint and tests. A worker can wait here, but a window looper cannot.
pub fn wait_for_display_input(guard: std::time::Duration) -> bool {
    wait_for_display(None, guard)
}

/// Confirm that a window's latest commit has reached the compositor before a test captures it.
pub fn wait_for_window_picture(id: WindowId, guard: std::time::Duration) -> bool {
    let deadline = std::time::Instant::now() + guard;
    picture_after_flush(move |cx| cx.window_id() == id, guard).is_some_and(|picture| wait_for_display(Some(picture), deadline.saturating_duration_since(std::time::Instant::now())))
}

/// The layout lint knows the window by the surface app_server gave it.
/// Check that it still owns that surface after drawing.
pub fn wait_for_surface_picture(surface: u32, window_guard: std::time::Duration, display_guard: std::time::Duration) -> bool {
    picture_after_flush(move |cx| cx.surface_id() == Some(surface), window_guard).is_some_and(|picture| wait_for_display(Some(picture), display_guard))
}

fn picture_after_flush(matches: impl Fn(&WindowCx) -> bool + Copy + Send + Sync + 'static, guard: std::time::Duration) -> Option<(WindowId, u64)> {
    ask_windows_with(guard, move |cx, reply| {
        if matches(cx) {
            cx.flush_then(move |cx| {
                if !matches(cx) || cx.commit_is_held() {
                    return;
                }
                // A flush can leave work for the next frame. Only a settled
                // window can confirm that an input changed nothing.
                let core = &cx.core;
                if !core.needs_commit && core.dirty_views.is_empty() && core.paint_queue.is_empty() && core.at_frame.is_empty() {
                    let _ = reply.send((cx.window_id(), core.answered));
                }
            });
        }
    })
    .into_iter()
    .next()
}

fn wait_for_display(picture: Option<(WindowId, u64)>, guard: std::time::Duration) -> bool {
    debug_assert!(!Looper::on_looper_thread());
    let (reply, answer) = std::sync::mpsc::channel();
    crate::display::display().post(move |on| {
        if picture.is_some_and(|(id, answered)| !on.stage(id).is_some_and(|stage| stage.picture_ready(answered))) {
            return;
        }
        if let Some(client) = on.client.wayland() {
            client.after_input(reply);
        } else {
            let _ = reply.send(());
        }
    });
    answer.recv_timeout(guard).is_ok()
}

/// A window's frames since they were last asked for, and what draws
/// them.
pub struct WindowFrames {
    pub id: WindowId,
    pub stats: crate::FrameStats,
    pub gpu: Option<crate::GpuSpecs>,
}

/// Every window's frames since last asked (`{"frames":true}`): from the
/// display thread, which draws them. Waits for it: not for a looper.
pub fn take_frame_stats() -> Vec<WindowFrames> {
    display()
        .ask(|on| on.stages.values().map(|stage| WindowFrames { id: stage.id(), stats: stage.take_frame_stats(), gpu: stage.with_window(|w| w.gpu_specs()).flatten() }).collect())
        .unwrap_or_default()
}

/// The program's text system (its fonts, shaping and glyphs), for what
/// measures text with no window to hand.
pub fn text_system() -> std::sync::Arc<crate::TextSystem> {
    display().text_system.clone()
}

/// Every window draws everything again (the look changed).
pub fn refresh_all_windows() {
    all_windows(|cx| cx.refresh());
}

/// Whether the program stays running with no windows ([`stay_resident`]).
pub fn is_resident() -> bool {
    shared().is_some_and(|shared| shared.resident.load(Ordering::Acquire))
}

/// Keeps the program running with no windows (a service; something that
/// opens windows when it's asked to).
pub fn stay_resident() {
    if let Some(shared) = shared() {
        shared.resident.store(true, Ordering::Release);
    }
}

/// Quits once no window is left, resident or not, and asks every window
/// it shows to close as its close box does (`View::close_requested`): an
/// application told to quit from outside (Deskbar's Quit) that has
/// nothing of its own to say first. A window that stays open (unsaved
/// work, the person said no) keeps the program running, resident again
/// if it was: the person chose to keep it, so closing that window later
/// doesn't end a program that runs on with none. From any thread.
pub fn close_all_and_quit() {
    let Some(shared) = shared() else { return };
    let was = shared.resident.swap(false, Ordering::AcqRel);
    shared.was_resident.fetch_or(was, Ordering::AcqRel);
    if shared.windows.load(Ordering::Acquire) == 0 {
        quit();
        return;
    }
    for looper in shared.loopers.lock().unwrap_or_else(|e| e.into_inner()).iter() {
        looper.post(|looper| crate::window::each(looper, true, |cx| cx.request_close()));
    }
}

/// How a new window should be, as the display thread takes it. (Olo's
/// kit has its own options over this: `olo_kit::WindowOptions`.)
#[derive(Clone, Debug)]
pub struct WindowSpec {
    pub title: SharedString,
    /// Its content's size, in points (what frames it is app_server's).
    pub size: (f32, f32),
    pub min_size: Option<(f32, f32)>,
    pub max_size: Option<(f32, f32)>,
    pub kind: WindowKind,
    pub layer_shell: Option<crate::LayerShellOptions>,
    pub dialog: Option<crate::Dialog>,
    /// The xdg-toplevel-tag words app_server reads (`floating`…).
    pub toplevel_tag: Option<String>,
    pub foreign_parent: Option<String>,
    pub session_lock_output: Option<String>,
    pub background: WindowBackgroundAppearance,
    pub fullscreen: bool,
    /// The person can size it.
    pub resizable: bool,
    /// It takes the keyboard as it opens.
    pub focus: bool,
}

impl WindowSpec {
    pub fn new(title: impl Into<SharedString>, width: f32, height: f32) -> Self {
        WindowSpec {
            title: title.into(),
            size: (width, height),
            min_size: None,
            max_size: None,
            kind: WindowKind::Normal,
            layer_shell: None,
            dialog: None,
            toplevel_tag: None,
            foreign_parent: None,
            session_lock_output: None,
            background: WindowBackgroundAppearance::Opaque,
            fullscreen: false,
            resizable: true,
            focus: true,
        }
    }

    pub fn min_size(mut self, width: f32, height: f32) -> Self {
        self.min_size = Some((width, height));
        self
    }

    pub fn max_size(mut self, width: f32, height: f32) -> Self {
        self.max_size = Some((width, height));
        self
    }

    pub(crate) fn params(&self) -> WindowParams {
        let to_size = |(w, h): (f32, f32)| size(px(w), px(h));
        WindowParams {
            bounds: Bounds { origin: point(px(0.), px(0.)), size: to_size(self.size) },
            titlebar: Some(crate::TitlebarOptions { title: Some(self.title.clone()), appears_transparent: false, traffic_light_position: None }),
            kind: self.kind.clone(),
            is_resizable: self.resizable,
            toplevel_tag: self.toplevel_tag.clone(),
            app_id: Some(app_id().to_owned()).filter(|id| !id.is_empty()),
            layer_shell: self.layer_shell.clone(),
            dialog: self.dialog,
            fullscreen: self.fullscreen,
            foreign_parent: self.foreign_parent.clone(),
            opener: None,
            session_lock_output: self.session_lock_output.clone(),
            background: self.background,
            decorations: WindowDecorations::Server,
            window_min_size: self.min_size.map(to_size),
            window_max_size: self.max_size.map(to_size),
        }
    }
}

/// A window opened by the program, as any thread may know it: somewhere
/// to send its own view messages.
pub struct WindowHandle<V> {
    id: WindowId,
    looper: LooperHandle,
    _view: PhantomData<fn() -> V>,
}

impl<V> Clone for WindowHandle<V> {
    fn clone(&self) -> Self {
        WindowHandle { id: self.id, looper: self.looper.clone(), _view: PhantomData }
    }
}

impl<V: View> WindowHandle<V> {
    pub fn id(&self) -> WindowId {
        self.id
    }

    /// Has `f` run on the window's own view, on its looper.
    pub fn update(&self, f: impl FnOnce(&mut V, &mut Cx<V>) + Send + 'static) {
        let id = self.id;
        self.looper.post(move |looper| {
            with_window(looper, id, |cx| {
                if let Some(view) = cx.core.main_view.or(cx.core.root_view) {
                    cx.update_view(view, f);
                }
            });
        });
    }

    /// A messenger to the window's own view.
    pub fn messenger(&self) -> Messenger<V::Message>
    where
        V::Message: Send,
    {
        let id = self.id;
        Messenger::new(self.looper.clone(), move |looper, message| {
            with_window(looper, id, |cx| {
                if let Some(view) = cx.core.main_view.or(cx.core.root_view) {
                    cx.update_view::<V, _>(view, |v, cx| v.message(message, cx));
                }
            });
        })
    }

    /// Does something with the window on its looper.
    pub fn with(&self, f: impl FnOnce(&mut WindowCx) + Send + 'static) {
        let id = self.id;
        self.looper.post(move |looper| {
            with_window(looper, id, f);
        });
    }

    pub fn close(&self) {
        self.with(|cx| cx.close_window());
    }

    /// Whether its looper still runs.
    pub fn is_open(&self) -> bool {
        !self.looper.is_gone()
    }

    /// The same window, its own view taken to be a `T` (what
    /// `WindowCx::set_main_view` named: a window whose first view is a
    /// frame round the view the program knows it by).
    pub fn retyped<T: View>(self) -> WindowHandle<T> {
        WindowHandle { id: self.id, looper: self.looper, _view: PhantomData }
    }

    /// The looper the window is on.
    pub fn looper(&self) -> &LooperHandle {
        &self.looper
    }
}

/// The program, as its own looper's code is handed it.
pub struct AppCx<'a> {
    pub(crate) looper: &'a mut Looper,
}

impl<'a> AppCx<'a> {
    /// The program, on its own looper (from a message taken there).
    pub fn on(looper: &'a mut Looper) -> AppCx<'a> {
        AppCx { looper }
    }
}

impl AppCx<'_> {
    /// Opens a window on a looper of its own, around the view `build`
    /// makes there. Returns at once: the window is opened by its looper.
    pub fn open_window<V: View>(&mut self, options: WindowSpec, build: impl FnOnce(&mut Cx<V>) -> V + Send + 'static) -> WindowHandle<V> {
        open_window(options, build)
    }

    /// The app's looper.
    pub fn looper(&mut self) -> &mut Looper {
        self.looper
    }

    pub fn quit(&mut self) {
        quit()
    }
}

/// A window's thread's realtime priority, while its program has the
/// keyboard (below app_server's, 10, and its input thread's, 12).
pub const WINDOW_RT_PRIORITY: u32 = 8;
/// The display thread's.
pub const DISPLAY_RT_PRIORITY: u32 = 9;

/// Opens a window on a looper of its own (see [`AppCx::open_window`]).
/// From any thread of a running program.
pub fn open_window<V: View>(options: WindowSpec, build: impl FnOnce(&mut Cx<V>) -> V + Send + 'static) -> WindowHandle<V> {
    let id = display().next_window_id();
    // (BeOS named a window's thread "w>" and its title.)
    let name = format!("w>{}", options.title);
    let looper = Looper::spawn(name, move |looper| {
        // Its frames' work is done here: on a fast core.
        crate::util_floor();
        // ...and realtime while it has the keyboard (app_server makes it
        // so, `realtime::focus`, guarded here: never put back for
        // running long; its program ended only stuck, 30 s).
        crate::guard_ui_thread(WINDOW_RT_PRIORITY);
        let title = options.title.clone();
        if let Err(e) = crate::window::open(looper, id, options.params(), title, build) {
            tracing::error!("a window couldn't be opened: {e:#}");
            looper.quit();
            return;
        }
        // The looper is the window's: it ends when its last window has.
        looper.on_idle(|looper| {
            if crate::window::count(looper) == 0 {
                looper.quit();
            }
        });
    });
    if let Some(shared) = shared() {
        let mut loopers = shared.loopers.lock().unwrap_or_else(|e| e.into_inner());
        loopers.retain(|l| !l.is_gone());
        loopers.push(looper.clone());
    }
    WindowHandle { id, looper, _view: PhantomData }
}

/// Runs the program: `build` opens its windows; this returns when the
/// program quits (its last window closed, unless it's
/// [`stay_resident`]).
#[cfg(target_os = "macos")]
pub fn run(app_id: &str, build: impl FnOnce(&mut AppCx) + Send + 'static) {
    let app_id = app_id.to_owned();
    crate::platform::run_on_main_thread(move || run_inner(&app_id, build));
}

#[cfg(not(target_os = "macos"))]
pub fn run(app_id: &str, build: impl FnOnce(&mut AppCx)) {
    run_inner(app_id, build);
}

fn run_inner(app_id: &str, build: impl FnOnce(&mut AppCx)) {
    crate::display::runs_an_app();
    let mut looper = Looper::new("app");
    let state = Shared {
        app_id: app_id.to_owned(),
        main: looper.handle(),
        windows: AtomicUsize::new(0),
        resident: AtomicBool::new(false),
        was_resident: AtomicBool::new(false),
        quitting: AtomicBool::new(false),
        loopers: Mutex::new(Vec::new()),
    };
    if SHARED.set(state).is_err() {
        panic!("a program runs once");
    }
    let display = crate::display::app_display();
    let handle = looper.handle();
    display.set_events(Some(Messenger::new(handle, |_looper, event: DisplayEvent| match event {
        DisplayEvent::CompositorLost => {
            let lost = LOST.lock().unwrap_or_else(|e| e.into_inner()).clone();
            match lost {
                Some(lost) => lost(),
                None => {
                    tracing::warn!("the display is gone");
                    quit();
                }
            }
        }
        // What may be pasted changed: every window's own view says what
        // it shows again (its menus' Paste).
        DisplayEvent::ClipboardChanged => all_windows(|cx| cx.invalidate_main_view()),
        DisplayEvent::DisplaysChanged => {
            let hooks: Vec<Hook> = DISPLAYS_CHANGED.lock().unwrap_or_else(|e| e.into_inner()).clone();
            for hook in hooks {
                hook();
            }
            all_windows(|cx| cx.displays_changed());
        }
        DisplayEvent::KeyboardLayoutChanged => {}
        DisplayEvent::SessionLock(event) => {
            let handler = _looper.state::<LockHandler>().map(|h| h.0.clone());
            if let Some(handler) = handler {
                (handler.borrow_mut())(event, &mut AppCx { looper: _looper });
            }
        }
    })));
    build(&mut AppCx { looper: &mut looper });
    looper.run();
    // Every window's looper ends, then the display thread.
    if let Some(shared) = shared() {
        for looper in shared.loopers.lock().unwrap_or_else(|e| e.into_inner()).drain(..) {
            looper.quit();
        }
    }
    display.set_events(None);
    // The program's looper has ended (its windows couldn't have refused
    // to close: then it kept running): what is listed for it is withdrawn
    // before any wait to linger for the clipboard.
    for f in LOOPER_EXITED.lock().unwrap_or_else(|e| e.into_inner()).drain(..) {
        f();
    }
    // The windows go while the display thread still turns (a window's
    // going is finished by a task of its, and sent as it next flushes),
    // then it stops, and is waited for: a program that carries on with
    // no windows (holding the clipboard after a screenshot) has none on
    // the screen. (Upstream's went as the app was dropped; here the
    // region picker's overlays stayed over the screen until the
    // clipboard changed.)
    display.post(|on| on.close_all());
    // With what it copied still on the clipboard it runs on, windowless
    // and asleep, until that's gone (something else copied, or taken
    // off): what was copied can be pasted after the program quit, as it
    // could while it ran.
    let (said, lingers) = std::sync::mpsc::channel();
    display.post(move |_| {
        crate::display::display().post(move |_| {
            crate::display::display().post(move |on| {
                let _ = said.send(on.stop_or_linger());
            })
        })
    });
    if lingers.recv_timeout(std::time::Duration::from_secs(2)).unwrap_or(false) {
        let hook = BEFORE_LINGERING.lock().unwrap_or_else(|e| e.into_inner()).take();
        if let Some(hook) = hook {
            hook();
        }
        TEST_LINGERING.store(true, Ordering::Release);
        display.wait_until_ended(None);
    } else {
        display.wait_until_ended(Some(std::time::Duration::from_secs(2)));
    }
}

/// What to do once the program has quit, if it then runs on for what it
/// copied (no windows, nothing of it running but the clipboard's
/// answers): what it would do as it ends (let go of the name it takes
/// launches by, write what it keeps).
static BEFORE_LINGERING: Mutex<Option<Box<dyn FnOnce() + Send>>> = Mutex::new(None);

/// Has `f` run when the program has quit but runs on for what it copied
/// (`run` returns only once that's gone).
pub fn before_lingering(f: impl FnOnce() + Send + 'static) {
    *BEFORE_LINGERING.lock().unwrap_or_else(|e| e.into_inner()) = Some(Box::new(f));
}

/// What to do as soon as the program's looper has ended, whether it
/// lingers for the clipboard after or not (an app's roster announcement
/// goes then, so it is not listed while nothing answers it).
static LOOPER_EXITED: Mutex<Vec<Box<dyn FnOnce() + Send>>> = Mutex::new(Vec::new());

/// Has `f` run when the program's looper exits (not when a window
/// refused to close: then it still runs).
pub fn on_looper_exit(f: impl FnOnce() + Send + 'static) {
    LOOPER_EXITED.lock().unwrap_or_else(|e| e.into_inner()).push(Box::new(f));
}

/// For the kit's tests only: a headless app runs on as if it held the
/// clipboard after its looper exited (`stop_or_linger`), so the wait
/// before `run` returns can be tested.
#[doc(hidden)]
pub fn linger_for_tests() {
    TEST_LINGER.store(true, Ordering::Release);
}

/// For the kit's tests only: ends a test's lingering run.
#[doc(hidden)]
pub fn end_linger_for_tests() {
    display().post(|on| on.stop());
}

/// For the kit's tests only: whether a test's forced linger has begun.
#[doc(hidden)]
pub fn lingering_for_tests() -> bool {
    TEST_LINGERING.load(Ordering::Acquire)
}

static TEST_LINGER: AtomicBool = AtomicBool::new(false);
static TEST_LINGERING: AtomicBool = AtomicBool::new(false);

pub(crate) fn test_linger() -> bool {
    TEST_LINGER.load(Ordering::Acquire)
}

/// The size a window is given when nothing says.
pub fn default_window_size() -> Size<Pixels> {
    crate::DEFAULT_WINDOW_SIZE
}
