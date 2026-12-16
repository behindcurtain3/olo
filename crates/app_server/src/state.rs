use crate::{
    focus::{KeyboardFocusTarget, PointerFocusTarget},
    shell::WindowElement,
};
use std::{
    collections::HashMap,
    sync::{Arc, OnceLock, atomic::AtomicBool},
    time::{Duration, Instant},
};

use tracing::{info, warn};

use smithay::{
    backend::{
        input::TabletToolDescriptor,
        renderer::element::{RenderElementStates, default_primary_scanout_output_compare, utils::select_dmabuf_feedback},
    },
    delegate_dispatch2,
    desktop::{
        PopupKind, PopupManager, Space,
        space::SpaceElement,
        utils::{OutputPresentationFeedback, surface_presentation_feedback_flags_from_states, surface_primary_scanout_output, update_surface_primary_scanout_output, with_surfaces_surface_tree},
    },
    input::{
        Seat, SeatHandler, SeatState,
        dnd::{DnDGrab, DndGrabHandler, DndTarget, GrabType, Source},
        keyboard::{Keysym, LedState, XkbConfig},
        pointer::{CursorIcon, CursorImageStatus, Focus, PointerHandle},
        tablet::TabletSeatHandler,
    },
    output::Output,
    reexports::{
        calloop::{Interest, LoopHandle, Mode, PostAction, generic::Generic},
        wayland_protocols::{
            wp::text_input::zv3::server::zwp_text_input_v3::{ContentHint, ContentPurpose},
            xdg::decoration::{self as xdg_decoration, zv1::server::zxdg_toplevel_decoration_v1::Mode as DecorationMode},
        },
        wayland_server::{
            Client, Display, DisplayHandle, Resource,
            backend::{ClientData, ClientId, DisconnectReason},
            protocol::{wl_data_device_manager::DndAction as WlDndAction, wl_surface::WlSurface},
        },
    },
    utils::{Clock, Logical, Monotonic, Point, Rectangle, Serial, Time},
    wayland::{
        commit_timing::{CommitTimerBarrierStateUserData, CommitTimingManagerState},
        compositor::{CompositorClientState, CompositorHandler, CompositorState, get_parent, with_states},
        dmabuf::DmabufFeedback,
        fifo::{FifoBarrierCachedState, FifoManagerState},
        fixes::FixesState,
        foreign_toplevel_list::{ForeignToplevelHandle, ForeignToplevelListHandler, ForeignToplevelListState},
        fractional_scale::{FractionalScaleHandler, FractionalScaleManagerState, with_fractional_scale},
        idle_inhibit::{IdleInhibitHandler, IdleInhibitManagerState},
        image_capture_source::{
            ImageCaptureSource, ImageCaptureSourceHandler, ImageCaptureSourceState, OutputCaptureSourceHandler, OutputCaptureSourceState, ToplevelCaptureSourceHandler, ToplevelCaptureSourceState,
        },
        image_copy_capture::{BufferConstraints, Frame, ImageCopyCaptureHandler, ImageCopyCaptureState, Session, SessionRef},
        input_method::{InputMethodHandler, InputMethodManagerState, PopupSurface},
        keyboard_shortcuts_inhibit::{KeyboardShortcutsInhibitHandler, KeyboardShortcutsInhibitState, KeyboardShortcutsInhibitor},
        output::{OutputHandler, OutputManagerState},
        pointer_constraints::{ConstraintRemove, PointerConstraint, PointerConstraintsHandler, PointerConstraintsState, with_pointer_constraint},
        pointer_gestures::PointerGesturesState,
        presentation::PresentationState,
        relative_pointer::RelativePointerManagerState,
        seat::WaylandFocus,
        security_context::{SecurityContext, SecurityContextHandler, SecurityContextListenerSource, SecurityContextState},
        selection::{
            SelectionHandler,
            data_device::{DataDeviceHandler, DataDeviceState, WaylandDndGrabHandler, default_action_chooser, set_data_device_focus},
            primary_selection::{PrimarySelectionHandler, PrimarySelectionState, set_primary_focus},
            wlr_data_control::{DataControlHandler, DataControlState},
        },
        shell::{
            wlr_layer::WlrLayerShellState,
            xdg::{
                ToplevelSurface, XdgShellState,
                decoration::{XdgDecorationHandler, XdgDecorationState},
                dialog::{XdgDialogHandler, XdgDialogState},
            },
        },
        shm::{ShmHandler, ShmState},
        single_pixel_buffer::SinglePixelBufferState,
        tablet_manager::TabletManagerState,
        text_input::{TextInputActivation, TextInputManagerState},
        viewporter::ViewporterState,
        virtual_keyboard::VirtualKeyboardManagerState,
        xdg_activation::{XdgActivationHandler, XdgActivationState, XdgActivationToken, XdgActivationTokenData},
        xdg_foreign::{XdgForeignHandler, XdgForeignState},
    },
};

#[derive(Debug)]
pub(crate) struct Connected(Instant);

impl Default for Connected {
    fn default() -> Self {
        Self(Instant::now())
    }
}

#[derive(Debug, Default)]
pub struct ClientState {
    pub compositor_state: CompositorClientState,
    pub security_context: Option<SecurityContext>,
    /// Set when the client goes away (the lock screen's, so a crash is noticed).
    pub gone: Option<Arc<std::sync::atomic::AtomicBool>>,
    /// The program an olo-wlproxy connection speaks for.
    pub pid: Option<i32>,
    /// Through olo-wlproxy, which keeps it through our restart.
    pub proxied: bool,
    pub(crate) connected: Connected,
    pub(crate) launched: OnceLock<DesktopChild>,
}

/// The process behind a client: the program itself, also when it comes
/// through olo-wlproxy (whose own pid the socket shows).
pub fn client_pid(client: &Client, dh: &DisplayHandle) -> Option<i32> {
    if let Some(pid) = client.get_data::<ClientState>().and_then(|s| s.pid) {
        return Some(pid);
    }
    client.get_credentials(dh).ok().map(|c| c.pid)
}
impl ClientData for ClientState {
    fn initialized(&self, _client_id: ClientId) {}
    /// Notification that a client is disconnected
    fn disconnected(&self, _client_id: ClientId, _reason: DisconnectReason) {
        if let Some(gone) = &self.gone {
            gone.store(true, std::sync::atomic::Ordering::SeqCst);
        }
    }
}

/// A layer commit can change the room for icons without changing the
/// room for windows. Deskbar's column takes space only from windows.
#[derive(Debug, Default)]
pub(crate) struct LayerAreas {
    pub usable: Option<Rectangle<i32, Logical>>,
    pub free: Option<Rectangle<i32, Logical>>,
    pub deskbar: Option<olo_protocol::deskbar::Spot>,
    pub panels: [Vec<(String, i32)>; 4],
    pub gone: [Option<(String, i32)>; 4],
}

#[derive(Debug)]
pub struct AnvilState<BackendData: Backend + 'static> {
    pub backend_data: BackendData,
    /// The Num Lock setting last applied (None: not yet, at start).
    pub num_lock_applied: Option<bool>,
    pub socket_name: Option<String>,
    pub display_handle: DisplayHandle,
    pub running: Arc<AtomicBool>,
    pub handle: LoopHandle<'static, AnvilState<BackendData>>,

    // desktop
    pub space: Space<WindowElement>,
    pub popups: PopupManager,
    /// Last layout on each connector. Folding or restarting a panel in
    /// the same place leaves windows put there by hand alone.
    pub(crate) layer_areas: HashMap<Output, LayerAreas>,
    /// Where windows go on each display, as last told
    /// (`Event::UsableAreasChanged`, `tell_usable_areas`).
    pub usable_told: Vec<olo_protocol::UsableArea>,
    /// Each menu's (popup grab's) saved keyboard focus and clipboard
    /// grace, by the menu (`shell::MenuBook`): what had the keyboard as it
    /// began, for when it goes (the grab itself remembers only the menu's
    /// parent); and the program whose menu (a popup that had the keyboard)
    /// is going, until the keyboard is back with its window
    /// (`popup_destroyed` gives it back a turn later): it may still set the
    /// clipboard. A Copy chosen from a menu puts the menu away and copies
    /// at once: the keyboard was the dead popup's then, nobody's program,
    /// and the copy was refused (Copy in Tracker's right-click menu did
    /// nothing, and every menu's Copy chosen with the mouse: Ben,
    /// 2026-11-17).
    pub menus: crate::shell::MenuBook<crate::focus::KeyboardFocusTarget, smithay::reexports::wayland_server::backend::ClientId>,
    /// The popup grab the last menu (or submenu) took, kept so its menus
    /// can be put away when a window takes the keyboard from them
    /// (`focus_window`, `put_away_menus`); ended once they have gone.
    pub popup_grab: Option<smithay::desktop::PopupGrab<AnvilState<BackendData>>>,
    /// Touchpad scrolls gliding on after the fingers lift.
    /// Finger scrolls and glides, sent on the frame clock (`pace.rs`).
    pub pacer: crate::pace::Pacer,
    /// The pinch going on reaches the window under the pointer (as
    /// Preferences ▸ Touchpad said when it began).
    pub pinching: bool,
    /// The touchpad swipe going on, and what it is for (`swipe.rs`).
    pub swipe: Option<crate::swipe::Swipe>,
    /// Its events so far, to tell a flick as the fingers lift.
    pub swipe_moves: crate::swipe::Moves,
    /// Whose fingers it is: they alone move it and end it.
    pub swipe_hand: Option<crate::swipe::Hand>,
    /// The touch screen's fingers being the pointer where they went down
    /// on what takes no touch (an app with no `wl_touch`, as every Olo
    /// app, or app_server's own frames and tabs): one drags or taps, two
    /// scroll. `input_handler::touch_down`.
    pub touch_pointer: Option<crate::input_handler::TouchPointer>,
    /// A touch was handed to the seat's touch since its last frame: only
    /// then is the frame its to end (`touch_frame`). A finger that is
    /// the pointer hands it nothing, and its frames told Smithay "frame
    /// called without prior events", 36 times in a day's log.
    pub touch_sent: bool,
    /// The pointer hidden: a finger has been the pointer since a mouse or
    /// touchpad last moved it.
    pub touch_hides_pointer: bool,
    /// The pointer is locked or confined by a window (a game): only
    /// app_server's loop moves it (`input_thread`).
    pub pointer_constrained: bool,
    /// Display and input route of each touch screen's active contacts.
    pub(crate) touch_screens: crate::touch_screens::TouchScreens,
    /// Which way the fingers' scroll goes (natural or not), for clients.
    pub scroll_direction: (smithay::backend::input::AxisRelativeDirection, smithay::backend::input::AxisRelativeDirection),
    /// A finger scroll's stop held back from a Chromium window, and when
    /// it is due (input_handler.rs, `hold_stop`).
    pub held_stop: Option<(WlSurface, std::time::Instant)>,
    /// A `repoint` waits for the end of this turn of the loop.
    pub repoint_queued: bool,
    /// The pointer's focus is being set where the pointer already is
    /// (what's under it changed: a window shown or moved under it, a
    /// display's windows put back), not because it moved: what it comes
    /// into isn't told it was brought there (`focus::PointerFocusTarget`).
    pub repointing: bool,
    /// Programs controlling the computer over libei (`remote.rs`).
    pub remote: crate::remote::Remote,
    /// When the pacer last sent a move.
    pub last_paced_move: Option<std::time::Instant>,

    // smithay state
    pub compositor_state: CompositorState,
    pub data_device_state: DataDeviceState,
    pub layer_shell_state: WlrLayerShellState,
    pub output_manager_state: OutputManagerState,
    pub primary_selection_state: PrimarySelectionState,
    pub data_control_state: DataControlState,
    /// The same as `data_control_state`, in its newer, standard form
    /// (`ext_data_control_v1`): what clipboard tools such as
    /// wl-clipboard-rs (1Password's) use to copy and paste without a window.
    pub ext_data_control_state: smithay::wayland::selection::ext_data_control::DataControlState,
    pub seat_state: SeatState<AnvilState<BackendData>>,
    pub keyboard_shortcuts_inhibit_state: KeyboardShortcutsInhibitState,
    /// ext-idle-notify: programs told when the person goes idle and comes
    /// back (Chrome's and Electron apps' presence, idle detection).
    pub idle_notifier_state: smithay::wayland::idle_notify::IdleNotifierState<AnvilState<BackendData>>,
    pub shm_state: ShmState,
    pub viewporter_state: ViewporterState,
    pub xdg_activation_state: XdgActivationState,
    pub xdg_decoration_state: XdgDecorationState,
    /// xdg-dialog: which windows are dialogs and panels, never grouped.
    pub xdg_dialog_state: XdgDialogState,
    /// KDE's server-decoration protocol, which GTK 3 and 4 use (they have
    /// no xdg-decoration) to let us draw their tab and frame.
    pub kde_decoration_state: smithay::wayland::shell::kde::decoration::KdeDecorationState,
    pub xdg_shell_state: XdgShellState,
    pub presentation_state: PresentationState,
    pub fractional_scale_manager_state: FractionalScaleManagerState,
    pub xdg_foreign_state: XdgForeignState,
    pub single_pixel_buffer_state: SinglePixelBufferState,
    pub fifo_manager_state: FifoManagerState,
    pub commit_timing_manager_state: CommitTimingManagerState,
    pub image_capture_source_state: ImageCaptureSourceState,
    pub output_capture_source_state: OutputCaptureSourceState,
    pub image_copy_capture_state: ImageCopyCaptureState,
    /// Programs' capture sessions and the frames they asked for of the
    /// screens (`capture`).
    pub captures: crate::capture::Captures,
    /// Windows as capture sources: each has a handle in the foreign-toplevel
    /// list (identified by its id, `capture::toplevel_identifier`), from
    /// which Olo's portal makes a source. (Both are hidden from outside
    /// programs: wlproxy doesn't pass them.)
    pub toplevel_capture_source_state: ToplevelCaptureSourceState,
    pub foreign_toplevel_list_state: ForeignToplevelListState,
    pub toplevel_handles: HashMap<u64, ForeignToplevelHandle>,

    pub dnd_icon: Option<DndIcon>,
    /// A Wayland drag-and-drop is under way (Escape ends it: `escape_drag`).
    pub dragging: bool,
    /// The tab a drag rests on, its window to come forward (shell/spring.rs),
    /// and the count its waits go by.
    pub spring: Option<crate::shell::spring::Spring>,
    /// Apps' commands with keys of two parts in the profile, whose each
    /// is (`chord`); the app the keymap has them for; and a count that
    /// tells one group's wait from the next (its timers').
    pub app_chords: Vec<(olo_protocol::Keys, Option<&'static str>, &'static str)>,
    pub chord_app: Option<String>,
    pub chord_turn: u64,
    /// A window being moved by its tab, and the places it can be let go
    /// into (`shell::snap`); and the key that chose one, till it's let up.
    pub snap: Option<crate::shell::snap::Snap>,
    pub snap_key_up: Option<u32>,
    /// Windows on their way to a frame (`shell::glide`), and whether
    /// what puts a frame now (`set_frame`) is to glide it there.
    pub glides: Vec<crate::shell::glide::Glide>,
    pub glide_frames: bool,
    /// A glide is asking a size on its way (not its last): the app is
    /// told it's being resized, as one following a drag is.
    pub glide_resizing: bool,
    /// The glides are being stepped: what's asked of a window now is its
    /// glide's asking, not something else taking the window over.
    pub glide_stepping: bool,
    pub spring_token: u64,
    /// Escape ended a drag or a move: its release reaches nobody either,
    /// and the move grab, ending, puts its window back (`MoveCancelled`).
    pub escaped: bool,
    pub move_cancelled: bool,

    // input-related fields
    pub suppressed_keys: Vec<Keysym>,
    /// ⌘ and friends (see `keymap`).
    pub keymap: crate::keymap::Keymap,
    /// A tab's cut title, whole, under the pointer (`tabtip`).
    pub tab_tip: crate::tabtip::TabTip,
    /// A letter held in a text field, and its accents showing (`accents`).
    pub accents: crate::accents::Accents,
    /// The key held down that app_server repeats (`key_repeat`).
    pub key_repeat: crate::key_repeat::KeyRepeat,
    /// Text on its way into the focused field (`insert`).
    pub inserting: crate::insert::Inserting,
    pub(crate) screen_fill: crate::screen_fill::State,
    pub pressing: crate::insert::Pressing,
    /// Idle, caffeinated mode, brightness (see `power`).
    pub power: crate::power::Power,
    pub saver: crate::saver::Saver,
    /// Buttons still down, including presses taken by Overview or Twitcher.
    pub(crate) corner_buttons: Vec<u32>,
    /// The lock screen (see `lock`).
    pub lock: crate::lock::Lock,
    /// Approving requests without asking, for a while (see `approve`).
    pub auto_approve: Option<crate::approve::AutoApprove>,
    pub(crate) approving: Option<std::rc::Rc<crate::approve::Check>>,
    pub(crate) passwords: crate::passwords::Passwords,
    /// Twitcher, while ⌘Tab, ⌥Tab or ⌘\` is held.
    pub twitch: Option<crate::desktop::Twitch>,
    /// Window ids, the most recently focused first (Twitcher's order).
    pub recent: Vec<u64>,
    /// A tiled window's edges being dragged (see `shell::tiling`).
    pub tile_drag: Option<crate::shell::tiling::TileDrag>,
    /// Its step on the way to the screen (`shell::rounds`), and how many
    /// there have been.
    pub round: Option<crate::shell::rounds::Round>,
    pub rounds: u64,
    /// The windows of a drag's last round, once the one on its way shows,
    /// and the ones a layout puts in it as it's made (`tile_drag_end`).
    pub round_then: Vec<crate::shell::WindowElement>,
    pub round_collecting: Option<Vec<crate::shell::WindowElement>>,
    /// Windows that only move in the round to come (`round_move`).
    pub round_moves: Vec<(crate::shell::WindowElement, smithay::utils::Point<i32, smithay::utils::Logical>)>,
    /// Auto-tiling's trees (`shell::autotile`).
    pub auto: crate::shell::autotile::AutoTiler,
    /// A tab ⌘-dragged along its group's, out of it or into another
    /// (`shell::tabdrag`).
    pub tab_drag: Option<crate::shell::tabdrag::TabDrag>,
    /// Tiled neighbours following a drag of their shared edge, until
    /// they've drawn the size it left them.
    pub tile_followers: Vec<crate::shell::tiling::Follower>,
    pub twitcher: crate::twitcher::Overlay,
    /// Windows being shared (`Request::SharedWindows`): ringed on screen.
    pub shared_windows: Vec<u64>,
    /// Keyboard hints (Control pressed twice), and their overlay.
    pub hints: crate::hints::Hints,
    pub wallpaper: crate::wallpaper::Loader,
    pub cursor_status: CursorImageStatus,
    /// What the program under the pointer asked of its look, where that
    /// isn't what's shown (`pointer_hide`).
    pub pointer_hide: crate::pointer_hide::Hide,
    /// The pointer's last reports, to draw it where it will be at the
    /// frame's vblank (`cursor::Track`).
    /// Clicks, scrolls, gestures and keys a minute back (Activity
    /// Monitor ▸ Inputs).
    pub input_counts: crate::input_counts::InputCounts,
    /// The last wheel notch as it came and as it went (`Reply::Frames`'s
    /// `wheel`), and when.
    pub last_wheel: Option<(olo_protocol::WheelNotch, std::time::Instant)>,
    pub pointer_track: crate::cursor::Track,
    /// When `tick` last did its work (at most every `TICK`).
    pub last_tick: Option<std::time::Instant>,
    /// A tick put off by `desktop::TICK`, due at `last_tick` + TICK.
    pub tick_owed: bool,
    pub seat_name: String,
    pub seat: Seat<AnvilState<BackendData>>,
    pub clock: Clock<Monotonic>,
    pub pointer: PointerHandle<AnvilState<BackendData>>,
    pub cursor_position_hint: Option<(WlSurface, Point<f64, Logical>)>,

    #[cfg(feature = "debug")]
    pub renderdoc: Option<renderdoc::RenderDoc<renderdoc::V141>>,

    /// The overview (⌃Space), while it is out or leaving.
    pub overview: Option<crate::overview::Overview>,
    pub parked: crate::desktop::Parked,
    /// A window was parked or brought back, a share began or ended, or
    /// the overview opened, changed or closed: the next `tick` tells each
    /// window whether it is out of sight (`tell_sight`).
    pub sight_changed: bool,
    /// Programs' watches of whether a person sees their windows
    /// (`olo_surface_sight_v1`, surface_sight.rs).
    pub sight_watches: crate::surface_sight::Watches,
    /// The workspace each display shows, by its `display_key` (so a
    /// display unplugged and back shows the one it did): every display
    /// has workspaces of its own. One not here shows its first.
    pub showing: HashMap<String, u32>,
    /// A timer is set for a recording's zoom's hold (`zoom`).
    pub zoom_timer: bool,
    /// The built-in power button while it's down (power_button.rs).
    pub power_held: crate::power_button::Held,
    /// Olo Rescue, while it's on (rescue.rs), and its keys followed.
    pub rescue: Option<crate::rescue::Rescue>,
    pub rescue_chord: crate::rescue::Chord,
    /// Security keys' keyboards (their USB product and vendor ids), whose
    /// typing is taken (security_key.rs), and their touches.
    pub security_key_ids: Vec<(u32, u32)>,
    pub security_key_taps: crate::security_key::Taps,
    /// The registered devices with Apple's top row.
    pub apple_rows: crate::apple_keys::Keyboards,
    /// The built-in display's accelerometer and light sensor, and what
    /// they're doing (sensors.rs).
    pub sensors: crate::sensors::Sensors,
    /// The registered ASUS laptop keyboards, and what their row's keys
    /// are doing (asus_keys.rs).
    pub asus_rows: crate::asus_keys::Keyboards,
    /// Their Globe key, pressed alone (apple_keys.rs).
    pub globe: crate::apple_keys::Globe,
    /// The display a workspace was last switched on (its connector): the
    /// active one while no window has the focus.
    pub last_display: Option<String>,
    /// The display last pressed on, until another window has the
    /// keyboard or a key is typed into the one that has it: a press on
    /// Deskbar or the desktop of one display, while a window on another
    /// keeps the keyboard, makes that display the active one (what it
    /// opens opens there).
    pub pressed_display: Option<String>,
    /// The active display subscribers were last told of.
    pub told_active: Option<String>,
    /// Clipboard tools' windows, out of sight while they set the
    /// clipboard, with the window that had the keyboard before
    /// (`clipboard_helper`).
    pub clipboard_helpers: Vec<(crate::shell::WindowElement, Option<crate::shell::WindowElement>)>,
    /// Buttons pressed on a Twitcher cell (choosing it), whose releases
    /// go nowhere.
    pub twitch_buttons: Vec<u32>,
    pub settings: olo_protocol::Settings,
    /// This run on the DRM backend is the first on settings saved before
    /// Olo fitted new displays (`keep_displays_from_before`): every display
    /// it sets up keeps the scale it has (`settle_scale`).
    pub keeps_displays: bool,
    /// The person's command shortcuts, kept apart from `settings`
    /// (`desktop::load_commands`) so no app is ever told them.
    pub commands: Vec<olo_protocol::shortcuts::CommandShortcut>,
    /// Rows whose programs the startup worker could run. Until it
    /// answers, no command from disk takes a key.
    pub runnable_commands: Vec<bool>,
    pub saving_commands: bool,
    pub(crate) cursor_worker: Option<crate::cursor::ThemeWorker>,
    pub ipc: crate::ipc::IpcState,
    /// Frame times and event-loop lateness, while watched (`timings`).
    pub timings: crate::timings::Timings,
    /// A key or a click followed to the display (`felt`).
    pub felt: crate::felt::Felt<smithay::reexports::wayland_server::backend::ClientId>,
    pub last_window_infos: Vec<olo_protocol::WindowInfo>,
    /// Remembered window places (see `layout`).
    pub layout: Vec<crate::layout::Placement>,
    /// "Upgrading Olo" over every display while a restart brings the
    /// windows back (`veil.rs`).
    pub veil: Option<crate::veil::Veil>,
    /// The stacking (window ids, bottom first) as a client's windows began
    /// to go, its id and when (`layout::remember_placement`).
    pub closing_stack: Option<(Vec<u64>, smithay::reexports::wayland_server::backend::ClientId, std::time::Instant)>,
    launches: Launches,
    /// Windows back after a restart before the display they were on was
    /// found (DRM finds displays a second or so after the clients
    /// reconnect): out of sight, their places kept, until it is or the
    /// wait ends (`layout::displays_changed`).
    pub waiting_for_display: Vec<crate::shell::WindowElement>,
    /// Until when windows coming back wait for their displays.
    pub display_wait_until: Option<std::time::Instant>,
    /// Where each window coming back was put, to check once they're all
    /// back (`layout::check_restored`).
    pub restored: Vec<(crate::shell::WindowElement, crate::layout::Placement)>,
    /// Night-light colour temperature in effect, if any (between neutral
    /// and the night's while it shifts gradually), and the timer for its
    /// next step meanwhile.
    pub night_light: Option<f64>,
    pub night_shift: Option<smithay::reexports::calloop::RegistrationToken>,
    /// The screens' gamma gains now (none until first set), and the fade
    /// toward new ones (see `night`).
    pub white_point: Option<[f64; 3]>,
    pub night_fade: Option<crate::night::Fade>,
    /// Screens out of the Space (see `desktop`): those that mirror
    /// another, and those switched off.
    pub mirrors: Vec<Output>,
    /// Built-in displays temporarily removed while the lid is closed.
    pub lid_hidden: Vec<Output>,
    /// Screens switched off (`OutputConfig::enabled`), among `mirrors`.
    pub displays_off: Vec<Output>,
    /// Layer surfaces that came before any display (`new_layer_surface`),
    /// put on the main one when it comes (`displays_changed`).
    pub homeless_layers: Vec<smithay::desktop::LayerSurface>,
    /// The windows Show Desktop hid (shown again by its next press).
    pub desktop_shown: Vec<WindowElement>,
    /// How the windows were before the last arrangement (Tile All,
    /// Cascade, Fan Out, an app's Show All), for Undo Window Arrangement.
    pub arranged: Vec<crate::shell::tiling::Placed>,
    /// The displays (by name) when it was made.
    pub arranged_among: Vec<(String, smithay::utils::Rectangle<i32, smithay::utils::Logical>)>,
    /// The last arrangement, by name, for Undo and Redo Window Arrangement
    /// (`shell::tiling::Arranged`).
    pub arrangement: Option<crate::shell::tiling::Arranged>,
    /// Window groups as of the last loop iteration (`shell::groups`).
    pub groups: crate::shell::groups::Groups,
    pub bundles: crate::shell::bundles::Bundles,
    pub(crate) window_marks: crate::window_name::Worker,
    /// Counts shortcut recordings (a timer only ends its own).
    pub recording_shortcut: u64,
}

#[derive(Debug)]
pub struct DndIcon {
    pub surface: WlSurface,
    pub offset: Point<i32, Logical>,
}

impl<BackendData: Backend> DataDeviceHandler for AnvilState<BackendData> {
    fn data_device_state(&mut self) -> &mut DataDeviceState {
        &mut self.data_device_state
    }

    fn action_choice(&mut self, available: WlDndAction, preferred: WlDndAction) -> WlDndAction {
        if preferred == WlDndAction::Move && available.contains(WlDndAction::Move | WlDndAction::Copy) && self.seat.get_keyboard().is_some_and(|keyboard| keyboard.modifier_state().alt) {
            WlDndAction::Copy
        } else {
            default_action_chooser(available, preferred)
        }
    }

    fn selection_without_focus(&mut self, client: &smithay::reexports::wayland_server::Client) -> bool {
        self.menus.just_gone(&client.id())
    }
}

impl<BackendData: Backend> WaylandDndGrabHandler for AnvilState<BackendData> {
    fn dnd_requested<S: Source>(&mut self, source: S, icon: Option<WlSurface>, seat: Seat<Self>, serial: Serial, type_: GrabType) {
        // The icon was committed (with its hotspot as a buffer offset)
        // before the drag began, while it wasn't known to be the icon:
        // take that offset now, or the pointer holds it by its corner.
        self.dnd_icon = icon.map(|surface| {
            let offset = smithay::wayland::compositor::with_states(&surface, |states| {
                states.cached_state.get::<smithay::wayland::compositor::SurfaceAttributes>().current().buffer_delta.take().unwrap_or_default()
            });
            DndIcon { surface, offset }
        });

        self.dragging = true;
        match type_ {
            GrabType::Pointer => {
                // Held: the closed hand, for as long as it's held (the
                // open one was over what could be taken hold of; the
                // pointer kept the program's own as it went, a pointing
                // hand over a picture dragged out of a notification).
                self.cursor_status = CursorImageStatus::Named(CursorIcon::Grabbing);
                let pointer = seat.get_pointer().unwrap();
                let start_data = pointer.grab_start_data().unwrap();
                pointer.set_grab(self, DnDGrab::new_pointer(&self.display_handle, start_data, source, seat), serial, Focus::Keep);
                // Where the pointer is now, told the drag at once: the app
                // asks once the pointer has gone its drag distance, and in
                // a quick drag the pointer is already over where it goes,
                // and still; the drag heard of no target until it moved
                // again, and was let go onto nothing (Ben, 2026-11-04: "in
                // tracker when trying to drag and starting on the filename
                // sometimes it doesn't register and i have to try again").
                self.warp_pointer(pointer.current_location());
            }
            GrabType::Touch => {
                let touch = seat.get_touch().unwrap();
                let start_data = touch.grab_start_data().unwrap();
                touch.set_grab(self, DnDGrab::new_touch(&self.display_handle, start_data, source, seat), serial);
            }
        }
    }
}

impl<BackendData: Backend> DndGrabHandler for AnvilState<BackendData> {
    fn dropped(&mut self, _target: Option<DndTarget<'_, Self>>, _validated: bool, _seat: Seat<Self>, _location: Point<f64, Logical>) {
        self.drag_over();
    }

    fn cancelled(&mut self, _seat: Seat<Self>, _location: Point<f64, Logical>) {
        self.drag_over();
    }
}

impl<BackendData: Backend> OutputHandler for AnvilState<BackendData> {}

impl<BackendData: Backend> SelectionHandler for AnvilState<BackendData> {
    type SelectionUserData = ();
}

impl<BackendData: Backend> PrimarySelectionHandler for AnvilState<BackendData> {
    fn primary_selection_state(&mut self) -> &mut PrimarySelectionState {
        &mut self.primary_selection_state
    }
}

impl<BackendData: Backend> DataControlHandler for AnvilState<BackendData> {
    fn data_control_state(&mut self) -> &mut DataControlState {
        &mut self.data_control_state
    }
}

impl<BackendData: Backend> smithay::wayland::selection::ext_data_control::DataControlHandler for AnvilState<BackendData> {
    fn data_control_state(&mut self) -> &mut smithay::wayland::selection::ext_data_control::DataControlState {
        &mut self.ext_data_control_state
    }
}

impl<BackendData: Backend> ShmHandler for AnvilState<BackendData> {
    fn shm_state(&self) -> &ShmState {
        &self.shm_state
    }
}

impl<BackendData: Backend> SeatHandler for AnvilState<BackendData> {
    type KeyboardFocus = KeyboardFocusTarget;
    type PointerFocus = PointerFocusTarget;
    type TouchFocus = PointerFocusTarget;

    fn touch_down_keeps_initial_focus(&self) -> bool {
        // Each contact keeps the surface under its own down, including
        // a second app on another touch display.
        false
    }

    fn seat_state(&mut self) -> &mut SeatState<AnvilState<BackendData>> {
        &mut self.seat_state
    }

    fn focus_changed(&mut self, seat: &Seat<Self>, target: Option<&KeyboardFocusTarget>) {
        // A tab's tip goes when something else comes forward (`tabtip`).
        self.tab_tip_hide();
        // The keyboard taken by the Palette, a layer, a menu, the lock
        // screen or a window that inhibits shortcuts: a group of shortcuts
        // waiting for its second key is let go of, so that key, pressed
        // once the keyboard is free again, starts nothing.
        if !self.keyboard_free_for_commands(target) {
            self.chord_let_go();
        }
        let wl_surface = target.and_then(WaylandFocus::wl_surface);
        // A letter's accents are its field's alone (`accents`).
        self.accents_focus(wl_surface.as_deref());
        let dh = &self.display_handle;

        let focus = wl_surface.and_then(|s| dh.get_client(s.id()).ok());
        // The program with the keyboard made realtime (its windows'
        // threads), the one before put back (`realtime::focus`).
        crate::realtime::focus(focus.as_ref().and_then(|c| client_pid(c, dh)));
        set_data_device_focus(dh, seat, focus.clone());
        set_primary_focus(dh, seat, focus);
        // Text waiting for the keyboard to leave whoever asked (`insert`):
        // once smithay has moved it.
        if self.insert_waiting() {
            self.handle.insert_idle(|state| state.insert_try(false));
        }
        if self.press_waiting() {
            self.handle.insert_idle(|state| state.press_try());
        }
    }
    fn cursor_image(&mut self, _seat: &Seat<Self>, image: CursorImageStatus) {
        // (While something is dragged out, the closed hand it's held by:
        // the program it came from keeps the pointer, and its own wishes
        // for it wait until it's let go of.)
        if self.dragging && matches!(self.cursor_status, CursorImageStatus::Named(CursorIcon::Grabbing)) {
            return;
        }
        // (A program's wish to hide the pointer is weighed: `pointer_hide`.)
        self.client_cursor(image);
    }

    fn led_state_changed(&mut self, _seat: &Seat<Self>, led_state: LedState) {
        self.backend_data.update_led_state(led_state)
    }

    fn repeatable_key_changed(&mut self, _seat: &Seat<Self>) {
        self.key_repeat_changed();
    }
}

impl<BackendData: Backend> TabletSeatHandler for AnvilState<BackendData> {
    type ToolFocus = PointerFocusTarget;

    fn tablet_tool_image(&mut self, _tool: &TabletToolDescriptor, image: CursorImageStatus) {
        // TODO: tablet tools should have their own cursors
        self.cursor_status = image;
    }
}

impl<BackendData: Backend> InputMethodHandler for AnvilState<BackendData> {
    fn input_method_bound(&mut self) {
        self.accents_dismiss();
    }

    fn new_popup(&mut self, surface: PopupSurface) {
        if let Err(err) = self.popups.track_popup(PopupKind::from(surface)) {
            warn!("Failed to track popup: {}", err);
        }
    }

    fn popup_repositioned(&mut self, _: PopupSurface) {}

    fn dismiss_popup(&mut self, surface: PopupSurface) {
        if let Some(parent) = surface.get_parent().map(|parent| parent.surface.clone()) {
            let _ = PopupManager::dismiss_popup(&parent, &PopupKind::from(surface));
        }
    }

    fn parent_geometry(&self, parent: &WlSurface) -> Rectangle<i32, smithay::utils::Logical> {
        self.space.elements().find_map(|window| (window.wl_surface().as_deref() == Some(parent)).then(|| window.geometry())).unwrap_or_default()
    }
}

impl<BackendData: Backend> smithay::wayland::idle_notify::IdleNotifierHandler for AnvilState<BackendData> {
    fn idle_notifier_state(&mut self) -> &mut smithay::wayland::idle_notify::IdleNotifierState<Self> {
        &mut self.idle_notifier_state
    }
}

/// xdg-toplevel-icon: a window's own icon (Qt, SDL and Firefox set one),
/// kept with its surface (`ToplevelIconCachedState`).
impl<BackendData: Backend> smithay::wayland::xdg_toplevel_icon::XdgToplevelIconHandler for AnvilState<BackendData> {}

/// xdg-toplevel-tag: what a window is to its app; one tagged `floating`
/// (the kit's `WindowOptions::floating`) floats, never tiled
/// (`AnvilState::floats`). Kept with its surface.
impl<BackendData: Backend> smithay::wayland::xdg_toplevel_tag::XdgToplevelTagHandler for AnvilState<BackendData> {
    fn set_tag(&mut self, _toplevel: smithay::reexports::wayland_protocols::xdg::shell::server::xdg_toplevel::XdgToplevel, _tag: String) {
        self.check_window_names();
        self.bundles.changed();
        self.auto.changed();
    }
}

/// xdg-system-bell (GTK's `gdk_surface_beep`). Olo has no system sound,
/// and a window may not take the person's attention unasked (see
/// `request_activation`), so the bell is heard by no one; taking it keeps
/// toolkits from falling back to something worse.
impl<BackendData: Backend> smithay::wayland::xdg_system_bell::XdgSystemBellHandler for AnvilState<BackendData> {
    fn ring(&mut self, surface: Option<WlSurface>) {
        tracing::debug!(client = ?surface.and_then(|s| s.client()).map(|c| c.id()), "system bell");
    }
}

impl<BackendData: Backend> IdleInhibitHandler for AnvilState<BackendData> {
    fn inhibit(&mut self, surface: WlSurface) {
        self.idle_inhibit(surface, true);
    }

    fn uninhibit(&mut self, surface: WlSurface) {
        self.idle_inhibit(surface, false);
    }
}

impl<BackendData: Backend> KeyboardShortcutsInhibitHandler for AnvilState<BackendData> {
    fn keyboard_shortcuts_inhibit_state(&mut self) -> &mut KeyboardShortcutsInhibitState {
        &mut self.keyboard_shortcuts_inhibit_state
    }

    fn new_inhibitor(&mut self, inhibitor: KeyboardShortcutsInhibitor) {
        // Just grant the wish for everyone
        inhibitor.activate();
        // (A group waiting for its second key isn't finished in a window
        // that takes every key for itself.)
        self.chord_let_go();
    }
}

impl<BackendData: Backend> PointerConstraintsHandler for AnvilState<BackendData> {
    fn new_constraint(&mut self, surface: &WlSurface, pointer: &PointerHandle<Self>) {
        // XXX region
        let Some(current_focus) = pointer.current_focus() else {
            return;
        };
        if current_focus.wl_surface().as_deref() == Some(surface) {
            with_pointer_constraint(surface, pointer, |constraint| {
                constraint.unwrap().activate();
            });
        }
    }

    fn remove_constraint(&mut self, _surface: &WlSurface, pointer: &PointerHandle<Self>, constraint_remove: ConstraintRemove) {
        // Clear cursor_position_hint to prevent a oneshot PointerLocked constraint
        // from causing this function to be called again during PointerLeave and
        // unexpectedly changing the cursor position.
        let Some((hint_surface, hint_location)) = self.cursor_position_hint.take() else {
            return;
        };

        match constraint_remove {
            ConstraintRemove::Destroyed(pointer_constraint) => match pointer_constraint {
                PointerConstraint::Confined(_confined_pointer) => {}
                PointerConstraint::Locked(locked_pointer) => {
                    let origin = self.space.elements().find_map(|window| (window.wl_surface().as_deref() == Some(&hint_surface)).then(|| window.geometry())).unwrap_or_default().loc.to_f64();

                    let surface_location = origin + hint_location;
                    if let Some(region) = locked_pointer.region()
                        && region.contains(hint_location.to_i32_floor())
                    {
                        pointer.set_location(surface_location);
                    } else {
                        pointer.set_location(surface_location);
                    }
                }
            },
            ConstraintRemove::PointerLeave(_region) => {}
        }
    }

    fn cursor_position_hint(&mut self, surface: &WlSurface, pointer: &PointerHandle<Self>, location: Point<f64, Logical>) {
        if with_pointer_constraint(surface, pointer, |constraint| constraint.is_some_and(|c| c.is_active())) {
            self.cursor_position_hint = Some((surface.clone(), location));
        }
    }
}

impl<BackendData: Backend> TextInputActivation for AnvilState<BackendData> {
    fn activated(&mut self, _content_type: Option<(ContentHint, ContentPurpose)>) {
        // Two fields in one window can share the same text input object.
        self.accents_dismiss();
        self.text_input_on();
    }

    fn text_input_updated(&mut self) {
        self.accents_updated();
    }

    /// The field typed into is turned off (it lost the keyboard within its
    /// window): a letter's accents for it go.
    fn deactivated(&mut self) {
        self.accents_dismiss();
    }
}

impl<BackendData: Backend> AnvilState<BackendData> {
    /// A drag and drop over (dropped, or let go of onto nothing): its
    /// icon goes, and the pointer is the arrow again until the program
    /// under it says otherwise (as it does as the pointer comes to it).
    fn drag_over(&mut self) {
        self.dnd_icon = None;
        self.dragging = false;
        self.spring = None;
        if matches!(self.cursor_status, CursorImageStatus::Named(CursorIcon::Grabbing)) {
            self.cursor_status = CursorImageStatus::default_named();
        }
    }

    /// Whether `surface` belongs to one of Olo's own programs.
    fn is_our_program(&self, surface: &WlSurface) -> bool {
        let Some(pid) = surface.client().and_then(|c| client_pid(&c, &self.display_handle)) else {
            return false;
        };
        std::fs::read_link(format!("/proc/{pid}/exe")).ok().and_then(|p| p.file_name()?.to_str().map(|n| n.starts_with("olo-") || n.starts_with("tabula-"))).unwrap_or(false)
    }
}

/// Marks the xdg-activation tokens app_server handed out over IPC
/// ([`Request::ActivationToken`](olo_protocol::Request::ActivationToken)).
struct IssuedToken;

/// The place an explicit new-window launch came from.
struct LaunchPlace {
    pid: i32,
    output: String,
    workspace: u32,
}

const LAUNCH_TOKEN_LIFETIME: Duration = Duration::from_secs(10);
const MAX_LAUNCH_TOKENS: usize = 64;

/// Marks a token one of Olo's programs asked for with its user's input
/// (a notification's banner clicked), noted as it's made: the banner is
/// gone by the time the app it hands the token to uses it, and a gone
/// surface has no client to tell whose it was.
struct HandedOn;

/// Chrome may ask twice, first for a picture in picture and then for
/// the window with the new tab. This grace belongs to that client alone.
const LAUNCH_GRANT: Duration = Duration::from_secs(2);

/// A launcher can report one child on the connection that received
/// its token. It confirms the pidfd before it lets anyone reap the
/// child. A delayed request after the launcher gave up cannot confirm.
pub(crate) struct LaunchReceipt {
    entry: String,
    issued: Instant,
    child: Option<DesktopChild>,
}

impl LaunchReceipt {
    pub(crate) fn new(entry: String) -> Self {
        Self { entry, issued: Instant::now(), child: None }
    }

    pub(crate) fn pin(&mut self, pid: u32) -> bool {
        if self.child.is_some() || self.entry.is_empty() {
            return false;
        }
        self.child = DesktopChild::open(pid, std::mem::take(&mut self.entry), self.issued);
        self.child.is_some()
    }
}

#[derive(Debug)]
pub(crate) struct DesktopChild {
    pid: i32,
    fd: std::os::fd::OwnedFd,
    entry: String,
    issued: Instant,
}

impl DesktopChild {
    fn open(pid: u32, entry: String, issued: Instant) -> Option<Self> {
        use std::os::fd::FromRawFd;
        let pid = i32::try_from(pid).ok()?;
        // SAFETY: pidfd_open takes a PID and flags and returns a new fd or -1.
        let fd = unsafe { libc::syscall(libc::SYS_pidfd_open, pid, 0u32) } as i32;
        if fd < 0 {
            return None;
        }
        // SAFETY: the descriptor returned above belongs to us.
        let fd = unsafe { std::os::fd::OwnedFd::from_raw_fd(fd) };
        Some(Self { pid, fd, entry, issued })
    }

    fn alive(&self) -> bool {
        use std::os::fd::AsRawFd;
        let mut pfd = libc::pollfd { fd: self.fd.as_raw_fd(), events: libc::POLLIN, revents: 0 };
        // SAFETY: one pollfd with a live descriptor. Never wait on the UI thread.
        unsafe { libc::poll(&mut pfd, 1, 0) == 0 }
    }
}

/// Only the association survives a reload. No token or permission to raise a window does.
#[derive(Debug, serde::Serialize, serde::Deserialize)]
pub(crate) struct ReturningApp {
    started: u64,
    entry: String,
}

struct DesktopLaunch {
    launcher: bool,
    app: olo_protocol::launch::DesktopApp,
    token: XdgActivationToken,
    at: Instant,
}

#[derive(Default)]
struct Launches {
    desktop: Vec<DesktopLaunch>,
    waiting: Vec<DesktopChild>,
    returning: HashMap<i32, ReturningApp>,
    proxied: Vec<std::sync::Weak<ClientState>>,
    restoring: bool,
    client: Option<(ClientId, Instant)>,
}

impl std::fmt::Debug for Launches {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Launches").field("pending", &self.desktop.len()).finish_non_exhaustive()
    }
}

impl Launches {
    fn issue(&mut self, launch: DesktopLaunch) {
        self.expire(launch.at);
        if self.desktop.len() == MAX_LAUNCH_TOKENS {
            self.desktop.remove(0);
        }
        self.desktop.push(launch);
    }

    fn expire(&mut self, now: Instant) {
        self.desktop.retain(|l| now.duration_since(l.at) < LAUNCH_TOKEN_LIFETIME);
    }

    fn confirm(&mut self, receipt: LaunchReceipt) {
        let Some(child) = receipt.child else { return };
        self.waiting.retain(DesktopChild::alive);
        if self.waiting.len() == MAX_LAUNCH_TOKENS {
            self.waiting.remove(0);
        }
        self.waiting.push(child);
    }

    fn returning_apps(&self) -> HashMap<i32, ReturningApp> {
        self.proxied
            .iter()
            .filter_map(|weak| {
                let state = weak.upgrade()?;
                let child = state.launched.get()?;
                let started = olo_system::background::started(child.pid as u32)?;
                // Check after the read in case the PID changed hands.
                child.alive().then(|| (child.pid, ReturningApp { started, entry: child.entry.clone() }))
            })
            .collect()
    }

    /// Only a checked proxy can reconnect an app. Open the new pidfd
    /// before reading the start time, then check that it still pins the app.
    fn proxy_connected(&mut self, state: &Arc<ClientState>, peer: impl FnOnce() -> Option<i32>) {
        let Some(pid) = state.pid else { return };
        self.proxied.retain(|weak| weak.strong_count() != 0);
        self.proxied.push(Arc::downgrade(state));
        if !self.returning.contains_key(&pid) || peer() != Some(pid) {
            return;
        }
        let Some(app) = self.returning.remove(&pid) else { return };
        if let Some(child) = DesktopChild::open(pid as u32, app.entry, state.connected.0)
            && olo_system::background::started(pid as u32) == Some(app.started)
            && child.alive()
        {
            let _ = state.launched.set(child);
        }
    }

    /// A wrapper that execs the app keeps its PID. A grandchild cannot
    /// claim the launch. Only one connection can take the association.
    fn bind<'a>(&mut self, state: &'a ClientState, pid: impl FnOnce() -> Option<i32>) -> Option<&'a DesktopChild> {
        if state.launched.get().is_none() && !self.waiting.is_empty() {
            // A reported PID can rule a proxy out. Only the socket check can let it in.
            if state.proxied && !self.waiting.iter().any(|c| Some(c.pid) == state.pid) {
                return None;
            }
            let pid = pid()?;
            let i = self.waiting.iter().position(|c| c.pid == pid && c.issued <= state.connected.0 && c.alive())?;
            let child = self.waiting.swap_remove(i);
            tracing::debug!(pid, entry = %child.entry, "Wayland client connected for a desktop launch");
            let _ = state.launched.set(child);
        }
        state.launched.get().filter(|child| child.alive())
    }

    fn matching(&mut self, now: Instant, id: &str, child: &DesktopChild, raising: bool) -> Option<usize> {
        self.expire(now);
        self.desktop
            .iter()
            .position(|l| l.launcher && (!raising || l.at > child.issued) && l.app.id == child.entry && !id.is_empty() && (l.app.id == id || l.app.startup_wm_class.as_deref() == Some(id)))
    }

    /// None rejects the request outright. An expired token cannot seed
    /// a fresh grant on the same client, even with other input pending.
    fn client_grant(&mut self, now: Instant, data: &XdgActivationTokenData, client: Option<ClientId>) -> Option<bool> {
        if now.duration_since(data.timestamp) >= LAUNCH_TOKEN_LIFETIME {
            return None;
        }
        if data.user_data.get::<IssuedToken>().is_some() {
            self.client = client.map(|c| (c, now));
            return Some(true);
        }
        Some(self.client.as_ref().is_some_and(|(c, at)| Some(c) == client.as_ref() && now.duration_since(*at) < LAUNCH_GRANT))
    }
}

fn launch_app_id(surface: &WlSurface) -> Option<String> {
    with_states(surface, |s| s.data_map.get::<smithay::wayland::shell::xdg::XdgToplevelSurfaceData>()?.lock().ok()?.app_id.clone())
}

/// A direct connection identifies its process by the socket credentials.
/// Only Olo's own proxy can speak for another socket's peer.
fn launch_pid(client: &Client, display: &DisplayHandle) -> Option<i32> {
    let cred = client.get_credentials(display).ok()?;
    if let Some(state) = client.get_data::<ClientState>().filter(|s| s.proxied) {
        // SAFETY: getuid has no preconditions.
        if cred.uid != unsafe { libc::getuid() } || !crate::ipc::sibling(cred.pid, &["olo-wlproxy"]) {
            return None;
        }
        return state.pid;
    }
    Some(cred.pid)
}

impl<BackendData: Backend> AnvilState<BackendData> {
    /// A token that brings forward whatever window uses it, for a program
    /// about to be started. Anyone who can reach the IPC socket can raise
    /// windows anyway (`Request::Activate`).
    pub fn issue_activation_token(&mut self, app: Option<(olo_protocol::launch::DesktopApp, bool)>) -> String {
        self.activation_token_with(None, app)
    }

    pub(crate) fn returning_apps(&self) -> HashMap<i32, ReturningApp> {
        self.launches.returning_apps()
    }

    pub(crate) fn expect_returning_apps(&mut self, apps: HashMap<i32, ReturningApp>) {
        self.launches.returning = apps;
    }

    pub(crate) fn confirm_child(&mut self, receipt: LaunchReceipt) {
        self.launches.confirm(receipt);
    }

    fn desktop_grant(&mut self, now: Instant, surface: &WlSurface, token: Option<&XdgActivationToken>) -> Option<usize> {
        let client = surface.client()?;
        let state = client.get_data::<ClientState>()?;
        let child = self.launches.bind(state, || launch_pid(&client, &self.display_handle));
        if let Some(token) = token
            && let Some(i) = self.launches.desktop.iter().position(|l| l.token == *token)
        {
            // A forwarded token also works for a running instance started
            // elsewhere. An association with a different entry rules it out.
            return state.launched.get().is_none_or(|c| c.entry == self.launches.desktop[i].app.id).then_some(i);
        }
        let child = child?;
        self.launches.matching(now, &launch_app_id(surface)?, child, token.is_some())
    }

    /// A normal first window or a click can also finish a launch.
    /// While a child is waiting, an unbound direct client costs one
    /// SO_PEERCRED per focus change and a scan of at most 64 PIDs.
    /// A proxy needs a peer check only if its reported PID is waiting.
    pub(crate) fn finish_launch(&mut self, window: &WindowElement) {
        if !self.launches.restoring
            && (!self.launches.desktop.is_empty() || !self.launches.waiting.is_empty())
            && let Some(surface) = window.wl_surface()
            && let Some(i) = self.desktop_grant(Instant::now(), &surface, None)
        {
            self.xdg_activation_state.remove_token(&self.launches.desktop.remove(i).token);
        }
    }

    pub fn issue_launch_token(&mut self, pid: i32) -> Option<(String, String)> {
        let display = self.socket_name.clone().filter(|_| pid > 0)?;
        let output = self.active_output()?;
        self.xdg_activation_state.retain_tokens(|_, data| data.user_data.get::<LaunchPlace>().is_none() || data.timestamp.elapsed() < LAUNCH_TOKEN_LIFETIME);
        if self.xdg_activation_state.tokens().filter(|(_, data)| data.user_data.get::<LaunchPlace>().is_some()).count() >= MAX_LAUNCH_TOKENS {
            return None;
        }
        let place = LaunchPlace { pid, output: output.name(), workspace: self.showing(&output) };
        Some((self.activation_token_with(Some(place), None), display))
    }

    fn activation_token_with(&mut self, place: Option<LaunchPlace>, app: Option<(olo_protocol::launch::DesktopApp, bool)>) -> String {
        // Unused ones don't pile up.
        self.xdg_activation_state.retain_tokens(|_, data| data.timestamp.elapsed() < Duration::from_secs(60));
        let data = XdgActivationTokenData::default();
        if let Some(place) = place {
            data.user_data.insert_if_missing(|| place);
        } else if app.is_none() {
            data.user_data.insert_if_missing(|| IssuedToken);
        }
        let (token, data) = self.xdg_activation_state.create_external_token(data);
        if let Some((app, launcher)) = app {
            tracing::debug!(app = %app.id, "desktop launch token issued");
            self.launches.issue(DesktopLaunch { app, launcher, token: token.clone(), at: data.timestamp });
        }
        token.to_string()
    }
}

impl<BackendData: Backend> XdgActivationHandler for AnvilState<BackendData> {
    fn activation_state(&mut self) -> &mut XdgActivationState {
        &mut self.xdg_activation_state
    }

    fn token_created(&mut self, _token: XdgActivationToken, data: XdgActivationTokenData) -> bool {
        // Whether a token may bring a window forward is decided when it's
        // used (request_activation), where we know who asks; who made it
        // is noted now, while its surface is there to say.
        if data.serial.is_some() && data.surface.as_ref().is_some_and(|s| self.is_our_program(s)) {
            data.user_data.insert_if_missing(|| HandedOn);
        }
        true
    }

    fn request_activation(&mut self, token: XdgActivationToken, token_data: XdgActivationTokenData, surface: WlSurface) {
        if let Some(place) = token_data.user_data.get::<LaunchPlace>() {
            if token_data.timestamp.elapsed() < LAUNCH_TOKEN_LIFETIME
                && surface.client().and_then(|c| client_pid(&c, &self.display_handle)) == Some(place.pid)
                && let Some(window) = self.window_for_surface(&surface).or_else(|| self.parked.0.borrow().iter().find(|w| w.wl_surface().is_some_and(|s| *s == surface)).cloned())
                && !window.meta().placed.get()
                && window.0.toplevel().is_some_and(|t| t.parent().is_none())
            {
                self.xdg_activation_state.remove_token(&token);
                *window.meta().launch_place.borrow_mut() = Some((place.output.clone(), place.workspace));
            }
            return;
        }
        let now = Instant::now();
        let Some(launched) = self.launches.client_grant(now, &token_data, surface.client().map(|c| c.id())) else { return };
        // A focused app can hand the token from its own input to
        // another app, for example when opening a link.
        let maker = token_data.client_id.clone().or_else(|| token_data.surface.as_ref().and_then(|s| s.client()).map(|c| c.id()));
        let fresh = token_data.serial.as_ref().is_some_and(|(serial, _)| {
            self.seat.get_keyboard().is_some_and(|k| {
                let focused = k.current_focus().and_then(|f| f.wl_surface().and_then(|s| s.client())).map(|c| c.id());
                k.last_enter().is_some_and(|enter| serial.is_no_older_than(&enter)) && focused.is_some() && (focused == surface.client().map(|c| c.id()) || focused == maker)
            })
        });
        let handed = token_data.user_data.get::<HandedOn>().is_some();

        // A token created by a different client needs its own proof
        // of input. The running app can ask for one on its own connection.
        let desktop = if maker.is_none() || maker == surface.client().map(|c| c.id()) { self.desktop_grant(now, &surface, Some(&token)) } else { None };
        if !fresh && !handed && !launched && desktop.is_none() && !self.is_our_program(&surface) {
            tracing::info!(app = ?launch_app_id(&surface), token_app = ?token_data.app_id, "activation request ignored (no recent input)");
            return;
        }
        // Minimized windows and windows on other workspaces are parked.
        // A picture in picture stays above them without taking focus.
        let window = self.window_for_surface(&surface).or_else(|| self.parked.0.borrow().iter().find(|w| w.wl_surface().is_some_and(|s| *s == surface)).cloned());
        if let Some(window) = window.filter(|w| !w.meta().pip.get()) {
            if let Some(i) = desktop {
                let launch = self.launches.desktop.remove(i);
                tracing::debug!(app = %launch.app.id, elapsed = ?now.duration_since(launch.at), "desktop launch activated");
                self.xdg_activation_state.remove_token(&launch.token);
            }
            // focus_window must not spend a second launch.
            self.launches.restoring = desktop.is_some();
            self.restore(&window);
            self.launches.restoring = false;
        }
    }
}

#[test]
fn only_the_same_live_app_can_return_through_the_proxy() {
    let pid = std::process::id() as i32;
    let proxy = || Arc::new(ClientState { pid: Some(pid), proxied: true, ..Default::default() });
    let mut receipt = LaunchReceipt::new("Maple".into());
    assert!(receipt.pin(pid as u32));
    let mut before = Launches::default();
    before.confirm(receipt);
    let first = proxy();
    before.proxy_connected(&first, || Some(pid));
    before.bind(&first, || Some(pid)).unwrap();

    let apps = before.returning_apps();
    let mut after = Launches { returning: apps, ..Default::default() };
    let impostor = proxy();
    after.proxy_connected(&impostor, || None);
    assert!(impostor.launched.get().is_none());
    let app = proxy();
    after.proxy_connected(&app, || Some(pid));
    let child = app.launched.get().unwrap();
    let now = child.issued + Duration::from_secs(1);
    assert!(after.matching(now, "Maple", child, true).is_none());
    let entry = olo_protocol::launch::DesktopApp { id: "Maple".into(), startup_wm_class: None };
    after.issue(DesktopLaunch { app: entry, launcher: true, token: String::from("reopen").into(), at: now });
    assert!(after.matching(now, "Maple", child, true).is_some());

    let mut recycled = before.returning_apps();
    recycled.get_mut(&pid).unwrap().started += 1;
    after.returning = recycled;
    let other = proxy();
    after.proxy_connected(&other, || Some(pid));
    assert!(other.launched.get().is_none(), "a different process with the same PID inherited the launch");
}

#[test]
fn launch_permissions_end_at_their_deadlines() {
    use std::os::unix::net::UnixStream;

    let mut launches = Launches::default();
    let mut receipt = LaunchReceipt::new("Maple".into());
    assert!(receipt.pin(std::process::id()));
    let child = receipt.child.unwrap();
    let start = child.issued + Duration::from_secs(1);
    let app = olo_protocol::launch::DesktopApp { id: "Maple".into(), startup_wm_class: None };
    launches.issue(DesktopLaunch { app, launcher: true, token: String::from("first").into(), at: start });
    let tick = Duration::from_nanos(1);
    assert!(launches.matching(start + Duration::from_secs(10) - tick, "Maple", &child, true).is_some());
    assert!(launches.matching(start + Duration::from_secs(10), "Maple", &child, true).is_none());

    let display = Display::<()>::new().unwrap();
    let (peer, _socket) = UnixStream::pair().unwrap();
    let client = display.handle().insert_client(peer, Arc::new(ClientState::default())).unwrap();
    let id = client.id();
    launches.waiting.push(child);
    let peer = launches.bind(client.get_data().unwrap(), || launch_pid(&client, &display.handle()));
    assert!(peer.is_some(), "the Wayland peer was the live child");
    let issued = XdgActivationTokenData { timestamp: start, ..Default::default() };
    issued.user_data.insert_if_missing(|| IssuedToken);
    let now = start + Duration::from_secs(10);
    let own = XdgActivationTokenData { timestamp: now, ..Default::default() };
    let mut check = |when, token| launches.client_grant(when, token, Some(id.clone()));
    assert_eq!(check(now, &issued), None);
    assert_eq!(check(now, &own), Some(false), "an expired token let its client take focus");
    own.user_data.insert_if_missing(|| IssuedToken);
    assert_eq!(check(now, &own), Some(true));
    let next = XdgActivationTokenData { timestamp: now, ..Default::default() };
    assert_eq!(check(now + Duration::from_secs(2) - tick, &next), Some(true));
    assert_eq!(check(now + Duration::from_secs(2), &next), Some(false));
}

#[test]
fn a_desktop_launch_belongs_to_the_live_child_and_its_entry() {
    use std::process::{Command, Stdio};

    let mut launches = Launches::default();
    let mut receipt = LaunchReceipt::new("Maple".into());
    let mut wrapper = Command::new("/bin/sh").args(["-c", "exec cat"]).stdin(Stdio::piped()).spawn().unwrap();
    let pid = wrapper.id() as i32;
    assert!(receipt.pin(wrapper.id()));
    let at = receipt.issued;
    launches.confirm(receipt);
    let connection = ClientState::default;
    let app = connection();
    assert!(launches.bind(&connection(), || Some(pid + 1)).is_none(), "a grandchild claimed the launch");
    let child = launches.bind(&app, || Some(pid)).unwrap();
    assert!(launches.bind(&connection(), || Some(pid)).is_none(), "a second socket claimed the child");
    let issue =
        |id: &str, at| DesktopLaunch { app: olo_protocol::launch::DesktopApp { id: id.into(), startup_wm_class: Some("org.example.Maple".into()) }, token: id.to_string().into(), launcher: true, at };
    let later = at + Duration::from_secs(1);
    launches.issue(issue("Maple", at));
    launches.issue(issue("Other", later));
    assert!(launches.matching(later, "org.example.Maple", child, true).is_none(), "the first launch or another entry raised the window");
    launches.issue(issue("Maple", later));
    assert!(launches.matching(later, "Other", child, true).is_none());
    assert!(launches.matching(later, "org.example.Maple", child, true).is_some());
    // Leave a receipt unclaimed as well. A later connection may have
    // the same numeric PID after the original child has exited.
    let mut pending = LaunchReceipt::new("Maple".into());
    assert!(pending.pin(wrapper.id()));
    launches.confirm(pending);
    assert!(wrapper.wait().unwrap().success());
    assert!(launches.bind(&app, || Some(pid)).is_none());
    assert!(launches.bind(&connection(), || Some(pid)).is_none(), "a recycled PID kept the association");

    let display = Display::<()>::new().unwrap();
    let (peer, _socket) = std::os::unix::net::UnixStream::pair().unwrap();
    let state = ClientState { proxied: true, pid: Some(pid), ..Default::default() };
    let client = display.handle().insert_client(peer, Arc::new(state)).unwrap();
    assert_eq!(launch_pid(&client, &display.handle()), None, "a stranger spoke for the app");
}

impl<BackendData: Backend> XdgDialogHandler for AnvilState<BackendData> {}

impl<BackendData: Backend> XdgDecorationHandler for AnvilState<BackendData> {
    fn new_decoration(&mut self, toplevel: ToplevelSurface) {
        use xdg_decoration::zv1::server::zxdg_toplevel_decoration_v1::Mode;
        // Olo draws every window's tab and frame itself.
        toplevel.with_pending_state(|state| {
            state.decoration_mode = Some(Mode::ServerSide);
        });
    }
    fn request_mode(&mut self, toplevel: ToplevelSurface, mode: DecorationMode) {
        use xdg_decoration::zv1::server::zxdg_toplevel_decoration_v1::Mode;

        // BeOS windows all wear the same tab; the compositor has the last word.
        let _ = mode;
        toplevel.with_pending_state(|state| {
            state.decoration_mode = Some(Mode::ServerSide);
        });

        if toplevel.is_initial_configure_sent() {
            toplevel.send_pending_configure();
        }
    }
    fn unset_mode(&mut self, toplevel: ToplevelSurface) {
        use xdg_decoration::zv1::server::zxdg_toplevel_decoration_v1::Mode;
        toplevel.with_pending_state(|state| {
            state.decoration_mode = Some(Mode::ServerSide);
        });

        if toplevel.is_initial_configure_sent() {
            toplevel.send_pending_configure();
        }
    }
}

/// A surface's choice over KDE's server-decoration protocol: true when we
/// draw its tab and frame.
pub struct KdeServerSide(pub std::sync::atomic::AtomicBool);

/// Whether `surface` asked (over KDE's protocol) for our tab and frame.
pub fn kde_server_side(surface: &WlSurface) -> bool {
    smithay::wayland::compositor::with_states(surface, |states| states.data_map.get::<KdeServerSide>().is_some_and(|k| k.0.load(std::sync::atomic::Ordering::Relaxed)))
}

impl<BackendData: Backend> smithay::wayland::shell::kde::decoration::KdeDecorationHandler for AnvilState<BackendData> {
    fn kde_decoration_state(&self) -> &smithay::wayland::shell::kde::decoration::KdeDecorationState {
        &self.kde_decoration_state
    }

    fn new_decoration(&mut self, surface: &WlSurface, decoration: &smithay::reexports::wayland_protocols_misc::server_decoration::server::org_kde_kwin_server_decoration::OrgKdeKwinServerDecoration) {
        use smithay::reexports::wayland_protocols_misc::server_decoration::server::org_kde_kwin_server_decoration::Mode;
        decoration.mode(Mode::Server);
        self.set_kde_mode(surface, true);
    }

    fn request_mode(
        &mut self,
        surface: &WlSurface,
        decoration: &smithay::reexports::wayland_protocols_misc::server_decoration::server::org_kde_kwin_server_decoration::OrgKdeKwinServerDecoration,
        mode: smithay::reexports::wayland_server::WEnum<smithay::reexports::wayland_protocols_misc::server_decoration::server::org_kde_kwin_server_decoration::Mode>,
    ) {
        use smithay::reexports::wayland_protocols_misc::server_decoration::server::org_kde_kwin_server_decoration::Mode;
        // A window that draws its own titlebar (a GTK headerbar) asks for
        // client mode: honour it, or it would wear two.
        let server = !matches!(mode, smithay::reexports::wayland_server::WEnum::Value(Mode::Client | Mode::None));
        decoration.mode(if server { Mode::Server } else { Mode::Client });
        self.set_kde_mode(surface, server);
    }

    fn release(&mut self, _decoration: &smithay::reexports::wayland_protocols_misc::server_decoration::server::org_kde_kwin_server_decoration::OrgKdeKwinServerDecoration, surface: &WlSurface) {
        self.set_kde_mode(surface, false);
    }
}

impl<BackendData: Backend> AnvilState<BackendData> {
    fn set_kde_mode(&mut self, surface: &WlSurface, server: bool) {
        smithay::wayland::compositor::with_states(surface, |states| {
            states.data_map.insert_if_missing_threadsafe(|| KdeServerSide(std::sync::atomic::AtomicBool::new(false)));
            if let Some(k) = states.data_map.get::<KdeServerSide>() {
                k.0.store(server, std::sync::atomic::Ordering::Relaxed);
            }
        });
        // A window already up changes its frame now.
        if let Some(window) = self.space.elements().find(|w| w.wl_surface().as_deref() == Some(surface)).cloned() {
            window.set_ssd(server);
        }
    }
}

impl<BackendData: Backend> FractionalScaleHandler for AnvilState<BackendData> {
    fn new_fractional_scale(&mut self, surface: smithay::reexports::wayland_server::protocol::wl_surface::WlSurface) {
        // Here we can set the initial fractional scale
        //
        // First we look if the surface already has a primary scan-out output, if not
        // we test if the surface is a subsurface and try to use the primary scan-out output
        // of the root surface. If the root also has no primary scan-out output we just try
        // to use the first output of the toplevel.
        // If the surface is the root we also try to use the first output of the toplevel.
        //
        // If all the above tests do not lead to a output we just use the first output
        // of the space (which in case of anvil will also be the output a toplevel will
        // initially be placed on)
        #[allow(clippy::redundant_clone)]
        let mut root = surface.clone();
        while let Some(parent) = get_parent(&root) {
            root = parent;
        }
        // (Olo: a popup (a menu) is drawn for its window's output.)
        if let Some(window) = self.popups.find_popup(&root).and_then(|p| smithay::desktop::find_popup_root_surface(&p).ok()) {
            root = window;
        }

        // (Olo: a window just placed has nothing on screen yet, so no
        // output of its own: it's the one it was placed on, the scale it
        // draws its first frame at; a layer surface's is its own. Found
        // before the surface's state is locked: looking a layer up locks
        // it too.)
        let placed = self.window_for_surface(&root).and_then(|window| {
            self.space.outputs_for_element(&window).first().cloned().or_else(|| {
                let at = self.space.element_location(&window)?;
                self.space.output_under(at.to_f64()).next().cloned()
            })
        });
        let layer = self.space.outputs().find(|o| smithay::desktop::layer_map_for_output(o).layer_for_surface(&root, smithay::desktop::WindowSurfaceType::TOPLEVEL).is_some()).cloned();
        // (The root's before the surface's lock is taken: locking it inside
        // would take a parent's lock under its child's, the other way round
        // from a walk down the tree, which the lock checker stopped
        // app_server on as Firefox opened in Focus mode.)
        let root_output = if root != surface { with_states(&root, |states| surface_primary_scanout_output(&root, states)) } else { None };
        with_states(&surface, |states| {
            let primary_scanout_output = surface_primary_scanout_output(&surface, states).or(root_output).or(placed).or(layer).or_else(|| self.space.outputs().next().cloned());
            if let Some(output) = primary_scanout_output {
                with_fractional_scale(states, |fractional_scale| {
                    fractional_scale.set_preferred_scale(output.current_scale().fractional_scale());
                });
            }
        });
    }
}

impl<BackendData: Backend + 'static> SecurityContextHandler for AnvilState<BackendData> {
    fn context_created(&mut self, source: SecurityContextListenerSource, security_context: SecurityContext) {
        self.handle
            .insert_source(source, move |client_stream, _, data| {
                let client_state = ClientState { security_context: Some(security_context.clone()), ..ClientState::default() };
                if let Err(err) = data.display_handle.insert_client(client_stream, Arc::new(client_state)) {
                    warn!("Error adding wayland client: {}", err);
                };
            })
            .expect("Failed to init wayland socket source");
    }
}

impl<BackendData: Backend> XdgForeignHandler for AnvilState<BackendData> {
    fn xdg_foreign_state(&mut self) -> &mut XdgForeignState {
        &mut self.xdg_foreign_state
    }
}

impl<BackendData: Backend> ImageCaptureSourceHandler for AnvilState<BackendData> {
    fn source_destroyed(&mut self, _source: ImageCaptureSource) {
        // Anvil doesn't track sources
    }
}

impl<BackendData: Backend> OutputCaptureSourceHandler for AnvilState<BackendData> {
    fn output_capture_source_state(&mut self) -> &mut OutputCaptureSourceState {
        &mut self.output_capture_source_state
    }

    fn output_source_created(&mut self, source: ImageCaptureSource, output: &Output) {
        source.user_data().insert_if_missing(|| output.downgrade());
    }
}

impl<BackendData: Backend> ToplevelCaptureSourceHandler for AnvilState<BackendData> {
    fn toplevel_capture_source_state(&mut self) -> &mut ToplevelCaptureSourceState {
        &mut self.toplevel_capture_source_state
    }

    fn toplevel_source_created(&mut self, source: ImageCaptureSource, toplevel: ForeignToplevelHandle) {
        if let Some(id) = crate::capture::window_of_identifier(&toplevel.identifier()) {
            source.user_data().insert_if_missing(|| crate::capture::WindowSource(id));
        }
    }
}

impl<BackendData: Backend> ForeignToplevelListHandler for AnvilState<BackendData> {
    fn foreign_toplevel_list_state(&mut self) -> &mut ForeignToplevelListState {
        &mut self.foreign_toplevel_list_state
    }
}

impl<BackendData: Backend> AnvilState<BackendData> {
    /// Keep the foreign-toplevel list (windows as capture sources) as the
    /// window list is: a handle for each window, its title and app id
    /// kept current, and a window's shares stopped when it goes.
    pub fn sync_toplevel_handles(&mut self, windows: &[olo_protocol::WindowInfo]) {
        let gone: Vec<u64> = self.toplevel_handles.keys().filter(|id| !windows.iter().any(|w| w.id == **id)).copied().collect();
        for id in gone {
            if let Some(h) = self.toplevel_handles.remove(&id) {
                self.foreign_toplevel_list_state.remove_toplevel(&h);
            }
            self.captures.window_gone(id);
        }
        for w in windows {
            match self.toplevel_handles.get(&w.id) {
                Some(h) => {
                    if h.title() != w.title || h.app_id() != w.app_id {
                        h.send_title(&w.title);
                        h.send_app_id(&w.app_id);
                        h.send_done();
                    }
                }
                None => {
                    let h = self.foreign_toplevel_list_state.new_toplevel_with_identifier::<Self>(w.title.clone(), w.app_id.clone(), crate::capture::toplevel_identifier(w.id));
                    self.toplevel_handles.insert(w.id, h);
                }
            }
        }
    }
}

impl<BackendData: Backend> AnvilState<BackendData> {
    /// The size `source`'s frames are, in pixels.
    fn capture_size(&self, source: &ImageCaptureSource) -> Option<smithay::utils::Size<i32, smithay::utils::Physical>> {
        // Smaller, to fit (the source it draws, at most so big).
        if let Some(crate::capture::FittedSource { of, most }) = source.user_data().get::<crate::capture::FittedSource>() {
            return Some(crate::capture::fit_within(self.capture_size(of)?, *most));
        }
        if let Some(crate::capture::WindowSource(id)) = source.user_data().get::<crate::capture::WindowSource>() {
            // (On another workspace too: shown as it was last.)
            let (window, scale) = self.capture_window(*id)?;
            return Some(window.content_size().to_f64().to_physical(scale).to_i32_round());
        }
        // A workspace's picture is its display's size.
        if let Some(output) = crate::capture::workspace_output(source) {
            return crate::capture::size(&output);
        }
        let output = source.user_data().get::<smithay::output::WeakOutput>()?.upgrade()?;
        crate::capture::size(&output)
    }
}

impl<BackendData: Backend> ImageCopyCaptureHandler for AnvilState<BackendData> {
    fn image_copy_capture_state(&mut self) -> &mut ImageCopyCaptureState {
        &mut self.image_copy_capture_state
    }

    fn capture_constraints(&mut self, source: &ImageCaptureSource) -> Option<BufferConstraints> {
        let size = self.capture_size(source)?;
        Some(crate::capture::constraints_of(size, self.captures.dma.clone()))
    }

    fn new_session(&mut self, session: Session) {
        self.captures.add(session);
        // (A window shared while out of sight goes on drawing.)
        self.sight_changed = true;
    }

    fn session_destroyed(&mut self, session: SessionRef) {
        self.captures.remove(&session);
        self.sight_changed = true;
    }

    fn frame(&mut self, session: &SessionRef, frame: Frame) {
        // With the screen's next frame (`capture::Captures::take`): one
        // resting looks now.
        self.captures.queue(session, frame);
        self.backend_data.wake(None);
    }

    /// The cursor on a screen, apart (the portal's cursor as metadata);
    /// a window's has none.
    fn cursor_capture_constraints(&mut self, source: &ImageCaptureSource, _pointer: &smithay::reexports::wayland_server::protocol::wl_pointer::WlPointer) -> Option<BufferConstraints> {
        if source.user_data().get::<crate::capture::WindowSource>().is_some() {
            return None;
        }
        let output = source.user_data().get::<smithay::output::WeakOutput>()?.upgrade()?;
        Some(crate::capture::cursor_constraints(&output))
    }

    fn new_cursor_session(&mut self, session: smithay::wayland::image_copy_capture::CursorSession) {
        self.captures.add_cursor(session);
        // Told where the pointer is at its screen's next frame.
        self.backend_data.wake(None);
    }

    fn cursor_session_destroyed(&mut self, session: smithay::wayland::image_copy_capture::CursorSessionRef) {
        self.captures.remove_cursor(&session);
    }

    fn cursor_frame(&mut self, session: &smithay::wayland::image_copy_capture::CursorSessionRef, frame: Frame) {
        self.captures.queue_cursor(session, frame);
        self.backend_data.wake(None);
    }
}

delegate_dispatch2!(@<BackendData: Backend + 'static> AnvilState<BackendData>);

impl<BackendData: Backend + 'static> AnvilState<BackendData> {
    pub fn init(
        display: Display<AnvilState<BackendData>>,
        handle: LoopHandle<'static, AnvilState<BackendData>>,
        backend_data: BackendData,
        listen_on_socket: bool,
        running: Arc<AtomicBool>,
    ) -> Result<Self, String> {
        xkbcommon::loaded().map_err(|why| format!("Cannot set up the keyboard. {why}"))?;
        let dh = display.handle();

        let clock = Clock::new();

        // init wayland clients
        let socket_name = if listen_on_socket && let Some((name, listener)) = inherited_wayland_socket() {
            // olo-session owns the socket, so it outlives us: clients
            // stay connected-to-be across an in-place restart.
            listener.set_nonblocking(true).expect("nonblocking socket");
            let mut reserve = olo_system::fds::Reserve::default();
            handle
                .insert_source(Generic::new(listener, Interest::READ, Mode::Level), move |_, listener, data| {
                    loop {
                        match listener.accept() {
                            Ok((stream, _)) => {
                                if let Err(err) = data.display_handle.insert_client(stream, Arc::new(ClientState::default())) {
                                    warn!("Error adding wayland client: {}", err);
                                }
                            }
                            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => break,
                            // (No descriptor free: refused, not spun on.)
                            Err(e) if reserve.refuse(&e, || listener.accept()) => {}
                            Err(e) => {
                                warn!(?e, "accept failed");
                                break;
                            }
                        }
                    }
                    Ok(PostAction::Continue)
                })
                .expect("Failed to init inherited wayland socket");
            info!(name, "Listening on wayland socket from olo-session");
            proxied_wayland_socket(&handle);
            Some(name)
        } else if listen_on_socket {
            // Our own socket (not smithay's ListeningSocketSource, which
            // removes its files by name on exit, even once they're
            // another session's).
            let crate::sockfile::Wayland { name: socket_name, listener, _lock, _files } = crate::sockfile::bind_wayland().expect("Failed to create a wayland socket");
            listener.set_nonblocking(true).expect("nonblocking socket");
            // Drop the socket and lock path guards while the lock is still held.
            let files = (_files, _lock);
            let mut reserve = olo_system::fds::Reserve::default();
            handle
                .insert_source(Generic::new(listener, Interest::READ, Mode::Level), move |_, listener, data| {
                    let _ = &files;
                    loop {
                        match listener.accept() {
                            Ok((stream, _)) => {
                                if let Err(err) = data.display_handle.insert_client(stream, Arc::new(ClientState::default())) {
                                    warn!("Error adding wayland client: {}", err);
                                }
                            }
                            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => break,
                            Err(e) if reserve.refuse(&e, || listener.accept()) => {}
                            Err(e) => {
                                warn!(?e, "accept failed");
                                break;
                            }
                        }
                    }
                    Ok(PostAction::Continue)
                })
                .expect("Failed to init wayland socket source");
            info!(name = socket_name, "Listening on wayland socket");
            Some(socket_name)
        } else {
            None
        };
        handle
            .insert_source(Generic::new(display, Interest::READ, Mode::Level), |_, display, data| {
                profiling::scope!("dispatch_clients");
                let start = std::time::Instant::now();
                // Safety: we don't drop the display
                unsafe {
                    display.get_mut().dispatch_clients(data).unwrap();
                }
                data.timings.handled_naming_parts("clients' requests", start);
                data.timings.phase("clients' requests", start);
                Ok(PostAction::Continue)
            })
            .expect("Failed to init wayland server source");

        // init globals
        let compositor_state = CompositorState::new::<Self>(&dh);
        let data_device_state = DataDeviceState::new::<Self>(&dh);
        let layer_shell_state = WlrLayerShellState::new::<Self>(&dh);
        let output_manager_state = OutputManagerState::new_with_xdg_output::<Self>(&dh);
        let primary_selection_state = PrimarySelectionState::new::<Self>(&dh);
        let data_control_state = DataControlState::new::<Self, _>(&dh, Some(&primary_selection_state), |_| true);
        let ext_data_control_state = smithay::wayland::selection::ext_data_control::DataControlState::new::<Self, _>(&dh, Some(&primary_selection_state), |_| true);
        let mut seat_state = SeatState::new();
        let shm_state = ShmState::new::<Self>(&dh, vec![]);
        let viewporter_state = ViewporterState::new::<Self>(&dh);
        let xdg_activation_state = XdgActivationState::new::<Self>(&dh);
        let xdg_decoration_state = XdgDecorationState::new::<Self>(&dh);
        let xdg_dialog_state = XdgDialogState::new::<Self>(&dh);
        let kde_decoration_state = smithay::wayland::shell::kde::decoration::KdeDecorationState::new::<Self>(
            &dh,
            smithay::reexports::wayland_protocols_misc::server_decoration::server::org_kde_kwin_server_decoration_manager::Mode::Server,
        );
        let xdg_shell_state = XdgShellState::new::<Self>(&dh);
        let presentation_state = PresentationState::new::<Self>(&dh, clock.id() as u32);
        let fractional_scale_manager_state = FractionalScaleManagerState::new::<Self>(&dh);
        let xdg_foreign_state = XdgForeignState::new::<Self>(&dh);
        let single_pixel_buffer_state = SinglePixelBufferState::new::<Self>(&dh);
        let fifo_manager_state = FifoManagerState::new::<Self>(&dh);
        let commit_timing_manager_state = CommitTimingManagerState::new::<Self>(&dh);
        TextInputManagerState::new::<Self>(&dh);
        InputMethodManagerState::new::<Self, _>(&dh, |_client| true);
        VirtualKeyboardManagerState::new::<Self, _>(&dh, |_client| true);
        // Expose global only if backend supports relative motion events
        if BackendData::HAS_RELATIVE_MOTION {
            RelativePointerManagerState::new::<Self>(&dh);
        }
        PointerConstraintsState::new::<Self>(&dh);
        if BackendData::HAS_GESTURES {
            PointerGesturesState::new::<Self>(&dh);
        }
        TabletManagerState::new::<Self>(&dh);
        // Clients name their cursors; we draw Haiku's.
        smithay::wayland::cursor_shape::CursorShapeManagerState::new::<Self>(&dh);
        SecurityContextState::new::<Self, _>(&dh, |client| client.get_data::<ClientState>().is_none_or(|client_state| client_state.security_context.is_none()));
        FixesState::new::<Self>(&dh);

        // Image capture protocols (screencopy)
        let image_capture_source_state = ImageCaptureSourceState::new();
        let output_capture_source_state = OutputCaptureSourceState::new::<Self>(&dh);
        let image_copy_capture_state = ImageCopyCaptureState::new::<Self>(&dh);
        let toplevel_capture_source_state = ToplevelCaptureSourceState::new::<Self>(&dh);
        // Olo's own sources: a workspace, and a source fitted to a size
        // (Show on AirPlay).
        crate::capture::OloSources::offer::<Self>(&dh);
        // Whether a person sees a window of Olo's own programs (Camera's
        // countdown for another program's photo).
        crate::surface_sight::init::<BackendData>(&dh);
        let foreign_toplevel_list_state = ForeignToplevelListState::new::<Self>(&dh);

        // init input
        let seat_name = backend_data.seat_name();
        let mut seat = seat_state.new_wl_seat(&dh, seat_name.clone());

        let pointer = seat.add_pointer();
        let keyboard = seat.add_keyboard(XkbConfig::default(), 200, 25).map_err(|why| format!("Cannot set up the keyboard. {why}"))?;
        // A key held down is repeated from here, for the clients that
        // take it (`key_repeat`).
        keyboard.make_repeats(true);

        let keyboard_shortcuts_inhibit_state = KeyboardShortcutsInhibitState::new::<Self>(&dh);
        let idle_notifier_state = smithay::wayland::idle_notify::IdleNotifierState::new(&dh, handle.clone());
        // Toolkits' small extras: a window's opacity (SDL), what its
        // content is (games, video), its own icon, the bell.
        smithay::wayland::alpha_modifier::AlphaModifierState::new::<Self>(&dh);
        smithay::wayland::content_type::ContentTypeState::new::<Self>(&dh);
        let mut toplevel_icons = smithay::wayland::xdg_toplevel_icon::XdgToplevelIconManager::new::<Self>(&dh);
        for size in [16, 32, 48, 64, 128] {
            toplevel_icons.add_icon_size(size);
        }
        smithay::wayland::xdg_system_bell::XdgSystemBellState::new::<Self>(&dh);
        // Programs' own colours, and each display's (HDR, wide colour).
        crate::color_management::init::<BackendData>(&dh);
        smithay::wayland::xdg_toplevel_tag::XdgToplevelTagManager::new::<Self>(&dh);
        IdleInhibitManagerState::new::<Self>(&dh);
        let lock = crate::lock::Lock::new::<BackendData>(&dh);

        let mut state = AnvilState {
            backend_data,
            num_lock_applied: None,
            display_handle: dh,
            socket_name,
            running,
            handle,
            space: Space::default(),
            popups: PopupManager::default(),
            layer_areas: HashMap::new(),
            usable_told: Vec::new(),
            menus: Default::default(),
            popup_grab: None,
            pacer: Default::default(),
            pinching: false,
            swipe: None,
            swipe_moves: Default::default(),
            swipe_hand: None,
            touch_pointer: None,
            touch_sent: false,
            touch_hides_pointer: false,
            pointer_constrained: false,
            touch_screens: Default::default(),
            scroll_direction: (smithay::backend::input::AxisRelativeDirection::Identical, smithay::backend::input::AxisRelativeDirection::Identical),
            held_stop: None,
            repoint_queued: false,
            repointing: false,
            remote: Default::default(),
            last_paced_move: None,
            compositor_state,
            data_device_state,
            layer_shell_state,
            output_manager_state,
            primary_selection_state,
            data_control_state,
            ext_data_control_state,
            seat_state,
            keyboard_shortcuts_inhibit_state,
            idle_notifier_state,
            shm_state,
            viewporter_state,
            xdg_activation_state,
            xdg_decoration_state,
            xdg_dialog_state,
            kde_decoration_state,
            xdg_shell_state,
            presentation_state,
            fractional_scale_manager_state,
            xdg_foreign_state,
            single_pixel_buffer_state,
            fifo_manager_state,
            commit_timing_manager_state,
            image_capture_source_state,
            output_capture_source_state,
            image_copy_capture_state,
            captures: Default::default(),
            toplevel_capture_source_state,
            foreign_toplevel_list_state,
            toplevel_handles: HashMap::new(),
            dnd_icon: None,
            dragging: false,
            spring: None,
            app_chords: Vec::new(),
            chord_app: None,
            chord_turn: 0,
            snap: None,
            snap_key_up: None,
            glides: Vec::new(),
            glide_frames: false,
            glide_resizing: false,
            glide_stepping: false,
            spring_token: 0,
            escaped: false,
            move_cancelled: false,
            suppressed_keys: Vec::new(),
            keymap: Default::default(),
            tab_tip: Default::default(),
            accents: Default::default(),
            key_repeat: Default::default(),
            inserting: Default::default(),
            screen_fill: Default::default(),
            pressing: Default::default(),
            power: crate::power::Power::new(BackendData::IS_SESSION),
            saver: Default::default(),
            corner_buttons: Vec::new(),
            lock,
            auto_approve: None,
            approving: None,
            passwords: Default::default(),
            twitch: None,
            recent: Vec::new(),
            tile_drag: None,
            round: None,
            rounds: 0,
            round_then: Vec::new(),
            round_collecting: None,
            round_moves: Vec::new(),
            auto: Default::default(),
            tab_drag: None,
            tile_followers: Vec::new(),
            twitcher: Default::default(),
            shared_windows: Vec::new(),
            hints: Default::default(),
            wallpaper: Default::default(),
            cursor_status: CursorImageStatus::default_named(),
            pointer_hide: Default::default(),
            pointer_track: Default::default(),
            input_counts: Default::default(),
            last_wheel: None,
            last_tick: None,
            tick_owed: false,
            seat_name,
            seat,
            pointer,
            cursor_position_hint: None,
            clock,

            #[cfg(feature = "debug")]
            renderdoc: renderdoc::RenderDoc::new().ok(),
            overview: None,
            parked: Default::default(),
            sight_changed: false,
            sight_watches: Default::default(),
            showing: HashMap::new(),
            zoom_timer: false,
            power_held: Default::default(),
            rescue: None,
            rescue_chord: Default::default(),
            security_key_ids: Vec::new(),
            security_key_taps: Default::default(),
            apple_rows: Default::default(),
            sensors: Default::default(),
            asus_rows: Default::default(),
            globe: Default::default(),
            last_display: None,
            pressed_display: None,
            told_active: None,
            clipboard_helpers: Vec::new(),
            twitch_buttons: Vec::new(),
            commands: crate::desktop::load_commands(),
            runnable_commands: Vec::new(),
            saving_commands: false,
            settings: {
                let settings = crate::desktop::load_settings();
                olo_kit_base::words::start(&settings.language);
                // `op` is there (or not) as Preferences ▸ Security says.
                olo_xdg::link_op_here(settings.security.passwords.provides_op());
                crate::shell::deco::set_title_chars(settings.tab_title_chars);
                crate::desktop::set_unread_fade(settings.unread_dot_fade());
                olo_xdg::themes::set(settings.appearance.icons());
                crate::realtime::keep_core(settings.keep_core);
                settings
            },
            keeps_displays: false,
            cursor_worker: None,
            ipc: Default::default(),
            timings: Default::default(),
            felt: Default::default(),
            last_window_infos: Vec::new(),
            bundles: crate::layout::load_bundles(),
            window_marks: Default::default(),
            layout: crate::layout::load(),
            veil: None,
            closing_stack: None,
            launches: Launches::default(),
            waiting_for_display: Vec::new(),
            display_wait_until: None,
            restored: Vec::new(),
            night_light: None,
            night_shift: None,
            white_point: None,
            night_fade: None,
            mirrors: Vec::new(),
            lid_hidden: Vec::new(),
            displays_off: Vec::new(),
            homeless_layers: Vec::new(),
            desktop_shown: Vec::new(),
            arranged: Vec::new(),
            arranged_among: Vec::new(),
            arrangement: None,
            groups: Default::default(),
            recording_shortcut: 0,
        };
        // Each display back on the workspace it showed, after an in-place
        // restart, and its auto-tiling as it was.
        state.showing = crate::layout::showing(&state.layout, state.settings.workspace_count);
        let trees = crate::layout::load_trees();
        // A session starting: Olo's start-up screen till its desktop is up
        // (the session says, for its first app_server; not in Rescue).
        let starting = std::env::var_os("OLO_STARTING").is_some();
        // SAFETY: start-up, before threads that read the environment.
        unsafe { std::env::remove_var("OLO_STARTING") };
        if starting && state.layout.is_empty() && !crate::rescue::active() && std::env::var_os("OLO_NO_VEIL").is_none() {
            let veil = crate::veil::Veil::starting();
            let looks = [veil.soonest(), veil.deadline()];
            state.veil = Some(veil);
            for after in looks {
                let _ = state.handle.insert_source(smithay::reexports::calloop::timer::Timer::from_duration(after), |_, _, state| {
                    state.backend_data.wake(None);
                    smithay::reexports::calloop::timer::TimeoutAction::Drop
                });
            }
        }
        if !state.layout.is_empty() {
            // Veiled till the windows are back (not in Rescue).
            if !crate::rescue::active() && std::env::var_os("OLO_NO_VEIL").is_none() {
                let veil = crate::veil::Veil::new(state.layout.len());
                let looks = [veil.soonest(), veil.deadline()];
                state.veil = Some(veil);
                for after in looks {
                    let _ = state.handle.insert_source(smithay::reexports::calloop::timer::Timer::from_duration(after), |_, _, state| {
                        state.backend_data.wake(None);
                        smithay::reexports::calloop::timer::TimeoutAction::Drop
                    });
                }
            }
            state.auto.restore(trees);
            // Windows coming back wait a while for their displays; then
            // what came back is checked against what was saved.
            let until = std::time::Instant::now() + crate::layout::DISPLAY_WAIT;
            state.display_wait_until = Some(until);
            let _ = state.handle.insert_source(smithay::reexports::calloop::timer::Timer::from_deadline(until), |_, _, state| {
                state.displays_changed();
                smithay::reexports::calloop::timer::TimeoutAction::Drop
            });
            let _ = state.handle.insert_source(smithay::reexports::calloop::timer::Timer::from_deadline(until + crate::layout::CHECK_AFTER), |_, _, state| {
                state.check_restored();
                smithay::reexports::calloop::timer::TimeoutAction::Drop
            });
        }
        if let Some(name) = state.socket_name.clone() {
            match crate::ipc::init(&state.handle, &name) {
                Ok(ipc) => state.ipc = ipc,
                Err(e) => warn!(?e, "IPC disabled"),
            }
        }
        state.apply_input_settings();
        state.start_pointer_worker();
        state.update_appearance(true);
        // Re-check the Auto theme / night-light schedule every 30 s.
        let _ = state.handle.insert_source(smithay::reexports::calloop::timer::Timer::from_duration(std::time::Duration::from_secs(30)), |_, _, state| {
            state.update_appearance(false);
            smithay::reexports::calloop::timer::TimeoutAction::ToDuration(std::time::Duration::from_secs(30))
        });
        let _ = state.handle.insert_source(smithay::reexports::calloop::timer::Timer::from_duration(crate::power::TICK), |_, _, state| {
            state.power_tick();
            smithay::reexports::calloop::timer::TimeoutAction::ToDuration(crate::power::TICK)
        });
        if BackendData::IS_SESSION {
            let (tx, updates) = crate::power_modes::start(state.settings.power.saver_percent);
            state.power.policy_tx = Some(tx);
            let _ = state.handle.insert_source(updates, |event, _, state| {
                if let smithay::reexports::calloop::channel::Event::Msg(policy) = event {
                    state.apply_power_policy(policy);
                }
            });
        }
        if let Some(feedback) = state.power.volume_feedback.take() {
            let _ = state.handle.insert_source(feedback, |event, _, state| {
                if let smithay::reexports::calloop::channel::Event::Msg(shown) = event {
                    state.show_indicator(shown);
                }
            });
        }
        if BackendData::IS_SESSION {
            state.sensors = crate::sensors::Sensors::find();
            if state.sensors.tilt.is_some() || state.sensors.light.is_some() {
                state.listen_to_sensors();
            }
        }
        state.follow_camera_service();
        state.listen_to_keyboard_light();
        if let Some(presence) = state.power.presence_rx.take() {
            let _ = state.handle.insert_source(presence, |event, _, state| {
                if let smithay::reexports::calloop::channel::Event::Msg(now) = event {
                    state.presence_changed(now);
                }
            });
        }
        state.presence_settings();
        if !state.commands.is_empty() {
            state.handle.insert_idle(|s| s.check_command_programs());
        }
        state.rebind_keys();
        state.chords_changed();
        state.keymap.set_chrome(olo_protocol::app_keys::chrome_keys(&state.settings.keyboard.profile));
        if let Some(found) = state.power.displays_found.take() {
            let _ = state.handle.insert_source(found, |event, _, state| {
                if let smithay::reexports::calloop::channel::Event::Msg(found) = event {
                    state.displays_found(found);
                }
            });
        }
        state.connect_passwords();
        state.relock();
        state.start_wallpaper();
        if BackendData::IS_SESSION {
            state.watch_login();
            let (lid_tx, lid_rx) = smithay::reexports::calloop::channel::channel();
            let (again_tx, again_rx) = smithay::reexports::calloop::channel::channel();
            if let Err(e) = olo_system::power::watch_lid(
                move |closed| {
                    let _ = lid_tx.send(closed);
                },
                move || {
                    let _ = again_tx.send(());
                },
            ) {
                warn!("not watching the lid: {e}");
            } else {
                state.watch_lid_events(lid_rx, again_rx);
            }
        }
        crate::text::warm_up();
        state.remote_listen();
        state.restore_handover();
        Ok(state)
    }
}

impl<BackendData: Backend + 'static> AnvilState<BackendData> {
    pub fn pre_repaint(&mut self, output: &Output, frame_target: impl Into<Time<Monotonic>>) {
        let frame_target = frame_target.into();
        self.overview_tick();
        self.slide_tick();
        self.glide_tick();
        self.snap_tick();
        self.pace_scroll(output);
        self.update_wallpaper(output);

        #[allow(clippy::mutable_key_type)]
        let mut clients: HashMap<ClientId, Client> = HashMap::new();
        self.space.elements().for_each(|window| {
            window.with_surfaces(|surface, states| {
                if let Some(mut commit_timer_state) = states.data_map.get::<CommitTimerBarrierStateUserData>().map(|commit_timer| commit_timer.lock().unwrap()) {
                    commit_timer_state.signal_until(frame_target);
                    let client = surface.client().unwrap();
                    clients.insert(client.id(), client);
                }
            });
        });

        let map = smithay::desktop::layer_map_for_output(output);
        for layer_surface in map.layers() {
            layer_surface.with_surfaces(|surface, states| {
                if let Some(mut commit_timer_state) = states.data_map.get::<CommitTimerBarrierStateUserData>().map(|commit_timer| commit_timer.lock().unwrap()) {
                    commit_timer_state.signal_until(frame_target);
                    let client = surface.client().unwrap();
                    clients.insert(client.id(), client);
                }
            });
        }
        // Drop the lock to the layer map before calling blocker_cleared, which might end up
        // calling the commit handler which in turn again could access the layer map.
        std::mem::drop(map);

        if let CursorImageStatus::Surface(ref surface) = self.cursor_status {
            with_surfaces_surface_tree(surface, |surface, states| {
                if let Some(mut commit_timer_state) = states.data_map.get::<CommitTimerBarrierStateUserData>().map(|commit_timer| commit_timer.lock().unwrap()) {
                    commit_timer_state.signal_until(frame_target);
                    let client = surface.client().unwrap();
                    clients.insert(client.id(), client);
                }
            });
        }

        if let Some(surface) = self.dnd_icon.as_ref().map(|icon| &icon.surface) {
            with_surfaces_surface_tree(surface, |surface, states| {
                if let Some(mut commit_timer_state) = states.data_map.get::<CommitTimerBarrierStateUserData>().map(|commit_timer| commit_timer.lock().unwrap()) {
                    commit_timer_state.signal_until(frame_target);
                    let client = surface.client().unwrap();
                    clients.insert(client.id(), client);
                }
            });
        }

        let dh = self.display_handle.clone();
        for client in clients.into_values() {
            self.client_compositor_state(&client).blocker_cleared(self, &dh);
        }
        self.send_frames(output, frame_target);
    }

    /// Tells the clients on `output` it's time to draw their next frame:
    /// as this one starts to be drawn, not once it has been (as Smithay's
    /// anvil does), so a client has the whole of a frame to draw in and
    /// not what drawing the screen leaves of it. A window whose frame and
    /// its GPU work took 6 ms (and 2 ms to draw the screen) missed every
    /// other frame at 120 Hz.
    fn send_frames(&mut self, output: &Output, frame_target: Time<Monotonic>) {
        let time: Duration = frame_target.into();
        let throttle = Some(Duration::from_secs(1));
        self.space.elements().for_each(|window| {
            if self.space.outputs_for_element(window).contains(output) {
                // (One come to the front of its group, shown once it has
                // drawn: as if it were already. And one a drag's round
                // waits for: under a float, it counts as not shown, and
                // its callbacks came once a second, so the round ran out
                // of time and its neighbours went on without it, over it.)
                let in_round = self.round.as_ref().is_some_and(|r| window.wl_surface().is_some_and(|s| r.waits_for(&s)));
                if window.decorated() && window.decoration().fronting.is_some() || in_round {
                    window.send_frame(output, time, None, |_, _| Some(output.clone()));
                } else {
                    window.send_frame(output, time, throttle, surface_primary_scanout_output);
                }
            }
        });
        let map = smithay::desktop::layer_map_for_output(output);
        for layer_surface in map.layers() {
            layer_surface.send_frame(output, time, throttle, surface_primary_scanout_output);
        }
        if let Some(surface) = self.lock.surface_for(output) {
            smithay::desktop::utils::send_frames_surface_tree(surface, output, time, throttle, |_, _| Some(output.clone()));
        }
        // Headless draws the pointer and drag icon separately for captures.
        // Without a scanout output, an animation would get its first frame
        // and then only one a second. Use the display under the pointer.
        let send_at_pointer = |surface: &WlSurface, visible: bool| {
            smithay::desktop::utils::send_frames_surface_tree(surface, output, time, throttle, |s, states| {
                surface_primary_scanout_output(s, states).or_else(|| {
                    if !visible || self.lock.locked() {
                        return None;
                    }
                    let area = self.space.output_geometry(output)?;
                    area.to_f64().contains(self.pointer.current_location()).then(|| output.clone())
                })
            });
        };
        if let CursorImageStatus::Surface(ref surface) = self.cursor_status {
            let visible = !self.touch_hides_pointer && !matches!(crate::saver::shown_cursor(&self.saver, &self.cursor_status), CursorImageStatus::Hidden);
            send_at_pointer(surface, visible);
        }
        if let Some(icon) = &self.dnd_icon {
            send_at_pointer(&icon.surface, true);
        }
        self.overview_frames(output, time);
        // Windows parked on it that a share shows live (a workspace shown
        // while it shows another, a window on one): drawing as if shown.
        if self.captures.live() {
            for w in self.followed_parked(output) {
                w.send_frame(output, time, None, |_, _| Some(output.clone()));
            }
        }
    }

    pub fn post_repaint(&mut self, output: &Output, dmabuf_feedback: Option<SurfaceDmabufFeedback>, render_element_states: &RenderElementStates) {
        #[allow(clippy::mutable_key_type)]
        let mut clients: HashMap<ClientId, Client> = HashMap::new();

        self.space.elements().for_each(|window| {
            window.with_surfaces(|surface, states| {
                let primary_scanout_output = surface_primary_scanout_output(surface, states);

                if let Some(output) = primary_scanout_output.as_ref() {
                    with_fractional_scale(states, |fraction_scale| {
                        fraction_scale.set_preferred_scale(output.current_scale().fractional_scale());
                    });
                }

                if primary_scanout_output.as_ref().map(|o| o == output).unwrap_or(true) {
                    let fifo_barrier = states.cached_state.get::<FifoBarrierCachedState>().current().barrier.take();

                    if let Some(fifo_barrier) = fifo_barrier {
                        fifo_barrier.signal();
                        let client = surface.client().unwrap();
                        clients.insert(client.id(), client);
                    }
                }
            });

            if self.space.outputs_for_element(window).contains(output) {
                if let Some(dmabuf_feedback) = dmabuf_feedback.as_ref() {
                    window.send_dmabuf_feedback(output, surface_primary_scanout_output, |surface, _| {
                        select_dmabuf_feedback(surface, render_element_states, &dmabuf_feedback.render_feedback, &dmabuf_feedback.scanout_feedback)
                    });
                }
            }
        });
        let map = smithay::desktop::layer_map_for_output(output);
        for layer_surface in map.layers() {
            layer_surface.with_surfaces(|surface, states| {
                let primary_scanout_output = surface_primary_scanout_output(surface, states);

                if let Some(output) = primary_scanout_output.as_ref() {
                    with_fractional_scale(states, |fraction_scale| {
                        fraction_scale.set_preferred_scale(output.current_scale().fractional_scale());
                    });
                }

                if primary_scanout_output.as_ref().map(|o| o == output).unwrap_or(true) {
                    let fifo_barrier = states.cached_state.get::<FifoBarrierCachedState>().current().barrier.take();

                    if let Some(fifo_barrier) = fifo_barrier {
                        fifo_barrier.signal();
                        let client = surface.client().unwrap();
                        clients.insert(client.id(), client);
                    }
                }
            });

            if let Some(dmabuf_feedback) = dmabuf_feedback.as_ref() {
                layer_surface.send_dmabuf_feedback(output, surface_primary_scanout_output, |surface, _| {
                    select_dmabuf_feedback(surface, render_element_states, &dmabuf_feedback.render_feedback, &dmabuf_feedback.scanout_feedback)
                });
            }
        }
        // Drop the lock to the layer map before calling blocker_cleared, which might end up
        // calling the commit handler which in turn again could access the layer map.
        std::mem::drop(map);

        if let CursorImageStatus::Surface(ref surface) = self.cursor_status {
            with_surfaces_surface_tree(surface, |surface, states| {
                let primary_scanout_output = surface_primary_scanout_output(surface, states);

                if let Some(output) = primary_scanout_output.as_ref() {
                    with_fractional_scale(states, |fraction_scale| {
                        fraction_scale.set_preferred_scale(output.current_scale().fractional_scale());
                    });
                }

                if primary_scanout_output.as_ref().map(|o| o == output).unwrap_or(true) {
                    let fifo_barrier = states.cached_state.get::<FifoBarrierCachedState>().current().barrier.take();

                    if let Some(fifo_barrier) = fifo_barrier {
                        fifo_barrier.signal();
                        let client = surface.client().unwrap();
                        clients.insert(client.id(), client);
                    }
                }
            });
        }

        if let Some(surface) = self.dnd_icon.as_ref().map(|icon| &icon.surface) {
            with_surfaces_surface_tree(surface, |surface, states| {
                let primary_scanout_output = surface_primary_scanout_output(surface, states);

                if let Some(output) = primary_scanout_output.as_ref() {
                    with_fractional_scale(states, |fraction_scale| {
                        fraction_scale.set_preferred_scale(output.current_scale().fractional_scale());
                    });
                }

                if primary_scanout_output.as_ref().map(|o| o == output).unwrap_or(true) {
                    let fifo_barrier = states.cached_state.get::<FifoBarrierCachedState>().current().barrier.take();

                    if let Some(fifo_barrier) = fifo_barrier {
                        fifo_barrier.signal();
                        let client = surface.client().unwrap();
                        clients.insert(client.id(), client);
                    }
                }
            });
        }

        let dh = self.display_handle.clone();
        for client in clients.into_values() {
            self.client_compositor_state(&client).blocker_cleared(self, &dh);
        }
    }
}

pub fn update_primary_scanout_output(space: &Space<WindowElement>, output: &Output, dnd_icon: &Option<DndIcon>, cursor_status: &CursorImageStatus, render_element_states: &RenderElementStates) {
    // A window's frame callbacks come from its primary display. The default
    // comparison keeps the one of higher refresh, which kept a monitor
    // switched off (out of the desktop, drawing nothing) over the panel the
    // window moved to: its callbacks came only from the once-a-second
    // fallback, and every key took up to a second to show (found on a
    // laptop with a 100 Hz monitor, 2026-12-14). A display out of the
    // desktop gives way to the one drawing the window.
    space.elements().for_each(|window| {
        window.with_surfaces(|surface, states| {
            update_surface_primary_scanout_output(surface, output, states, None, render_element_states, |current, current_state, next, next_state| {
                if space.output_geometry(current).is_none() { next } else { default_primary_scanout_output_compare(current, current_state, next, next_state) }
            });
        });
    });
    // A layer surface belongs to one display, and only that display's pass
    // sees it: the default comparison would keep the display it was on
    // before moving (Deskbar and the desktop follow the main display), and
    // its frame callbacks would then come only from the once-a-second
    // fallback, leaving it all but deaf to clicks.
    let map = smithay::desktop::layer_map_for_output(output);
    for layer_surface in map.layers() {
        layer_surface.with_surfaces(|surface, states| {
            update_surface_primary_scanout_output(surface, output, states, None, render_element_states, |_, _, next, _| next);
        });
    }

    if let CursorImageStatus::Surface(surface) = cursor_status {
        with_surfaces_surface_tree(surface, |surface, states| {
            update_surface_primary_scanout_output(surface, output, states, None, render_element_states, default_primary_scanout_output_compare);
        });
    }

    if let Some(surface) = dnd_icon.as_ref().map(|icon| &icon.surface) {
        with_surfaces_surface_tree(surface, |surface, states| {
            update_surface_primary_scanout_output(surface, output, states, None, render_element_states, default_primary_scanout_output_compare);
        });
    }
}

#[derive(Debug, Clone)]
pub struct SurfaceDmabufFeedback {
    pub render_feedback: DmabufFeedback,
    pub scanout_feedback: DmabufFeedback,
}

#[profiling::function]
/// A frame of `output` was drawn: if the program whose drawing is
/// followed to the display (`felt`) shows there (a window of its, or a
/// layer of its: Deskbar's, a menu's), its drawing is in that frame.
pub fn felt_framed(felt: &mut crate::felt::Felt<smithay::reexports::wayland_server::backend::ClientId>, space: &Space<WindowElement>, output: &Output) {
    if !felt.awaits_frame() {
        return;
    }
    let Some(client) = felt.followed().cloned() else { return };
    let its = |surface: &WlSurface| surface.client().is_some_and(|c| c.id() == client);
    let there = space.elements().any(|w| w.wl_surface().is_some_and(|s| its(&s)) && space.outputs_for_element(w).contains(output))
        || smithay::desktop::layer_map_for_output(output).layers().any(|l| its(l.wl_surface()));
    if there {
        felt.framed(&output.name());
    }
}

/// `output`'s frame is on the display: a key or a click followed to it
/// is complete, and said in the log if it was late (`felt::LATE`), with
/// what the computer was short of.
pub fn felt_shown(felt: &mut crate::felt::Felt<smithay::reexports::wayland_server::backend::ClientId>, output: &Output) {
    if !felt.awaits_show() {
        return;
    }
    if let Some((taken, Some(more))) = felt.shown(&output.name(), std::time::Instant::now()) {
        let others = if more > 0 { format!(" ({more} more as late since the last said)") } else { String::new() };
        info!("{}{others}; {}", taken.said(), crate::timings::pressure());
    }
}

pub fn take_presentation_feedback(output: &Output, space: &Space<WindowElement>, render_element_states: &RenderElementStates) -> OutputPresentationFeedback {
    let mut output_presentation_feedback = OutputPresentationFeedback::new(output);

    space.elements().for_each(|window| {
        if space.outputs_for_element(window).contains(output) {
            window.take_presentation_feedback(&mut output_presentation_feedback, surface_primary_scanout_output, |surface, _| {
                surface_presentation_feedback_flags_from_states(surface, None, render_element_states)
            });
        }
    });
    let map = smithay::desktop::layer_map_for_output(output);
    for layer_surface in map.layers() {
        layer_surface.take_presentation_feedback(&mut output_presentation_feedback, surface_primary_scanout_output, |surface, _| {
            surface_presentation_feedback_flags_from_states(surface, None, render_element_states)
        });
    }

    output_presentation_feedback
}

pub trait Backend {
    /// What a commit of `dmabuf` must wait for, while it is being checked
    /// (`dmabuf_check`).
    fn dmabuf_gate(&self, _dmabuf: &smithay::backend::allocator::dmabuf::Dmabuf) -> Option<crate::dmabuf_check::Gate> {
        None
    }
    /// A client let go of a buffer (`dmabuf_check`: what it holds).
    fn buffer_gone(&self) {}
    const HAS_RELATIVE_MOTION: bool = false;
    const HAS_GESTURES: bool = false;
    /// Running as the real desktop session (not nested for development).
    /// Only then do we touch user-global settings like the GTK colour scheme.
    const IS_SESSION: bool = false;
    /// Whether `output` is one of this computer's own screens on the
    /// session's seat, which a person in front of it sees: not a
    /// headless app_server's virtual screen, a nested one's window, or a
    /// test seat's virtual display (`olo_surface_sight_v1`'s `local`).
    fn output_local(&self, _output: &Output) -> bool {
        false
    }
    /// Whether `output` is lit (not switched off on its own: the lid
    /// closed, the built-in panel at the bottom of its brightness).
    fn output_on(&self, _output: &Output) -> bool {
        true
    }
    /// Whether a connector of an outside display is connected to a GPU,
    /// whether or not it has an output mapped (a connector without a CRTC
    /// still counts connected to logind's docked check).
    fn external_connector_connected(&self) -> bool {
        false
    }
    fn seat_name(&self) -> String;
    /// Push touchpad/mouse settings to input devices.
    fn apply_input_settings(&mut self, _settings: &olo_protocol::Settings) {}
    /// The pointing devices plugged in (Preferences ▸ Touchpad & Mouse).
    fn input_devices(&self) -> Vec<olo_protocol::touchpad::InputDeviceInfo> {
        Vec::new()
    }
    /// The keyboards plugged in, by name (with letter keys: not the power
    /// button's or the lid's pseudo-keyboards), and whether each has
    /// Apple's top row (apple_keys.rs).
    fn keyboards(&self) -> Vec<(String, bool)> {
        Vec::new()
    }
    /// The GPU it composes with, by its render node (a session's only).
    fn render_node(&self) -> Option<std::path::PathBuf> {
        None
    }
    /// The highest priority each GPU's driver gives this compositor's work,
    /// by the GPU's card node, where the driver said (a session's only:
    /// `udev.rs`, `device_added`).
    fn queue_priorities(&self) -> Vec<(std::path::PathBuf, u8)> {
        Vec::new()
    }
    fn reset_buffers(&mut self, output: &Output);
    /// What `outputs` (all, for None) show may have changed: a display
    /// resting after frames with nothing new (`render::IDLE_FRAMES`)
    /// looks again at once (paced to its rate) rather than at its next
    /// `render::rest_for`.
    fn wake(&mut self, _outputs: Option<&[Output]>) {}
    fn early_import(&mut self, surface: &WlSurface);
    fn update_led_state(&mut self, led_state: LedState);
    /// Switch `output` to `mode` (one of `output.modes()`), updating the
    /// output's current mode on success.
    /// Turn the screens off (DPMS) for idleness, or back on.
    fn set_displays_on(&mut self, _on: bool) {}
    /// Turn one screen off, or back on: the built-in panel at the bottom
    /// of its brightness. It stays the display it was (its windows where
    /// they are); nothing is drawn on it meanwhile. False if it couldn't
    /// be switched off: it is still on, and drawn on as before.
    fn set_output_on(&mut self, _output: &Output, _on: bool) -> bool {
        true
    }
    /// Scale the screens' gamma ramps by these red, green, blue gains
    /// (night light; `[1.0; 3]` is neutral).
    fn set_white_point(&mut self, _gains: [f64; 3]) {}
    /// Whether `output` can vary its refresh rate (VRR), and whether it
    /// does: None if it can't.
    fn vrr(&self, _output: &Output) -> Option<bool> {
        None
    }
    /// Turn `output`'s variable refresh rate on or off.
    fn set_vrr(&mut self, _output: &Output, _on: bool) -> Result<(), String> {
        Err("this display can't vary its refresh rate".into())
    }
    fn set_mode(&mut self, _output: &Output, _mode: smithay::output::Mode) -> Result<(), String> {
        Err("This display's resolution can't be changed.".into())
    }
    /// `output`'s colours changed (`color::apply`): its HDR signal set
    /// or cleared, and every pixel drawn again.
    fn color_changed(&mut self, _output: &Output) -> Result<(), String> {
        Ok(())
    }
    /// Only HDR's SDR white moved (Preferences' slider, the brightness
    /// keys): every pixel drawn again, nothing else changed.
    fn sdr_white_changed(&mut self, output: &Output) -> Result<(), String> {
        self.color_changed(output)
    }
    /// A test session's screen on connector `name`, to unplug or plug in
    /// again (`Request::PlugDisplay`); real displays are only unplugged
    /// by hand.
    fn test_display(&self, _name: &str) -> Result<Output, String> {
        Err("Only a test session's screens can be unplugged.".into())
    }
    /// How each display keeps up (`Request::Frames`, frames.rs).
    fn frames(&mut self) -> Vec<olo_protocol::DisplayFrames> {
        Vec::new()
    }
    /// The last frames that drew the pointer on `output`.
    fn pointer_trace(&mut self, _output: &str) -> Vec<olo_protocol::PointerFrame> {
        Vec::new()
    }
    /// How the touchpad's reports reach app_server (touch_health.rs):
    /// nothing without libinput.
    fn touch_health(&self) -> olo_protocol::TouchHealth {
        Default::default()
    }
}

/// The socket olo-wlproxy connects to for other programs
/// (`OLO_WAYLAND_PROXY_FD`). Each connection opens with a 16-byte
/// hello, "TBPX", version, the program's pid, uid; we answer "TBPX",
/// version, our pid, 0 (so the proxy knows a new app_server from the old
/// one) and the Wayland stream follows.
fn proxied_wayland_socket<BackendData: Backend + 'static>(handle: &LoopHandle<'static, AnvilState<BackendData>>) {
    use std::io::{Read, Write};
    use std::os::fd::FromRawFd;
    let Some(fd) = std::env::var("OLO_WAYLAND_PROXY_FD").ok().and_then(|f| f.parse::<i32>().ok()) else { return };
    // SAFETY: olo-session passes this fd to us alone.
    let listener = unsafe { std::os::unix::net::UnixListener::from_raw_fd(fd) };
    crate::set_cloexec(fd);
    // SAFETY: called during single-threaded start-up.
    unsafe { std::env::remove_var("OLO_WAYLAND_PROXY_FD") };
    listener.set_nonblocking(true).expect("nonblocking socket");
    let mut reserve = olo_system::fds::Reserve::default();
    let accept = handle.insert_source(Generic::new(listener, Interest::READ, Mode::Level), move |_, listener, data| {
        loop {
            let stream = match listener.accept() {
                Ok((stream, _)) => stream,
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => break,
                // (No descriptor free: refused, not spun on.)
                Err(e) if reserve.refuse(&e, || listener.accept()) => continue,
                Err(e) => {
                    warn!(?e, "accept failed");
                    break;
                }
            };
            let _ = stream.set_nonblocking(true);
            let mut hello = Vec::with_capacity(16);
            let read = data.handle.insert_source(Generic::new(stream, Interest::READ, Mode::Level), move |_, stream, data| {
                let mut buf = [0u8; 16];
                match (&**stream).read(&mut buf[..16 - hello.len()]) {
                    Ok(0) => return Ok(PostAction::Remove),
                    Ok(n) => hello.extend_from_slice(&buf[..n]),
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => return Ok(PostAction::Continue),
                    Err(_) => return Ok(PostAction::Remove),
                }
                if hello.len() < 16 {
                    return Ok(PostAction::Continue);
                }
                if &hello[..4] != b"TBPX" {
                    warn!("a proxied connection without the hello");
                    return Ok(PostAction::Remove);
                }
                let pid = i32::from_ne_bytes(hello[8..12].try_into().unwrap());
                let mut reply = Vec::with_capacity(16);
                reply.extend_from_slice(b"TBPX");
                reply.extend_from_slice(&1u32.to_ne_bytes());
                reply.extend_from_slice(&(std::process::id() as i32).to_ne_bytes());
                reply.extend_from_slice(&0u32.to_ne_bytes());
                // A new socket's buffer takes 16 bytes.
                if (&**stream).write_all(&reply).is_err() {
                    return Ok(PostAction::Remove);
                }
                if let Ok(s) = (**stream).try_clone() {
                    let state = ClientState { pid: (pid > 0).then_some(pid), proxied: true, ..Default::default() };
                    let state = Arc::new(state);
                    match data.display_handle.insert_client(s, state.clone()) {
                        Ok(client) => data.launches.proxy_connected(&state, || launch_pid(&client, &data.display_handle)),
                        Err(err) => warn!("Error adding wayland client: {}", err),
                    }
                }
                Ok(PostAction::Remove)
            });
            if let Err(e) = read {
                warn!(?e, "could not wait for a proxied connection's hello");
            }
        }
        Ok(PostAction::Continue)
    });
    match accept {
        Ok(_) => info!("Listening for olo-wlproxy"),
        Err(e) => warn!(?e, "could not listen for olo-wlproxy"),
    }
}

/// The Wayland listening socket handed down by olo-session
/// (`OLO_WAYLAND_FD`, with its name in `WAYLAND_DISPLAY`).
fn inherited_wayland_socket() -> Option<(String, std::os::unix::net::UnixListener)> {
    use std::os::fd::FromRawFd;
    let fd: i32 = std::env::var("OLO_WAYLAND_FD").ok()?.parse().ok()?;
    let name = std::env::var("WAYLAND_DISPLAY").ok()?;
    // SAFETY: olo-session passes this fd to us alone.
    let listener = unsafe { std::os::unix::net::UnixListener::from_raw_fd(fd) };
    crate::set_cloexec(fd);
    // SAFETY: called during single-threaded start-up.
    unsafe { std::env::remove_var("OLO_WAYLAND_FD") };
    Some((name, listener))
}
