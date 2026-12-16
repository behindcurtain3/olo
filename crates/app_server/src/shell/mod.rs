use std::cell::RefCell;

#[cfg(feature = "udev")]
use smithay::wayland::drm_syncobj::DrmSyncobjCachedState;

use smithay::{
    backend::renderer::utils::{RendererSurfaceStateUserData, on_commit_buffer_handler},
    desktop::{LayerMap, LayerSurface, PopupKind, PopupManager, Space, WindowSurfaceType, layer_map_for_output, space::SpaceElement},
    input::pointer::{CursorImageStatus, CursorImageSurfaceData},
    output::Output,
    reexports::{
        calloop::Interest,
        wayland_protocols::xdg::shell::server::xdg_toplevel,
        wayland_server::{
            Client, Resource,
            protocol::{wl_buffer::WlBuffer, wl_output, wl_surface::WlSurface},
        },
    },
    utils::{IsAlive, Logical, Point, Rectangle, Size},
    wayland::{
        buffer::BufferHandler,
        compositor::{
            BufferAssignment, CompositorClientState, CompositorHandler, CompositorState, SurfaceAttributes, TraversalAction, add_blocker, add_pre_commit_hook, get_parent, is_sync_subsurface,
            with_states, with_surface_tree_upward,
        },
        dmabuf::get_dmabuf,
        shell::{
            wlr_layer::{Anchor, KeyboardInteractivity, LAYER_SURFACE_ROLE, Layer, LayerSurface as WlrLayerSurface, LayerSurfaceCachedState, LayerSurfaceData, WlrLayerShellHandler, WlrLayerShellState},
            xdg::{SurfaceCachedState, XdgToplevelSurfaceData},
        },
    },
};

use crate::{
    ClientState,
    state::{AnvilState, Backend},
};

mod autofit;
pub mod autotile;
pub mod bundles;
pub mod deco;
pub mod directional;
mod element;
pub mod glide;
pub mod glow;
mod grabs;
pub mod groups;
pub mod modes;
pub mod pip;
pub mod reshape;
pub mod rounds;
pub mod shadow;
pub mod snap;
pub mod spring;
pub mod tabdrag;
pub mod tiling;
mod wm;
pub use wm::live;
mod xdg;
pub use xdg::MenuBook;

pub(crate) use self::deco::fill;
pub use self::element::*;
pub use self::grabs::*;

/// A layer's position on one output. Smithay arranges layers in whole
/// points. Rounding a scaled height or width can put the last pixel past
/// the screen, or a pixel short. Count back from the physical edge,
/// keeping the gap for any margin or exclusive zone.
pub(crate) struct LayerFrame {
    /// The origin where the layer is drawn and the span it takes for input.
    pub rect: Rectangle<f64, Logical>,
    /// The surface's own coordinate space.
    pub size: Size<i32, Logical>,
}

pub(crate) fn layer_frame(output: &Output, map: &LayerMap, layer: &LayerSurface) -> Option<LayerFrame> {
    let g = map.layer_geometry(layer)?;
    let mut rect = g.to_f64();
    let scale = output.current_scale().fractional_scale();
    if scale != 1.0 {
        let anchor = layer.cached_state().anchor;
        let right = anchor.contains(Anchor::RIGHT) && !anchor.contains(Anchor::LEFT);
        let bottom = anchor.contains(Anchor::BOTTOM) && !anchor.contains(Anchor::TOP);
        if (right || bottom) && let Some(screen) = crate::capture::size(output) {
            let place = |pixels: i32, start: i32, length: i32| {
                let edge = pixels as f64 / scale;
                let gap = edge.round() - start as f64 - length as f64;
                let end = pixels as f64 - (gap * scale).round();
                let at = (end - (length as f64 * scale).round()) / scale;
                // Pointer motion spans the output rounded up to whole points.
                let limit = if gap == 0.0 { edge.ceil() } else { end / scale };
                (at, limit - at)
            };
            if right {
                (rect.loc.x, rect.size.w) = place(screen.w, g.loc.x, g.size.w);
            }
            if bottom {
                (rect.loc.y, rect.size.h) = place(screen.h, g.loc.y, g.size.h);
            }
        }
    }
    Some(LayerFrame { rect, size: g.size })
}

impl LayerFrame {
    /// Keep the last pixel inside the surface even when its rounded
    /// edge runs past the client's last point. Wayland sends 24.8 coordinates.
    pub fn local(&self, at: Point<f64, Logical>) -> Point<f64, Logical> {
        let axis = |p: f64, span: f64, length: i32| {
            let end = length as f64;
            if span == end { p } else if p < span { p.min(end - 1.0 / 256.0) } else { p.max(end) }
        };
        let p = at - self.rect.loc;
        Point::from((axis(p.x, self.rect.size.w, self.size.w), axis(p.y, self.rect.size.h, self.size.h)))
    }
}

/// The menus of the layer surfaces on `on` (in that order, each layer's
/// front first), each with where it is on `output`. Like any menu they go
/// over the windows and every layer surface but the Overlay layer's, not
/// with their own surface, where smithay would put them: the desktop's
/// (Background, Bottom) would go under the windows, and Deskbar's under a
/// notification banner, a Top layer surface that came after it. render.rs
/// draws them there, and `surface_under` finds them there.
pub fn layer_menus(output: &Output, on: &[Layer]) -> Vec<(WlSurface, Point<f64, Logical>)> {
    let map = layer_map_for_output(output);
    on.iter()
        .flat_map(|&layer| map.layers_on(layer).rev())
        .filter(|l| crate::rescue::shows_layer(l))
        .flat_map(|l| PopupManager::popups_for_surface(l.wl_surface()).map(move |(p, offset)| (l, p, offset)))
        .filter_map(|(l, p, offset)| {
            let at = layer_frame(output, &map, l)?.rect.loc;
            Some((p.wl_surface().clone(), at + (offset - p.geometry().loc).to_f64()))
        })
        .collect()
}

/// The layers whose menus `layer_menus` lifts: all but the Overlay's,
/// the upper first.
pub const MENU_LAYERS: [Layer; 3] = [Layer::Top, Layer::Bottom, Layer::Background];

#[derive(Default)]
pub struct FullscreenSurface(RefCell<Option<WindowElement>>);

impl FullscreenSurface {
    pub fn set(&self, window: WindowElement) {
        *self.0.borrow_mut() = Some(window);
    }

    pub fn get(&self) -> Option<WindowElement> {
        let mut window = self.0.borrow_mut();
        if window.as_ref().map(|w| !w.alive()).unwrap_or(false) {
            *window = None;
        }
        window.clone()
    }

    pub fn clear(&self) -> Option<WindowElement> {
        self.0.borrow_mut().take()
    }

    /// Clear and return the stored window if it satisfies `pred` (or is no
    /// longer alive), leaving any other window's fullscreen slot untouched.
    pub fn clear_if(&self, pred: impl FnOnce(&WindowElement) -> bool) -> Option<WindowElement> {
        let mut slot = self.0.borrow_mut();
        if slot.as_ref().is_some_and(|w| !w.alive() || pred(w)) { slot.take() } else { None }
    }
}

/// The window filling `output` full screen, while it shows there: on the
/// workspace showing (parked on another, by a switch or a move, it's
/// kept as the display's for when it's back, but not drawn over this
/// one or given its clicks: a full-screen Viewer stayed over workspace 2
/// after a switch to it; tile-qa), still full screen (a window that left
/// full screen must never trap the display in fullscreen rendering), and
/// not in Rescue.
pub fn shown_fullscreen(space: &Space<WindowElement>, output: &Output) -> Option<WindowElement> {
    let w = output.user_data().get::<FullscreenSurface>()?.get()?;
    // (And on this display: put on another meanwhile, it isn't drawn
    // filling this one.)
    (w.meta().fullscreen.get() && space.element_location(&w).is_some() && !crate::rescue::active() && space.outputs_for_element(&w).contains(output)).then_some(w)
}

/// The windows in front of `full`, the window filling `output`, that
/// show on it, the front one first. A new window comes up in front
/// (`new_toplevel`), and a display filled by one window drew that one
/// alone and gave it every click: a password dialog asked for while
/// Olo Setup filled the screen (a stock Fedora 45, 2026-11-07) had the
/// keyboard but was never seen, and Setup waited for it.
pub fn in_front_of_fullscreen(space: &Space<WindowElement>, output: &Output, full: &WindowElement) -> Vec<WindowElement> {
    let Some(region) = space.output_geometry(output) else { return Vec::new() };
    space.elements().rev().take_while(|w| *w != full).filter(|w| !w.meta().fullscreen.get() && space.element_bbox(w).is_some_and(|b| region.overlaps(b))).cloned().collect()
}

impl<BackendData: Backend> BufferHandler for AnvilState<BackendData> {
    fn buffer_destroyed(&mut self, _buffer: &WlBuffer) {
        self.backend_data.buffer_gone();
    }
}

impl<BackendData: Backend> CompositorHandler for AnvilState<BackendData> {
    fn compositor_state(&mut self) -> &mut CompositorState {
        &mut self.compositor_state
    }
    fn client_compositor_state<'a>(&self, client: &'a Client) -> &'a CompositorClientState {
        if let Some(state) = client.get_data::<ClientState>() {
            return &state.compositor_state;
        }
        panic!("Unknown client data type")
    }

    fn new_surface(&mut self, surface: &WlSurface) {
        add_pre_commit_hook::<Self, _>(surface, move |state, _dh, surface| {
            // (A watched surface's new buffer: its ticket goes with the
            // commit, `surface_sight`.)
            state.sight_ticket(surface);
            // A tile drawing a drag's step waits for the rest (`rounds`),
            // and for its fence, which may come after the rest: the round
            // shows once all are drawn on the GPU.
            let round = state.round_commit(surface);
            #[cfg(feature = "udev")]
            let mut acquire_point = None;
            let maybe_dmabuf = with_states(surface, |surface_data| {
                #[cfg(feature = "udev")]
                acquire_point.clone_from(&surface_data.cached_state.get::<DrmSyncobjCachedState>().pending().acquire_point);
                surface_data.cached_state.get::<SurfaceAttributes>().pending().buffer.as_ref().and_then(|assignment| match assignment {
                    BufferAssignment::NewBuffer(buffer) => get_dmabuf(buffer).cloned().ok(),
                    _ => None,
                })
            });
            if tracing::enabled!(target: "olo::rounds", tracing::Level::DEBUG) && state.round.is_some() {
                tracing::debug!(target: "olo::rounds", surface = ?surface.id(), ?round, dmabuf = maybe_dmabuf.is_some(), checking = maybe_dmabuf.as_ref().is_some_and(|d| state.backend_data.dmabuf_gate(d).is_some()), "commit");
            }
            if let Some(dmabuf) = maybe_dmabuf {
                // Not shown before it is checked (`dmabuf_check`).
                if let Some(gate) = state.backend_data.dmabuf_gate(&dmabuf)
                    && let Some(client) = surface.client()
                {
                    gate.hold(client);
                    // (A round's: it waits for the check too, else it shows
                    // without this, which lands after it, a step or more
                    // behind, the next ones queued behind it.)
                    if let Some(n) = round {
                        gate.in_round(surface.clone(), n);
                        state.round_fenced(surface);
                    }
                    add_blocker(surface, gate);
                }
                #[cfg(feature = "udev")]
                if let Some(acquire_point) = acquire_point
                    && let Ok((blocker, source)) = acquire_point.generate_blocker()
                {
                    let client = surface.client().unwrap();
                    let fenced = surface.clone();
                    let res = state.handle.insert_source(source, move |_, _, data| {
                        let dh = data.display_handle.clone();
                        tracing::debug!(target: "olo::rounds", surface = ?fenced.id(), ?round, "fence signalled");
                        data.client_compositor_state(&client).blocker_cleared(data, &dh);
                        if let Some(n) = round {
                            data.round_ready(&fenced, n);
                        }
                        Ok(())
                    });
                    if res.is_ok() {
                        add_blocker(surface, blocker);
                        if round.is_some() {
                            state.round_fenced(surface);
                        }
                        return;
                    }
                }
                if let Ok((blocker, source)) = dmabuf.generate_blocker(Interest::READ)
                    && let Some(client) = surface.client()
                {
                    let fenced = surface.clone();
                    let res = state.handle.insert_source(source, move |_, _, data| {
                        let dh = data.display_handle.clone();
                        tracing::debug!(target: "olo::rounds", surface = ?fenced.id(), ?round, "fence signalled");
                        data.client_compositor_state(&client).blocker_cleared(data, &dh);
                        if let Some(n) = round {
                            data.round_ready(&fenced, n);
                        }
                        Ok(())
                    });
                    if res.is_ok() {
                        add_blocker(surface, blocker);
                        if round.is_some() {
                            state.round_fenced(surface);
                        }
                    }
                }
            }
        });
    }

    fn commit(&mut self, surface: &WlSurface) {
        let t = std::time::Instant::now();
        self.commit_inner(surface);
        self.timings.phase("commit", t);
        self.timings.within(|| format!("a commit ({})", smithay::wayland::compositor::get_role(surface).unwrap_or("no role")), t);
    }
}

impl<BackendData: Backend + 'static> AnvilState<BackendData> {
    fn commit_inner(&mut self, surface: &WlSurface) {
        // (A key or a click followed to the display: this may be its
        // program's answer. One comparison when none is followed.)
        if self.felt.awaits_drawing()
            && let Some(client) = surface.client()
        {
            self.felt.drew(&client.id(), std::time::Instant::now());
        }
        on_commit_buffer_handler::<Self>(surface);
        self.backend_data.early_import(surface);
        let mut root = surface.clone();
        while let Some(parent) = get_parent(&root) {
            root = parent;
        }
        let mapped = self.window_for_surface(&root);
        let parked = if mapped.is_none() && smithay::wayland::compositor::get_role(&root) == Some(smithay::wayland::shell::xdg::XDG_TOPLEVEL_ROLE) {
            self.parked.0.borrow().iter().find(|w| w.wl_surface().as_deref() == Some(&root)).cloned()
        } else {
            None
        };
        if let Some(window) = mapped.as_ref().or(parked.as_ref()) {
            self.wake_for(window, parked.is_some());
        } else {
            // A popup, layer or pointer can appear on any display.
            self.backend_data.wake(None);
        }

        if !is_sync_subsurface(surface) {
            if let Some(window) = mapped {
                window.0.on_commit();

                if &root == surface {
                    place_resized_window(&mut self.space, surface, &window);
                    // Drawn since it came to the front of its group: it
                    // shows (`Decoration::fronting`).
                    if window.decorated() && groups::drew_while_fronting(&mut window.decoration()) {
                        self.backend_data.wake(None);
                    }
                    // Of one size both ways (an alert): no zoom box on its
                    // tab (`Decoration::fixed`), as its sizes say now.
                    let fixed = with_states(surface, |st| {
                        let mut cached = st.cached_state.get::<SurfaceCachedState>();
                        let c = cached.current();
                        one_size(c.min_size, c.max_size)
                    });
                    if window.decoration().fixed != fixed {
                        window.decoration().fixed = fixed;
                        self.backend_data.wake(None);
                    }
                    self.place_on_content(surface, &window);
                    // Come on screen: if under the pointer, it has it
                    // (its cursor) without waiting for the pointer to move;
                    // fitted to displays that changed before it drew.
                    // Gone off screen via a null-buffer unmap: Smithay
                    // resets the xdg role and its Fullscreen state without
                    // calling unfullscreen_request, so drop our fullscreen
                    // flag and output slot too.
                    let (appeared, unmapped) = shown_transition(surface);
                    if unmapped {
                        self.screen_fill_surface_gone(surface);
                    }
                    if appeared {
                        if window.meta().refit_on_map.replace(false) {
                            self.refit(&window);
                        }
                        self.repoint_soon();
                    } else if unmapped && window.meta().fullscreen.replace(false) {
                        if let Some(before) = window.meta().before_fullscreen.take() {
                            self.space.relocate_element(&window, before.loc);
                        }
                        self.clear_fullscreen_surface(surface, None);
                        self.repoint_soon();
                        self.handle.insert_idle(|state| state.pointer_hide_apply());
                    }
                    let buffer_offset = with_states(surface, |states| states.cached_state.get::<SurfaceAttributes>().current().buffer_delta.take());

                    if let Some(buffer_offset) = buffer_offset {
                        let current_loc = self.space.element_location(&window).unwrap();
                        self.space.relocate_element(&window, current_loc + buffer_offset);
                    }
                    self.keep_centred(surface, &window);
                    let held = self.held_size(&window);
                    keep_on_screen(&mut self.space, surface, &window, held);
                    self.tile_follower_drew(&window);
                    self.keep_in_tile_area(&window);
                    if tracing::enabled!(target: "olo::rounds", tracing::Level::DEBUG) && (self.tile_drag.as_ref().is_some_and(|d| d.moves(&window)) || self.round_has(&window)) {
                        tracing::debug!(target: "olo::rounds", window = window.id(), geometry = ?self.space.element_geometry(&window), "drag window committed");
                    }
                }
            } else if &root == surface && let Some(window) = parked {
                let (_, unmapped) = shown_transition(surface);
                if unmapped && window.meta().fullscreen.replace(false) {
                    if let Some(before) = window.meta().before_fullscreen.take() {
                        window.meta().saved_location.set(before.loc);
                    }
                    self.clear_fullscreen_surface(surface, None);
                }
            }
        }
        self.popups.commit(surface);

        if matches!(&self.cursor_status, CursorImageStatus::Surface(cursor_surface) if cursor_surface == surface) {
            with_states(surface, |states| {
                let cursor_image_attributes = states.data_map.get::<CursorImageSurfaceData>();

                if let Some(mut cursor_image_attributes) = cursor_image_attributes.map(|attrs| attrs.lock().unwrap()) {
                    let buffer_delta = states.cached_state.get::<SurfaceAttributes>().current().buffer_delta.take();
                    if let Some(buffer_delta) = buffer_delta {
                        tracing::trace!(hotspot = ?cursor_image_attributes.hotspot, ?buffer_delta, "decrementing cursor hotspot");
                        cursor_image_attributes.hotspot -= buffer_delta;
                    }
                }
            });
        }

        if matches!(&self.dnd_icon, Some(icon) if &icon.surface == surface) {
            let dnd_icon = self.dnd_icon.as_mut().unwrap();
            with_states(&dnd_icon.surface, |states| {
                let buffer_delta = states.cached_state.get::<SurfaceAttributes>().current().buffer_delta.take().unwrap_or_default();
                tracing::trace!(offset = ?dnd_icon.offset, ?buffer_delta, "moving dnd offset");
                dnd_icon.offset += buffer_delta;
            });
        }

        let rounds = self.drag_in_rounds();
        ensure_initial_configure(surface, self, rounds);
        self.deskbar_drew(surface);
        self.focus_shown_layer(surface);
    }

    /// An exclusive layer (the palette, Quick Look's overlay, a window's
    /// menu) has the keyboard from when it shows, as layer-shell says, not
    /// from the next key pressed: and with the keyboard, the clipboard's
    /// offer, which the palette reads as it opens. A layer already shown
    /// that asks for the keyboard has it from that commit too: the login
    /// screen has a window on every display, and the one the password box
    /// moves to asks for it as the box comes (`olo-greeter`).
    fn focus_shown_layer(&mut self, surface: &WlSurface) {
        if smithay::wayland::compositor::get_role(surface) != Some(LAYER_SURFACE_ROLE) || self.lock.locked() {
            return;
        }
        let (came, takes, released) = with_states(surface, |states| {
            let shown = states.data_map.get::<RendererSurfaceStateUserData>().is_some_and(|d| d.lock().unwrap().buffer().is_some());
            let mut cached = states.cached_state.get::<LayerSurfaceCachedState>();
            let c = cached.current();
            let exclusive = shown && c.keyboard_interactivity == KeyboardInteractivity::Exclusive && matches!(c.layer, Layer::Top | Layer::Overlay);
            let (was, was_exclusive) = states.data_map.get_or_insert(|| LayerShown(std::cell::Cell::new((false, false)))).0.replace((shown, exclusive));
            (shown && !was, exclusive && !was_exclusive, was_exclusive && c.keyboard_interactivity == KeyboardInteractivity::None)
        });
        // Deskbar takes Escape during a drag and gives the keyboard
        // back without unmapping. A menu may already have taken it.
        if released
            && !crate::rescue::active()
            && let Some(crate::focus::KeyboardFocusTarget::LayerSurface(layer)) = self.seat.get_keyboard().and_then(|k| k.current_focus())
            && layer.wl_surface() == surface
            && layer.namespace() == "deskbar"
        {
            self.focus_topmost();
        }
        if came {
            // (Under the pointer, it has it: Quick Look over Tracker takes
            // the scroll that comes next without the pointer moving.)
            self.repoint_soon();
        } else if !takes {
            return;
        }
        let Some(layer) = self.space.outputs().find_map(|o| layer_map_for_output(o).layer_for_surface(surface, WindowSurfaceType::TOPLEVEL).cloned()) else { return };
        // In Rescue, only Rescue's own; and Rescue's that takes the
        // keyboard (the one with its terminal) as it comes, whatever had it.
        let rescue = came && crate::rescue::active() && layer.namespace() == olo_protocol::rescue::NAMESPACE && layer.can_receive_keyboard_focus();
        if !crate::rescue::shows_layer(&layer) || !(takes || rescue) {
            return;
        }
        // Menus up (Deskbar's) go, as for a window taking the keyboard
        // (`put_away_menus`): left up, they held the pointer over the
        // palette or the emoji picker, and took the keyboard back.
        self.put_away_menus_for(Some(surface));
        let keyboard = self.seat.get_keyboard().unwrap();
        keyboard.set_focus(self, Some(layer.into()), smithay::utils::SERIAL_COUNTER.next_serial());
    }
}

impl<BackendData: Backend> WlrLayerShellHandler for AnvilState<BackendData> {
    fn shell_state(&mut self) -> &mut WlrLayerShellState {
        &mut self.layer_shell_state
    }

    fn new_layer_surface(&mut self, surface: WlrLayerSurface, wl_output: Option<wl_output::WlOutput>, _layer: Layer, namespace: String) {
        // Deskbar: realtime whatever has the keyboard (`realtime::always`).
        if namespace == "deskbar"
            && let Ok(client) = self.display_handle.get_client(surface.wl_surface().id())
            && let Some(pid) = crate::state::client_pid(&client, &self.display_handle)
        {
            crate::realtime::always(pid);
        }
        let asked = wl_output.as_ref().and_then(Output::from_resource);
        // A connector can return with the same name between bind and
        // get_layer_surface. Close a request for the old output so Deskbar
        // can ask again. Mirrors and displays switched off still advertise
        // their outputs even while they are outside the desktop.
        if wl_output.is_some() && asked.as_ref().is_none_or(|o| !self.space.outputs().chain(&self.mirrors).any(|live| live == o)) {
            surface.send_close();
            return;
        }
        // The palette opens on the display in use (the focused window's,
        // else the pointer's), as shortcuts act there, not on the main one.
        let asked = asked.or_else(|| OPEN_WHERE_IN_USE.contains(&namespace.as_str()).then(|| self.active_output()).flatten());
        let auto = asked.is_none();
        let Some(output) = asked.or_else(|| self.main_output()) else {
            // No display yet (DRM finds them after the clients are back
            // from a restart): kept for the first to come, not closed, or
            // Deskbar and the desktop would have no window left and quit.
            let layer = LayerSurface::new(surface, namespace);
            layer.user_data().insert_if_missing(|| AutoOutput);
            self.homeless_layers.push(layer);
            return;
        };
        let layer = LayerSurface::new(surface, namespace);
        if auto {
            // Follows the main display when it changes.
            layer.user_data().insert_if_missing(|| AutoOutput);
        }
        let mut map = layer_map_for_output(&output);
        map.map_layer(&layer).unwrap();
    }

    /// A layer surface's popup (Deskbar's menus) only learns its parent
    /// now, after xdg-shell's `new_popup`: keep it on screen here.
    fn new_popup(&mut self, _parent: WlrLayerSurface, popup: smithay::wayland::shell::xdg::PopupSurface) {
        self.unconstrain_popup(&popup);
    }

    fn layer_destroyed(&mut self, surface: WlrLayerSurface) {
        self.homeless_layers.retain(|l| l.layer_surface() != &surface);
        // Every display's layers, those of one mirroring another too (out
        // of the space): a bar closed because its display began mirroring
        // would stay in its map, empty, and count as there when the
        // display comes back (Deskbar's, moving the tiling area over).
        let mut unmapped_on = None;
        if let Some((mut map, layer, output)) = self.space.outputs().chain(self.mirrors.iter()).find_map(|o| {
            let map = layer_map_for_output(o);
            let layer = map.layers().find(|&layer| layer.layer_surface() == &surface).cloned();
            layer.map(|layer| (map, layer, o.clone()))
        }) {
            map.unmap_layer(&layer);
            unmapped_on = Some(output);
        }
        // (The room it kept from the windows is theirs again: Deskbar quit
        // with its room unfolded, the windows fitted beside it were never
        // told: Neon's and Astra's reviews, 2026-11-28.)
        if let Some(output) = unmapped_on {
            self.usable_maybe_changed(&[output]);
        }
        // It had the keyboard (the palette, Quick Look's overlay…): give
        // it back to the window in front, or nothing would have it and
        // the next palette would find no window to act on.
        let keyboard = self.seat.get_keyboard().unwrap();
        let had_focus = match keyboard.current_focus() {
            Some(crate::focus::KeyboardFocusTarget::LayerSurface(l)) => l.layer_surface() == &surface,
            Some(f) => !f.alive(),
            None => true,
        };
        if had_focus && !self.lock.locked() {
            self.focus_topmost();
        }
    }
}

impl<BackendData: Backend> AnvilState<BackendData> {
    /// A commit can request a frame even without damage. A parked window
    /// gets its callbacks on the display showing its preview or share.
    fn wake_for(&mut self, window: &WindowElement, parked: bool) {
        if self.overview.as_ref().and_then(|o| o.dragged()).is_some_and(|id| id == window.id()) {
            // The picture can cross displays while callbacks stay on the original.
            self.backend_data.wake(None);
        } else if !parked {
            let on = self.space.outputs_for_element(window);
            if !on.is_empty() {
                self.backend_data.wake(Some(&on));
            }
        } else if let Some(cell) = self.overview.as_ref().and_then(|o| o.cells.iter().find(|c| c.window == *window))
            && let Some(output) = self.space.outputs().find(|o| o.name() == cell.output)
        {
            self.backend_data.wake(Some(std::slice::from_ref(output)));
        } else if self.captures.live()
            && let Some(output) = self.display_of(window)
        {
            let workspace = window.meta().workspace.get().filter(|_| !window.meta().minimized.get());
            if self.captures.follows(&output, self.settings.workspace_count.saturating_sub(1), window.id(), workspace) {
                self.backend_data.wake(Some(std::slice::from_ref(&output)));
            }
        }
    }

    /// The window under `pos` (global), front first, as
    /// `Space::element_under` finds it (its bounding box, then its input
    /// region, from where it's drawn), but not one kept to another display
    /// (`WindowMeta::confined`) at a point outside that display.
    pub fn window_under(&self, pos: impl Into<Point<f64, Logical>>) -> Option<(&WindowElement, Point<i32, Logical>)> {
        let pos = pos.into();
        let elsewhere = |w: &WindowElement| w.meta().confined.borrow().as_ref().is_some_and(|(_, c)| !c.to_f64().contains(pos));
        // (Smithay's own, which reads each window's box from its list: the
        // window there unless it's kept to another display. Looked for one
        // by one instead, each window's box and place searched out, every
        // move cost 0.4 µs more with six windows.)
        let found = self.space.element_under(pos)?;
        if !elsewhere(found.0) {
            return Some(found);
        }
        self.space.elements().rev().find_map(|w| {
            if elsewhere(w) {
                return None;
            }
            if !self.space.element_bbox(w)?.to_f64().contains(pos) {
                return None;
            }
            let at = self.space.element_location(w)? - smithay::desktop::space::SpaceElement::geometry(w).loc;
            smithay::desktop::space::SpaceElement::is_in_input_region(w, &(pos - at.to_f64())).then_some((w, at))
        })
    }

    pub fn window_for_surface(&self, surface: &WlSurface) -> Option<WindowElement> {
        self.space.elements().find(|window| window.wl_surface().map(|s| &*s == surface).unwrap_or(false)).cloned()
    }
}

#[derive(Default)]
pub struct SurfaceData {
    pub geometry: Option<Rectangle<i32, Logical>>,
    pub resize_state: ResizeState,
    /// The size the window was last kept on screen at.
    pub fitted: Option<Size<i32, Logical>>,
}

// Smithay runs post-commit hooks before CompositorHandler::commit.
// Window::on_commit refreshes the geometry, so place the resized window
// after it runs. Use the new size to hold the opposite edges in place.
fn place_resized_window(space: &mut Space<WindowElement>, surface: &WlSurface, window: &WindowElement) {
    let resize = with_states(surface, |states| {
        match states.data_map.get::<RefCell<SurfaceData>>()?.borrow().resize_state {
            ResizeState::Resizing(data) => Some((data, None)),
            ResizeState::WaitingForFinalAck(released, _) | ResizeState::WaitingForCommit(released) => Some((released.resize, Some(released.location))),
            ResizeState::NotResizing => None,
        }
    });
    let Some((resize, anchored_at)) = resize else { return };
    let Some(loc) = space.element_location(window) else { return };
    let moved_after_release = anchored_at.is_some_and(|at| at != loc);

    let mut new_loc = loc;
    if !moved_after_release && resize.edges.intersects(ResizeEdge::TOP_LEFT) {
        let size = window.0.geometry().size;
        if resize.edges.intersects(ResizeEdge::LEFT) {
            new_loc.x = resize.initial_window_location.x + resize.initial_window_size.w - size.w;
        }
        if resize.edges.intersects(ResizeEdge::TOP) {
            new_loc.y = resize.initial_window_location.y + resize.initial_window_size.h - size.h;
        }
        if loc != new_loc {
            space.relocate_element(window, new_loc);
        }
    }
    if anchored_at.is_some_and(|at| at != new_loc) {
        with_states(surface, |states| {
            let mut data = states.data_map.get::<RefCell<SurfaceData>>().unwrap().borrow_mut();
            if moved_after_release {
                data.resize_state = ResizeState::NotResizing;
            } else if let ResizeState::WaitingForFinalAck(released, _) | ResizeState::WaitingForCommit(released) = &mut data.resize_state {
                released.location = new_loc;
            }
        });
    }
}

/// When a window first takes a size, or the app resizes it, slide it so
/// all of it (tab included) is on the screen it is mostly on, where it
/// can be: a window opened at the cascade position that is taller than
/// the room below it moves up instead of hanging off the bottom. Windows
/// the user is resizing, ones put back where they were, and a size the
/// window was asked to take (zoomed, tiled, unzoomed: Olo placed it) are
/// left alone.
///
/// An app doesn't make its window bigger than the screen, or change the
/// size Olo holds it to (`held`, width and height: zoomed, tiled): it is
/// asked back to the size it was given, or to fit the screen, unless its
/// minimum size leaves no choice.
fn keep_on_screen(space: &mut Space<WindowElement>, surface: &WlSurface, window: &WindowElement, held: (bool, bool)) {
    // (Kept to a display by Scrolling, which puts its columns past the
    // display's edges on purpose: pulled back on, onto whichever display
    // its middle was over, it covered the columns there.)
    if window.meta().confined.borrow().is_some() {
        return;
    }
    let Some(geo) = space.element_geometry(window) else { return };
    if geo.size.w <= 0 || geo.size.h <= 0 {
        return;
    }
    let changed = with_states(surface, |states| {
        let data = states.data_map.get_or_insert(|| RefCell::new(SurfaceData::default()));
        let mut data = data.borrow_mut();
        if data.fitted == Some(geo.size) || !matches!(data.resize_state, ResizeState::NotResizing) {
            return false;
        }
        data.fitted = Some(geo.size);
        true
    });
    if !changed {
        return;
    }
    // (Worked out before taking the surface's lock again.)
    let content = window.inner_size(geo.size);
    let asked = window.0.toplevel().and_then(|t| t.with_committed_state(|s| s.and_then(|s| s.size)));
    if asked == Some(content) {
        return;
    }
    let Some(toplevel) = window.0.toplevel() else { return };
    // (Fullscreen: the display's size, whatever it draws.)
    if toplevel.with_pending_state(|s| s.states.contains(xdg_toplevel::State::Fullscreen)) {
        return;
    }
    let least = with_states(surface, |states| states.cached_state.get::<SurfaceCachedState>().current().min_size);
    let (hold_w, hold_h) = held;
    if (hold_w || hold_h)
        && let Some(given) = toplevel.with_pending_state(|s| s.size)
    {
        let back = (hold_w && content.w != given.w && given.w >= least.w) || (hold_h && content.h != given.h && given.h >= least.h);
        if back {
            if !grabs::awaiting_ack(toplevel) {
                let size = Size::from((if hold_w { given.w } else { content.w }, if hold_h { given.h } else { content.h }));
                toplevel.with_pending_state(|s| s.size = Some(size));
                toplevel.send_configure();
            }
            return;
        }
    }
    let overlap = |o: &Output| space.output_geometry(o).and_then(|g| g.intersection(geo)).map_or(0, |r| r.size.w as i64 * r.size.h as i64);
    let middle = (geo.loc + geo.size.downscale(2).to_point()).to_f64();
    let Some(zone) = space.output_under(middle).next().or_else(|| space.outputs().filter(|o| overlap(o) > 0).max_by_key(|o| overlap(o))).or_else(|| space.outputs().next()).and_then(|o| {
        let g = space.output_geometry(o)?;
        let z = layer_map_for_output(o).non_exclusive_zone();
        Some(Rectangle::new(g.loc + z.loc, z.size))
    }) else {
        return;
    };
    const MARGIN: i32 = 8;
    // (Put back where it was, it stays there: but not with its foot off
    // the display, as a window put back at a place it had on another
    // scale was, its bottom border and scroll arrow gone: Opus's and
    // Neon's looks, 2026-11-29.)
    if window.meta().put_back.replace(false) && zone.contains(geo.loc) && geo.loc.y + geo.size.h + MARGIN <= zone.loc.y + zone.size.h {
        return;
    }
    // A side it took as it was asked is Olo's too: a window put in a
    // group is asked for the group's size, and one that can't be as
    // narrow is wider, but as tall as the group (fitting that would
    // move the whole group).
    let keep_w = hold_w || asked.is_some_and(|a| a.w == content.w);
    let keep_h = hold_h || asked.is_some_and(|a| a.h == content.h);
    // Too big for the screen: as big as fits (or as small as it can be).
    let room = |span: i32, frame: i32, least: i32, now: i32| (span - 2 * MARGIN - frame).max(least).min(now);
    let fitting = Size::from((
        if keep_w { content.w } else { room(zone.size.w, geo.size.w - content.w, least.w, content.w) },
        if keep_h { content.h } else { room(zone.size.h, geo.size.h - content.h, least.h, content.h) },
    ));
    if fitting != content {
        toplevel.with_pending_state(|s| s.size = Some(fitting));
        toplevel.send_configure();
    }
    let fit = |pos: i32, len: i32, lo: i32, span: i32| {
        let hi = lo + span;
        if pos + len + MARGIN > hi { (hi - len - MARGIN).max(lo + MARGIN).min(pos) } else { pos }
    };
    let x = fit(geo.loc.x, geo.size.w, zone.loc.x, zone.size.w);
    let y = fit(geo.loc.y, geo.size.h, zone.loc.y, zone.size.h);
    if (x, y) != (geo.loc.x, geo.loc.y) {
        let loc = space.element_location(window).unwrap_or_default();
        space.relocate_element(window, loc + Point::from((x - geo.loc.x, y - geo.loc.y)));
    }
}

/// Whether a layer surface had a buffer at its last commit, and whether
/// it then asked for the keyboard (`focus_shown_layer`).
struct LayerShown(std::cell::Cell<(bool, bool)>);

/// Whether a window whose app gives it these least and most sizes is of
/// one size both ways (an alert; a most of 0 is none), so can't be
/// zoomed (`Decoration::fixed`).
fn one_size(min: Size<i32, Logical>, max: Size<i32, Logical>) -> bool {
    max.w > 0 && max.h > 0 && min.w == max.w && min.h == max.h
}

/// Whether a window's surface had a buffer at its last commit (`shown_transition`).
struct WindowShown(std::cell::Cell<bool>);

/// Whether `surface` (a window's) transitioned into (`came`) or out of
/// (`went`, null-buffer unmap) having a buffer on this commit.
fn shown_transition(surface: &WlSurface) -> (bool, bool) {
    with_states(surface, |states| {
        let shown = states.data_map.get::<RendererSurfaceStateUserData>().is_some_and(|d| d.lock().unwrap().buffer().is_some());
        let was = states.data_map.get_or_insert(|| WindowShown(std::cell::Cell::new(false))).0.replace(shown);
        (shown && !was, !shown && was)
    })
}

fn ensure_initial_configure<B: Backend + 'static>(surface: &WlSurface, state: &mut AnvilState<B>, rounds: bool) {
    let space = &state.space;
    with_surface_tree_upward(
        surface,
        (),
        |_, _, _| TraversalAction::DoChildren(()),
        |_, states, _| {
            states.data_map.insert_if_missing(|| RefCell::new(SurfaceData::default()));
        },
        |_, _, _| true,
    );

    if let Some(window) = space.elements().find(|window| window.wl_surface().map(|s| &*s == surface).unwrap_or(false)).cloned() {
        // send the initial configure if relevant
        if let Some(toplevel) = window.0.toplevel() {
            let initial_configure_sent = with_states(surface, |states| states.data_map.get::<XdgToplevelSurfaceData>().unwrap().lock().unwrap().initial_configure_sent);
            if !initial_configure_sent {
                toplevel.send_configure();
            }
            let resizing = with_states(surface, |states| states.data_map.get::<RefCell<SurfaceData>>().is_some_and(|d| matches!(d.borrow().resize_state, ResizeState::Resizing(_))));
            // (In rounds, the next size goes with the round: `rounds`.)
            if resizing && !rounds {
                grabs::resize_caught_up(toplevel);
            }
        }

        with_states(surface, |states| {
            let mut data = states.data_map.get::<RefCell<SurfaceData>>().unwrap().borrow_mut();

            // Finish resizing.
            if let ResizeState::WaitingForCommit(_) = data.resize_state {
                data.resize_state = ResizeState::NotResizing;
            }
        });

        return;
    }

    // A window can be parked before its first commit or remap. A tick
    // before this commit could not send it a configure yet.
    if smithay::wayland::compositor::get_role(surface) == Some(smithay::wayland::shell::xdg::XDG_TOPLEVEL_ROLE)
        && let Some(window) = state.parked.0.borrow().iter().find(|window| window.wl_surface().as_deref() == Some(surface))
    {
        if let Some(toplevel) = window.0.toplevel()
            && !toplevel.is_initial_configure_sent()
        {
            AnvilState::<B>::set_suspended(toplevel, !state.followed_ids().contains(&window.id()));
            toplevel.send_configure();
        }
        return;
    }

    if let Some(popup) = state.popups.find_popup(surface) {
        let popup = match popup {
            PopupKind::Xdg(ref popup) => popup,
            // Doesn't require configure
            PopupKind::InputMethod(ref _input_popup) => {
                return;
            }
        };

        if !popup.is_initial_configure_sent() {
            // NOTE: This should never fail as the initial configure is always
            // allowed.
            popup.send_configure().expect("initial configure failed");
        }

        return;
    };

    if let Some(output) = space.outputs().find(|o| {
        let map = layer_map_for_output(o);
        map.layer_for_surface(surface, WindowSurfaceType::TOPLEVEL).is_some()
    }) {
        let initial_configure_sent = with_states(surface, |states| states.data_map.get::<LayerSurfaceData>().unwrap().lock().unwrap().initial_configure_sent);

        let mut map = layer_map_for_output(output);

        // arrange the layers before sending the initial configure
        // to respect any size the client may have sent
        map.arrange();
        // send the initial configure if relevant
        if !initial_configure_sent {
            let layer = map.layer_for_surface(surface, WindowSurfaceType::TOPLEVEL).unwrap();

            layer.layer_surface().send_configure();
        }
    };
}

fn place_new_window(space: &mut Space<WindowElement>, pointer_location: Point<f64, Logical>, window: &WindowElement, activate: bool) {
    // place the window at a random location on same output as pointer
    // or if there is not output in a [0;800]x[0;800] square

    let output = space.output_under(pointer_location).next().or_else(|| space.outputs().next()).cloned();
    let output_geometry = output
        .and_then(|o| {
            let geo = space.output_geometry(&o)?;
            let map = layer_map_for_output(&o);
            let zone = map.non_exclusive_zone();
            Some(Rectangle::new(geo.loc + zone.loc, zone.size))
        })
        .unwrap_or_else(|| Rectangle::from_size((800, 800).into()));

    // set the initial toplevel bounds
    #[allow(irrefutable_let_patterns)]
    if let Some(toplevel) = window.0.toplevel() {
        toplevel.with_pending_state(|state| {
            state.bounds = Some(output_geometry.size);
        });
    }

    // BeOS-style cascade: the first diagonal slot no other window sits on.
    const STEP: i32 = 24;
    const ORIGIN: Point<i32, Logical> = Point::new(48, 40);
    let taken: Vec<Point<i32, Logical>> = space.elements().filter(|w| *w != window).filter_map(|w| space.element_location(w)).collect();
    let slots = ((output_geometry.size.h / 3) / STEP).max(1);
    let n = (0..slots)
        .find(|i| {
            let p = output_geometry.loc + ORIGIN + Point::from((i * STEP, i * STEP));
            !taken.contains(&p)
        })
        .unwrap_or(0);
    let Point { x, y, .. } = output_geometry.loc + ORIGIN + Point::from((n * STEP, n * STEP));

    space.map_element(window.clone(), (x, y), activate);
}

/// Where outputs go, in logical coordinates: each at its saved position
/// (Preferences ▸ Display) unless that would overlap one already placed;
/// the rest in a row to the right. The whole layout is then shifted to
/// start at (0, 0), which keeps it stable however it was dragged.
pub fn arrange(outputs: &[(String, Size<i32, Logical>)], saved: impl Fn(&str) -> Option<(i32, i32)>) -> Vec<Point<i32, Logical>> {
    let mut placed: Vec<Option<Rectangle<i32, Logical>>> = vec![None; outputs.len()];
    for (i, (name, size)) in outputs.iter().enumerate() {
        let Some(pos) = saved(name) else { continue };
        let r = Rectangle::new(pos.into(), *size);
        if !placed.iter().flatten().any(|p| p.overlaps(r)) {
            placed[i] = Some(r);
        }
    }
    for (i, (_, size)) in outputs.iter().enumerate() {
        if placed[i].is_none() {
            let rects: Vec<_> = placed.iter().flatten().copied().collect();
            let x = rects.iter().map(|r| r.loc.x + r.size.w).max().unwrap_or(0);
            let y = rects.iter().map(|r| r.loc.y).min().unwrap_or(0);
            placed[i] = Some(Rectangle::new((x, y).into(), *size));
        }
    }
    let mut rects: Vec<_> = placed.into_iter().flatten().collect();
    close_gaps(&mut rects);
    let min_x = rects.iter().map(|r| r.loc.x).min().unwrap_or(0);
    let min_y = rects.iter().map(|r| r.loc.y).min().unwrap_or(0);
    rects.iter().map(|r| r.loc - Point::from((min_x, min_y))).collect()
}

/// Whether two screens share a stretch of edge (the pointer can cross).
fn touching(a: &Rectangle<i32, Logical>, b: &Rectangle<i32, Logical>) -> bool {
    let (ar, ab, br, bb) = (a.loc.x + a.size.w, a.loc.y + a.size.h, b.loc.x + b.size.w, b.loc.y + b.size.h);
    let y_shared = a.loc.y.max(b.loc.y) < ab.min(bb);
    let x_shared = a.loc.x.max(b.loc.x) < ar.min(br);
    a.overlaps(*b) || (ar == b.loc.x || br == a.loc.x) && y_shared || (ab == b.loc.y || bb == a.loc.y) && x_shared
}

/// The screens reachable from `from` across shared edges.
fn reachable(rects: &[Rectangle<i32, Logical>], from: usize) -> Vec<usize> {
    let mut seen = vec![from];
    let mut i = 0;
    while i < seen.len() {
        let r = rects[seen[i]];
        for (j, other) in rects.iter().enumerate() {
            if !seen.contains(&j) && touching(&r, other) {
                seen.push(j);
            }
        }
        i += 1;
    }
    seen
}

/// Screens that don't touch the rest move over until they do: a gap (left
/// by a screen that was between them and is unplugged, or saved by an
/// older version) would leave the pointer unable to reach them. Nearest
/// first, keeping each one's side and, where it can, its offset.
fn close_gaps(rects: &mut [Rectangle<i32, Logical>]) {
    for _ in 0..rects.len() {
        let group = reachable(rects, 0);
        if group.len() == rects.len() {
            return;
        }
        let gap = |a: &Rectangle<i32, Logical>, b: &Rectangle<i32, Logical>| {
            let dx = (a.loc.x - (b.loc.x + b.size.w)).max(b.loc.x - (a.loc.x + a.size.w)).max(0);
            let dy = (a.loc.y - (b.loc.y + b.size.h)).max(b.loc.y - (a.loc.y + a.size.h)).max(0);
            dx + dy
        };
        let Some((i, j)) = (0..rects.len()).filter(|i| !group.contains(i)).flat_map(|i| group.iter().map(move |&j| (i, j))).min_by_key(|&(i, j)| gap(&rects[i], &rects[j])) else {
            return;
        };
        let (a, b) = (rects[i], rects[j]);
        let y_shared = a.loc.y.max(b.loc.y) < (a.loc.y + a.size.h).min(b.loc.y + b.size.h);
        let x_shared = a.loc.x.max(b.loc.x) < (a.loc.x + a.size.w).min(b.loc.x + b.size.w);
        let beside = if a.loc.x >= b.loc.x + b.size.w { b.loc.x + b.size.w - a.loc.x } else { b.loc.x - a.loc.x - a.size.w };
        let below = if a.loc.y >= b.loc.y + b.size.h { b.loc.y + b.size.h - a.loc.y } else { b.loc.y - a.loc.y - a.size.h };
        let delta: Point<i32, Logical> = if y_shared {
            (beside, 0).into()
        } else if x_shared {
            (0, below).into()
        } else {
            // Diagonal: beside it, tops lined up.
            (beside, b.loc.y - a.loc.y).into()
        };
        // Its own neighbours come along; if that would overlap, it goes
        // alone to the right of the rightmost screen.
        let moving: Vec<usize> = reachable(rects, i);
        let fits = moving.iter().all(|&m| {
            let moved = Rectangle::new(rects[m].loc + delta, rects[m].size);
            group.iter().all(|&g| !moved.overlaps(rects[g]))
        });
        if fits {
            for m in moving {
                rects[m].loc += delta;
            }
        } else {
            let right = group.iter().map(|&g| rects[g]).max_by_key(|r| r.loc.x + r.size.w).unwrap_or(b);
            rects[i].loc = (right.loc.x + right.size.w, right.loc.y).into();
        }
    }
}

/// Layer surfaces (by namespace) that, naming no output, open on the
/// display in use rather than the main one: called up from the keyboard
/// to work there.
const OPEN_WHERE_IN_USE: &[&str] = &["palette"];

/// Marks a layer surface placed on the main display because it didn't
/// name an output.
#[derive(Debug)]
pub struct AutoOutput;

/// Where a screen was when the windows were last arranged on the screens
/// (`fixup_positions`).
#[derive(Default)]
struct Arranged(std::cell::Cell<Option<Rectangle<i32, Logical>>>);

/// Temporarily map a returning output clear of all the others. Windows
/// can move onto it before fixup_positions assigns its final coordinates.
pub(crate) fn map_beside_desktop(space: &mut Space<WindowElement>, output: &Output) {
    let x = space.outputs().filter_map(|o| space.output_geometry(o)).map(|g| g.loc.x + g.size.w).max().unwrap_or(0);
    if let Some(old) = output.user_data().get::<Arranged>() {
        old.0.set(None);
    }
    space.map_output(output, (x, 0));
}

pub fn fixup_positions(space: &mut Space<WindowElement>, display: &olo_protocol::DisplaySettings, pointer_location: Point<f64, Logical>) {
    // fixup outputs
    let outputs: Vec<Output> = space.outputs().cloned().collect();
    let sizes: Vec<(String, Size<i32, Logical>)> = outputs.iter().map(|o| (o.name(), space.output_geometry(o).map(|geo| geo.size).unwrap_or_else(|| Size::from((0, 0))))).collect();
    let keys: std::collections::HashMap<String, String> = outputs.iter().map(|o| (o.name(), crate::desktop::display_key(o))).collect();
    let positions = arrange(&sizes, |name| display.config(keys.get(name).map_or(name, |k| k.as_str()), name).and_then(|c| c.position));
    // Each window's screen (under the middle of its frame, as the screens
    // were when last arranged: a new scale or mode has already changed a
    // screen's size, not yet its place, and a window on its far side would
    // be under none, or another) and where on it, so screens moving in the
    // arrangement take their windows along.
    let was = |o: &Output| o.user_data().get::<Arranged>().and_then(|a| a.0.get()).or_else(|| space.output_geometry(o));
    let on: Vec<(WindowElement, Output, Point<i32, Logical>, Rectangle<i32, Logical>)> = space
        .elements()
        .filter_map(|w| {
            let loc = space.element_location(w)?;
            let f = space.element_geometry(w)?;
            let middle = (f.loc + f.size.downscale(2).to_point()).to_f64();
            let o = outputs.iter().find(|o| was(o).is_some_and(|g| g.to_f64().contains(middle))).cloned().or_else(|| space.output_under(middle).next().cloned())?;
            Some((w.clone(), o.clone(), loc - was(&o)?.loc, f))
        })
        .collect();
    for (output, at) in outputs.iter().zip(positions) {
        space.map_output(output, at);
        // `map_output` doesn't tell clients (wl_output, xdg-output).
        if output.current_location() != at {
            output.change_current_state(None, None, None, Some(at));
        }
        layer_map_for_output(output).arrange();
    }
    for o in &outputs {
        o.user_data().insert_if_missing(Arranged::default);
        if let Some(a) = o.user_data().get::<Arranged>() {
            a.0.set(space.output_geometry(o));
        }
    }
    for (w, o, offset, f) in on {
        if let Some(g) = space.output_geometry(&o) {
            let mut to = g.loc + offset;
            // Its screen got smaller under it: in from the side it went
            // past, so it stays on its own screen (not the one beside).
            let at = to + (f.loc - space.element_location(&w).unwrap_or(to));
            let middle = (at + f.size.downscale(2).to_point()).to_f64();
            if !g.to_f64().contains(middle) {
                let fit = |pos: i32, len: i32, lo: i32, span: i32| if len <= span { pos.clamp(lo, lo + span - len) } else { lo };
                let x = fit(at.x, f.size.w, g.loc.x, g.size.w);
                let y = fit(at.y, f.size.h, g.loc.y, g.size.h);
                to += Point::from((x - at.x, y - at.y));
            }
            if let Some(from) = space.element_location(&w) {
                tiling::shift_remembered(&w, to - from);
            }
            space.relocate_element(&w, to);
        }
    }

    // fixup windows
    let mut orphaned_windows = Vec::new();
    let outputs = space
        .outputs()
        .flat_map(|o| {
            let geo = space.output_geometry(o)?;
            let map = layer_map_for_output(o);
            let zone = map.non_exclusive_zone();
            Some(Rectangle::new(geo.loc + zone.loc, zone.size))
        })
        .collect::<Vec<_>>();
    // When every display is unplugged, preserve mapped windows' coordinates
    // instead of cascading them into a synthetic 800x800 area so replugging a
    // display fits them back where they belonged.
    if !outputs.is_empty() {
        for window in space.elements() {
            let window_location = match space.element_location(window) {
                Some(loc) => loc,
                None => continue,
            };
            let geo_loc = window.bbox().loc + window_location;

            if !outputs.iter().any(|o_geo| o_geo.contains(geo_loc)) {
                orphaned_windows.push(window.clone());
            }
        }
        // Windows left on no display go to the main one (state.rehome_windows
        // then fits them there).
        let main =
            space.outputs().find(|o| display.is_main(&crate::desktop::display_key(o), &o.name())).and_then(|o| space.output_geometry(o)).map(|g| (g.loc + g.size.downscale(2).to_point()).to_f64());
        for window in orphaned_windows.into_iter() {
            place_new_window(space, main.unwrap_or(pointer_location), &window, false);
        }
    }
    // A window filling a screen goes on filling it: a new scale, mode or
    // rotation changes the screen's size in points, and the window kept
    // the old one (the palm trainer, at 2×, filled two thirds of the
    // screen once it was set to 1.5×).
    for o in space.outputs() {
        let (Some(g), Some(w)) = (space.output_geometry(o), o.user_data().get::<FullscreenSurface>().and_then(|f| f.get())) else { continue };
        if !w.meta().fullscreen.get() {
            continue;
        }
        let smithay::desktop::WindowSurface::Wayland(t) = w.0.underlying_surface();
        if t.with_pending_state(|s| s.states.contains(xdg_toplevel::State::Fullscreen) && s.size != Some(g.size)) {
            t.with_pending_state(|s| s.size = Some(g.size));
            t.send_pending_configure();
        }
    }
}

#[cfg(test)]
mod arrange_tests {
    use super::*;

    fn out(name: &str, w: i32, h: i32) -> (String, Size<i32, Logical>) {
        (name.into(), (w, h).into())
    }

    #[test]
    fn gaps_close() {
        // Ben's three: Dell, Studio Display, built-in, left to right, the
        // Studio's place lost: the built-in moves back beside the Dell.
        let outs = [out("DP-2", 1920, 1080), out("DP-1", 2560, 1440), out("eDP-1", 1728, 1080)];
        let saved = |n: &str| match n {
            "DP-2" => Some((0, 1196)),
            "eDP-1" => Some((4480, 1196)),
            _ => None,
        };
        let p = arrange(&outs, saved);
        assert_eq!(p, vec![(0, 0).into(), (3648, 0).into(), (1920, 0).into()]);
        // All three saved: as saved (shifted to start at 0, 0).
        let p = arrange(&outs, |n| match n {
            "DP-1" => Some((1920, 1016)),
            n => saved(n),
        });
        assert_eq!(p, vec![(0, 180).into(), (1920, 0).into(), (4480, 180).into()]);
        // One above another with a gap: it comes down to touch.
        let outs = [out("A", 1728, 1117), out("B", 1920, 1080)];
        let p = arrange(&outs, |n| match n {
            "A" => Some((0, 0)),
            "B" => Some((0, -2000)),
            _ => None,
        });
        assert_eq!(p, vec![(0, 1080).into(), (0, 0).into()]);
        // Only a corner in common: beside it instead.
        let p = arrange(&outs, |n| match n {
            "A" => Some((0, 0)),
            "B" => Some((1728, 1117)),
            _ => None,
        });
        assert_eq!(p, vec![(0, 0).into(), (1728, 0).into()]);
    }

    #[test]
    fn saved_positions_and_rows() {
        let outs = [out("A", 1728, 1117), out("B", 1920, 1080)];
        // Nothing saved: a row.
        let p = arrange(&outs, |_| None);
        assert_eq!(p, vec![(0, 0).into(), (1728, 0).into()]);
        // B above A, centred: shifted so the layout starts at (0, 0).
        let p = arrange(&outs, |n| match n {
            "A" => Some((0, 0)),
            "B" => Some((-96, -1080)),
            _ => None,
        });
        assert_eq!(p, vec![(96, 1080).into(), (0, 0).into()]);
        // Overlapping saved positions: the second falls back to the row.
        let p = arrange(&outs, |_| Some((0, 0)));
        assert_eq!(p, vec![(0, 0).into(), (1728, 0).into()]);
    }
}
