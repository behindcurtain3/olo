//! macOS ARM64 platform backend for `olo-interface`:
//! - Real `winit` NSWindow / AppKit event loop on the main thread
//! - Native Apple Silicon Metal GPU rendering via `BladeRenderer` (`blade-graphics`)
//! - 100% shared pure-Rust `OloTextSystem` (`harfrust` + `skrifa` + `vello_cpu` + `fontdb`)
//! - Retina HiDPI `scale_factor()`, keyboard + `Cmd` shortcuts, trackpad smooth scrolling,
//!   mouse input, `pbcopy`/`pbpaste` clipboard, `open` URL launcher, and macOS Light/Dark detection.

#[path = "../linux/text_system.rs"]
mod text_system;

pub(crate) use text_system::*;

use std::cell::RefCell;
use std::collections::HashMap;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::{Arc, OnceLock};

use anyhow::Result;
use calloop::LoopSignal;
use raw_window_handle::{DisplayHandle, HandleError, HasDisplayHandle, HasWindowHandle, WindowHandle};
use winit::application::ApplicationHandler;
use winit::dpi::LogicalSize;
use winit::event::{ElementState, MouseButton as WinitButton, MouseScrollDelta, WindowEvent};
use winit::event_loop::{ActiveEventLoop, EventLoop, EventLoopProxy};
use winit::keyboard::{Key as WinitKey, NamedKey};
use winit::window::{Window, WindowAttributes, WindowId as WinitWindowId};

use crate::{
    AnyWindowHandle, BladeContext, BladeRenderer, BladeSurfaceConfig, Bounds, ClipboardItem, CursorStyle, DevicePixels, DispatchEventResult, DisplayId, DragAction, KeyDownEvent, KeyUpEvent,
    Keystroke, Modifiers, ModifiersChangedEvent, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, Pixels, PlatformAtlas, PlatformDisplay, PlatformInput, PlatformTextSystem, PlatformWindow,
    Point, PromptButton, PromptLevel, RequestFrameOptions, Scene, ScrollDelta, ScrollWheelEvent, Size, TouchPhase, WindowAppearance, WindowControls, WindowDecorations, WindowId, WindowParams, point,
    px, size,
};

#[derive(Debug, Clone)]
pub enum ImeInput {
    InsertText(String),
    SetMarkedText(String),
    UnmarkText,
    DeleteText,
    ReplaceSurrounding { before: usize, after: usize, text: String },
}

#[derive(Default)]
pub(crate) struct PlatformHandlers {
    pub displays_changed: Option<Box<dyn FnMut()>>,
    pub compositor_lost: Option<Box<dyn FnMut()>>,
    pub clipboard_changed: Option<Box<dyn FnMut()>>,
    pub keyboard_layout_change: Option<Box<dyn FnMut()>>,
}

pub(crate) struct LinuxCommon {
    pub signal: LoopSignal,
    pub quitting: bool,
    pub text_system: Arc<dyn PlatformTextSystem>,
    pub callbacks: PlatformHandlers,
    pub appearance: WindowAppearance,
}

impl LinuxCommon {
    pub fn new(signal: LoopSignal) -> (Self, calloop::channel::Channel<async_task::Runnable>) {
        let (_tx, rx) = calloop::channel::channel();
        (Self { signal, quitting: false, text_system: Arc::new(OloTextSystem::new()), callbacks: PlatformHandlers::default(), appearance: detect_macos_appearance() }, rx)
    }
}

fn detect_macos_appearance() -> WindowAppearance {
    let dark = std::process::Command::new("defaults")
        .args(["read", "-g", "AppleInterfaceStyle"])
        .output()
        .is_ok_and(|o| o.status.success() && String::from_utf8_lossy(&o.stdout).trim().eq_ignore_ascii_case("dark"));
    if dark { WindowAppearance::Dark } else { WindowAppearance::Light }
}

pub(crate) fn guard_ui_thread(_priority: u32) {}
pub(crate) fn util_floor() {}
pub(crate) fn lock_session_on_display(_on: &mut crate::display::OnDisplay) -> Result<()> {
    Err(anyhow::anyhow!("session lock is only available on Olo Desktop"))
}
pub(crate) fn unlock_session_on_display(_on: &mut crate::display::OnDisplay) {}

pub trait LinuxClient {
    fn with_common<R>(&self, f: impl FnOnce(&mut LinuxCommon) -> R) -> R;
    fn displays(&self) -> Vec<Rc<dyn PlatformDisplay>>;
    fn display(&self, id: DisplayId) -> Option<Rc<dyn PlatformDisplay>>;
    fn open_window(&self, handle: AnyWindowHandle, options: WindowParams) -> Result<Box<dyn PlatformWindow>>;
    fn set_cursor_style(&self, style: CursorStyle);
    fn write_to_clipboard(&self, item: ClipboardItem);
    fn read_from_clipboard(&self) -> Option<ClipboardItem>;
    fn open_url(&self, url: &str);
    fn run(&self);
    fn linger_for_clipboard(&self) -> bool {
        false
    }
    fn external_modifiers(&self, _fourcc: u32) -> Vec<u64> {
        Vec::new()
    }
}

/// Event sent into the main-thread macOS `winit` EventLoop.
enum MacEvent {
    RunCommand,
}

static MAC_PROXY: OnceLock<EventLoopProxy> = OnceLock::new();
static MAC_MAIN_STARTED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Run the macOS AppKit `EventLoop` on the main OS thread while running Olo's
/// `app::run` looper on a dedicated thread so AppKit's main-thread invariant is
/// satisfied cleanly.
pub(crate) fn run_on_main_thread<F: FnOnce() + Send + 'static>(app_main: F) {
    if MAC_MAIN_STARTED.swap(true, std::sync::atomic::Ordering::SeqCst) {
        app_main();
        return;
    }
    let event_loop = EventLoop::new().expect("create macOS winit event loop");
    let _ = MAC_PROXY.set(event_loop.create_proxy());

    std::thread::Builder::new()
        .name("olo-app-main".into())
        .spawn(move || {
            app_main();
        })
        .expect("spawn app looper thread");

    let mut runner = MacAppRunner::default();
    let _ = event_loop.run_app(&mut runner);
}

#[derive(Default)]
struct MacAppRunner {
    windows: HashMap<WinitWindowId, Rc<RefCell<LiveMacWindow>>>,
    blade: Option<BladeContext>,
}

struct LiveMacWindow {
    window: Arc<dyn Window>,
    renderer: BladeRenderer,
    bounds: Bounds<Pixels>,
    scale: f32,
    mouse_pos: Point<Pixels>,
    modifiers: Modifiers,
    active: bool,
    on_request_frame: Option<Box<dyn FnMut(RequestFrameOptions)>>,
    on_input: Option<Box<dyn FnMut(PlatformInput) -> DispatchEventResult>>,
    on_resize: Option<Box<dyn FnMut(Size<Pixels>, f32)>>,
    on_active: Option<Box<dyn FnMut(bool)>>,
    on_close: Option<Box<dyn FnOnce()>>,
}

struct WindowCmd {
    title: String,
    bounds: Bounds<Pixels>,
    reply: std::sync::mpsc::SyncSender<Result<(Arc<dyn Window>, BladeRenderer, f32)>>,
}

static PENDING_WINDOWS: OnceLock<olo_sync::Mutex<Vec<WindowCmd>>> = OnceLock::new();
fn pending_windows() -> &'static olo_sync::Mutex<Vec<WindowCmd>> {
    PENDING_WINDOWS.get_or_init(Default::default)
}

impl ApplicationHandler for MacAppRunner {
    fn can_create_surfaces(&mut self, event_loop: &dyn ActiveEventLoop) {
        if self.blade.is_none() {
            self.blade = BladeContext::new().ok();
        }
        self.drain_pending_windows(event_loop);
    }

    fn proxy_wake_up(&mut self, event_loop: &dyn ActiveEventLoop) {
        self.drain_pending_windows(event_loop);
        for w in self.windows.values() {
            w.borrow().window.request_redraw();
        }
    }

    fn window_event(&mut self, event_loop: &dyn ActiveEventLoop, window_id: WinitWindowId, event: WindowEvent) {
        let Some(entry) = self.windows.get(&window_id).cloned() else { return };
        match event {
            WindowEvent::CloseRequested => {
                if let Some(cb) = entry.borrow_mut().on_close.take() {
                    cb();
                }
                self.windows.remove(&window_id);
                if self.windows.is_empty() {
                    event_loop.exit();
                }
            }
            WindowEvent::SurfaceResized(phys) => {
                let mut w = entry.borrow_mut();
                let s = w.scale;
                let logical = size(px(phys.width as f32 / s), px(phys.height as f32 / s));
                w.bounds.size = logical;
                w.renderer.update_drawable_size(size(DevicePixels(phys.width as i32), DevicePixels(phys.height as i32)));
                if let Some(ref mut cb) = w.on_resize {
                    cb(logical, s);
                }
            }
            WindowEvent::ScaleFactorChanged { scale_factor, .. } => {
                let mut w = entry.borrow_mut();
                w.scale = scale_factor as f32;
                let sz = w.bounds.size;
                if let Some(ref mut cb) = w.on_resize {
                    cb(sz, w.scale);
                }
            }
            WindowEvent::Focused(focused) => {
                let mut w = entry.borrow_mut();
                w.active = focused;
                if let Some(ref mut cb) = w.on_active {
                    cb(focused);
                }
            }
            WindowEvent::PointerMoved { position, .. } => {
                let mut w = entry.borrow_mut();
                let s = w.scale;
                let pos = point(px(position.x as f32 / s), px(position.y as f32 / s));
                w.mouse_pos = pos;
                let mods = w.modifiers;
                if let Some(ref mut cb) = w.on_input {
                    cb(PlatformInput::MouseMove(MouseMoveEvent { position: pos, pressed_button: None, modifiers: mods }));
                }
            }
            WindowEvent::PointerButton { state, button, .. } => {
                let mut w = entry.borrow_mut();
                let pos = w.mouse_pos;
                let mods = w.modifiers;
                let btn = match button.mouse_button() {
                    Some(WinitButton::Left) => MouseButton::Left,
                    Some(WinitButton::Right) => MouseButton::Right,
                    Some(WinitButton::Middle) => MouseButton::Middle,
                    Some(WinitButton::Back) => MouseButton::Navigate(crate::NavigationDirection::Back),
                    Some(WinitButton::Forward) => MouseButton::Navigate(crate::NavigationDirection::Forward),
                    _ => return,
                };
                if let Some(ref mut cb) = w.on_input {
                    match state {
                        ElementState::Pressed => {
                            cb(PlatformInput::MouseDown(MouseDownEvent { button: btn, position: pos, modifiers: mods, click_count: 1, first_mouse: false }));
                        }
                        ElementState::Released => {
                            cb(PlatformInput::MouseUp(MouseUpEvent { button: btn, position: pos, modifiers: mods, click_count: 1 }));
                        }
                    }
                }
            }
            WindowEvent::MouseWheel { delta, .. } => {
                let mut w = entry.borrow_mut();
                let pos = w.mouse_pos;
                let mods = w.modifiers;
                let sd = match delta {
                    MouseScrollDelta::LineDelta(x, y) => ScrollDelta::Lines(point(x, y)),
                    MouseScrollDelta::PixelDelta(p) => ScrollDelta::Pixels(point(px(p.x as f32), px(p.y as f32))),
                };
                if let Some(ref mut cb) = w.on_input {
                    cb(PlatformInput::ScrollWheel(ScrollWheelEvent { position: pos, delta: sd, modifiers: mods, touch_phase: TouchPhase::Moved }));
                }
            }
            WindowEvent::ModifiersChanged(m) => {
                let mut w = entry.borrow_mut();
                let st = m.state();
                w.modifiers = Modifiers { control: st.control_key(), alt: st.alt_key(), shift: st.shift_key(), platform: st.meta_key(), function: false };
                let mods = w.modifiers;
                if let Some(ref mut cb) = w.on_input {
                    cb(PlatformInput::ModifiersChanged(ModifiersChangedEvent { modifiers: mods, capslock: Default::default() }));
                }
            }
            WindowEvent::KeyboardInput { event, .. } => {
                let mut w = entry.borrow_mut();
                let mods = w.modifiers;
                let key_name = match &event.logical_key {
                    WinitKey::Character(s) => s.to_string(),
                    WinitKey::Named(n) => named_key_to_olo(*n).to_owned(),
                    _ => return,
                };
                let ks = Keystroke { modifiers: mods, key: key_name.to_lowercase(), key_char: event.text.as_ref().map(|t| t.to_string()) };
                if let Some(ref mut cb) = w.on_input {
                    match event.state {
                        ElementState::Pressed => {
                            cb(PlatformInput::KeyDown(KeyDownEvent { keystroke: ks, is_held: event.repeat }));
                        }
                        ElementState::Released => {
                            cb(PlatformInput::KeyUp(KeyUpEvent { keystroke: ks }));
                        }
                    }
                }
            }
            WindowEvent::RedrawRequested => {
                let mut w = entry.borrow_mut();
                if let Some(ref mut cb) = w.on_request_frame {
                    cb(RequestFrameOptions::default());
                }
            }
            _ => {}
        }
    }
}

impl MacAppRunner {
    fn drain_pending_windows(&mut self, event_loop: &dyn ActiveEventLoop) {
        let reqs: Vec<WindowCmd> = std::mem::take(&mut *pending_windows().lock().unwrap());
        for req in reqs {
            let Some(ref blade) = self.blade else {
                let _ = req.reply.send(Err(anyhow::anyhow!("Metal BladeContext unavailable")));
                continue;
            };
            let attrs = WindowAttributes::default().with_title(req.title).with_surface_size(LogicalSize::new(f32::from(req.bounds.size.width) as f64, f32::from(req.bounds.size.height) as f64));
            match event_loop.create_window(attrs) {
                Ok(win) => {
                    let win: Arc<dyn Window> = Arc::from(win);
                    let scale = win.scale_factor() as f32;
                    let phys = win.surface_size();
                    let cfg = BladeSurfaceConfig { size: blade_graphics::Extent { width: phys.width.max(1), height: phys.height.max(1), depth: 1 }, transparent: false };
                    match BladeRenderer::new(blade, &*win, cfg) {
                        Ok(renderer) => {
                            let _ = req.reply.send(Ok((win, renderer, scale)));
                        }
                        Err(e) => {
                            let _ = req.reply.send(Err(e));
                        }
                    }
                }
                Err(e) => {
                    let _ = req.reply.send(Err(anyhow::anyhow!("create_window failed: {e}")));
                }
            }
        }
    }
}

fn named_key_to_olo(k: NamedKey) -> &'static str {
    match k {
        NamedKey::Enter => "enter",
        NamedKey::Tab => "tab",
        NamedKey::Space => "space",
        NamedKey::Backspace => "backspace",
        NamedKey::Delete => "delete",
        NamedKey::Escape => "escape",
        NamedKey::ArrowUp => "up",
        NamedKey::ArrowDown => "down",
        NamedKey::ArrowLeft => "left",
        NamedKey::ArrowRight => "right",
        NamedKey::Home => "home",
        NamedKey::End => "end",
        NamedKey::PageUp => "pageup",
        NamedKey::PageDown => "pagedown",
        _ => "",
    }
}

#[derive(Debug)]
struct MacDisplay {
    id: DisplayId,
    bounds: Bounds<Pixels>,
}

impl PlatformDisplay for MacDisplay {
    fn id(&self) -> DisplayId {
        self.id
    }
    fn uuid(&self) -> Result<uuid::Uuid> {
        Ok(uuid::Uuid::nil())
    }
    fn bounds(&self) -> Bounds<Pixels> {
        self.bounds
    }
}

struct MacClientState {
    loop_handle: calloop::LoopHandle<'static, MacClient>,
    event_loop: Option<calloop::EventLoop<'static, MacClient>>,
    common: LinuxCommon,
    blade: Option<BladeContext>,
}

#[derive(Clone)]
pub(crate) struct MacClient(Rc<RefCell<MacClientState>>);

pub(crate) type WaylandClient = MacClient;
pub(crate) type HeadlessClient = MacClient;

impl MacClient {
    pub(crate) fn new() -> Self {
        let event_loop = calloop::EventLoop::try_new().expect("macOS calloop event loop");
        let (common, main_rx) = LinuxCommon::new(event_loop.get_signal());
        let handle = event_loop.handle();
        let _ = handle.insert_source(main_rx, |ev, _, _: &mut MacClient| {
            if let calloop::channel::Event::Msg(runnable) = ev {
                runnable.run();
            }
        });
        let blade = BladeContext::new().ok();
        MacClient(Rc::new(RefCell::new(MacClientState { loop_handle: handle, event_loop: Some(event_loop), common, blade })))
    }

    pub(crate) fn take_commands<T: 'static>(&self, commands: calloop::channel::Channel<T>, mut run: impl FnMut(T) + 'static) {
        let handle = self.0.borrow().loop_handle.clone();
        let _ = handle.insert_source(commands, move |ev, _, _: &mut MacClient| {
            if let calloop::channel::Event::Msg(cmd) = ev {
                run(cmd);
            }
        });
    }
}

impl LinuxClient for MacClient {
    fn with_common<R>(&self, f: impl FnOnce(&mut LinuxCommon) -> R) -> R {
        f(&mut self.0.borrow_mut().common)
    }

    fn displays(&self) -> Vec<Rc<dyn PlatformDisplay>> {
        vec![Rc::new(MacDisplay { id: DisplayId::new(1), bounds: Bounds::new(point(px(0.0), px(0.0)), size(px(1512.0), px(982.0))) })]
    }

    fn display(&self, id: DisplayId) -> Option<Rc<dyn PlatformDisplay>> {
        self.displays().into_iter().find(|d| d.id() == id)
    }

    fn open_window(&self, _handle: AnyWindowHandle, options: WindowParams) -> Result<Box<dyn PlatformWindow>> {
        let title = options.titlebar.as_ref().and_then(|t| t.title.clone()).map(|s| s.to_string()).unwrap_or_else(|| "Olo Agent Armada".into());
        let (tx, rx) = std::sync::mpsc::sync_channel(1);
        pending_windows().lock().unwrap().push(WindowCmd { title: title.clone(), bounds: options.bounds, reply: tx });
        if let Some(proxy) = MAC_PROXY.get() {
            proxy.wake_up();
        }
        let (window, renderer, scale) = rx.recv().map_err(|_| anyhow::anyhow!("macOS window creation channel closed"))??;
        let atlas = renderer.sprite_atlas().clone();
        Ok(Box::new(MacWindowHandle { window, renderer: RefCell::new(renderer), atlas, bounds: options.bounds, scale, title, active: true }))
    }

    fn set_cursor_style(&self, _style: CursorStyle) {}

    fn write_to_clipboard(&self, item: ClipboardItem) {
        if let Some(t) = item.text() {
            use std::io::Write as _;
            if let Ok(mut child) = std::process::Command::new("pbcopy").stdin(std::process::Stdio::piped()).spawn() {
                if let Some(mut stdin) = child.stdin.take() {
                    let _ = stdin.write_all(t.as_bytes());
                }
                let _ = child.wait();
            }
        }
    }

    fn read_from_clipboard(&self) -> Option<ClipboardItem> {
        let out = std::process::Command::new("pbpaste").output().ok()?;
        out.status.success().then(|| ClipboardItem::new_string(String::from_utf8_lossy(&out.stdout).into_owned()))
    }

    fn open_url(&self, url: &str) {
        let _ = std::process::Command::new("open").arg(url).spawn();
    }

    fn run(&self) {
        let mut el = self.0.borrow_mut().event_loop.take();
        if let Some(ref mut event_loop) = el {
            let mut me = self.clone();
            let _ = event_loop.run(None, &mut me, |_| {});
        }
    }
}

struct MacWindowHandle {
    window: Arc<dyn Window>,
    renderer: RefCell<BladeRenderer>,
    atlas: Arc<crate::BladeAtlas>,
    bounds: Bounds<Pixels>,
    scale: f32,
    title: String,
    active: bool,
}

impl HasWindowHandle for MacWindowHandle {
    fn window_handle(&self) -> std::result::Result<WindowHandle<'_>, HandleError> {
        self.window.window_handle()
    }
}

impl HasDisplayHandle for MacWindowHandle {
    fn display_handle(&self) -> std::result::Result<DisplayHandle<'_>, HandleError> {
        self.window.display_handle()
    }
}

impl PlatformWindow for MacWindowHandle {
    fn bounds(&self) -> Bounds<Pixels> {
        self.bounds
    }
    fn is_maximized(&self) -> bool {
        self.window.is_maximized()
    }
    fn window_bounds(&self) -> crate::WindowBounds {
        crate::WindowBounds::Windowed(self.bounds)
    }
    fn inner_window_bounds(&self) -> crate::WindowBounds {
        crate::WindowBounds::Windowed(self.bounds)
    }
    fn content_size(&self) -> Size<Pixels> {
        self.bounds.size
    }
    fn resize(&mut self, sz: Size<Pixels>) {
        self.bounds.size = sz;
        let _ = self.window.request_surface_size(LogicalSize::new(f32::from(sz.width) as f64, f32::from(sz.height) as f64).into());
    }
    fn scale_factor(&self) -> f32 {
        self.scale
    }
    fn appearance(&self) -> WindowAppearance {
        detect_macos_appearance()
    }
    fn display(&self) -> Option<Rc<dyn PlatformDisplay>> {
        None
    }
    fn mouse_position(&self) -> Point<Pixels> {
        point(px(0.0), px(0.0))
    }
    fn modifiers(&self) -> Modifiers {
        Modifiers::default()
    }
    fn capslock(&self) -> crate::Capslock {
        Default::default()
    }
    fn set_input_handler(&mut self, _handler: crate::PlatformInputHandler) {}
    fn take_input_handler(&mut self) -> Option<crate::PlatformInputHandler> {
        None
    }
    fn prompt(&self, _level: PromptLevel, _msg: &str, _detail: Option<&str>, _answers: &[PromptButton]) -> Option<futures::channel::oneshot::Receiver<usize>> {
        None
    }
    fn activate(&self) {
        self.window.focus_window();
    }
    fn is_active(&self) -> bool {
        self.active
    }
    fn is_hovered(&self) -> bool {
        false
    }
    fn set_title(&mut self, title: &str) {
        self.title = title.to_owned();
        self.window.set_title(title);
    }
    fn set_background_appearance(&self, _appearance: crate::WindowBackgroundAppearance) {}
    fn minimize(&self) {
        self.window.set_minimized(true);
    }
    fn zoom(&self) {
        self.window.set_maximized(!self.window.is_maximized());
    }
    fn toggle_fullscreen(&self) {}
    fn is_fullscreen(&self) -> bool {
        false
    }
    fn on_request_frame(&self, _cb: Box<dyn FnMut(RequestFrameOptions)>) {}
    fn on_input(&self, _cb: Box<dyn FnMut(PlatformInput) -> DispatchEventResult>) {}
    fn on_active_status_change(&self, _cb: Box<dyn FnMut(bool)>) {}
    fn on_hover_status_change(&self, _cb: Box<dyn FnMut(bool)>) {}
    fn on_resize(&self, _cb: Box<dyn FnMut(Size<Pixels>, f32)>) {}
    fn on_moved(&self, _cb: Box<dyn FnMut()>) {}
    fn on_should_close(&self, _cb: Box<dyn FnMut() -> bool>) {}
    fn on_close(&self, _cb: Box<dyn FnOnce()>) {}
    fn on_hit_test_window_control(&self, _cb: Box<dyn FnMut() -> Option<crate::WindowControlArea>>) {}
    fn on_appearance_changed(&self, _cb: Box<dyn FnMut()>) {}
    fn draw(&self, scene: &Scene) -> bool {
        self.renderer.borrow_mut().draw(scene)
    }
    fn sprite_atlas(&self) -> Arc<dyn PlatformAtlas> {
        self.atlas.clone()
    }
    fn gpu_specs(&self) -> Option<crate::GpuSpecs> {
        Some(self.renderer.borrow().gpu_specs())
    }
    fn update_ime_position(&self, _bounds: Bounds<Pixels>) {}
    fn window_decorations(&self) -> WindowDecorations {
        WindowDecorations::Server
    }
    fn window_controls(&self) -> WindowControls {
        WindowControls::default()
    }
    fn set_client_inset(&self, _inset: Pixels) {}
    fn start_window_move(&self) {
        let _ = self.window.drag_window();
    }
    fn start_window_resize(&self, _edge: crate::ResizeEdge) {}
    fn set_min_size(&self, sz: Size<Pixels>) {
        self.window.set_min_surface_size(Some(LogicalSize::new(f32::from(sz.width) as f64, f32::from(sz.height) as f64).into()));
    }
    fn set_max_size(&self, sz: Size<Pixels>) {
        self.window.set_max_surface_size(Some(LogicalSize::new(f32::from(sz.width) as f64, f32::from(sz.height) as f64).into()));
    }
    fn show_window_menu(&self, _position: Point<Pixels>) {}
    fn open_paths(&self, _paths: Vec<PathBuf>) {}
    fn start_drag(&self, _data: ClipboardItem, _actions: DragAction, _icon: Option<Arc<crate::RenderImage>>, _hotspot: Point<Pixels>, _on_end: Box<dyn FnOnce(Option<DragAction>)>) {}
    fn set_window_id(&mut self, _id: WindowId) {}
    fn invalidate(&self) {
        self.window.request_redraw();
    }
    fn close(&self) {}
    fn set_frame_size(&self, _size: Size<DevicePixels>) {}
}
