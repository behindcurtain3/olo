mod frames;

use std::{
    cell::{Cell, Ref, RefCell, RefMut},
    ffi::c_void,
    ptr::NonNull,
    rc::Rc,
    sync::Arc,
};

use blade_graphics as gpu;
use calloop::LoopHandle;
use rustc_hash::FxHashMap;

use anyhow::Context as _;
use raw_window_handle as rwh;
use wayland_backend::client::ObjectId;
use wayland_client::WEnum;
use wayland_client::{
    Proxy,
    protocol::{wl_buffer, wl_output, wl_subsurface, wl_surface},
};
use wayland_protocols::ext::session_lock::v1::client::{ext_session_lock_surface_v1, ext_session_lock_v1};
use wayland_protocols::wp::linux_dmabuf::zv1::client::zwp_linux_buffer_params_v1;
use wayland_protocols::wp::viewporter::client::wp_viewport;
use wayland_protocols::xdg::decoration::zv1::client::zxdg_toplevel_decoration_v1;
use wayland_protocols::xdg::shell::client::xdg_surface;
use wayland_protocols::xdg::shell::client::xdg_toplevel::{self};
use wayland_protocols::xdg::shell::client::{xdg_popup, xdg_positioner};
use wayland_protocols::{wp::fractional_scale::v1::client::wp_fractional_scale_v1, xdg::shell::client::xdg_toplevel::XdgToplevel};
use wayland_protocols_plasma::blur::client::org_kde_kwin_blur;
use wayland_protocols_wlr::layer_shell::v1::client::{zwlr_layer_shell_v1, zwlr_layer_surface_v1};

use crate::platform::{
    PlatformAtlas, PlatformWindow,
    blade::{BladeContext, BladeRenderer, BladeSurfaceConfig, FrameRetry},
    linux::wayland::{display::WaylandDisplay, serial::SerialKind, sight::OloSurfaceSightV1},
};
use crate::{
    Bounds, DevicePixels, Globals, GpuSpecs, Modifiers, Output, Pixels, PlatformDisplay, PlatformInput, Point, RequestFrameOptions, Size, Tiling, WaylandClientStatePtr, WindowAppearance,
    WindowBackgroundAppearance, WindowControls, WindowDecorations, WindowId, WindowParams, px, size,
};
use crate::{WindowKind, scene::Scene};

#[derive(Default)]
pub(crate) struct Callbacks {
    request_frame: Option<Box<dyn FnMut(RequestFrameOptions) -> bool>>,
    input: Option<Box<dyn FnMut(PlatformInput, Option<u32>)>>,
    active_status_change: Option<Box<dyn FnMut(bool)>>,
    hover_status_change: Option<Box<dyn FnMut(bool)>>,
    resize: Option<Box<dyn FnMut(Size<Pixels>, f32)>>,
    moved: Option<Box<dyn FnMut()>>,
    should_close: Option<Box<dyn FnMut() -> bool>>,
    close: Option<Box<dyn FnOnce()>>,
    appearance_changed: Option<Box<dyn FnMut()>>,
    /// What an input method did: the window's looper applies it to the
    /// view that has the keyboard.
    ime: Option<Box<dyn FnMut(ImeInput)>>,
}

struct RawWindow {
    window: *mut c_void,
    display: *mut c_void,
}

impl rwh::HasWindowHandle for RawWindow {
    fn window_handle(&self) -> Result<rwh::WindowHandle<'_>, rwh::HandleError> {
        let window = NonNull::new(self.window).unwrap();
        let handle = rwh::WaylandWindowHandle::new(window);
        Ok(unsafe { rwh::WindowHandle::borrow_raw(handle.into()) })
    }
}
impl rwh::HasDisplayHandle for RawWindow {
    fn display_handle(&self) -> Result<rwh::DisplayHandle<'_>, rwh::HandleError> {
        let display = NonNull::new(self.display).unwrap();
        let handle = rwh::WaylandDisplayHandle::new(display);
        Ok(unsafe { rwh::DisplayHandle::borrow_raw(handle.into()) })
    }
}

#[derive(Debug)]
struct InProgressConfigure {
    size: Option<Size<Pixels>>,
    fullscreen: bool,
    maximized: bool,
    resizing: bool,
    tiling: Tiling,
    /// Olo: out of sight (xdg_toplevel's `suspended`).
    suspended: bool,
}

pub struct WaylandWindowState {
    /// A window's or popup's (None for a layer surface).
    xdg_surface: Option<xdg_surface::XdgSurface>,
    /// Olo: a layer surface's (`WindowKind::LayerShell`), and where it
    /// sits.
    layer_surface: Option<zwlr_layer_surface_v1::ZwlrLayerSurfaceV1>,
    layer_shell: Option<crate::LayerShellOptions>,
    /// Olo: a lock surface's (`WindowKind::SessionLock`).
    lock_surface: Option<ext_session_lock_surface_v1::ExtSessionLockSurfaceV1>,
    /// Olo: the output a lock surface covers (its window is closed when
    /// that output goes).
    lock_output: Option<ObjectId>,
    acknowledged_first_configure: bool,
    pub surface: wl_surface::WlSurface,
    decoration: Option<zxdg_toplevel_decoration_v1::ZxdgToplevelDecorationV1>,
    app_id: Option<String>,
    blur: Option<org_kde_kwin_blur::OrgKdeKwinBlur>,
    /// Olo: the screen kept awake while it shows.
    inhibitor: Option<wayland_protocols::wp::idle_inhibit::zv1::client::zwp_idle_inhibitor_v1::ZwpIdleInhibitorV1>,
    /// Olo: its scale's object and, for a dialog, the dialog's, destroyed
    /// with it (left alive, they name a surface or toplevel that's gone,
    /// whose id goes to something else: olo-wlproxy making them again
    /// after an app_server restart would name that).
    fractional_scale: Option<wp_fractional_scale_v1::WpFractionalScaleV1>,
    dialog: Option<wayland_protocols::xdg::dialog::v1::client::xdg_dialog_v1::XdgDialogV1>,
    /// Olo: the other program's window it's over (xdg-foreign), let go
    /// with it.
    imported: Option<wayland_protocols::xdg::foreign::zv2::client::zxdg_imported_v2::ZxdgImportedV2>,
    /// Olo: this window exported, for another program's to open over (a
    /// file panel's look), with its handle once the compositor gives it;
    /// kept until it closes (`Window::export_handle`).
    exported: Option<(wayland_protocols::xdg::foreign::zv2::client::zxdg_exported_v2::ZxdgExportedV2, Option<String>)>,
    /// Olo: its sight watches, by their kit number
    /// (`WindowCx::watch_sight`), destroyed with it.
    sights: Vec<(u64, OloSurfaceSightV1)>,
    /// A window's role (None for a popup, which has `popup`).
    toplevel: Option<xdg_toplevel::XdgToplevel>,
    popup: Option<xdg_popup::XdgPopup>,
    /// Olo: the popup this one opened over (a submenu's menu), if any.
    popup_of: Option<xdg_surface::XdgSurface>,
    /// Olo: a popup's kind, to place it again as it's resized, and the
    /// size it was last placed for (a resize before its first configure
    /// places it again once that comes: until then the compositor has
    /// placed nothing, and its configure says the old size).
    popup_kind: Option<WindowKind>,
    popup_placed: Size<Pixels>,
    /// Olo: a popup that grabbed the pointer and keyboard (a menu; not a
    /// tip).
    grabbing: bool,
    /// Olo: a window of fixed size (not resizable by the person): its
    /// least and most sizes are its size, kept so as its app resizes it.
    fixed_size: bool,
    viewport: Option<wp_viewport::WpViewport>,
    outputs: FxHashMap<ObjectId, Output>,
    display: Option<(ObjectId, Output)>,
    /// Olo: the displays it may open on (those at the scale the
    /// compositor gave it), its text drawn for until it's on one.
    may_open_on: Vec<(ObjectId, Output)>,
    globals: Globals,
    renderer: BladeRenderer,
    bounds: Bounds<Pixels>,
    scale: f32,
    /// Where the text being composed is (for the input method's window).
    ime_area: Option<Bounds<Pixels>>,
    /// Olo: whether what has the keyboard in it takes typing, and what for
    /// (`set_text_input`); and the text round its caret, with where the
    /// caret and the selection's other end are in it (bytes).
    text_purpose: Option<crate::TextPurpose>,
    ime_surrounding: Option<Arc<crate::ImeSurrounding>>,
    decorations: WindowDecorations,
    background_appearance: WindowBackgroundAppearance,
    fullscreen: bool,
    maximized: bool,
    tiling: Tiling,
    window_bounds: Bounds<Pixels>,
    client: WaylandClientStatePtr,
    handle: WindowId,
    active: bool,
    in_progress_configure: Option<InProgressConfigure>,
    resize_throttle: bool,
    /// Olo: a configure that came while a resize by hand was throttled
    /// (its serial, and what it asked): done at the next frame, not
    /// dropped. Dropped, it was never acknowledged, and a compositor that
    /// sends the next size once a window has drawn the last (app_server's
    /// drag rounds) waited for it in vain.
    throttled_configure: Option<(u32, InProgressConfigure)>,
    /// Olo: being resized by hand (xdg's `resizing`): its swapchain has
    /// room to grow, and is made to fit once the size rests.
    resizing: bool,
    /// Olo: out of sight, as app_server last said (xdg_toplevel's
    /// `suspended`: minimized, on a workspace not shown).
    suspended: bool,
    /// Olo: the part of its buffer the viewport shows (device pixels), as
    /// last set.
    viewport_source: Option<Size<DevicePixels>>,
    in_progress_window_controls: Option<WindowControls>,
    window_controls: WindowControls,
    client_inset: Option<Pixels>,
    /// Olo: other programs' pictures shown over it, by key
    /// (`Window::place_external`).
    externals: FxHashMap<u64, External>,
    /// Olo: those synchronized with the frame being drawn (placed anew
    /// in it, so they move with it), desynchronized once it's committed.
    externals_synced: Vec<u64>,
}

/// Olo: another program's picture in GPU memory, shown over a window by
/// the compositor itself (`Window::place_external`): a subsurface of its
/// own, scaled to its place by a viewport, the pointer passing through
/// it to the window. Desynchronized, so each new picture shows as it
/// comes without the window drawing a frame.
struct External {
    surface: wl_surface::WlSurface,
    sub: wl_subsurface::WlSubsurface,
    viewport: wp_viewport::WpViewport,
    /// Where it shows, in the window's logical pixels (None: hidden).
    place: Option<Bounds<i32>>,
    /// The buffers made of the pictures that came (by id and size), the
    /// newest last: each is made once, the producer drawing into a few
    /// in turn.
    imported: Vec<(u64, u32, u32, wl_buffer::WlBuffer)>,
    /// The picture to show.
    shown: Option<crate::ExternalBuffer>,
    frames: frames::Frames,
    /// `shown` is attached.
    attached: bool,
}

/// Buffers kept made for an external picture (its producer's few, and
/// some over while a new size replaces them).
const EXTERNAL_KEEP: usize = 6;

impl External {
    /// Attach `shown` (made into a buffer the first time) and commit.
    fn attach(&mut self, globals: &Globals) {
        let Some(b) = self.shown.as_ref() else { return };
        let made = self.imported.iter().find(|(id, w, h, _)| (*id, *w, *h) == (b.id, b.width, b.height)).map(|(.., buffer)| buffer.clone());
        let buffer = match made {
            Some(buffer) => buffer,
            None => {
                let Some(dmabuf) = &globals.linux_dmabuf else {
                    return;
                };
                let params = dmabuf.create_params(&globals.qh, ());
                for (i, plane) in b.planes.iter().enumerate() {
                    use std::os::fd::AsFd as _;
                    params.add(plane.fd.as_fd(), i as u32, plane.offset, plane.stride, (b.modifier >> 32) as u32, b.modifier as u32);
                }
                let release = crate::platform::linux::wayland::ExternalRelease { id: b.id, released: b.released.clone() };
                let buffer = params.create_immed(b.width as i32, b.height as i32, b.fourcc, zwp_linux_buffer_params_v1::Flags::empty(), &globals.qh, release);
                params.destroy();
                if self.imported.len() >= EXTERNAL_KEEP {
                    let (.., old) = self.imported.remove(0);
                    old.destroy();
                }
                self.imported.push((b.id, b.width, b.height, buffer.clone()));
                buffer
            }
        };
        self.surface.attach(Some(&buffer), 0, 0);
        self.surface.damage_buffer(0, 0, i32::MAX, i32::MAX);
        self.surface.commit();
        self.attached = true;
    }

    fn hide(&mut self) {
        // A synchronized attachment may still be waiting for the parent
        // to draw. Commit the detach independently so even a skipped
        // parent frame lets the compositor return the old buffer.
        if self.frames.has_attachment() {
            self.sub.set_desync();
        }
        self.frames.hide();
        if self.place.take().is_some() || self.attached {
            self.surface.attach(None, 0, 0);
            self.surface.commit();
            self.attached = false;
        }
    }

    fn destroy(mut self) {
        if self.frames.has_attachment() {
            self.hide();
        }
        for (.., buffer) in self.imported {
            buffer.destroy();
        }
        self.viewport.destroy();
        self.sub.destroy();
        self.surface.destroy();
        // (Its buffers' releases won't come now.)
        if let Some(b) = self.shown {
            (b.released)(b.id);
        }
    }
}

#[derive(Clone)]
pub struct WaylandWindowStatePtr {
    state: Rc<RefCell<WaylandWindowState>>,
    callbacks: Rc<RefCell<Callbacks>>,
    frames: Rc<FrameLoop>,
}

/// Olo: a window draws only when something changed. While it animates,
/// each frame asks the compositor for the next (a frame callback, sent
/// with the commit that shows it); when a frame has nothing to draw,
/// nothing is committed and no callback comes, so an idle window costs
/// nothing. Something changing while idle draws at once (on the event
/// loop's next turn); while a committed callback is on its way, it waits
/// for that instead, so frames stay paced by the display.
struct FrameLoop {
    callback: Cell<FrameCallback>,
    /// A draw is queued on the event loop.
    queued: Cell<bool>,
    /// A configure was acknowledged: commit even if nothing is drawn.
    /// (Or the stage asked for the next frame's callback, drawing
    /// nothing: `want_frame`.)
    needs_commit: Cell<bool>,
    /// Olo: the frame being drawn is the compositor's: its callback came
    /// (`RequestFrameOptions::started`).
    called: Cell<bool>,
    /// Olo: a frame was ever drawn (the surface has a buffer: until then
    /// it isn't shown, and a commit gets no frame callback).
    drawn: Cell<bool>,
    /// Olo: the window was given a size whose frame isn't drawn yet (the
    /// looper's layout for it is on its way). What was acknowledged is
    /// not committed without that frame: the viewport's new size with
    /// the buffer before it is that buffer stretched to the size, for as
    /// long as the frame takes. A size that came just before a frame's
    /// callback always did so; app_server's glide sends each of its
    /// sizes then, and every step of one showed the window's old
    /// picture stretched (2026-11-20). A tile's or a zoom's size did for
    /// a frame.
    size_undrawn: Cell<bool>,
    /// When the frame last committed (a callback that never comes, as
    /// for a hidden window, holds changes back for a second at most).
    committed_at: Cell<std::time::Instant>,
    /// Draw everything again (the text is to be drawn another way).
    force: Cell<bool>,
    /// How text is drawn, for the display the window is on, and the
    /// generation of the person's choices it was chosen with.
    text_rendering: Cell<crate::TextRendering>,
    text_generation: Cell<u64>,
    handle: LoopHandle<'static, WaylandClientStatePtr>,
    /// Wakes the loop for the frame queued: the display thread's tasks
    /// run in idle callbacks, and calloop doesn't wake for an idle
    /// queued from one (a task's `refresh`), so without it the frame
    /// would wait for the next input.
    signal: calloop::LoopSignal,
    /// A wheel's notches being eased in.
    wheel: RefCell<Option<WheelEase>>,
    /// The step just handed out is with a looper: what's left isn't
    /// dropped for nothing drawn in this frame (`hold_wheel`).
    wheel_held: Cell<bool>,
    /// A frame was kept back and is to be drawn in a moment whatever
    /// happens (`frame_after`): its timer, taken away if one is drawn
    /// first (so a frame kept back and drawn half a millisecond later,
    /// as most are, wakes nothing).
    frame_after: Cell<Option<(calloop::RegistrationToken, std::time::Instant)>>,
    // Input and resize holds can replace frame_after independently.
    retry: FrameRetry,
    retry_timer: Cell<Option<(calloop::RegistrationToken, std::time::Instant)>>,
    /// Olo: when a frame was last drawn, and whether the timer that
    /// lets a rested window's swapchain go is set (`rest_later`).
    drawn_at: Cell<std::time::Instant>,
    resting_timer: Cell<bool>,
    /// Olo: the pointer is in the window.
    hovered: Cell<bool>,
    /// Olo: the window is gone (its surface destroyed): a frame queued
    /// before draws nothing.
    closed: Cell<bool>,
    /// A frame is being drawn, and something asked for another meanwhile
    /// (an animation's next frame): it comes with the display's next
    /// callback if this one commits, else at once.
    in_frame: Cell<bool>,
    wanted: Cell<bool>,
}

/// What is left to scroll of a wheel's notches, and where.
struct WheelEase {
    left: Point<f32>,
    position: Point<Pixels>,
    modifiers: Modifiers,
    /// When the last step was.
    last: Option<std::time::Instant>,
}

/// The time a wheel's notch takes to ease most of the way in: 90% in a
/// tenth of a second, as the egui kit's.
const WHEEL_EASE: f64 = 0.1 / std::f64::consts::LN_10;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum FrameCallback {
    None,
    /// Asked for, but not committed yet: comes after the next commit.
    Asked,
    /// Committed: comes when the compositor shows the frame.
    Committed,
}

impl WaylandWindowState {
    /// Olo: external picture `key`, its subsurface made the first time;
    /// false if the compositor can't show one.
    fn make_external(&mut self, key: u64) -> bool {
        if self.externals.contains_key(&key) {
            return true;
        }
        let g = &self.globals;
        let (Some(subcompositor), Some(viewporter)) = (&g.subcompositor, &g.viewporter) else {
            return false;
        };
        let surface = g.compositor.create_surface(&g.qh, ());
        let sub = subcompositor.get_subsurface(&surface, &self.surface, &g.qh, ());
        sub.set_desync();
        let viewport = viewporter.get_viewport(&surface, &g.qh, ());
        let region = g.compositor.create_region(&g.qh, ());
        surface.set_input_region(Some(&region));
        region.destroy();
        self.externals.insert(key, External { surface, sub, viewport, place: None, imported: Vec::new(), shown: None, frames: frames::Frames::default(), attached: false });
        true
    }

    pub(crate) fn new(
        handle: WindowId,
        surface: wl_surface::WlSurface,
        xdg_surface: Option<xdg_surface::XdgSurface>,
        layer_surface: Option<zwlr_layer_surface_v1::ZwlrLayerSurfaceV1>,
        toplevel: Option<xdg_toplevel::XdgToplevel>,
        popup: Option<xdg_popup::XdgPopup>,
        decoration: Option<zxdg_toplevel_decoration_v1::ZxdgToplevelDecorationV1>,
        viewport: Option<wp_viewport::WpViewport>,
        client: WaylandClientStatePtr,
        globals: Globals,
        gpu_context: &BladeContext,
        options: WindowParams,
        scale: Option<f32>,
    ) -> anyhow::Result<Self> {
        let renderer = {
            let raw_window = RawWindow { window: surface.id().as_ptr().cast::<c_void>(), display: surface.backend().upgrade().unwrap().display_ptr().cast::<c_void>() };
            // Olo: made at the size and transparency it will be drawn at
            // (its device size, once the scale is known; opaque as
            // `update_window` will have it, menus too): a swapchain made
            // again costs ~3 ms, and with another alpha its pipelines too,
            // ~10 ms more, each window opened.
            let device = options.bounds.size.to_device_pixels(scale.unwrap_or(1.0));
            let opaque = options.decorations == WindowDecorations::Server && options.background == WindowBackgroundAppearance::Opaque;
            let config = BladeSurfaceConfig { size: gpu::Extent { width: device.width.0 as u32, height: device.height.0 as u32, depth: 1 }, transparent: !opaque };
            BladeRenderer::new(gpu_context, &raw_window, config)?
        };

        Ok(Self {
            xdg_surface,
            layer_surface,
            layer_shell: options.layer_shell.clone(),
            lock_surface: None,
            lock_output: None,
            acknowledged_first_configure: false,
            surface,
            decoration,
            // (Kept as it's given to the toplevel: `activate` asks for
            // its token by it, and does nothing without. Left unset, no
            // window of a kit app ever came forward when asked to.)
            app_id: options.app_id.clone(),
            blur: None,
            inhibitor: None,
            fractional_scale: None,
            dialog: None,
            imported: None,
            exported: None,
            sights: Vec::new(),
            toplevel,
            popup,
            popup_of: None,
            popup_kind: None,
            popup_placed: Size::default(),
            grabbing: false,
            fixed_size: !options.is_resizable,
            viewport,
            globals,
            outputs: FxHashMap::default(),
            display: None,
            may_open_on: Vec::new(),
            renderer,
            bounds: options.bounds,
            scale: 1.0,
            ime_area: None,
            text_purpose: None,
            ime_surrounding: None,
            decorations: WindowDecorations::Client,
            background_appearance: WindowBackgroundAppearance::Opaque,
            fullscreen: false,
            maximized: false,
            tiling: Tiling::default(),
            window_bounds: options.bounds,
            in_progress_configure: None,
            resize_throttle: false,
            throttled_configure: None,
            resizing: false,
            suspended: false,
            viewport_source: None,
            client,
            handle,
            active: false,
            in_progress_window_controls: None,
            window_controls: WindowControls::default(),
            client_inset: None,
            externals: FxHashMap::default(),
            externals_synced: Vec::new(),
        })
    }

    /// How its text is drawn: for the display it's on, or before it's on
    /// one (its first frame), as all those it may open on would (else as
    /// by default).
    fn text_rendering(&self) -> crate::TextRendering {
        // LCD coverage needs what's under the text to be what shows (a
        // window's frame is app_server's, once it has said so).
        let opaque = self.background_appearance == WindowBackgroundAppearance::Opaque && (self.decorations == WindowDecorations::Server || (self.display.is_none() && self.decoration.is_some()));
        let lcd_possible = opaque && self.renderer.supports_subpixel_text();
        if let Some((_, output)) = self.display.as_ref() {
            return output.text_rendering(lcd_possible);
        }
        let mut each = self.may_open_on.iter().map(|(_, output)| output.text_rendering(lcd_possible));
        match each.next() {
            Some(first) if each.all(|r| r == first) => first,
            _ => crate::TextRendering::default(),
        }
    }

    pub fn primary_output_scale(&mut self) -> i32 {
        let mut scale = 1;
        // (The display it's on stays its own only while it's still on it:
        // one it has left is no longer its display, whatever its scale.
        // Kept, a window moved between two displays of one scale went on
        // fitting the one it had left: Astra's review, 2026-11-28.)
        let mut current_output = self.display.take().filter(|(id, _)| self.outputs.contains_key(id));
        for (id, output) in self.outputs.iter() {
            if let Some((_, output_data)) = &current_output {
                if output.scale > output_data.scale {
                    current_output = Some((id.clone(), output.clone()));
                }
            } else {
                current_output = Some((id.clone(), output.clone()));
            }
            scale = scale.max(output.scale);
        }
        self.display = current_output;
        scale
    }

    pub fn inset(&self) -> Pixels {
        match self.decorations {
            WindowDecorations::Server => px(0.0),
            WindowDecorations::Client => self.client_inset.unwrap_or(px(0.0)),
        }
    }
}

pub(crate) struct WaylandWindow(pub WaylandWindowStatePtr);

struct WeakWindowPtr {
    state: std::rc::Weak<RefCell<WaylandWindowState>>,
    callbacks: std::rc::Weak<RefCell<Callbacks>>,
    frames: std::rc::Weak<FrameLoop>,
}

impl WeakWindowPtr {
    fn upgrade(&self) -> Option<WaylandWindowStatePtr> {
        Some(WaylandWindowStatePtr { state: self.state.upgrade()?, callbacks: self.callbacks.upgrade()?, frames: self.frames.upgrade()? })
    }
}
/// What an input method did to the text being typed.
#[derive(Clone, Debug)]
pub enum ImeInput {
    /// Text to put in (in place of any being composed).
    InsertText(String),
    /// The text being composed, so far.
    SetMarkedText(String),
    /// What was being composed stays as it is.
    UnmarkText,
    /// What was being composed goes.
    DeleteText,
    /// `text` takes the place of `before` bytes before the caret and
    /// `after` after it (`delete_surrounding_text`, and what was committed
    /// with it).
    ReplaceSurrounding { before: usize, after: usize, text: String, context: std::sync::Weak<crate::ImeSurrounding> },
}

impl Drop for WaylandWindow {
    fn drop(&mut self) {
        self.0.frames.closed.set(true);
        self.0.reset_retry();
        // Olo: what the window's callbacks hold (its views, through
        // the kit's handlers and an app's close-from-its-tab) goes with it,
        // not once the task below runs: nothing may come after that to
        // release them (a dialog's view, answering no as it goes, didn't
        // until the next event). The close callback that task runs stays.
        if let Ok(mut callbacks) = self.0.callbacks.try_borrow_mut() {
            let close = callbacks.close.take();
            *callbacks = Callbacks { close, ..Callbacks::default() };
        }
        let mut state = self.0.state.borrow_mut();
        let surface_id = state.surface.id();
        let client = state.client.clone();

        for (_, external) in state.externals.drain() {
            external.destroy();
        }
        state.renderer.destroy();
        if let Some(decoration) = &state.decoration {
            decoration.destroy();
        }
        if let Some(dialog) = state.dialog.take() {
            dialog.destroy();
        }
        if let Some(imported) = state.imported.take() {
            imported.destroy();
        }
        if let Some((exported, _)) = state.exported.take() {
            exported.destroy();
        }
        // Olo: its sight watches end before its surface goes (app_server
        // then sends them nothing): each told it ended, once the state
        // is free.
        let sights: Vec<OloSurfaceSightV1> = state.sights.drain(..).map(|(_, sight)| sight).collect();
        for sight in &sights {
            sight.destroy();
        }
        if let Some(scale) = state.fractional_scale.take() {
            scale.destroy();
        }
        if let Some(inhibitor) = state.inhibitor.take() {
            inhibitor.destroy();
        }
        if let Some(blur) = &state.blur {
            blur.release();
        }
        if let Some(toplevel) = &state.toplevel {
            toplevel.destroy();
        }
        if let Some(popup) = &state.popup {
            // Olo: a submenu still open over it goes first: destroying a
            // popup that isn't the topmost one is a protocol error, which
            // ends the program's connection (Deskbar, deaf to clicks after
            // closing a menu whose submenu was open, 2026-11-01).
            if let Some(xdg_surface) = &state.xdg_surface {
                client.withdraw_popups_over(xdg_surface);
            }
            popup.destroy();
        }
        if let Some(viewport) = &state.viewport {
            viewport.destroy();
        }
        if let Some(xdg_surface) = &state.xdg_surface {
            xdg_surface.destroy();
        }
        if let Some(layer_surface) = &state.layer_surface {
            layer_surface.destroy();
        }
        if let Some(lock_surface) = &state.lock_surface {
            lock_surface.destroy();
        }
        state.surface.destroy();
        drop(state);
        for sight in sights {
            if let Some(f) = sight.data::<crate::sight::SightCallback>() {
                f(crate::SightEvent::Ended(crate::SightEnd::SurfaceGone));
            }
        }
        let state = self.0.state.borrow();

        let state_ptr = self.0.clone();
        state
            .globals
            .executor
            .spawn(async move {
                state_ptr.close();
                client.forget_export(&surface_id);
                client.drop_window(&surface_id)
            })
            .detach();
        drop(state);
    }
}

impl WaylandWindow {
    fn borrow(&self) -> Ref<'_, WaylandWindowState> {
        self.0.state.borrow()
    }

    fn borrow_mut(&self) -> RefMut<'_, WaylandWindowState> {
        self.0.state.borrow_mut()
    }

    pub fn new(
        handle: WindowId,
        globals: Globals,
        gpu_context: &BladeContext,
        client: WaylandClientStatePtr,
        params: WindowParams,
        appearance: WindowAppearance,
        parent: Option<XdgToplevel>,
        loop_handle: LoopHandle<'static, WaylandClientStatePtr>,
        signal: calloop::LoopSignal,
        popup_parent: Option<(PopupParent, u32)>,
        layer_output: Option<wl_output::WlOutput>,
        session_lock: Option<(ext_session_lock_v1::ExtSessionLockV1, wl_output::WlOutput)>,
        (scale, displays): (Option<f32>, Vec<(ObjectId, Output)>),
    ) -> anyhow::Result<(Self, ObjectId)> {
        let surface = globals.compositor.create_surface(&globals.qh, ());
        // Olo: a lock surface covers its output while the session is
        // locked; the compositor sizes it.
        if let Some((lock, output)) = session_lock {
            let lock_surface = lock.get_lock_surface(&surface, &output, &globals.qh, surface.id());
            let made = Self::finish(handle, globals, gpu_context, client, params, appearance, loop_handle, signal, surface, None, None, None, None, (scale, displays))?;
            let mut state = made.0.0.state.borrow_mut();
            state.lock_surface = Some(lock_surface);
            state.lock_output = Some(output.id());
            drop(state);
            return Ok(made);
        }
        // Olo: a layer surface (Deskbar, the desktop, notifications, an
        // overlay) has no xdg surface.
        if params.kind == WindowKind::LayerShell {
            let options = params.layer_shell.clone().context("a layer surface without its options")?;
            let shell = globals.layer_shell.as_ref().context("the compositor has no layer shell")?;
            let layer = shell.get_layer_surface(
                &surface,
                layer_output.as_ref(),
                match options.layer {
                    crate::LayerShellLayer::Background => zwlr_layer_shell_v1::Layer::Background,
                    crate::LayerShellLayer::Bottom => zwlr_layer_shell_v1::Layer::Bottom,
                    crate::LayerShellLayer::Top => zwlr_layer_shell_v1::Layer::Top,
                    crate::LayerShellLayer::Overlay => zwlr_layer_shell_v1::Layer::Overlay,
                },
                options.namespace.clone(),
                &globals.qh,
                surface.id(),
            );
            place_layer(&layer, &options, params.bounds.size);
            layer.set_keyboard_interactivity(layer_keyboard(&layer, options.keyboard));
            return Self::finish(handle, globals, gpu_context, client, params, appearance, loop_handle, signal, surface, None, Some(layer), None, None, (scale, displays));
        }
        let xdg_surface = globals.wm_base.get_xdg_surface(&surface, &globals.qh, surface.id());
        let mut dialog_object = None;
        let mut imported = None;
        let popup_of = match &popup_parent {
            Some((PopupParent::Xdg(parent), _)) => Some(parent.clone()),
            _ => None,
        };
        let (toplevel, popup) = match (params.kind, popup_parent) {
            (kind @ (WindowKind::Popup { .. } | WindowKind::Tip { .. }), Some((parent_surface, serial))) => {
                // Menus take the keyboard. A tip may take clicks, but typing
                // still belongs to the field that opened it.
                let positioner = popup_positioner(&globals, &kind, params.bounds.size);
                let popup = match &parent_surface {
                    PopupParent::Xdg(parent) => xdg_surface.get_popup(Some(parent), &positioner, &globals.qh, surface.id()),
                    // Over a layer surface (Deskbar's menus): made
                    // without a parent, then given to it.
                    PopupParent::Layer(parent) => {
                        let popup = xdg_surface.get_popup(None, &positioner, &globals.qh, surface.id());
                        parent.get_popup(&popup);
                        popup
                    }
                };
                positioner.destroy();
                match kind {
                    WindowKind::Popup { .. } => popup.grab(&globals.seat, serial),
                    WindowKind::Tip { takes_pointer: false, .. } => {
                        let region = globals.compositor.create_region(&globals.qh, ());
                        surface.set_input_region(Some(&region));
                        region.destroy();
                    }
                    _ => {}
                }
                (None, Some(popup))
            }
            _ => {
                let toplevel = xdg_surface.get_toplevel(&globals.qh, surface.id());
                // Olo: over another program's window (by the handle it
                // exported: a portal's dialog over the app asking), or
                // over ours.
                if let (Some(handle), Some(importer)) = (params.foreign_parent.as_deref().filter(|h| !h.is_empty()), &globals.xdg_importer) {
                    let i = importer.import_toplevel(handle.to_owned(), &globals.qh, ());
                    i.set_parent_of(&surface);
                    imported = Some(i);
                } else if params.kind == WindowKind::Floating || params.dialog.is_some() {
                    toplevel.set_parent(parent.as_ref());
                }
                if let Some(size) = params.window_min_size {
                    toplevel.set_min_size(size.width.0 as i32, size.height.0 as i32);
                }
                if let Some(size) = params.window_max_size {
                    toplevel.set_max_size(size.width.0 as i32, size.height.0 as i32);
                }
                // Olo: a window of fixed size (an alert) is never resized.
                if !params.is_resizable {
                    let (w, h) = (params.bounds.size.width.0 as i32, params.bounds.size.height.0 as i32);
                    toplevel.set_min_size(w, h);
                    toplevel.set_max_size(w, h);
                }
                // Olo: a dialog, never a tab; an alert, modal.
                if let (Some(dialog), Some(wm)) = (params.dialog, &globals.wm_dialog) {
                    let d = wm.get_xdg_dialog(&toplevel, &globals.qh, ());
                    if dialog == crate::Dialog::Modal {
                        d.set_modal();
                    }
                    dialog_object = Some(d);
                }
                if let (Some(tags), Some(tag)) = (&globals.toplevel_tags, &params.toplevel_tag) {
                    tags.set_toplevel_tag(&toplevel, tag.clone());
                }
                // Olo: whose window it is, and its title, with the first
                // commit (just below), not after it: app_server knows a
                // window coming back from a restart by them, and claims
                // its place (its tile) at that commit.
                if let Some(app_id) = &params.app_id {
                    toplevel.set_app_id(app_id.clone());
                }
                if let Some(title) = params.titlebar.as_ref().and_then(|t| t.title.as_ref()) {
                    toplevel.set_title(title.to_string());
                }
                (Some(toplevel), None)
            }
        };

        let grabbing = popup.is_some() && matches!(params.kind, WindowKind::Popup { .. });
        let popup_kind = popup.is_some().then_some(params.kind);
        let made = Self::finish(handle, globals, gpu_context, client, params, appearance, loop_handle, signal, surface, Some(xdg_surface), None, toplevel, popup, (scale, displays))?;
        let mut state = made.0.0.state.borrow_mut();
        state.dialog = dialog_object;
        state.imported = imported;
        state.popup_of = popup_of;
        state.popup_kind = popup_kind;
        state.popup_placed = state.bounds.size;
        state.grabbing = grabbing;
        drop(state);
        Ok(made)
    }

    /// The rest of making a window, whatever its role.
    #[allow(clippy::too_many_arguments)]
    fn finish(
        handle: WindowId,
        globals: Globals,
        gpu_context: &BladeContext,
        client: WaylandClientStatePtr,
        params: WindowParams,
        _appearance: WindowAppearance,
        loop_handle: LoopHandle<'static, WaylandClientStatePtr>,
        signal: calloop::LoopSignal,
        surface: wl_surface::WlSurface,
        xdg_surface: Option<xdg_surface::XdgSurface>,
        layer_surface: Option<zwlr_layer_surface_v1::ZwlrLayerSurfaceV1>,
        toplevel: Option<xdg_toplevel::XdgToplevel>,
        popup: Option<xdg_popup::XdgPopup>,
        (scale, displays): (Option<f32>, Vec<(ObjectId, Output)>),
    ) -> anyhow::Result<(Self, ObjectId)> {
        let lock_surface = params.kind == WindowKind::SessionLock;
        // Olo: the scale it's drawn at (a popup's, its window's), asked
        // before its first frame (else drawn at 1 first and again when the
        // scale came: 6–8 ms wasted opening a window, glyphs drawn for no
        // scale it's on), and its renderer made at it.
        let probe = match scale {
            Some(_) => None,
            None => globals.fractional_scale_manager.as_ref().and_then(|manager| ScaleProbe::ask(manager, &surface)),
        };

        // Attempt to set up window decorations based on the requested configuration
        let decoration =
            toplevel.as_ref().and_then(|toplevel| globals.decoration_manager.as_ref().map(|decoration_manager| decoration_manager.get_toplevel_decoration(toplevel, &globals.qh, surface.id())));

        let viewport = globals.viewporter.as_ref().map(|viewporter| viewporter.get_viewport(&surface, &globals.qh, ()));

        // Kick things off, before the GPU work of the renderer, so the
        // compositor's first configure is on its way meanwhile (a lock
        // surface is configured without it, and mustn't commit before
        // acknowledging that).
        if !lock_surface {
            surface.commit();
            if let Some(backend) = surface.backend().upgrade() {
                let _ = backend.flush();
            }
        }

        // (The probe's answer is a roundtrip, 0.1–0.2 ms: had first, the
        // renderer is made at the scale.)
        let scale = scale.or_else(|| probe.and_then(ScaleProbe::answer));
        let mut state = WaylandWindowState::new(handle, surface.clone(), xdg_surface, layer_surface, toplevel, popup, decoration, viewport, client, globals, gpu_context, params, scale)?;
        // (wl_output's scales are whole: a 1.5× display's is 2.)
        let at_scale = |(_, output): &(ObjectId, Output)| scale.is_none_or(|scale| output.scale == scale.ceil() as i32);
        state.may_open_on = if displays.iter().any(at_scale) { displays.into_iter().filter(at_scale).collect() } else { displays };
        let text_rendering = state.text_rendering();
        if let Some(fractional_scale_manager) = state.globals.fractional_scale_manager.as_ref() {
            state.fractional_scale = Some(fractional_scale_manager.get_fractional_scale(&surface, &state.globals.qh, surface.id()));
        }
        let this = Self(WaylandWindowStatePtr {
            state: Rc::new(RefCell::new(state)),
            callbacks: Rc::new(RefCell::new(Callbacks::default())),
            frames: Rc::new(FrameLoop {
                callback: Cell::new(FrameCallback::None),
                queued: Cell::new(false),
                needs_commit: Cell::new(false),
                called: Cell::new(false),
                drawn: Cell::new(false),
                size_undrawn: Cell::new(false),
                committed_at: Cell::new(std::time::Instant::now()),
                force: Cell::new(false),
                text_rendering: Cell::new(text_rendering),
                text_generation: Cell::new(0),
                handle: loop_handle,
                signal,
                wheel: RefCell::new(None),
                wheel_held: Cell::new(false),
                frame_after: Cell::new(None),
                retry: FrameRetry::default(),
                retry_timer: Cell::new(None),
                drawn_at: Cell::new(std::time::Instant::now()),
                resting_timer: Cell::new(false),
                hovered: Cell::new(false),
                closed: Cell::new(false),
                in_frame: Cell::new(false),
                wanted: Cell::new(false),
            }),
        });

        // (As any change of scale: its buffers and viewport for it.)
        if let Some(scale) = scale {
            this.0.rescale(scale);
        }
        Ok((this, surface.id()))
    }
}

/// How a window is held: full screen, maximized, its tiled edges.
type Held = (bool, bool, Tiling);

/// The held state a configure saying `said` leaves, from `before`, and
/// whether the looper is to be told it changed: none while the configure
/// waits for the next frame (`throttled`: a resize by hand's, done then),
/// so it's told then, against the state as it was. (Taken at once, the
/// configure done later found nothing changed, and a tile's edges taken
/// at the same size during a resize were never told: Astra's review,
/// 2026-11-29.)
fn held_after(before: Held, said: Held, throttled: bool) -> (Held, bool) {
    if throttled { (before, false) } else { (said, said != before) }
}

impl WaylandWindowStatePtr {
    /// Olo: the compositor gave the handle it's exported as.
    pub fn exported_as(&self, handle: String) {
        if let Some((_, h)) = self.state.borrow_mut().exported.as_mut() {
            *h = Some(handle);
        }
    }

    pub fn handle(&self) -> WindowId {
        self.state.borrow().handle
    }

    pub fn surface(&self) -> wl_surface::WlSurface {
        self.state.borrow().surface.clone()
    }

    pub fn toplevel(&self) -> Option<xdg_toplevel::XdgToplevel> {
        self.state.borrow().toplevel.clone()
    }

    /// Olo: the scale it's drawn at and the display it's on (if it's on
    /// one yet): a popup's over it.
    pub fn scale_and_display(&self) -> (f32, Option<(ObjectId, Output)>) {
        let state = self.state.borrow();
        (state.scale, state.display.clone())
    }

    /// Olo: whether this is a popup open over `parent`'s surface.
    pub fn is_popup_over(&self, parent: &xdg_surface::XdgSurface) -> bool {
        // (The window going holds its own state: not over itself.)
        let Ok(state) = self.state.try_borrow() else {
            return false;
        };
        state.popup.is_some() && state.popup_of.as_ref() == Some(parent)
    }

    /// Olo: its popup role taken down now (and those over it first), its
    /// window going later: a popup it opened over is going.
    pub fn withdraw_popup(&self, client: &WaylandClientStatePtr) {
        let Ok(state) = self.state.try_borrow() else {
            return;
        };
        let (xdg, popup) = (state.xdg_surface.clone(), state.popup.clone());
        drop(state);
        if let Some(xdg) = &xdg {
            client.withdraw_popups_over(xdg);
        }
        if let Some(popup) = popup {
            // (Destroyed again with its window: nothing, once dead.)
            popup.destroy();
        }
    }

    /// Olo: its xdg surface (a window's or a popup's), and the popup it
    /// opened over, if it is one.
    pub fn xdg_surface(&self) -> Option<xdg_surface::XdgSurface> {
        self.state.try_borrow().ok()?.xdg_surface.clone()
    }

    pub fn popup_of(&self) -> Option<xdg_surface::XdgSurface> {
        self.state.try_borrow().ok()?.popup_of.clone()
    }

    /// Olo: a menu showing (a grabbing popup not yet taken down).
    pub fn is_grabbing_popup(&self) -> bool {
        self.state.try_borrow().is_ok_and(|s| s.grabbing && s.popup.as_ref().is_some_and(|p| p.is_alive()))
    }

    /// What a popup opens over, on this window.
    pub fn popup_parent(&self) -> Option<PopupParent> {
        let state = self.state.borrow();
        match (&state.xdg_surface, &state.layer_surface) {
            (Some(x), _) => Some(PopupParent::Xdg(x.clone())),
            (None, Some(l)) => Some(PopupParent::Layer(l.clone())),
            _ => None,
        }
    }

    /// Olo: a lock surface's size (its output's), to acknowledge and draw.
    /// Olo: the output this lock surface covers, if it is one.
    pub fn lock_output(&self) -> Option<ObjectId> {
        self.state.borrow().lock_output.clone()
    }

    pub fn handle_lock_surface_event(&self, event: ext_session_lock_surface_v1::Event) {
        if let ext_session_lock_surface_v1::Event::Configure { serial, width, height } = event {
            let to = size(px(width as f32), px(height as f32));
            if width > 0 && height > 0 && (to != self.state.borrow().bounds.size || !self.state.borrow().acknowledged_first_configure) {
                self.resize(to);
            }
            let mut state = self.state.borrow_mut();
            if let Some(lock_surface) = &state.lock_surface {
                lock_surface.ack_configure(serial);
            }
            let first = !state.acknowledged_first_configure;
            state.acknowledged_first_configure = true;
            drop(state);
            self.reset_retry();
            self.frames.needs_commit.set(true);
            if first {
                self.frame();
            } else {
                self.draw_soon();
            }
        }
    }

    /// Olo: a layer surface's events: its size (0 along an axis it
    /// stretches across: the output's, ours to keep otherwise), or that
    /// it was closed (its output went): it closes.
    pub fn handle_layer_surface_event(&self, event: zwlr_layer_surface_v1::Event) -> bool {
        match event {
            zwlr_layer_surface_v1::Event::Configure { serial, width, height } => {
                let now = self.state.borrow().bounds.size;
                let to = size(if width > 0 { px(width as f32) } else { now.width }, if height > 0 { px(height as f32) } else { now.height });
                if to != now || !self.state.borrow().acknowledged_first_configure {
                    self.resize(to);
                }
                let mut state = self.state.borrow_mut();
                if let Some(layer) = &state.layer_surface {
                    layer.ack_configure(serial);
                }
                let first = !state.acknowledged_first_configure;
                state.acknowledged_first_configure = true;
                drop(state);
                self.reset_retry();
                self.frames.needs_commit.set(true);
                if first {
                    self.frame();
                } else {
                    self.draw_soon();
                }
                false
            }
            zwlr_layer_surface_v1::Event::Closed => true,
            _ => false,
        }
    }

    /// Olo: a popup's events: where the compositor put it, or that it was
    /// dismissed (a click outside): it closes.
    pub fn handle_popup_event(&self, event: xdg_popup::Event) -> bool {
        match event {
            xdg_popup::Event::Configure { width, height, .. } => {
                if width > 0 && height > 0 {
                    let mut state = self.state.borrow_mut();
                    state.in_progress_configure =
                        Some(InProgressConfigure { size: Some(size(px(width as f32), px(height as f32))), fullscreen: false, maximized: false, resizing: false, tiling: Tiling::default(), suspended: false });
                }
                false
            }
            xdg_popup::Event::PopupDone => true,
            _ => false,
        }
    }

    pub fn ptr_eq(&self, other: &Self) -> bool {
        Rc::ptr_eq(&self.state, &other.state)
    }

    /// The compositor's frame callback came: the last frame is showing.
    pub fn frame_done(&self) {
        self.frames.callback.set(FrameCallback::None);
        self.frames.called.set(true);
        self.frame();
    }

    /// Draws a frame if anything changed (and asks for the next).
    pub fn frame(&self) {
        let frames = &self.frames;
        // Nothing may be attached before the surface's first configure is
        // acknowledged (a protocol error that ends the program): a scale
        // the compositor sends a new surface first asks for a frame too
        // early. That configure draws it.
        if frames.closed.get() || !self.state.borrow().acknowledged_first_configure {
            frames.queued.set(false);
            return;
        }
        // (Still queued while the wheel's step goes in: what it changes
        // is drawn by this frame, not one more.)
        frames.queued.set(true);
        let mut state = self.state.borrow_mut();
        if frames.callback.get() == FrameCallback::None {
            state.surface.frame(&state.globals.qh, state.surface.id());
            frames.callback.set(FrameCallback::Asked);
        }
        state.resize_throttle = false;
        let throttled = state.throttled_configure.take();
        drop(state);
        // (A resize by hand's configure that waited for this frame: done
        // now, and drawn by it.)
        // (Not if a newer one is on its way: it says all this one did.)
        if let Some((serial, configure)) = throttled {
            let newer = self.state.borrow().in_progress_configure.is_some();
            if !newer {
                self.state.borrow_mut().in_progress_configure = Some(configure);
                self.handle_xdg_surface_event(xdg_surface::Event::Configure { serial });
            }
        }
        let wheel = self.wheel_step();
        if let Some(step) = wheel.clone() {
            self.handle_input(PlatformInput::ScrollWheel(step));
        }
        frames.queued.set(false);

        let mut cb = self.callbacks.borrow_mut();
        let options = RequestFrameOptions { force_render: frames.force.take(), started: frames.called.take() };
        frames.in_frame.set(true);
        let drew = match cb.request_frame.as_mut() {
            Some(fun) => fun(options),
            None => false,
        };
        frames.in_frame.set(false);
        drop(cb);
        log::trace!(target: "olo_frames", "frame: drew {drew}, callback {:?}", frames.callback.get());
        if drew {
            if let Some(timer) = frames.frame_after.take() {
                cancel_timer(&frames.handle, timer);
            }
        }
        if wheel.is_some() && !drew && !frames.wheel_held.take() {
            // Nothing moved (an edge): the rest goes.
            frames.wheel.take();
        }
        if drew {
            frames.size_undrawn.set(false);
        }
        // (A size acknowledged and not drawn yet — or the surface's very
        // first configure before any buffer has ever been attached — is
        // committed by the frame that draws it, never by a bufferless commit.
        // Committing ack_configure + set_window_geometry with no buffer
        // attached violates xdg-shell: Mutter warns of invalid window geometry
        // and treats the later first buffer as unacknowledged.)
        let held = !drew && (frames.retry.pending() || frames.size_undrawn.get() || !frames.drawn.get());
        if !drew && !held && frames.needs_commit.get() {
            self.state.borrow().surface.commit();
        }
        if drew || (frames.needs_commit.get() && !held) {
            frames.needs_commit.set(false);
            // (A surface not shown yet (its first frame skipped, to be
            // drawn at another size) gets no callback for a commit
            // without a buffer: the next frame isn't held for one.)
            if drew || frames.drawn.get() {
                frames.callback.set(FrameCallback::Committed);
                frames.committed_at.set(std::time::Instant::now());
            }
        }
        // Another frame asked for while drawing this one: with the next
        // callback (paced by the display) if this one committed, else now.
        if frames.wanted.take() {
            self.schedule_frame();
        }
    }

    /// Olo: a wheel's notches (`delta`, in points) to ease in over the
    /// frames to come, scrolling what is at `position`.
    pub fn add_wheel(&self, delta: Point<f32>, position: Point<Pixels>, modifiers: Modifiers) {
        let mut wheel = self.frames.wheel.borrow_mut();
        // (What a looper never drew the rest of is long done with.)
        if wheel.as_ref().is_some_and(|w| w.last.is_some_and(|t| t.elapsed() > std::time::Duration::from_millis(150))) {
            *wheel = None;
        }
        match wheel.as_mut() {
            Some(w) => {
                w.left = Point { x: w.left.x + delta.x, y: w.left.y + delta.y };
                w.position = position;
                w.modifiers = modifiers;
            }
            None => *wheel = Some(WheelEase { left: delta, position, modifiers, last: None }),
        }
        drop(wheel);
        self.schedule_frame();
    }

    /// This frame's share of the wheel's notches: what is left shrinks
    /// by the time since the last step (a frame's worth from a rest),
    /// and the last of it is under a device pixel rather than a jump.
    fn wheel_step(&self) -> Option<crate::ScrollWheelEvent> {
        let mut slot = self.frames.wheel.borrow_mut();
        let now = std::time::Instant::now();
        // (Held for a looper that drew nothing for its last step: what
        // was left of it then is no longer wanted.)
        if slot.as_ref().is_some_and(|w| w.last.is_some_and(|t| now.duration_since(t) > std::time::Duration::from_millis(150))) {
            *slot = None;
        }
        let w = slot.as_mut()?;
        let interval = self.frame_interval();
        // A step a display frame, no more. A step for a view that
        // scrolls itself goes to its looper, whose answer asks for a
        // frame at once, within the same display frame, to be drawn in:
        // that frame takes no step of its own. (It did, half a
        // millisecond's worth: that sliver's commit was what the next
        // display frame drew, so every real step showed a frame late;
        // and each sliver kept a frame back for its answer
        // (`stage::INPUT_HOLD`), whose answer asked for a frame, which
        // took a sliver: nothing was drawn until the ease ran out.)
        if w.last.is_some_and(|t| (now - t).as_secs_f64() < interval / 2.0) {
            return None;
        }
        let dt = w.last.map_or(interval, |t| (now - t).as_secs_f64().min(4.0 * interval));
        w.last = Some(now);
        let k = (1.0 - (-dt / WHEEL_EASE).exp()) as f32;
        let mut step = Point { x: w.left.x * k, y: w.left.y * k };
        // Each step a device pixel at least (or what's left): a step too
        // small to show draws nothing, and a step that draws nothing is
        // taken for an end, the rest dropped. The notches' last pixel or
        // so went so, sooner or later by the frames' timing: Terminal's
        // scrollback stopped a device pixel apart at 1×, one run in four.
        let pixel = 1.0 / self.state.borrow().scale;
        let (len, left) = (step.x.hypot(step.y), w.left.x.hypot(w.left.y));
        if len < pixel && len > 0.0 {
            let to = pixel.min(left) / len;
            step = Point { x: step.x * to, y: step.y * to };
        }
        // Less than half a device pixel would be left: no more frames
        // for moves that don't show.
        if (w.left.x - step.x).hypot(w.left.y - step.y) < pixel / 2.0 {
            step = w.left;
        }
        w.left = Point { x: w.left.x - step.x, y: w.left.y - step.y };
        log::trace!(target: "olo_frames", "wheel: step {:.2} after {:.1} ms, {:.2} left", step.y, dt * 1000.0, w.left.y);
        let event = crate::ScrollWheelEvent {
            position: w.position,
            delta: crate::ScrollDelta::Pixels(Point { x: px(step.x), y: px(step.y) }),
            modifiers: w.modifiers,
            touch_phase: crate::TouchPhase::Moved,
            kind: crate::ScrollKind::Wheel,
        };
        if w.left.x == 0.0 && w.left.y == 0.0 {
            *slot = None;
        }
        Some(event)
    }

    /// How long a frame shows on the window's display (60 Hz until it
    /// says).
    fn frame_interval(&self) -> f64 {
        let mhz = self.state.borrow().display.as_ref().map_or(0, |(_, o)| o.refresh_mhz);
        if mhz >= 10_000 { 1000.0 / f64::from(mhz) } else { 1.0 / 60.0 }
    }

    /// Something changed: draw it now if idle, else with the next frame.
    pub fn schedule_frame(&self) {
        let frames = &self.frames;
        log::trace!(target: "olo_frames", "schedule: queued {}, callback {:?}", frames.queued.get(), frames.callback.get());
        if frames.queued.get() || frames.closed.get() {
            return;
        }
        if frames.in_frame.get() {
            frames.wanted.set(true);
            return;
        }
        if frames.callback.get() == FrameCallback::Committed {
            if frames.committed_at.get().elapsed() < std::time::Duration::from_secs(1) {
                return;
            }
            frames.callback.set(FrameCallback::Asked);
        }
        frames.queued.set(true);
        let this = self.downgrade();
        frames.handle.insert_idle(move |_| {
            if let Some(this) = this.upgrade() {
                if this.frames.queued.get() {
                    this.frame();
                }
            }
        });
        frames.signal.wakeup();
    }

    /// Draw as soon as the loop is free, not waiting for the last
    /// frame's callback: what the compositor asked for (a size) is drawn
    /// and committed at once, as it waits for it, and a window that is
    /// hidden (a tab behind another) never gets that callback. (The one
    /// outstanding still comes, when it does, and asks for the next.)
    fn draw_soon(&self) {
        let frames = &self.frames;
        if frames.callback.get() == FrameCallback::Committed {
            frames.callback.set(FrameCallback::Asked);
        }
        self.schedule_frame();
    }

    fn downgrade(&self) -> WeakWindowPtr {
        WeakWindowPtr { state: Rc::downgrade(&self.state), callbacks: Rc::downgrade(&self.callbacks), frames: Rc::downgrade(&self.frames) }
    }

    pub fn handle_xdg_surface_event(&self, event: xdg_surface::Event) {
        if let xdg_surface::Event::Configure { serial } = event {
            {
                let mut state = self.state.borrow_mut();
                if let Some(window_controls) = state.in_progress_window_controls.take() {
                    state.window_controls = window_controls;

                    drop(state);
                    self.tell_appearance();
                }
            }
            // Olo: a configure that only put the window out of sight asks
            // for no frame: nothing of it shows until it is back, and the
            // configure that brings it back draws it.
            let mut out_of_sight_only = false;
            {
                let mut state = self.state.borrow_mut();

                if let Some(mut configure) = state.in_progress_configure.take() {
                    let got_unmaximized = state.maximized && !configure.maximized;
                    // (How it's held, before: told again below if it
                    // changed with no new size to tell it with.)
                    let held_before = (state.fullscreen, state.maximized, state.tiling);
                    let held_said = (configure.fullscreen, configure.maximized, configure.tiling);
                    // Olo: a resize by hand starts (the press, before
                    // anything moves): room to grow made now, so the
                    // sizes it goes through cost nothing; it ends: made
                    // to fit once the size has rested.
                    if configure.resizing != state.resizing {
                        state.resizing = configure.resizing;
                        if configure.resizing {
                            if state.viewport.is_some() {
                                let size = state.bounds.to_device_pixels(state.scale).size;
                                let room = resize_room(&state, size);
                                state.renderer.update_drawable_size_within(size, room);
                            }
                        } else {
                            drop(state);
                            self.snug_later();
                            state = self.state.borrow_mut();
                        }
                    }
                    // A parked window may never get the next frame. Apply a
                    // change of visibility now, along with the latest size.
                    let sight = configure.suspended != state.suspended;
                    let throttled = configure.resizing && state.resize_throttle && !sight;
                    let (held_now, tell_held) = held_after(held_before, held_said, throttled);
                    if throttled {
                        state.throttled_configure = Some((serial, configure));
                        return;
                    } else if configure.resizing {
                        state.resize_throttle = true;
                    }
                    (state.fullscreen, state.maximized, state.tiling) = held_now;
                    state.suspended = configure.suspended;
                    // window_bounds keeps the size to restore after zoom or fullscreen.
                    let size_before = state.bounds.size;
                    if !configure.fullscreen && !configure.maximized {
                        // (Olo: the size it was before being maximized
                        // only if the compositor leaves it to the window:
                        // app_server sends the one it is to have, a tab's
                        // group's or its tile's.)
                        configure.size = match compute_outer_size(state.inset(), configure.size, state.tiling) {
                            None if got_unmaximized => Some(state.window_bounds.size),
                            size => size,
                        };
                        if let Some(size) = configure.size {
                            state.window_bounds = Bounds { origin: Point::default(), size };
                        }
                    }
                    drop(state);
                    if let Some(size) = configure.size {
                        self.resize(size);
                    }
                    // Olo: held another way at the same size (put in a
                    // tile at the size it was given just before, the tiled
                    // states coming in a configure of their own): the
                    // looper is told, as a new size would have told it
                    // (the stage's `tell_state`, which the appearance's
                    // change runs, and says only what changed). Untold, a
                    // window fitting what it shows went on asking for its
                    // own size from its tile, and said it was resizing for
                    // good (QA's tile check, 2026-11-28).
                    // The same notification tells the view when to pause its preview.
                    if tell_held || sight {
                        self.tell_appearance();
                    }
                    out_of_sight_only = sight && configure.suspended && !tell_held && configure.size.is_none_or(|s| s == size_before);
                }
            }
            let mut state = self.state.borrow_mut();
            let Some(xdg_surface) = state.xdg_surface.clone() else {
                return;
            };
            // (Olo: a resize's configure held for the next frame came
            // before this one, which says all it did. Acknowledged after
            // this, it would go back a serial: a protocol error, and the
            // compositor ends the client. A Terminal lost its window so as
            // a fast drag of its edge ended, the configure saying it had
            // ended acknowledged before the one held.)
            state.throttled_configure = None;
            xdg_surface.ack_configure(serial);
            set_geometry(&state);

            let request_frame_callback = !state.acknowledged_first_configure;
            state.acknowledged_first_configure = true;
            let resizing = state.resizing;
            // Olo: a popup resized before this (a tip whose words changed
            // as it opened) is placed again for its size now.
            let size_now = state.bounds.size;
            let replace = request_frame_callback && state.popup_kind.is_some() && state.popup_placed != size_now;
            drop(state);
            if replace {
                self.place_popup(size_now);
            }
            // (What was acknowledged applies with the next commit: at
            // once, but a resize by hand's sizes paced by the display.)
            let pending = self.frames.retry.pending();
            self.reset_retry();
            self.frames.needs_commit.set(true);
            if request_frame_callback {
                self.frame();
            } else if resizing && !pending {
                self.schedule_frame();
            } else if !out_of_sight_only {
                self.draw_soon();
            }
        }
    }

    /// One of the displays changed (its scale, its subpixel layout, its
    /// place or size).
    pub fn output_changed(&self, id: ObjectId, output: &Output) {
        let before = self.shown_on();
        self.output_changed_inner(id, output);
        self.tell_display(before);
    }

    fn output_changed_inner(&self, id: ObjectId, output: &Output) {
        let mut state = self.state.borrow_mut();
        if let Some(known) = state.outputs.get_mut(&id) {
            *known = output.clone();
            // (The display it's drawn for is a copy: kept up too.)
            if let Some((shown, data)) = state.display.as_mut()
                && *shown == id
            {
                *data = output.clone();
            }
            state.primary_output_scale();
            drop(state);
            self.update_text_rendering();
        }
    }

    /// Chooses how the window's text is drawn, for the display it's on
    /// (the one with the highest scale, which its buffers are for), and
    /// draws it again if that changed.
    pub fn update_text_rendering(&self) {
        let rendering = self.state.borrow().text_rendering();
        if rendering != self.frames.text_rendering.replace(rendering) {
            self.frames.force.set(true);
            self.schedule_frame();
            // Olo: whoever draws the window's text is told (its looper
            // keeps what it drew: under GPUI every frame asked again).
            // A layer surface's is LCD text until it's on its output and
            // plain after, and its looper, not told, kept whichever it
            // had drawn first: the same window came out either way from
            // one run to the next.
            self.tell_appearance();
        }
    }

    /// Whoever draws the window is told its look changed (how it's held,
    /// its text, its decorations): the callback taken out while it runs,
    /// so what it asks of the window (its text's rendering, which can
    /// change it and tell again) never finds it borrowed: borrowed
    /// across the call, a states-only configure whose text rendering had
    /// just changed panicked on the display thread (Astra's review,
    /// 2026-11-28).
    fn tell_appearance(&self) {
        let told = self.callbacks.borrow_mut().appearance_changed.take();
        if let Some(mut told) = told {
            told();
            let mut callbacks = self.callbacks.borrow_mut();
            if callbacks.appearance_changed.is_none() {
                callbacks.appearance_changed = Some(told);
            }
        }
    }

    pub fn handle_toplevel_decoration_event(&self, event: zxdg_toplevel_decoration_v1::Event) {
        if let zxdg_toplevel_decoration_v1::Event::Configure { mode } = event {
            match mode {
                WEnum::Value(zxdg_toplevel_decoration_v1::Mode::ServerSide) => {
                    self.state.borrow_mut().decorations = WindowDecorations::Server;
                    self.update_text_rendering();
                    self.tell_appearance();
                }
                WEnum::Value(zxdg_toplevel_decoration_v1::Mode::ClientSide) => {
                    self.state.borrow_mut().decorations = WindowDecorations::Client;
                    self.update_text_rendering();
                    // Update background to be transparent
                    self.tell_appearance();
                }
                WEnum::Value(_) => {
                    log::warn!("Unknown decoration mode");
                }
                WEnum::Unknown(v) => {
                    log::warn!("Unknown decoration mode: {}", v);
                }
            }
        }
    }

    pub fn handle_fractional_scale_event(&self, event: wp_fractional_scale_v1::Event) {
        if let wp_fractional_scale_v1::Event::PreferredScale { scale } = event {
            self.rescale(scale as f32 / 120.0);
        }
    }

    pub fn handle_toplevel_event(&self, event: xdg_toplevel::Event) -> bool {
        match event {
            xdg_toplevel::Event::Configure { width, height, states } => {
                let mut size = if width == 0 || height == 0 { None } else { Some(size(px(width as f32), px(height as f32))) };

                let states = extract_states::<xdg_toplevel::State>(&states);

                let mut tiling = Tiling::default();
                let mut fullscreen = false;
                let mut maximized = false;
                let mut resizing = false;
                let mut suspended = false;

                for state in states {
                    match state {
                        xdg_toplevel::State::Maximized => {
                            maximized = true;
                        }
                        xdg_toplevel::State::Suspended => suspended = true,
                        xdg_toplevel::State::Fullscreen => {
                            fullscreen = true;
                        }
                        xdg_toplevel::State::Resizing => resizing = true,
                        xdg_toplevel::State::TiledTop => {
                            tiling.top = true;
                        }
                        xdg_toplevel::State::TiledLeft => {
                            tiling.left = true;
                        }
                        xdg_toplevel::State::TiledRight => {
                            tiling.right = true;
                        }
                        xdg_toplevel::State::TiledBottom => {
                            tiling.bottom = true;
                        }
                        _ => {
                            // noop
                        }
                    }
                }

                if fullscreen || maximized {
                    tiling = Tiling::tiled();
                }

                let mut state = self.state.borrow_mut();
                state.in_progress_configure = Some(InProgressConfigure { size, fullscreen, maximized, resizing, tiling, suspended });

                false
            }
            xdg_toplevel::Event::Close => {
                let mut cb = self.callbacks.borrow_mut();
                if let Some(mut should_close) = cb.should_close.take() {
                    let result = (should_close)();
                    cb.should_close = Some(should_close);
                    if result {
                        drop(cb);
                        self.close();
                    }
                    result
                } else {
                    true
                }
            }
            xdg_toplevel::Event::WmCapabilities { capabilities } => {
                let mut window_controls = WindowControls::default();

                let states = extract_states::<xdg_toplevel::WmCapabilities>(&capabilities);

                for state in states {
                    match state {
                        xdg_toplevel::WmCapabilities::Maximize => {
                            window_controls.maximize = true;
                        }
                        xdg_toplevel::WmCapabilities::Minimize => {
                            window_controls.minimize = true;
                        }
                        xdg_toplevel::WmCapabilities::Fullscreen => {
                            window_controls.fullscreen = true;
                        }
                        xdg_toplevel::WmCapabilities::WindowMenu => {
                            window_controls.window_menu = true;
                        }
                        _ => {}
                    }
                }

                let mut state = self.state.borrow_mut();
                state.in_progress_window_controls = Some(window_controls);
                false
            }
            _ => false,
        }
    }

    /// The display it's on and where that is (in points), to tell when it
    /// changes ([`Self::tell_display`]).
    fn shown_on(&self) -> Option<(ObjectId, Bounds<Pixels>, i32)> {
        let state = self.state.borrow();
        state.display.as_ref().map(|(id, output)| (id.clone(), output.bounds_in_points(), output.refresh_mhz))
    }

    /// Whoever lays the window out is told which display it's on now, if
    /// that changed since `before` (its stage's moved callback: the
    /// display's bounds as `WindowEvent::Display`, which a kit window
    /// fitting what it shows fits the room of). Entering a display,
    /// leaving one and a display's own change all come through here: the
    /// moved callback was never called by this backend, and a window
    /// fitted to the narrowest display's room stayed so on a large one
    /// (Astra's review, 2026-11-28).
    fn tell_display(&self, before: Option<(ObjectId, Bounds<Pixels>, i32)>) {
        if self.shown_on() == before {
            return;
        }
        let told = self.callbacks.borrow_mut().moved.take();
        if let Some(mut told) = told {
            told();
            let mut callbacks = self.callbacks.borrow_mut();
            if callbacks.moved.is_none() {
                callbacks.moved = Some(told);
            }
        }
    }

    #[allow(clippy::mutable_key_type)]
    pub fn handle_surface_event(&self, event: wl_surface::Event, outputs: FxHashMap<ObjectId, Output>) {
        let before = self.shown_on();
        self.handle_surface_event_inner(event, outputs);
        self.tell_display(before);
    }

    #[allow(clippy::mutable_key_type)]
    fn handle_surface_event_inner(&self, event: wl_surface::Event, outputs: FxHashMap<ObjectId, Output>) {
        let mut state = self.state.borrow_mut();

        match event {
            wl_surface::Event::Enter { output } => {
                let id = output.id();

                let Some(output) = outputs.get(&id) else {
                    return;
                };

                state.outputs.insert(id, output.clone());

                let scale = state.primary_output_scale();
                drop(state);
                self.update_text_rendering();
                let state = self.state.borrow_mut();

                // We use `PreferredBufferScale` instead to set the scale if it's available
                // (Olo: and the fractional scale before either: on a
                // wl_compositor before version 6, as app_server's, entering
                // a 1.5x display set 2 over 1.5, and app_server shrank the
                // 2x buffers to fit, every line smeared over two pixels).
                if state.globals.fractional_scale_manager.is_none() && state.surface.version() < wl_surface::EVT_PREFERRED_BUFFER_SCALE_SINCE {
                    state.surface.set_buffer_scale(scale);
                    drop(state);
                    self.rescale(scale as f32);
                }
            }
            wl_surface::Event::Leave { output } => {
                state.outputs.remove(&output.id());

                let scale = state.primary_output_scale();
                drop(state);
                self.update_text_rendering();
                let state = self.state.borrow_mut();

                // We use `PreferredBufferScale` instead to set the scale if it's available
                // (Olo: and the fractional scale before either: on a
                // wl_compositor before version 6, as app_server's, entering
                // a 1.5x display set 2 over 1.5, and app_server shrank the
                // 2x buffers to fit, every line smeared over two pixels).
                if state.globals.fractional_scale_manager.is_none() && state.surface.version() < wl_surface::EVT_PREFERRED_BUFFER_SCALE_SINCE {
                    state.surface.set_buffer_scale(scale);
                    drop(state);
                    self.rescale(scale as f32);
                }
            }
            wl_surface::Event::PreferredBufferScale { factor } => {
                // We use `WpFractionalScale` instead to set the scale if it's available
                if state.globals.fractional_scale_manager.is_none() {
                    state.surface.set_buffer_scale(factor);
                    drop(state);
                    self.rescale(factor as f32);
                }
            }
            _ => {}
        }
    }

    pub fn handle_ime(&self, ime: ImeInput) {
        if let Some(ref mut fun) = self.callbacks.borrow_mut().ime {
            fun(ime);
        }
    }

    /// Where the text being composed is, as the window's looper last
    /// said (`update_ime_position`).
    pub fn get_ime_area(&self) -> Option<Bounds<Pixels>> {
        self.state.borrow().ime_area
    }

    /// Olo: whether a text field has the keyboard in it, and what for.
    pub fn text_purpose(&self) -> Option<crate::TextPurpose> {
        self.state.borrow().text_purpose
    }

    /// Olo: the text round that field's caret, as last said.
    pub fn ime_surrounding(&self) -> Option<Arc<crate::ImeSurrounding>> {
        self.state.borrow().ime_surrounding.clone()
    }

    pub fn set_size_and_scale(&self, size: Option<Size<Pixels>>, scale: Option<f32>) {
        // Olo: a resize queued for a window since closed (Deskbar's bars
        // as the displays went with a restarting app_server) would make
        // a swapchain for a surface that is gone: libwayland segfaulted
        // in wl_proxy_create_wrapper (2026-11-01).
        if self.frames.closed.get() {
            return;
        }
        let (size, scale) = {
            let mut state = self.state.borrow_mut();
            if size.is_none_or(|size| size == state.bounds.size) && scale.is_none_or(|scale| scale == state.scale) {
                return;
            }
            if let Some(size) = size {
                // (With a buffer showing: not committed until its frame
                // at this size is drawn, `size_undrawn`.)
                if size != state.bounds.size && self.frames.drawn.get() {
                    self.frames.size_undrawn.set(true);
                }
                state.bounds.size = size;
                set_geometry(&state);
            }
            if let Some(scale) = scale {
                state.scale = scale;
            }
            let device_bounds = state.bounds.to_device_pixels(state.scale);
            // (Resized by hand, within its room; else just as big.)
            if state.resizing && state.viewport.is_some() && scale.is_none() {
                let room = resize_room(&state, device_bounds.size);
                state.renderer.update_drawable_size_within(device_bounds.size, room);
            } else {
                state.renderer.update_drawable_size(device_bounds.size);
            }
            // Olo: as big as its buffer (`content_size`): at a fractional
            // scale the logical size times the scale rounds to whole
            // device pixels, and laid out to the logical size the last
            // row was never painted (a greeter's at 1.5×: 533 points are
            // 799.5 of the buffer's 800 rows, and what was behind it
            // showed along its bottom). GPUI asked `content_size` at each
            // resize; the stage goes by what it's handed here.
            let fits = Size { width: px(device_bounds.size.width.0 as f32 / state.scale), height: px(device_bounds.size.height.0 as f32 / state.scale) };
            (fits, state.scale)
        };

        if let Some(ref mut fun) = self.callbacks.borrow_mut().resize {
            fun(size, scale);
        }

        {
            let state = self.state.borrow();
            if let Some(viewport) = &state.viewport {
                // (A point at least each way: a size under one, a 1 × 1
                // point window at 1.25×, a layer surface before it's
                // given its screen, is no viewport at all: a protocol
                // error, the connection gone, and the app started again,
                // over and over.)
                // The window's own size in points, not the buffer's
                // (`size`, what's laid out): where the buffer is the
                // smaller by its rounding (487 points at 1.75× are
                // 852.25 pixels: 852, or 486.86 points), cut to whole
                // points it was a point short, and the compositor drew
                // 852 rows in the room of 850.5.
                let own = state.bounds.size;
                viewport.set_destination((own.width.0.round() as i32).max(1), (own.height.0.round() as i32).max(1));
            }
        }
    }

    pub fn resize(&self, size: Size<Pixels>) {
        self.set_size_and_scale(Some(size), None);
    }

    /// Olo: a popup placed again for `size`, to stay on screen
    /// (xdg_popup's reposition, version 3; the compositor configures it
    /// at its new place and size).
    fn place_popup(&self, size: Size<Pixels>) {
        let mut state = self.state.borrow_mut();
        let (Some(popup), Some(kind)) = (state.popup.clone(), state.popup_kind) else {
            return;
        };
        if popup.version() < 3 {
            return;
        }
        let positioner = popup_positioner(&state.globals, &kind, size);
        popup.reposition(&positioner, 0);
        positioner.destroy();
        state.popup_placed = size;
    }

    fn reset_retry(&self) {
        self.frames.retry.reset();
        if let Some(timer) = self.frames.retry_timer.take() {
            cancel_timer(&self.frames.handle, timer);
        }
    }

    fn can_draw(&self) -> bool {
        if self.frames.closed.get() {
            return false;
        }
        let state = self.state.borrow();
        let size = state.renderer.drawn_size();
        state.acknowledged_first_configure && self.frames.retry.ready(state.suspended, size.width.0, size.height.0)
    }

    fn retry_frame(&self) {
        if self.frames.retry_timer.get().is_some() || !self.can_draw() {
            return;
        }
        let Some(delay) = self.frames.retry.missed(self.state.borrow().renderer.retry_after()) else { return };
        let this = self.downgrade();
        let due = std::time::Instant::now() + delay;
        let timer = self.frames.handle.insert_source(calloop::timer::Timer::from_deadline(due), move |_, _, _| {
            if let Some(this) = this.upgrade() {
                this.frames.retry_timer.set(None);
                // The failed present may have left no callback to wake us.
                if this.can_draw() {
                    this.draw_soon();
                }
            }
            calloop::timer::TimeoutAction::Drop
        });
        self.frames.retry_timer.set(timer.ok().map(|t| (t, due)));
    }

    /// Olo: a frame, `after` from now, unless one is drawn first (what
    /// the stage kept back for its looper's answer is drawn with or
    /// without it). One timer, and only while something is kept back.
    /// Asked again, it's from then.
    fn frame_after(&self, after: std::time::Duration) {
        if let Some(timer) = self.frames.frame_after.take() {
            cancel_timer(&self.frames.handle, timer);
        }
        let this = self.downgrade();
        let due = std::time::Instant::now() + after;
        let timer = self.frames.handle.insert_source(calloop::timer::Timer::from_deadline(due), move |_, _, _| {
            if let Some(this) = this.upgrade() {
                // (Its source goes with this call: nothing to take away.)
                this.frames.frame_after.set(None);
                this.schedule_frame();
            }
            calloop::timer::TimeoutAction::Drop
        });
        self.frames.frame_after.set(timer.ok().map(|t| (t, due)));
    }

    /// Olo: a window that has drawn nothing for [`REST_AFTER`], and
    /// isn't the one the person is at, gives its swapchain's images
    /// back (`BladeRenderer::rest`): one timer a window, set by a frame
    /// (or by the keyboard or pointer leaving) when none is, which
    /// sleeps on if frames came meanwhile (one wake every `REST_AFTER`
    /// while it draws, one after it stops, none while it rests).
    fn rest_later(&self) {
        if self.frames.resting_timer.replace(true) {
            return;
        }
        let this = self.downgrade();
        let after = rest_after();
        let set = self.frames.handle.insert_source(calloop::timer::Timer::from_duration(after), move |_, _, _| {
            let Some(this) = this.upgrade() else { return calloop::timer::TimeoutAction::Drop };
            let since = this.frames.drawn_at.get().elapsed();
            if since < after && !this.frames.closed.get() {
                return calloop::timer::TimeoutAction::ToDuration(after - since);
            }
            this.frames.resting_timer.set(false);
            // Not the window the person is at (it has the keyboard, or
            // the pointer is in it): its next frame is one they wait
            // for. It may rest once they've left it (`used`).
            if !this.frames.closed.get()
                && !this.frames.hovered.get()
                && let Ok(mut state) = this.state.try_borrow_mut()
                && !state.resizing
                && !state.active
                && state.renderer.image_bytes() >= REST_FROM_BYTES
            {
                state.renderer.rest();
            }
            calloop::timer::TimeoutAction::Drop
        });
        if set.is_err() {
            self.frames.resting_timer.set(false);
        }
    }

    /// Olo: a resize by hand ended: once the size has rested, the
    /// swapchain is made to fit (its room is GPU memory: three screens'
    /// worth for a window grown to its screen's size and back).
    fn snug_later(&self) {
        let this = self.downgrade();
        let _ = self.frames.handle.insert_source(calloop::timer::Timer::from_duration(SNUG_AFTER), move |_, _, _| {
            if let Some(this) = this.upgrade() {
                this.snug();
            }
            calloop::timer::TimeoutAction::Drop
        });
    }

    fn snug(&self) {
        if self.frames.closed.get() {
            return;
        }
        {
            let mut state = self.state.borrow_mut();
            if state.resizing || !state.renderer.has_room() {
                return;
            }
            let size = state.renderer.drawn_size();
            state.renderer.update_drawable_size(size);
        }
        // (Its next frame goes in the new one.)
        self.frames.force.set(true);
        self.schedule_frame();
    }

    pub fn rescale(&self, scale: f32) {
        self.set_size_and_scale(None, Some(scale));
    }

    pub fn close(&self) {
        let mut callbacks = self.callbacks.borrow_mut();
        if let Some(fun) = callbacks.close.take() {
            fun()
        }
    }

    pub fn handle_input(&self, input: PlatformInput) {
        // (What a key types when nothing takes it as a key is put in by
        // the window's looper, which knows what has the keyboard.)
        self.handle_input_with_keycode(input, None);
    }

    pub(super) fn handle_input_with_keycode(&self, input: PlatformInput, keycode: Option<u32>) {
        if let Some(ref mut fun) = self.callbacks.borrow_mut().input {
            fun(input, keycode);
        }
    }

    pub fn set_focused(&self, focus: bool) {
        self.state.borrow_mut().active = focus;
        self.used(focus);
        if let Some(ref mut fun) = self.callbacks.borrow_mut().active_status_change {
            fun(focus);
        }
    }

    pub fn set_hovered(&self, focus: bool) {
        self.frames.hovered.set(focus);
        self.used(focus);
        if let Some(ref mut fun) = self.callbacks.borrow_mut().hover_status_change {
            fun(focus);
        }
    }

    /// Olo: the keyboard or the pointer came to the window (`now`) or
    /// left it. Coming, a rested window's swapchain is made again at
    /// once, before the key or the click that follows wants a frame of
    /// it (making one is 2 to 30 ms for a window filling a 5K display:
    /// not a frame's worth, so never in the frame the person is waiting
    /// for). Leaving, the window may rest once it has been still.
    fn used(&self, now: bool) {
        if !now {
            if !self.frames.closed.get() {
                self.rest_later();
            }
            return;
        }
        if let Ok(mut state) = self.state.try_borrow_mut() {
            state.renderer.wake_now();
        }
    }

    pub fn primary_output_scale(&self) -> i32 {
        self.state.borrow_mut().primary_output_scale()
    }
}

fn extract_states<'a, S: TryFrom<u32> + 'a>(states: &'a [u8]) -> impl Iterator<Item = S> + 'a
where
    <S as TryFrom<u32>>::Error: 'a,
{
    states.chunks_exact(4).flat_map(TryInto::<[u8; 4]>::try_into).map(u32::from_ne_bytes).flat_map(S::try_from)
}

impl rwh::HasWindowHandle for WaylandWindow {
    fn window_handle(&self) -> Result<rwh::WindowHandle<'_>, rwh::HandleError> {
        let surface = self.0.surface().id().as_ptr() as *mut libc::c_void;
        let c_ptr = NonNull::new(surface).ok_or(rwh::HandleError::Unavailable)?;
        let handle = rwh::WaylandWindowHandle::new(c_ptr);
        let raw_handle = rwh::RawWindowHandle::Wayland(handle);
        Ok(unsafe { rwh::WindowHandle::borrow_raw(raw_handle) })
    }
}

impl rwh::HasDisplayHandle for WaylandWindow {
    fn display_handle(&self) -> Result<rwh::DisplayHandle<'_>, rwh::HandleError> {
        let display = self.0.surface().backend().upgrade().ok_or(rwh::HandleError::Unavailable)?.display_ptr() as *mut libc::c_void;

        let c_ptr = NonNull::new(display).ok_or(rwh::HandleError::Unavailable)?;
        let handle = rwh::WaylandDisplayHandle::new(c_ptr);
        let raw_handle = rwh::RawDisplayHandle::Wayland(handle);
        Ok(unsafe { rwh::DisplayHandle::borrow_raw(raw_handle) })
    }
}

impl PlatformWindow for WaylandWindow {
    fn is_maximized(&self) -> bool {
        self.borrow().maximized
    }

    fn pointer_in(&self) -> bool {
        self.0.frames.hovered.get()
    }

    fn awaits_size(&self) -> bool {
        let state = self.borrow();
        let stretched = state.layer_shell.as_ref().is_some_and(|o| {
            let (top, bottom, left, right) = o.anchor;
            (top && bottom) || (left && right)
        });
        !state.acknowledged_first_configure && (state.lock_surface.is_some() || (state.layer_surface.is_some() && stretched))
    }

    fn content_size(&self) -> Size<Pixels> {
        // Olo: as big as its buffer. At a fractional scale the logical
        // size times the scale rounds to whole device pixels (453 at 1.5×
        // is a 680-row buffer, shown a texture pixel to a device pixel);
        // laid out to the logical size, the last row was never painted:
        // black along the window's bottom (Terminal's tiles at 1.5×).
        let state = self.borrow();
        let d = state.bounds.size.to_device_pixels(state.scale);
        size(px(d.width.0 as f32 / state.scale), px(d.height.0 as f32 / state.scale))
    }

    fn resize(&mut self, mut size: Size<Pixels>) {
        let mut state = self.borrow();
        let state_ptr = self.0.clone();
        // Olo: the sides the compositor holds keep its size (a window
        // maximized, zoomed, full screen or in a tile: xdg's states say
        // which): an app resizing itself keeps those. A zoomed Terminal
        // made its text bigger and showed a frame taller than its display.
        let held_w = state.maximized || state.fullscreen || state.tiling.left || state.tiling.right;
        let held_h = state.maximized || state.fullscreen || state.tiling.top || state.tiling.bottom;
        if held_w {
            size.width = state.bounds.size.width;
        }
        if held_h {
            size.height = state.bounds.size.height;
        }
        if held_w && held_h {
            // (A frame skipped for this resize (`Window::skip_present`) is
            // drawn now, at the size it has: else it never is, and a window
            // fitting what it shows, opened zoomed, never showed: Ben's
            // DiskBackup in Focus, 2026-11-08.)
            let executor = state.globals.executor.clone();
            drop(state);
            executor.spawn(async move { state_ptr.schedule_frame() }).detach();
            return;
        }
        // (Its geometry is told as its size changes: `set_geometry`.)
        // Olo: a window of fixed size its app resized (one that fits
        // what it shows) is fixed at its new size.
        if state.fixed_size
            && let Some(toplevel) = &state.toplevel
        {
            let (w, h) = (size.width.0 as i32, size.height.0 as i32);
            toplevel.set_min_size(w, h);
            toplevel.set_max_size(w, h);
        }
        // Olo: a layer surface asks for its new size.
        if let (Some(layer), Some(options)) = (&state.layer_surface, &state.layer_shell) {
            place_layer(layer, options, size);
            state.surface.commit();
        }
        // Olo: a popup of another size (a tip whose words changed) is
        // placed again for it, so it stays on screen (xdg_popup's
        // reposition, version 3).
        if state.acknowledged_first_configure && size != state.popup_placed {
            drop(state);
            self.0.place_popup(size);
            state = self.borrow();
        }

        state
            .globals
            .executor
            .spawn(async move {
                let target = {
                    let st = state_ptr.state.borrow();
                    keep_stretched_layer_axes(size, st.bounds.size, st.layer_shell.as_ref().map(|o| o.anchor))
                };
                state_ptr.resize(target);
                // (A frame skipped for this resize (`Window::skip_present`)
                // is drawn now, at the new size; one that didn't change it
                // is shown as it was, so it's never left unshown.)
                state_ptr.schedule_frame();
            })
            .detach();
    }

    fn scale_factor(&self) -> f32 {
        self.borrow().scale
    }

    fn display(&self) -> Option<Rc<dyn PlatformDisplay>> {
        let state = self.borrow();
        // Olo: before it's on one, the one it will open on, if that's
        // known (the only display; a popup's window's).
        let only = || match state.may_open_on.as_slice() {
            [one] => Some(one),
            _ => None,
        };
        state.display.as_ref().or_else(only).map(|(id, display)| {
            Rc::new(WaylandDisplay {
                id: id.clone(),
                name: display.name.clone(),
                bounds: if display.logical.is_some() { display.bounds_in_points() } else { display.bounds.to_pixels(state.scale) },
                arrival: display.arrival,
            })
                as Rc<dyn PlatformDisplay>
        })
    }

    fn activate(&self) {
        // Try to request an activation token. Even though the activation is likely going to be rejected,
        // KWin and Mutter can use the app_id to visually indicate we're requesting attention.
        let state = self.borrow();
        if let (Some(activation), Some(app_id)) = (&state.globals.activation, state.app_id.clone()) {
            state.client.set_pending_activation(state.surface.id());
            let token = activation.get_activation_token(&state.globals.qh, ());
            // The serial isn't exactly important here, since the activation is probably going to be rejected anyway.
            let serial = state.client.get_serial(SerialKind::MousePress);
            token.set_app_id(app_id);
            token.set_serial(serial, &state.globals.seat);
            token.set_surface(&state.surface);
            token.commit();
        }
    }

    fn activate_with_token(&self, token: &str) {
        let state = self.borrow();
        match &state.globals.activation {
            Some(activation) => activation.activate(token.to_owned(), &state.surface),
            None => {
                drop(state);
                self.activate();
            }
        }
    }

    fn set_title(&mut self, title: &str) {
        if let Some(toplevel) = &self.borrow().toplevel {
            toplevel.set_title(title.to_string());
        }
    }

    fn on_hdr_display(&self) -> bool {
        self.borrow().outputs.values().any(|o| o.name.as_deref().is_some_and(crate::text_system::display_hdr))
    }

    fn set_gamut(&mut self, space: crate::Gamut) -> bool {
        // (The swapchain's colour space: Mesa's WSI tells the compositor,
        // through its own wp_color_management_v1 object for the surface.)
        self.borrow_mut().renderer.set_gamut(space)
    }

    fn activation_token(&self, done: Box<dyn FnOnce(Option<String>)>) {
        let state = self.borrow();
        let (client, surface, app_id) = (state.client.clone(), state.surface.clone(), state.app_id.clone());
        drop(state);
        client.request_activation_token(&surface, app_id, done);
    }

    fn export_handle(&self, done: Box<dyn FnOnce(Option<String>)>) {
        let mut state = self.borrow_mut();
        if let Some((_, Some(handle))) = &state.exported {
            let handle = handle.clone();
            drop(state);
            return done(Some(handle));
        }
        let exporter = state.globals.xdg_exporter.clone().filter(|_| state.toplevel.is_some());
        let Some(exporter) = exporter else {
            drop(state);
            return done(None);
        };
        let surface = state.surface.id();
        if state.exported.is_none() {
            let exported = exporter.export_toplevel(&state.surface, &state.globals.qh, surface.clone());
            state.exported = Some((exported, None));
        }
        let client = state.client.clone();
        drop(state);
        client.wait_for_export(surface, done);
    }

    fn watch_sight(&self, watch: u64, f: crate::sight::SightCallback) {
        let mut state = self.borrow_mut();
        // (A toplevel's alone: a popup, a layer or lock surface can't be
        // watched, and app_server would end it as not a window.)
        let manager = state.globals.sight.clone().filter(|_| state.toplevel.is_some());
        let Some(manager) = manager else {
            drop(state);
            return f(crate::SightEvent::Ended(crate::SightEnd::Unsupported));
        };
        let sight = manager.get_sight(&state.surface, &state.globals.qh, f);
        state.sights.push((watch, sight));
    }

    fn mark_sight(&self, watch: u64) {
        if let Some((_, sight)) = self.borrow().sights.iter().find(|(id, _)| *id == watch) {
            sight.mark();
        }
    }

    fn check_sight(&self, watch: u64, serial: u32, marked: bool) {
        let state = self.borrow();
        let Some((_, sight)) = state.sights.iter().find(|(id, _)| *id == watch) else { return };
        if !marked {
            return sight.check(serial);
        }
        // (Nothing shown since a mark not sent yet: not seen, as
        // app_server answers a check before shown.)
        let sight = sight.clone();
        drop(state);
        if let Some(f) = sight.data::<crate::sight::SightCallback>() {
            f(crate::SightEvent::Checked { serial, seen: Err(olo_protocol::Hidden::NoWindow) });
        }
    }

    fn end_sight(&self, watch: u64) {
        let mut state = self.borrow_mut();
        if let Some(at) = state.sights.iter().position(|(id, _)| *id == watch) {
            let (_, sight) = state.sights.swap_remove(at);
            sight.destroy();
        }
    }

    fn set_layer_keyboard(&self, keyboard: crate::LayerKeyboard) {
        let state = self.borrow();
        if let Some(layer) = &state.layer_surface {
            layer.set_keyboard_interactivity(layer_keyboard(layer, keyboard));
            state.surface.commit();
        }
    }

    fn set_layer_place(&self, anchor: (bool, bool, bool, bool), exclusive_zone: i32) {
        let mut state = self.borrow_mut();
        let size = state.bounds.size;
        let state = &mut *state;
        if let (Some(layer), Some(options)) = (&state.layer_surface, state.layer_shell.as_mut()) {
            if (options.anchor, options.exclusive_zone) == (anchor, exclusive_zone) {
                return;
            }
            (options.anchor, options.exclusive_zone) = (anchor, exclusive_zone);
            place_layer(layer, options, size);
            state.surface.commit();
        }
    }

    fn set_layer_margin(&self, (top, right, bottom, left): (i32, i32, i32, i32)) {
        let state = self.borrow();
        if let Some(layer) = &state.layer_surface {
            layer.set_margin(top, right, bottom, left);
            state.surface.commit();
        }
    }

    fn set_input_region(&self, region: Option<Vec<Bounds<Pixels>>>) {
        let state = self.borrow();
        match region {
            None => state.surface.set_input_region(None),
            Some(rects) => {
                let made = state.globals.compositor.create_region(&state.globals.qh, ());
                for r in rects {
                    let [left, top, right, bottom] = [r.left(), r.top(), r.right(), r.bottom()].map(f32::from);
                    if ![left, top, right, bottom].into_iter().all(f32::is_finite) || right <= left || bottom <= top {
                        continue;
                    }
                    // The surface starts at zero. Clip there before subtracting
                    // so even a rectangle spanning both i32 limits fits.
                    let (x0, y0) = (left.floor().max(0.0) as i32, top.floor().max(0.0) as i32);
                    let (x1, y1) = (right.ceil() as i32, bottom.ceil() as i32);
                    if x1 > x0 && y1 > y0 {
                        made.add(x0, y0, x1 - x0, y1 - y0);
                    }
                }
                state.surface.set_input_region(Some(&made));
                made.destroy();
            }
        }
        state.surface.commit();
    }

    fn place_externals(&self, places: &[(u64, Bounds<Pixels>)]) {
        let mut state = self.borrow_mut();
        let state = &mut *state;
        for (key, e) in state.externals.iter_mut() {
            if !places.iter().any(|(k, _)| k == key) {
                e.hide();
            }
        }
        for (key, bounds) in places {
            if !state.make_external(*key) {
                return;
            }
            let place = Bounds::new(
                crate::point(bounds.origin.x.0.round() as i32, bounds.origin.y.0.round() as i32),
                crate::size(bounds.size.width.0.round().max(1.0) as i32, bounds.size.height.0.round().max(1.0) as i32),
            );
            let e = state.externals.get_mut(key).unwrap();
            if e.place == Some(place) {
                continue;
            }
            // Moved with the frame being drawn: synchronized until it's
            // committed, so the two change together.
            e.sub.set_sync();
            e.sub.set_position(place.origin.x, place.origin.y);
            e.viewport.set_destination(place.size.width, place.size.height);
            e.place = Some(place);
            if e.frames.waiting() {
                e.try_attach(&state.globals, state.surface.id(), *key);
                if e.frames.waiting() {
                    e.surface.commit();
                }
            } else if e.attached || e.shown.is_none() {
                e.surface.commit();
            } else {
                e.attach(&state.globals);
            }
            state.externals_synced.push(*key);
        }
    }

    fn refresh_mhz(&self) -> u32 {
        self.borrow().display.as_ref().map_or(0, |(_, output)| output.refresh_mhz.max(0) as u32)
    }

    fn present_external(&self, key: u64, frame: crate::ExternalFrame) {
        let mut state = self.borrow_mut();
        let state = &mut *state;
        if !state.make_external(key) {
            return frame.reject();
        }
        let external = state.externals.get_mut(&key).unwrap();
        external.queue(&state.globals, state.surface.id(), key, frame);
    }

    fn set_external_buffer(&self, key: u64, buffer: Option<crate::ExternalBuffer>) {
        let mut state = self.borrow_mut();
        let state = &mut *state;
        let Some(buffer) = buffer else {
            if let Some(e) = state.externals.remove(&key) {
                e.destroy();
            }
            return;
        };
        if state.globals.linux_dmabuf.is_none() || !state.make_external(key) {
            return (buffer.released)(buffer.id);
        }
        let e = state.externals.get_mut(&key).unwrap();
        // One never shown never will be now.
        if let Some(old) = e.shown.take()
            && !e.attached
            && old.id != buffer.id
        {
            (old.released)(old.id);
        }
        e.shown = Some(buffer);
        e.attached = false;
        if e.place.is_some() {
            e.attach(&state.globals);
        }
    }

    fn set_drop_accept(&self, accept: Option<crate::DropAccept>) {
        let (client, surface) = {
            let state = self.borrow();
            (state.client.clone(), state.surface.id())
        };
        client.set_drop_accept(&surface, accept);
    }

    fn set_keep_awake(&self, on: bool) {
        let mut state = self.borrow_mut();
        match (on, state.inhibitor.take()) {
            (true, Some(i)) => state.inhibitor = Some(i),
            (true, None) => {
                let made = state.globals.idle_inhibit_manager.as_ref().map(|m| m.create_inhibitor(&state.surface, &state.globals.qh, ()));
                state.inhibitor = made;
            }
            (false, Some(i)) => i.destroy(),
            (false, None) => {}
        }
    }

    fn toggle_fullscreen(&self) {
        let mut state = self.borrow_mut();
        if !state.fullscreen {
            if let Some(toplevel) = &state.toplevel {
                toplevel.set_fullscreen(None);
            }
        } else {
            if let Some(toplevel) = &state.toplevel {
                toplevel.unset_fullscreen();
            }
        }
    }

    fn is_fullscreen(&self) -> bool {
        self.borrow().fullscreen
    }

    fn on_request_frame(&self, callback: Box<dyn FnMut(RequestFrameOptions) -> bool>) {
        self.0.callbacks.borrow_mut().request_frame = Some(callback);
    }

    fn text_rendering(&self) -> crate::TextRendering {
        let generation = crate::text_system::DISPLAY_TEXT_RENDERING_GENERATION.load(std::sync::atomic::Ordering::Relaxed);
        if self.0.frames.text_generation.replace(generation) != generation {
            self.0.update_text_rendering();
        }
        self.0.frames.text_rendering.get()
    }

    fn frame_waker(&self) -> Option<Rc<dyn Fn(bool)>> {
        let this = self.0.downgrade();
        Some(Rc::new(move |fresh_damage| {
            if let Some(this) = this.upgrade() {
                if fresh_damage && this.frames.retry.pending() {
                    this.reset_retry();
                    this.draw_soon();
                } else {
                    this.schedule_frame();
                }
            }
        }))
    }

    fn on_input(&self, mut callback: Box<dyn FnMut(PlatformInput)>) {
        self.on_input_with_keycode(Box::new(move |input, _| callback(input)));
    }

    fn on_input_with_keycode(&self, callback: Box<dyn FnMut(PlatformInput, Option<u32>)>) {
        self.0.callbacks.borrow_mut().input = Some(callback);
    }

    fn on_active_status_change(&self, callback: Box<dyn FnMut(bool)>) {
        self.0.callbacks.borrow_mut().active_status_change = Some(callback);
    }

    fn on_hover_status_change(&self, callback: Box<dyn FnMut(bool)>) {
        self.0.callbacks.borrow_mut().hover_status_change = Some(callback);
    }

    fn on_resize(&self, callback: Box<dyn FnMut(Size<Pixels>, f32)>) {
        self.0.callbacks.borrow_mut().resize = Some(callback);
    }

    fn on_moved(&self, callback: Box<dyn FnMut()>) {
        self.0.callbacks.borrow_mut().moved = Some(callback);
    }

    fn on_should_close(&self, callback: Box<dyn FnMut() -> bool>) {
        self.0.callbacks.borrow_mut().should_close = Some(callback);
    }

    fn on_close(&self, callback: Box<dyn FnOnce()>) {
        self.0.callbacks.borrow_mut().close = Some(callback);
    }

    fn on_appearance_changed(&self, callback: Box<dyn FnMut()>) {
        self.0.callbacks.borrow_mut().appearance_changed = Some(callback);
    }

    fn on_ime(&self, callback: Box<dyn FnMut(ImeInput)>) {
        self.0.callbacks.borrow_mut().ime = Some(callback);
    }

    fn begin_frame(&self, damage: Option<&[Bounds<crate::ScaledPixels>]>) -> crate::FrameRegion {
        if !self.0.can_draw() {
            return crate::FrameRegion::None;
        }
        self.borrow_mut().renderer.begin_frame(damage)
    }

    fn draw(&self, scene: &Scene) -> bool {
        // Olo: nothing may be attached before the surface's first configure
        // is acknowledged, whatever asked for the frame (the first draw at
        // a window's opening comes before the configure of a layer
        // surface on a compositor still finding its displays, as
        // Deskbar's did reconnecting after an upgrade: a protocol error
        // that ended it, 2026-11-01). The configure draws it.
        if self.0.frames.closed.get() || !self.0.state.borrow().acknowledged_first_configure {
            log::debug!("a frame before the first configure: not drawn");
            return false;
        }
        let mut state = self.borrow_mut();
        // Olo: the part of the buffer drawn in (all of it, or less while
        // it has room from a resize), shown one buffer pixel to a device
        // pixel; set as the frame goes (the present commits it).
        let drawn = state.renderer.drawn_size();
        if state.viewport_source != Some(drawn)
            && let Some(viewport) = &state.viewport
        {
            viewport.set_source(0.0, 0.0, drawn.width.0 as f64, drawn.height.0 as f64);
            state.viewport_source = Some(drawn);
        }
        if !state.renderer.draw(scene) {
            return false;
        }
        self.0.frames.drawn.set(true);
        let big = state.renderer.image_bytes() >= REST_FROM_BYTES;
        drop(state);
        self.0.frames.drawn_at.set(std::time::Instant::now());
        if big {
            self.0.rest_later();
        }
        let mut state = self.borrow_mut();
        // Olo: the frame committed, external pictures placed with it show
        // each new picture as it comes again.
        for key in std::mem::take(&mut state.externals_synced) {
            if let Some(e) = state.externals.get(&key) {
                e.sub.set_desync();
            }
        }
        true
    }

    fn missed_frame(&self) {
        self.0.retry_frame();
    }

    fn completed_frame(&self) {
        self.0.reset_retry();
    }

    fn sprite_atlas(&self) -> Arc<dyn PlatformAtlas> {
        let state = self.borrow();
        state.renderer.sprite_atlas().clone()
    }

    fn start_window_move(&self) {
        let state = self.borrow();
        let serial = state.client.get_serial(SerialKind::MousePress);
        if let Some(toplevel) = &state.toplevel {
            toplevel._move(&state.globals.seat, serial);
        }
    }

    fn start_drag(&self, drag: crate::OutgoingDrag, done: futures::channel::oneshot::Sender<Option<crate::DragAction>>) {
        let (client, surface) = {
            let state = self.borrow();
            (state.client.clone(), state.surface.clone())
        };
        client.start_drag(&surface, drag, done);
    }

    fn surface_id(&self) -> Option<u32> {
        Some(self.borrow().surface.id().protocol_id())
    }

    fn tiling(&self) -> Tiling {
        self.borrow().tiling
    }

    fn is_suspended(&self) -> bool {
        self.borrow().suspended
    }

    fn update_ime_position(&self, bounds: Bounds<Pixels>) {
        let client = {
            let mut state = self.borrow_mut();
            if state.ime_area == Some(bounds) {
                return;
            }
            state.ime_area = Some(bounds);
            state.client.clone()
        };
        client.update_ime_position(&self.0, bounds);
    }

    fn update_ime_surrounding(&self, context: Option<Arc<crate::ImeSurrounding>>) {
        let client = {
            let mut state = self.borrow_mut();
            state.ime_surrounding = context;
            state.client.clone()
        };
        client.update_ime_surrounding(&self.0);
    }

    fn set_text_input(&self, purpose: Option<crate::TextPurpose>) {
        let client = {
            let mut state = self.borrow_mut();
            state.text_purpose = purpose;
            // (Another field's text isn't this one's.)
            state.ime_surrounding = None;
            state.client.clone()
        };
        client.text_field_changed(&self.0, purpose.is_some());
    }

    fn hold_wheel(&self) {
        self.0.frames.wheel_held.set(true);
    }

    fn want_frame(&self) {
        // (Committed, with the callback asked for as this frame began,
        // once the stage has said it drew nothing.)
        self.0.frames.needs_commit.set(true);
    }

    fn frame_after(&self, after: std::time::Duration) {
        self.0.frame_after(after);
    }

    fn gpu_specs(&self) -> Option<GpuSpecs> {
        self.borrow().renderer.gpu_specs().into()
    }
}

/// The configuration event is in terms of the window geometry, which we are constantly
/// updating to account for the client decorations. But that's not the area we want to render
/// to, due to our intrusize CSD. So, here we calculate the 'actual' size, by adding back in the insets
fn compute_outer_size(inset: Pixels, new_size: Option<Size<Pixels>>, tiling: Tiling) -> Option<Size<Pixels>> {
    new_size.map(|mut new_size| {
        if !tiling.top {
            new_size.height += inset;
        }
        if !tiling.bottom {
            new_size.height += inset;
        }
        if !tiling.left {
            new_size.width += inset;
        }
        if !tiling.right {
            new_size.width += inset;
        }

        new_size
    })
}

/// Olo: the window's geometry (its size, less what's drawn outside it),
/// told the compositor with the next commit: as each configure is
/// acknowledged, and as its size changes (its app resized it, perhaps
/// before its first configure was answered, which would otherwise have
/// put back the size it had).
fn set_geometry(state: &WaylandWindowState) {
    let Some(xdg_surface) = &state.xdg_surface else {
        return;
    };
    let g = inset_by_tiling(state.bounds.map_origin(|_| px(0.0)), state.inset(), state.tiling).map(|v| v.0 as i32).map_size(|v| if v <= 0 { 1 } else { v });
    xdg_surface.set_window_geometry(g.origin.x, g.origin.y, g.size.width, g.size.height);
}

fn inset_by_tiling(mut bounds: Bounds<Pixels>, inset: Pixels, tiling: Tiling) -> Bounds<Pixels> {
    if !tiling.top {
        bounds.origin.y += inset;
        bounds.size.height -= inset;
    }
    if !tiling.bottom {
        bounds.size.height -= inset;
    }
    if !tiling.left {
        bounds.origin.x += inset;
        bounds.size.width -= inset;
    }
    if !tiling.right {
        bounds.size.width -= inset;
    }

    bounds
}

/// Olo: what a popup opens over: a window's or popup's xdg surface, or a
/// layer surface (Deskbar).
#[derive(Clone)]
pub enum PopupParent {
    Xdg(xdg_surface::XdgSurface),
    Layer(zwlr_layer_surface_v1::ZwlrLayerSurfaceV1),
}

/// Keeps compositor-owned axes on stretched layer surfaces so an async client
/// `resize_window` (for example changing height while transitioning into a
/// full-width row) cannot overwrite a dimension the compositor just configured.
fn keep_stretched_layer_axes(requested: Size<Pixels>, current: Size<Pixels>, anchor: Option<(bool, bool, bool, bool)>) -> Size<Pixels> {
    match anchor {
        Some((top, bottom, left, right)) => size(if left && right { current.width } else { requested.width }, if top && bottom { current.height } else { requested.height }),
        None => requested,
    }
}

/// Asks for a layer surface's place: its anchors, exclusive zone,
/// margins, and its size (`size`, but none along an axis anchored at both
/// ends: the output's).
fn place_layer(layer: &zwlr_layer_surface_v1::ZwlrLayerSurfaceV1, options: &crate::LayerShellOptions, size: Size<Pixels>) {
    use zwlr_layer_surface_v1::Anchor;
    let (top, bottom, left, right) = options.anchor;
    let mut anchor = Anchor::empty();
    for (on, edge) in [(top, Anchor::Top), (bottom, Anchor::Bottom), (left, Anchor::Left), (right, Anchor::Right)] {
        if on {
            anchor |= edge;
        }
    }
    layer.set_anchor(anchor);
    let w = if left && right { 0 } else { size.width.0.round() as u32 };
    let h = if top && bottom { 0 } else { size.height.0.round() as u32 };
    layer.set_size(w, h);
    layer.set_exclusive_zone(options.exclusive_zone);
    let (mt, mr, mb, ml) = options.margin;
    layer.set_margin(mt, mr, mb, ml);
}

/// Olo: a new surface's scale, asked of the compositor on a queue of its
/// own (so nothing else is dispatched meanwhile) before it's drawn. The
/// window's own fractional scale object follows it (a surface may have
/// one at a time), which the compositor tells the same scale.
struct ScaleProbe {
    queue: wayland_client::EventQueue<ProbedScale>,
    object: wp_fractional_scale_v1::WpFractionalScaleV1,
}

#[derive(Default)]
struct ProbedScale(Option<u32>);

impl ScaleProbe {
    fn ask(manager: &wayland_protocols::wp::fractional_scale::v1::client::wp_fractional_scale_manager_v1::WpFractionalScaleManagerV1, surface: &wl_surface::WlSurface) -> Option<Self> {
        let connection = wayland_client::Connection::from_backend(surface.backend().upgrade()?);
        let queue = connection.new_event_queue();
        let object = manager.get_fractional_scale(surface, &queue.handle(), ());
        Some(Self { queue, object })
    }

    /// The scale, once the compositor has answered (most likely already).
    fn answer(mut self) -> Option<f32> {
        let mut scale = ProbedScale::default();
        let answered = self.queue.roundtrip(&mut scale);
        self.object.destroy();
        answered.ok()?;
        scale.0.map(|scale| scale as f32 / 120.0)
    }
}

impl wayland_client::Dispatch<wp_fractional_scale_v1::WpFractionalScaleV1, ()> for ProbedScale {
    fn event(state: &mut Self, _: &wp_fractional_scale_v1::WpFractionalScaleV1, event: wp_fractional_scale_v1::Event, _: &(), _: &wayland_client::Connection, _: &wayland_client::QueueHandle<Self>) {
        if let wp_fractional_scale_v1::Event::PreferredScale { scale } = event {
            state.0 = Some(scale);
        }
    }
}

/// Olo: a layer surface's keyboard as the protocol has it.
fn layer_keyboard(layer: &zwlr_layer_surface_v1::ZwlrLayerSurfaceV1, keyboard: crate::LayerKeyboard) -> zwlr_layer_surface_v1::KeyboardInteractivity {
    match keyboard {
        crate::LayerKeyboard::None => zwlr_layer_surface_v1::KeyboardInteractivity::None,
        crate::LayerKeyboard::Exclusive => zwlr_layer_surface_v1::KeyboardInteractivity::Exclusive,
        // (Version 4 on; before, a click gives it nothing.)
        crate::LayerKeyboard::OnDemand if layer.version() >= 4 => zwlr_layer_surface_v1::KeyboardInteractivity::OnDemand,
        crate::LayerKeyboard::OnDemand => zwlr_layer_surface_v1::KeyboardInteractivity::None,
    }
}

/// Olo: how long after its last frame a window's swapchain is let go
/// (`rest_later`), and from what size of image (four bytes a pixel): a
/// small window's are little to give back, and Deskbar, which draws its
/// clock each minute, would make its own again as often.
const REST_AFTER: std::time::Duration = std::time::Duration::from_secs(30);
const REST_FROM_BYTES: u64 = 8 << 20;

/// Olo: a timer of the loop's taken away before it fires (`due`: when
/// it would). One already due may have been gathered by the round of
/// the loop this is called in (calloop gathers a round's ready sources
/// together, and what took the timer away ran earlier in the round):
/// removed then, its event finds no source and calloop warns "Received
/// an event for non-existence source" (Tracker, once in a day's log; the
/// same as app_server's resting displays had, `cancel_look`). So one
/// that's due is disarmed, and its slot freed once the round is over.
fn cancel_timer<D: 'static>(handle: &LoopHandle<'static, D>, (token, due): (calloop::RegistrationToken, std::time::Instant)) {
    if due > std::time::Instant::now() {
        handle.remove(token);
    } else if handle.disable(&token).is_ok() {
        let freeing = handle.clone();
        handle.insert_idle(move |_| freeing.remove(token));
    }
}

/// [`REST_AFTER`], or `OLO_REST_SECS` (a test's: read once).
fn rest_after() -> std::time::Duration {
    static AFTER: std::sync::OnceLock<std::time::Duration> = std::sync::OnceLock::new();
    *AFTER.get_or_init(|| std::env::var("OLO_REST_SECS").ok().and_then(|s| s.parse::<f32>().ok()).filter(|s| *s > 0.0).map_or(REST_AFTER, std::time::Duration::from_secs_f32))
}

/// Olo: how long a window's size rests after a resize by hand before its
/// swapchain is made to fit.
const SNUG_AFTER: std::time::Duration = std::time::Duration::from_millis(1500);

/// Olo: room for a window of `size` resized by hand: as big as its screen
/// (or a quarter more than now), so the rest of the resize costs nothing.
/// Olo: where a popup opens for its kind and size, and how the
/// compositor may move it to keep it on screen: a tip below what it
/// tells about (a gap away), or above; a menu at its corner.
fn popup_positioner(globals: &Globals, kind: &WindowKind, size: Size<Pixels>) -> xdg_positioner::XdgPositioner {
    const TIP_GAP: f32 = 4.0;
    // (Below, as a menu opens: its top-left at the anchor's bottom-left.
    // Beside: its top level with the anchor's, a gap to one side.)
    let mut gravity = xdg_positioner::Gravity::BottomRight;
    let (anchor, corner, offset) = match *kind {
        WindowKind::Popup { anchor, corner, offset, .. } => (anchor, corner, offset),
        WindowKind::Tip { anchor, place: place @ (crate::TipPlace::Below | crate::TipPlace::Above | crate::TipPlace::AboveEnd), .. } => {
            let a = Bounds { origin: crate::point(anchor.origin.x, anchor.origin.y - px(TIP_GAP)), size: crate::size(anchor.size.width, anchor.size.height + px(2.0 * TIP_GAP)) };
            if place == crate::TipPlace::Above {
                // (Its bottom-left at the anchor's top-left.)
                gravity = xdg_positioner::Gravity::TopRight;
                (a, crate::Corner::TopLeft, Point::default())
            } else if place == crate::TipPlace::AboveEnd {
                // (Its bottom-right at the anchor's top-right.)
                gravity = xdg_positioner::Gravity::TopLeft;
                (a, crate::Corner::TopRight, Point::default())
            } else {
                (a, crate::Corner::BottomLeft, Point::default())
            }
        }
        WindowKind::Tip { anchor, place, .. } => {
            let a = Bounds { origin: crate::point(anchor.origin.x - px(TIP_GAP), anchor.origin.y), size: crate::size(anchor.size.width + px(2.0 * TIP_GAP), anchor.size.height) };
            if place == crate::TipPlace::Left {
                gravity = xdg_positioner::Gravity::BottomLeft;
                (a, crate::Corner::TopLeft, Point::default())
            } else {
                (a, crate::Corner::TopRight, Point::default())
            }
        }
        _ => (Bounds::default(), crate::Corner::BottomLeft, Point::default()),
    };
    let positioner = globals.wm_base.create_positioner(&globals.qh, ());
    positioner.set_size((size.width.0 as i32).max(1), (size.height.0 as i32).max(1));
    positioner.set_anchor_rect(anchor.origin.x.0 as i32, anchor.origin.y.0 as i32, (anchor.size.width.0 as i32).max(1), (anchor.size.height.0 as i32).max(1));
    positioner.set_anchor(match corner {
        crate::Corner::TopLeft => xdg_positioner::Anchor::TopLeft,
        crate::Corner::TopRight => xdg_positioner::Anchor::TopRight,
        crate::Corner::BottomLeft => xdg_positioner::Anchor::BottomLeft,
        crate::Corner::BottomRight => xdg_positioner::Anchor::BottomRight,
    });
    positioner.set_gravity(gravity);
    let slide = xdg_positioner::ConstraintAdjustment::SlideX | xdg_positioner::ConstraintAdjustment::SlideY;
    // (Beside: to the other side if it must be, slid up to stay on the
    // screen, never flipped above.)
    let beside = matches!(kind, WindowKind::Tip { place: crate::TipPlace::Left | crate::TipPlace::Right, .. });
    if beside {
        positioner.set_constraint_adjustment(slide | xdg_positioner::ConstraintAdjustment::FlipX);
    } else if offset == Point::default() {
        positioner.set_constraint_adjustment(slide | xdg_positioner::ConstraintAdjustment::FlipX | xdg_positioner::ConstraintAdjustment::FlipY);
    } else {
        positioner.set_offset(offset.x.0.round() as i32, offset.y.0.round() as i32);
        positioner.set_constraint_adjustment(slide);
    }
    positioner
}

fn resize_room(state: &WaylandWindowState, size: Size<DevicePixels>) -> Size<DevicePixels> {
    match state.display.as_ref().map(|(_, o)| o.bounds.size) {
        Some(screen) if screen.width.0 > 0 && screen.height.0 > 0 => Size { width: DevicePixels(screen.width.0.max(size.width.0)), height: DevicePixels(screen.height.0.max(size.height.0)) },
        _ => {
            let up = |n: i32| ((n as f64 * 1.25 / 64.0).ceil() as i32 * 64).max(n);
            Size { width: DevicePixels(up(size.width.0)), height: DevicePixels(up(size.height.0)) }
        }
    }
}

#[cfg(test)]
mod timer_tests {
    use super::cancel_timer;
    use std::{
        cell::Cell,
        rc::Rc,
        time::{Duration, Instant},
    };

    /// calloop's warnings of an event for a source that's gone, counted.
    struct Warnings;
    static WARNED: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    impl log::Log for Warnings {
        fn enabled(&self, m: &log::Metadata) -> bool {
            m.level() <= log::Level::Warn
        }
        fn log(&self, r: &log::Record) {
            if r.level() <= log::Level::Warn && r.args().to_string().contains("non-existence source") {
                WARNED.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            }
        }
        fn flush(&self) {}
    }

    /// A timer already due, taken away by what ran before it in the same
    /// round of the loop, never fires, and calloop has no event left for
    /// a source that's gone (it warned of one: the timer's slot is freed
    /// only after the round); one not yet due is simply removed.
    #[test]
    fn a_due_timer_cancelled_in_its_round_never_fires() {
        // (The warnings are heard if no other test's logger is: one a
        // process.)
        let heard = log::set_logger(&Warnings).is_ok();
        if heard {
            log::set_max_level(log::LevelFilter::Warn);
        }
        let mut event_loop: calloop::EventLoop<'static, ()> = calloop::EventLoop::try_new().unwrap();
        let handle = event_loop.handle();
        let (fired, later_fired) = (Rc::new(Cell::new(0)), Rc::new(Cell::new(false)));
        // Two due at once, and one far off; whichever of the two runs
        // first takes the other two away.
        let due = Instant::now();
        let later = due + Duration::from_secs(60);
        let tokens: Rc<Cell<[Option<(calloop::RegistrationToken, Instant)>; 3]>> = Rc::new(Cell::new([None, None, None]));
        let mut made = [None, None, None];
        for (i, at) in [due, due, later].into_iter().enumerate() {
            let (fired, later_fired, tokens, canceller) = (fired.clone(), later_fired.clone(), tokens.clone(), handle.clone());
            made[i] = handle
                .insert_source(calloop::timer::Timer::from_deadline(at), move |_, _, _| {
                    if i == 2 {
                        later_fired.set(true);
                    } else {
                        fired.set(fired.get() + 1);
                        let mut all = tokens.take();
                        for (other, slot) in all.iter_mut().enumerate() {
                            if other != i
                                && let Some(timer) = slot.take()
                            {
                                cancel_timer(&canceller, timer);
                            }
                        }
                        tokens.set(all);
                    }
                    calloop::timer::TimeoutAction::Drop
                })
                .ok()
                .map(|t| (t, at));
        }
        tokens.set(made);
        std::thread::sleep(Duration::from_millis(5));
        for _ in 0..3 {
            event_loop.dispatch(Some(Duration::from_millis(10)), &mut ()).unwrap();
        }
        assert_eq!((fired.get(), later_fired.get()), (1, false));
        if heard {
            assert_eq!(WARNED.load(std::sync::atomic::Ordering::SeqCst), 0, "calloop had an event for a source taken away");
        }
    }
}

#[cfg(test)]
mod held_tests {
    use super::held_after;
    use crate::Tiling;

    /// A configure that tiles a window's edges at the size it has, held
    /// for the next frame during a resize by hand, leaves the held state
    /// as it was and tells nothing; done at that frame, it takes the new
    /// state and tells the looper (Astra's review, 2026-11-29: done, it
    /// found nothing changed, and was never told).
    #[test]
    fn a_held_configure_tells_its_tiling_when_its_done() {
        let floating = (false, false, Tiling::default());
        let tiled = (false, false, Tiling { top: true, left: true, right: false, bottom: true });
        assert_eq!(held_after(floating, tiled, true), (floating, false), "held for the next frame: nothing yet");
        assert_eq!(held_after(floating, tiled, false), (tiled, true), "done: taken, and told");
        assert_eq!(held_after(tiled, tiled, false), (tiled, false), "the same: nothing told");
    }

    #[test]
    fn stretched_layer_resize_keeps_compositor_owned_axis() {
        use super::keep_stretched_layer_axes;
        use crate::{px, size};
        // Full-width row (left+right anchored): compositor already configured 1280x30,
        // stale client resize (172x30) must keep 1280 width.
        let got = keep_stretched_layer_axes(size(px(172.0), px(30.0)), size(px(1280.0), px(30.0)), Some((false, true, true, true)));
        assert_eq!(got, size(px(1280.0), px(30.0)));
        // Corner column (top+right): client owns both axes, resize shrinks 1280x30 -> 172x110.
        let corner = keep_stretched_layer_axes(size(px(172.0), px(110.0)), size(px(1280.0), px(30.0)), Some((true, false, false, true)));
        assert_eq!(corner, size(px(172.0), px(110.0)));
        // Vertically stretched layer (top+bottom): compositor owns height, client owns width.
        let vert = keep_stretched_layer_axes(size(px(200.0), px(110.0)), size(px(172.0), px(800.0)), Some((true, true, true, false)));
        assert_eq!(vert, size(px(200.0), px(800.0)));
    }
}
