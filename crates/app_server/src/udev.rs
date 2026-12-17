// Allow in this module because of existing usage
#![allow(clippy::uninlined_format_args)]
use std::{
    collections::hash_map::HashMap,
    ops::Not,
    path::Path,
    sync::{Once, atomic::Ordering},
    time::{Duration, Instant},
};

use crate::{
    drawing::*,
    render::*,
    shell::WindowElement,
    state::{AnvilState, Backend, take_presentation_feedback, update_primary_scanout_output},
};
use crate::{
    shell::WindowRenderElement,
    state::{DndIcon, SurfaceDmabufFeedback},
};
#[cfg(feature = "renderer_sync")]
use smithay::backend::drm::compositor::PrimaryPlaneElement;
#[cfg(feature = "egl")]
use smithay::backend::renderer::ImportEgl;
#[cfg(feature = "debug")]
use smithay::backend::renderer::{ImportMem, multigpu::MultiTexture};
use smithay::{
    backend::{
        SwapBuffersError,
        allocator::{
            Fourcc, Modifier,
            dmabuf::Dmabuf,
            format::FormatSet,
            gbm::{GbmAllocator, GbmBufferFlags, GbmDevice},
        },
        drm::{
            CreateDrmNodeError, DrmDevice, DrmDeviceFd, DrmError, DrmEvent, DrmEventMetadata, DrmEventTime, DrmNode, DrmSurface, GbmBufferedSurface, NodeType,
            compositor::{DrmCompositor, FrameFlags},
            exporter::gbm::GbmFramebufferExporter,
            output::{DrmOutput, DrmOutputManager, DrmOutputRenderElements},
        },
        egl::{self, EGLContext, EGLDevice, EGLDisplay, context::ContextPriority},
        input::InputEvent,
        libinput::LibinputInputBackend,
        renderer::{
            DebugFlags, ImportDma, ImportMemWl,
            damage::Error as OutputDamageTrackerError,
            element::{AsRenderElements, RenderElementStates, memory::MemoryRenderBuffer},
            gles::{Capability, GlesRenderer},
            multigpu::{GpuManager, MultiRenderer, gbm::GbmGlesBackend},
        },
        session::{
            Event as SessionEvent, Session,
            libseat::{self, LibSeatSession},
        },
        udev::{UdevBackend, UdevEvent, all_gpus, primary_gpu},
    },
    desktop::{
        space::{Space, SurfaceTree},
        utils::OutputPresentationFeedback,
    },
    input::{keyboard::LedState, pointer::CursorImageStatus},
    output::{Mode as WlMode, Output, PhysicalProperties},
    reexports::{
        calloop::{
            EventLoop, RegistrationToken,
            timer::{TimeoutAction, Timer},
        },
        drm::{
            Device as _,
            control::{AtomicCommitFlags, Device, ModeTypeFlags, connector, crtc},
        },
        input::{DeviceCapability, Libinput},
        rustix::fs::OFlags,
        wayland_protocols::wp::{linux_dmabuf::zv1::server::zwp_linux_dmabuf_feedback_v1, presentation_time::server::wp_presentation_feedback},
        wayland_server::{Display, DisplayHandle, protocol::wl_surface},
    },
    utils::{DeviceFd, IsAlive, Logical, Monotonic, Point, Scale, Time},
    wayland::{
        dmabuf::{DmabufFeedbackBuilder, DmabufGlobal, DmabufHandler, DmabufState, ImportNotifier},
        drm_lease::{DrmLease, DrmLeaseBuilder, DrmLeaseHandler, DrmLeaseRequest, DrmLeaseState, LeaseRejected},
        drm_syncobj::{DrmSyncobjHandler, DrmSyncobjState, supports_syncobj_eventfd},
        presentation::Refresh,
    },
};
use smithay_drm_extras::{
    display_info,
    drm_scanner::{DrmScanEvent, DrmScanner},
};
use tracing::{debug, error, info, trace, warn};

mod shared_probe;

// we cannot simply pick the first supported format of the intersection of *all* formats, because:
// - we do not want something like Abgr4444, which looses color information, if something better is available
// - some formats might perform terribly
// - we might need some work-arounds, if one supports modifiers, but the other does not
//
// So lets just pick `ARGB2101010` (10-bit) or `ARGB8888` (8-bit) for now, they are widely supported.
const SUPPORTED_FORMATS: &[Fourcc] = &[Fourcc::Abgr2101010, Fourcc::Argb2101010, Fourcc::Abgr8888, Fourcc::Argb8888];
const SUPPORTED_FORMATS_8BIT_ONLY: &[Fourcc] = &[Fourcc::Abgr8888, Fourcc::Argb8888];

type UdevRenderer<'a> = MultiRenderer<'a, 'a, GbmGlesBackend<GlesRenderer, DrmDeviceFd>, GbmGlesBackend<GlesRenderer, DrmDeviceFd>>;

#[derive(Debug, Clone, Copy, PartialEq)]
struct UdevOutputId {
    device_id: DrmNode,
    crtc: crtc::Handle,
}

pub struct UdevData {
    pub session: LibSeatSession,
    dh: DisplayHandle,
    dmabuf_state: Option<(DmabufState, DmabufGlobal)>,
    /// Clients' new buffers, checked off the loop (`dmabuf_check`).
    dmabuf_checks: Option<crate::dmabuf_check::Checks>,
    syncobj_state: Option<DrmSyncobjState>,
    primary_gpu: DrmNode,
    gpus: GpuManager<GbmGlesBackend<GlesRenderer, DrmDeviceFd>>,
    backends: HashMap<DrmNode, BackendData>,
    pointer_element: PointerElement,
    #[cfg(feature = "debug")]
    fps_texture: Option<MultiTexture>,
    debug_flags: DebugFlags,
    keyboards: Vec<smithay::reexports::input::Device>,
    /// Touchpads and mice, configured from Preferences ▸ Touchpad & Mouse.
    pointers: Vec<smithay::reexports::input::Device>,
    /// The settings last applied, for devices plugged in later.
    input_settings: Option<olo_protocol::Settings>,
    /// Night-light gamma gains, for screens connected later.
    white_point: [f64; 3],
    /// The screens are off for idleness: nothing is rendered (a frame
    /// would turn them back on).
    displays_off: bool,
    /// Displays switched off one by one, by connector (the built-in
    /// panel at the bottom of its brightness: `set_output_on`).
    outputs_off: std::collections::HashSet<String>,
    loop_handle: smithay::reexports::calloop::LoopHandle<'static, AnvilState<UdevData>>,
    /// libinput and its event source (started again when Olo's touch
    /// filter changes: `touch_filter`).
    libinput: Option<(Libinput, RegistrationToken)>,
    /// The touch filter libinput loaded.
    touch_filter: Option<String>,
    /// The touchpad's reports' latencies (Activity's Touchpad card).
    touch: crate::touch_health::Track,
    /// Bumped by each change to the filter, so only the newest restart runs.
    filter_restart: u64,
    /// Where libinput's way to the devices says which pads it opened
    /// (`contacts`), and each pad's watch on the loop.
    pads_opened: smithay::reexports::calloop::channel::Sender<crate::contacts::Pad>,
    pad_watches: HashMap<std::path::PathBuf, RegistrationToken>,
    /// libinput on a thread of its own (`input_thread`, when wanted): the
    /// thread, the keyboards and pointing devices it last said it has, and
    /// the way its events and asks come to the loop (for its start).
    input_thread: Option<crate::input_thread::Handle>,
    /// The old thread is still closing devices before a replacement starts.
    input_thread_stopping: bool,
    thread_keyboards: Vec<crate::input_thread::Dev>,
    thread_pointers: Vec<crate::input_thread::Dev>,
    thread_senders: Option<(smithay::reexports::calloop::channel::Sender<Vec<crate::input_thread::Item>>, smithay::reexports::calloop::channel::Sender<crate::contacts::Request>)>,
    /// GPUs left asleep: nothing is plugged into them (`left_asleep`).
    /// Opened when a display is.
    dormant: HashMap<DrmNode, std::path::PathBuf>,
}

/// Whether the GPU whose card is `path` is left asleep: NVIDIA's (beside
/// the primary GPU), with no display plugged into it. Opening it (its
/// DRM device, its EGL display: NVIDIA's EGL driver) woke it from its
/// sleep (D3cold) and waited for it, ~2.3 s, at every app_server start,
/// a reload's too, and it slept again with nothing to do. Its
/// connectors' status, as sysfs keeps it, is read without asking the
/// GPU; one never probed ("unknown") counts as plugged in.
fn left_asleep(path: &Path) -> bool {
    let Some(card) = path.file_name().and_then(|n| n.to_str()) else { return false };
    let sys = Path::new("/sys/class/drm").join(card);
    let driver = std::fs::read_link(sys.join("device/driver")).ok().and_then(|d| d.file_name().map(|n| n.to_string_lossy().into_owned()));
    if driver.as_deref() != Some("nvidia") {
        return false;
    }
    let prefix = format!("{card}-");
    let statuses: Vec<String> = std::fs::read_dir("/sys/class/drm")
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| e.file_name().to_string_lossy().starts_with(&prefix))
        .map(|e| std::fs::read_to_string(e.path().join("status")).unwrap_or_default().trim().to_owned())
        .collect();
    statuses.iter().all(|s| s == "disconnected")
}

/// The seat a test app_server takes (`OLO_TEST_SEAT`): its devices only
/// (a virtual display and mouse put on a seat of their own,
/// `tools/dev/cursor-thread-check`), never the person's. libseat's noop
/// session, which such a test runs in, calls every seat "seat0".
fn test_seat() -> Option<String> {
    std::env::var("OLO_TEST_SEAT").ok().filter(|s| !s.is_empty())
}

/// Whether a GPU that renders only in software (Mesa's llvmpipe on a
/// display with no render node: a virtual machine's std VGA or plain
/// virtio-gpu) may drive the person's screens. In a virtual machine, yes,
/// where it's all there is, else the screen stays black; elsewhere a
/// software device is a stand-in a real GPU should be chosen over, so no.
/// `OLO_SOFTWARE_RENDERING=1` or `=0` says so either way.
fn software_rendering() -> bool {
    static ALLOWED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ALLOWED.get_or_init(|| match std::env::var("OLO_SOFTWARE_RENDERING").as_deref() {
        Ok("1") => true,
        Ok("0") => false,
        _ => std::fs::read_to_string("/proc/cpuinfo").is_ok_and(|c| c.lines().any(|l| l.starts_with("flags") && l.split_whitespace().any(|f| f == "hypervisor"))),
    })
}

impl UdevData {
    /// The seat: the session's, or a test's.
    fn seat(&self) -> String {
        test_seat().unwrap_or_else(|| self.session.seat())
    }

    pub fn set_debug_flags(&mut self, flags: DebugFlags) {
        if self.debug_flags != flags {
            self.debug_flags = flags;

            for backend in self.backends.values_mut() {
                for surface in backend.surfaces.values_mut() {
                    surface.drm_output.set_debug_flags(flags);
                }
            }
        }
    }

    pub fn debug_flags(&self) -> DebugFlags {
        self.debug_flags
    }
}

impl DmabufHandler for AnvilState<UdevData> {
    fn dmabuf_state(&mut self) -> &mut DmabufState {
        &mut self.backend_data.dmabuf_state.as_mut().unwrap().0
    }

    fn dmabuf_imported(&mut self, _global: &DmabufGlobal, dmabuf: Dmabuf, notifier: ImportNotifier) {
        // Checked off the loop (`dmabuf_check`); here only if that can't be.
        let (dmabuf, notifier) = match &mut self.backend_data.dmabuf_checks {
            Some(checks) => match checks.start(dmabuf, notifier) {
                None => return,
                Some(back) => back,
            },
            None => (dmabuf, notifier),
        };
        self.dmabuf_checked(dmabuf, notifier, true, None);
    }
}

impl AnvilState<UdevData> {
    /// Import a checked buffer, tell the client whether it is good, and let
    /// its commits waiting for that through.
    fn dmabuf_checked(&mut self, dmabuf: Dmabuf, notifier: ImportNotifier, ok: bool, gate: Option<crate::dmabuf_check::Gate>) {
        let imported = ok && self.backend_data.gpus.single_renderer(&self.backend_data.primary_gpu).and_then(|mut renderer| renderer.import_dmabuf(&dmabuf, None)).is_ok();
        if let Some(checks) = &self.backend_data.dmabuf_checks {
            checks.bound();
        }
        if imported {
            if dmabuf.node().is_none() {
                dmabuf.set_node(self.backend_data.primary_gpu);
            }
            let _ = notifier.successful::<AnvilState<UdevData>>();
        } else {
            notifier.failed();
        }
        if let Some(gate) = gate {
            self.gate_opened(&gate);
        }
    }
}

impl UdevData {
    /// Start libinput (again: devices come back as new), with Olo's
    /// touch filter for the current settings and any plugins installed
    /// system-wide.
    fn start_libinput(&mut self) {
        // A context assigned before activation can lose every device to
        // denied opens; resume alone won't enumerate them again.
        if !self.session.is_active() || self.input_thread_stopping {
            return;
        }
        let threaded = self.thread_senders.is_some() && crate::input_thread::wanted(self.input_settings.as_ref());
        // From the thread back to the loop: once the thread has closed
        // every device (`Request::Stopped`), as logind gives each once.
        if !threaded && let Some(thread) = self.input_thread.take() {
            self.thread_keyboards.clear();
            self.thread_pointers.clear();
            if thread.send(crate::input_thread::Command::Quit) {
                self.input_thread_stopping = true;
                info!("libinput back to the loop, once the input thread has let go of the devices");
                return;
            }
        }
        // On the input thread: there, or there again (from the loop).
        if threaded && let Some((events, requests)) = self.thread_senders.clone() {
            if let Some((_, token)) = self.libinput.take() {
                self.loop_handle.remove(token);
                self.keyboards.clear();
                self.pointers.clear();
            }
            let touchpad = self.input_settings.as_ref().map(|s| s.touchpad.clone()).unwrap_or_default();
            self.touch_filter = crate::touch_filter::install(&touchpad);
            let plugins = self.touch_filter.is_some();
            match &self.input_thread {
                // (The thread says when its devices are gone: in order.)
                Some(thread) => {
                    thread.send(crate::input_thread::Command::Restart { plugins });
                }
                None => match crate::input_thread::spawn(self.seat(), plugins, self.input_settings.clone(), requests, self.pads_opened.clone(), events) {
                    Ok(thread) => self.input_thread = Some(thread),
                    Err(e) => {
                        error!(%e, "the input thread didn't start: libinput on the loop");
                        self.thread_senders = None;
                        return self.start_libinput();
                    }
                },
            }
            return;
        }
        if let Some((_, token)) = self.libinput.take() {
            self.loop_handle.remove(token);
            // They went with the old context, and come back as added.
            self.keyboards.clear();
            self.pointers.clear();
        }
        let context = Libinput::new_with_udev(crate::contacts::Interface::new(self.session.clone(), self.pads_opened.clone()));
        let touchpad = self.input_settings.as_ref().map(|s| s.touchpad.clone()).unwrap_or_default();
        self.touch_filter = crate::touch_filter::install(&touchpad);
        let dir = self.touch_filter.is_some().then(|| crate::touch_filter::dir().to_string_lossy().into_owned());
        if let Err(e) = crate::libinput_plugins::load(&context, dir.as_deref()) {
            warn!(%e, "libinput plugins not loaded");
        }
        let mut seat_context = context.clone();
        if seat_context.udev_assign_seat(&self.seat()).is_err() {
            error!("libinput could not take the seat");
        }
        let backend = LibinputInputBackend::new(context.clone());
        match self.loop_handle.insert_source(backend, |event, _, data| on_input_event(data, event)) {
            Ok(token) => self.libinput = Some((context, token)),
            Err(e) => error!(%e, "could not watch libinput"),
        }
        info!(touch_filter = self.touch_filter.is_some(), "libinput started");
    }
}

/// A pad libinput opened: watched (on the loop, woken when it reports,
/// as libinput is) for its contacts, said to whoever asks; or closed: no
/// longer.
fn watch_pad(state: &mut AnvilState<UdevData>, pad: crate::contacts::Pad) {
    use smithay::reexports::calloop::{Interest, Mode, PostAction, generic::Generic};
    match pad {
        crate::contacts::Pad::Opened(path, fd) => {
            let Some(mut watch) = crate::contacts::Watch::new(&fd) else { return };
            let source = Generic::new(fd, Interest::READ, Mode::Level);
            let token = state.backend_data.loop_handle.insert_source(source, move |ready, fd, state| {
                // Revoked (the session paused): its close comes next.
                if ready.error {
                    return Ok(PostAction::Remove);
                }
                if state.ipc.wanted(olo_protocol::EventKind::TouchContacts)
                    && let Some((contacts, button)) = watch.changed(fd)
                {
                    state.ipc.broadcast(olo_protocol::Event::TouchContacts {
                        pad: watch.axes.clone(),
                        time_us: crate::contacts::now_us(),
                        contacts,
                        since_key_us: crate::contacts::since_key_us(),
                        button,
                    });
                }
                Ok(PostAction::Continue)
            });
            match token {
                Ok(token) => {
                    if let Some(old) = state.backend_data.pad_watches.insert(path, token) {
                        state.backend_data.loop_handle.remove(old);
                    }
                }
                Err(e) => warn!(%e, "a touchpad's contacts can't be watched"),
            }
        }
        crate::contacts::Pad::Closed(path) => {
            if let Some(token) = state.backend_data.pad_watches.remove(&path) {
                state.backend_data.loop_handle.remove(token);
            }
        }
    }
}

/// An event from libinput: keep track of the devices, then handle it.
fn on_input_event(data: &mut AnvilState<UdevData>, mut event: InputEvent<LibinputInputBackend>) {
    let dh = data.backend_data.dh.clone();
    if let InputEvent::DeviceAdded { device } = &mut event {
        if device.has_capability(DeviceCapability::Keyboard) {
            if let Some(led_state) = data.seat.get_keyboard().map(|keyboard| keyboard.led_state()) {
                device.led_update(led_state.into());
            }
            data.backend_data.keyboards.push(device.clone());
            // (Preferences ▸ Keyboard follows the keyboards too.)
            if !device.has_capability(DeviceCapability::Pointer) {
                data.ipc.broadcast(olo_protocol::Event::InputDevicesChanged { devices: data.backend_data.input_devices() });
            }
        }
        if device.has_capability(DeviceCapability::Pointer) {
            if let Some(settings) = &data.backend_data.input_settings {
                configure_pointer(device, settings);
            }
            data.backend_data.pointers.push(device.clone());
            data.ipc.broadcast(olo_protocol::Event::InputDevicesChanged { devices: data.backend_data.input_devices() });
        }
    } else if let InputEvent::DeviceRemoved { ref device } = event {
        let keyboards = data.backend_data.keyboards.len();
        data.backend_data.keyboards.retain(|item| item != device);
        if data.backend_data.keyboards.len() != keyboards && !device.has_capability(DeviceCapability::Pointer) {
            data.ipc.broadcast(olo_protocol::Event::InputDevicesChanged { devices: data.backend_data.input_devices() });
        }
        let pointers = data.backend_data.pointers.len();
        data.backend_data.pointers.retain(|item| item != device);
        if data.backend_data.pointers.len() != pointers {
            data.ipc.broadcast(olo_protocol::Event::InputDevicesChanged { devices: data.backend_data.input_devices() });
        }
    }
    note_touch(&mut data.backend_data.touch, &event);
    data.process_input_event(&dh, event)
}

/// The input thread's events: keep track of the devices, handle them as
/// libinput's own are, then tell the thread where the pointer is now.
fn on_thread_input(data: &mut AnvilState<UdevData>, items: Vec<crate::input_thread::Item>) {
    use crate::input_thread::Item;
    use smithay::backend::input::DeviceCapability as C;
    let dh = data.backend_data.dh.clone();
    let mut handled = None;
    for item in items {
        let (seq, event) = match item {
            Item::Restarted => {
                data.backend_data.thread_keyboards.clear();
                data.backend_data.thread_pointers.clear();
                data.touch_input_restarted();
                continue;
            }
            Item::Event(seq, event) => (seq, event),
        };
        let devices = data.backend_data.thread_keyboards.len() + data.backend_data.thread_pointers.len();
        match &event {
            InputEvent::DeviceAdded { device } => {
                if device.has(C::Keyboard) {
                    data.backend_data.thread_keyboards.push(device.clone());
                    // Its lights as the others' (the thread lights them all).
                    if let (Some(keyboard), Some(thread)) = (data.seat.get_keyboard(), &data.backend_data.input_thread) {
                        thread.send(crate::input_thread::Command::Leds(keyboard.led_state().into()));
                    }
                }
                if device.has(C::Pointer) {
                    data.backend_data.thread_pointers.push(device.clone());
                }
            }
            InputEvent::DeviceRemoved { device } => {
                data.backend_data.thread_keyboards.retain(|d| d != device);
                data.backend_data.thread_pointers.retain(|d| d != device);
            }
            _ => {}
        }
        // (Preferences ▸ Keyboard and ▸ Touchpad & Mouse follow them.)
        if data.backend_data.thread_keyboards.len() + data.backend_data.thread_pointers.len() != devices {
            data.ipc.broadcast(olo_protocol::Event::InputDevicesChanged { devices: data.backend_data.input_devices() });
        }
        note_thread_touch(&mut data.backend_data.touch, &event);
        data.process_input_event(&dh, event);
        handled = Some(seq);
    }
    if let Some(seq) = handled {
        tell_input_thread(data, Some(seq));
    }
}

/// The input thread told where the pointer is (after event `handled`), on
/// which screens, and that it mustn't move it when only the loop may (a
/// window holds it, a finger is the pointer, a drag shows its icon).
fn tell_input_thread(data: &mut AnvilState<UdevData>, handled: Option<u64>) {
    let Some(thread) = &data.backend_data.input_thread else { return };
    let mut view = thread.view.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(seq) = handled {
        view.handled = seq;
    }
    view.pointer = data.pointer.current_location();
    let screens = || data.space.outputs().filter_map(|o| data.space.output_geometry(o));
    if !screens().eq(view.screens.iter().copied()) {
        view.screens = screens().collect();
    }
    if data.pointer_constrained || data.touch_hides_pointer || data.dnd_icon.is_some() {
        view.plane = None;
    }
    // (Holding the cursor while the loop was held: it can let go now.)
    if handled.is_some() && view.taken {
        drop(view);
        thread.send(crate::input_thread::Command::Look);
    }
}

/// `note_touch` for the input thread's events.
fn note_thread_touch(track: &mut crate::touch_health::Track, event: &InputEvent<crate::input_thread::Threaded>) {
    use smithay::backend::input::Event as _;
    let (device, at) = match event {
        InputEvent::PointerMotion { event } => (&event.device, event.time()),
        InputEvent::PointerButton { event } => (&event.device, event.time()),
        InputEvent::PointerAxis { event } => (&event.device, event.time()),
        InputEvent::GestureSwipeUpdate { event } => (&event.device, event.time()),
        InputEvent::GesturePinchUpdate { event } => (&event.device, event.time()),
        _ => return,
    };
    if device.tap_fingers > 0 {
        track.note(crate::contacts::now_us(), at.micros());
    }
}

/// A touchpad's report (what libinput made of its frame, after Olo's
/// touch filter): how long it took to get here.
fn note_touch(track: &mut crate::touch_health::Track, event: &InputEvent<LibinputInputBackend>) {
    use smithay::backend::input::Event as _;
    let (device, at) = match event {
        InputEvent::PointerMotion { event } => (event.device(), event.time()),
        InputEvent::PointerButton { event } => (event.device(), event.time()),
        InputEvent::PointerAxis { event } => (event.device(), event.time()),
        InputEvent::GestureSwipeUpdate { event } => (event.device(), event.time()),
        InputEvent::GesturePinchUpdate { event } => (event.device(), event.time()),
        _ => return,
    };
    // (Touchpads tap; mice don't.)
    if device.config_tap_finger_count() > 0 {
        track.note(crate::contacts::now_us(), at.micros());
    }
}

/// What Preferences shows of a pointing device.
fn device_info(device: &crate::input_thread::DevInfo) -> olo_protocol::touchpad::InputDeviceInfo {
    use olo_protocol::touchpad::{DeviceKind, InputDeviceInfo};
    let touchpad = device.tap_fingers > 0;
    let kind = DeviceKind::detect(&device.name, device.vendor, device.product, touchpad);
    let pressure = touchpad && abs_capable(&device.sysname, 0x3a);
    let driver_click = matches!(kind, DeviceKind::AppleMtp).then(|| {
        let param = |name: &str| std::fs::read_to_string(format!("/sys/module/hid_magicmouse/parameters/{name}")).ok()?.trim().parse::<u32>().ok();
        Some((param("haptic_press_threshold")?, param("haptic_release_threshold")?))
    });
    let (bus, dpi, may_sleep) = device_facts(&device.sysname);
    let pointing_stick = pointing_stick(&device.name, device.scroll_on_button, &device.sysname);
    InputDeviceInfo {
        name: device.name.clone(),
        kind,
        size_mm: device.size,
        pressure,
        recommended: kind.recommended().to_owned(),
        driver_click: driver_click.flatten(),
        vendor: device.vendor,
        product: device.product,
        bus,
        dpi,
        may_sleep,
        pointing_stick,
    }
}

/// Whether `device` is a pointing stick (a TrackPoint): named so, or
/// libinput scrolls it on a held button as it does its own; or the PS/2
/// mouse on a ThinkPad's keyboard controller, which is its TrackPoint
/// when the kernel didn't know it as one (the P1 Gen 9's comes as "PS/2
/// Logitech Mouse"). Read from sysfs when asked, never per event.
fn pointing_stick(name: &str, scroll_on_button: bool, sysname: &str) -> bool {
    if ["TrackPoint", "Pointing Stick", "PointingStick", "TPPS/2"].iter().any(|n| name.contains(n)) || scroll_on_button {
        return true;
    }
    let phys = std::fs::read_to_string(format!("/sys/class/input/{sysname}/device/phys")).unwrap_or_default();
    let thinkpad = std::fs::read_to_string("/sys/class/dmi/id/product_version").unwrap_or_default().contains("ThinkPad");
    name.starts_with("PS/2 ") && phys.starts_with("isa0060/serio1") && thinkpad
}

/// What sysfs and udev's database say of input device `sysname`
/// (event8): how it's connected, its resolution in the hardware
/// database, and whether its USB device (a receiver's) may be put to
/// sleep. Read when asked (Preferences), never per event.
fn device_facts(sysname: &str) -> (String, Option<u32>, bool) {
    let read = |p: &std::path::Path| std::fs::read_to_string(p).ok().map(|s| s.trim().to_owned());
    let dir = std::path::PathBuf::from(format!("/sys/class/input/{sysname}/device"));
    // linux/input.h's BUS_*.
    let bus = match read(&dir.join("id/bustype")).and_then(|b| u32::from_str_radix(&b, 16).ok()) {
        Some(0x03) => "usb",
        Some(0x05) => "bluetooth",
        Some(0x06) => "virtual",
        Some(0x18) => "i2c",
        Some(0x19) => "host",
        Some(0x1c) => "spi",
        _ => "",
    };
    let dpi = read(std::path::Path::new(&format!("/sys/class/input/{sysname}/dev")))
        .and_then(|dev| std::fs::read_to_string(format!("/run/udev/data/c{dev}")).ok())
        .and_then(|db| db.lines().find_map(|l| l.strip_prefix("E:MOUSE_DPI=").map(mouse_dpi)))
        .flatten();
    let may_sleep = bus == "usb"
        && std::fs::canonicalize(&dir)
            .ok()
            .and_then(|d| d.ancestors().find(|a| a.join("idVendor").is_file() && a.join("power/control").is_file()).map(|a| a.join("power/control")))
            .and_then(|c| read(&c))
            .is_some_and(|c| c != "on");
    (bus.to_owned(), dpi, may_sleep)
}

/// The default resolution in a `MOUSE_DPI` value: "800@1000", or a list
/// with the default starred ("400 *800 1600@1000").
fn mouse_dpi(value: &str) -> Option<u32> {
    let words: Vec<&str> = value.split_whitespace().collect();
    let word = words.iter().find(|w| w.starts_with('*')).or(words.first())?;
    word.trim_start_matches('*').split('@').next()?.parse().ok()
}

/// Whether input device `sysname` (event1) reports absolute axis `code`.
fn abs_capable(sysname: &str, code: u32) -> bool {
    let Ok(caps) = std::fs::read_to_string(format!("/sys/class/input/{sysname}/device/capabilities/abs")) else { return false };
    // Hex words, most significant first, each 64 bits wide.
    let words: Vec<u64> = caps.split_whitespace().rev().filter_map(|w| u64::from_str_radix(w, 16).ok()).collect();
    words.get(code as usize / 64).is_some_and(|w| w & (1 << (code % 64)) != 0)
}

impl Backend for UdevData {
    fn external_connector_connected(&self) -> bool {
        self.backends.values().any(|backend| {
            backend
                .drm_scanner
                .connectors()
                .values()
                .any(|info| info.state() == connector::State::Connected && crate::power::is_outside_connector(&format!("{}-{}", info.interface().as_str(), info.interface_id())))
        })
    }

    fn dmabuf_gate(&self, dmabuf: &Dmabuf) -> Option<crate::dmabuf_check::Gate> {
        self.dmabuf_checks.as_ref()?.gate(dmabuf)
    }
    fn buffer_gone(&self) {
        if let Some(checks) = &self.dmabuf_checks {
            checks.gone();
        }
    }
    const HAS_RELATIVE_MOTION: bool = true;
    const HAS_GESTURES: bool = true;
    const IS_SESSION: bool = true;
    /// (A display of a GPU on the session's seat; never a test seat's,
    /// whose virtual display vkms draws in software. A software GPU on the
    /// person's own seat is theirs where it's allowed: a virtual machine's.)
    fn output_local(&self, output: &Output) -> bool {
        test_seat().is_none() && output.user_data().get::<UdevOutputId>().and_then(|id| self.backends.get(&id.device_id)).is_some_and(|device| !device.software || software_rendering())
    }
    fn output_on(&self, output: &Output) -> bool {
        !self.outputs_off.contains(&output.name())
    }
    fn pointer_trace(&mut self, output: &str) -> Vec<olo_protocol::PointerFrame> {
        self.backends.values_mut().flat_map(|b| b.surfaces.values_mut()).find(|s| s.output.name() == output).map(|s| s.pacing.pointer.iter().cloned().collect()).unwrap_or_default()
    }
    fn frames(&mut self) -> Vec<olo_protocol::DisplayFrames> {
        self.backends.values_mut().flat_map(|b| b.surfaces.values_mut()).map(|s| s.pacing.stats(&s.output.name(), s.output.current_mode().map_or(0, |m| m.refresh.max(0) as u32), s.asleep)).collect()
    }
    fn touch_health(&self) -> olo_protocol::TouchHealth {
        let mut h = self.touch.health(crate::contacts::now_us());
        h.filter = self.touch_filter.is_some();
        h.model = self.touch_filter.as_deref().is_some_and(|p| p.contains("palm_model = "));
        h
    }

    fn seat_name(&self) -> String {
        self.seat()
    }

    fn reset_buffers(&mut self, output: &Output) {
        if let Some(id) = output.user_data().get::<UdevOutputId>()
            && let Some(gpu) = self.backends.get_mut(&id.device_id)
            && let Some(surface) = gpu.surfaces.get_mut(&id.crtc)
        {
            surface.drm_output.reset_buffers();
        }
    }

    fn wake(&mut self, outputs: Option<&[Output]>) {
        let now = Instant::now();
        let mut due = Vec::new();
        for (node, gpu) in &mut self.backends {
            for (crtc, s) in &mut gpu.surfaces {
                if !s.asleep {
                    continue;
                }
                // (A mirror shows its source's frame.)
                if let Some(outputs) = outputs {
                    let source = crate::render::mirror_source(&s.output);
                    if !outputs.iter().any(|o| *o == s.output || source.as_ref() == Some(o)) {
                        continue;
                    }
                }
                s.asleep = false;
                if let Some(t) = s.retest.take() {
                    cancel_look(&self.loop_handle, t, now);
                }
                // A resting display has no frame on its way: it looks now,
                // but no sooner than a frame after its last look (a storm
                // of wakes, the pointer moving, stays a look a frame).
                let frame = s.output.current_mode().map_or(Duration::from_millis(16), |m| Duration::from_secs_f64(1_000f64 / m.refresh as f64));
                let at = s.last_look.map_or(now, |l| (l + frame).max(now));
                // For the display's next vblank after it, as a look
                // after a frame is (what clients are told the frame is for).
                let target = s.last_presentation_time.map(|last| {
                    let since: Duration = Time::elapsed(&last, smithay::utils::Clock::<Monotonic>::new().now()) + (at - now);
                    let frames = (since.as_secs_f64() / frame.as_secs_f64()).ceil().max(1.0) as u32;
                    last + frame * frames
                });
                due.push((*node, *crtc, at, target));
            }
        }
        for (node, crtc, at, target) in due {
            let token = schedule_look(&self.loop_handle, node, crtc, Timer::from_deadline(at), target);
            if let Some(s) = self.backends.get_mut(&node).and_then(|b| b.surfaces.get_mut(&crtc)) {
                s.retest = token;
            }
        }
    }

    fn early_import(&mut self, surface: &wl_surface::WlSurface) {
        if let Err(err) = self.gpus.early_import(self.primary_gpu, surface) {
            warn!("Early buffer import failed: {}", err);
        }
    }

    fn update_led_state(&mut self, led_state: LedState) {
        if let Some(thread) = &self.input_thread {
            thread.send(crate::input_thread::Command::Leds(led_state.into()));
            return;
        }
        for keyboard in self.keyboards.iter_mut() {
            keyboard.led_update(led_state.into());
        }
    }

    fn set_displays_on(&mut self, on: bool) {
        if self.displays_off != on {
            return;
        }
        self.displays_off = !on;
        if on {
            // The next frame on each turns it back on.
            for &node in self.backends.keys() {
                self.loop_handle.insert_idle(move |state| state.render(node, None, state.clock.now()));
            }
            info!("displays on");
            return;
        }
        for backend in self.backends.values_mut() {
            for surface in backend.surfaces.values_mut() {
                if let Err(e) = surface.drm_output.with_compositor(|c| c.clear()) {
                    warn!(?e, "couldn't turn a display off");
                }
            }
        }
        if let Some(thread) = &self.input_thread {
            thread.view.lock().unwrap_or_else(|e| e.into_inner()).plane = None;
        }
        info!("displays off");
    }

    fn set_output_on(&mut self, output: &Output, on: bool) -> bool {
        let name = output.name();
        // (As it is already.)
        if on != self.outputs_off.contains(&name) {
            return true;
        }
        let Some(id) = output.user_data().get::<UdevOutputId>().copied() else { return on };
        if on {
            self.outputs_off.remove(&name);
            // The next frame on it turns it back on, as after the
            // displays slept.
            self.loop_handle.insert_idle(move |state| state.render(id.device_id, Some(id.crtc), state.clock.now()));
            info!(name, "display on");
            return true;
        }
        // Dark only once its picture is cleared: until then it is drawn
        // on as before (the lock screen covers it, if locked), never left
        // showing its last frame as if it were off.
        let Some(surface) = self.backends.get_mut(&id.device_id).and_then(|b| b.surfaces.get_mut(&id.crtc)) else { return false };
        if let Err(e) = surface.drm_output.with_compositor(|c| c.clear()) {
            warn!(?e, name, "couldn't turn the display off");
            return false;
        }
        self.outputs_off.insert(name.clone());
        if let Some(thread) = &self.input_thread {
            thread.view.lock().unwrap_or_else(|e| e.into_inner()).plane = None;
        }
        info!(name, "display off");
        true
    }

    fn set_white_point(&mut self, gains: [f64; 3]) {
        self.white_point = gains;
        for backend in self.backends.values() {
            for crtc in backend.surfaces.keys() {
                set_gamma(backend, *crtc, gains);
            }
        }
    }

    fn apply_input_settings(&mut self, settings: &olo_protocol::Settings) {
        self.input_settings = Some(settings.clone());
        // The touch filter is read when libinput starts: start it again,
        // once a slider has settled and nothing is held (the new context
        // would never send the release of a button the old one pressed);
        // so too when it moves to its own thread or back.
        let moved = self.thread_senders.is_some() && crate::input_thread::wanted(Some(settings)) != self.input_thread.is_some();
        if (self.libinput.is_some() || self.input_thread.is_some()) && (crate::touch_filter::render(&settings.touchpad) != self.touch_filter || moved) {
            self.filter_restart += 1;
            let generation = self.filter_restart;
            let _ = self.loop_handle.insert_source(Timer::from_duration(Duration::from_millis(400)), move |_, _, data| {
                if data.backend_data.filter_restart != generation {
                    return TimeoutAction::Drop;
                }
                let held = data.seat.get_pointer().is_some_and(|p| p.is_grabbed()) || data.seat.get_keyboard().is_some_and(|k| !k.pressed_keys().is_empty());
                if held || !data.backend_data.session.is_active() {
                    return TimeoutAction::ToDuration(Duration::from_millis(200));
                }
                data.backend_data.start_libinput();
                TimeoutAction::Drop
            });
        }
        if let Some(thread) = &self.input_thread {
            thread.send(crate::input_thread::Command::Configure(Box::new(settings.clone())));
        }
        for device in self.pointers.iter_mut() {
            configure_pointer(device, settings);
        }
    }

    fn input_devices(&self) -> Vec<olo_protocol::touchpad::InputDeviceInfo> {
        if self.input_thread.is_some() {
            return self.thread_pointers.iter().map(|d| device_info(d)).collect();
        }
        self.pointers.iter().map(|d| device_info(&crate::input_thread::DevInfo::of(d, 0))).collect()
    }

    fn render_node(&self) -> Option<std::path::PathBuf> {
        self.primary_gpu.dev_path_with_type(NodeType::Render).or_else(|| self.primary_gpu.dev_path())
    }

    fn queue_priorities(&self) -> Vec<(std::path::PathBuf, u8)> {
        self.backends.iter().filter_map(|(node, backend)| Some((node.dev_path()?, backend.queue_priority?))).collect()
    }

    fn keyboards(&self) -> Vec<(String, bool)> {
        // (KEY_A: a keyboard to type on; not a security key typing its
        // codes. Apple's row: its bus read when asked, never per key.)
        let sys = std::path::Path::new("/sys");
        let mut names: Vec<(String, bool)> = if self.input_thread.is_some() {
            self.thread_keyboards
                .iter()
                .filter(|d| d.has_key_a && !olo_protocol::keyboards::security_key(&d.name, d.vendor))
                .map(|d| (d.name.clone(), crate::apple_keys::has_apple_row(sys, &d.sysname, (d.product, d.vendor))))
                .collect()
        } else {
            self.keyboards
                .iter()
                .filter(|d| d.keyboard_has_key(30) == Ok(true) && !olo_protocol::keyboards::security_key(&d.name(), d.id_vendor()))
                .map(|d| (d.name().to_string(), crate::apple_keys::has_apple_row(sys, d.sysname(), (d.id_product(), d.id_vendor()))))
                .collect()
        };
        // (Two of a name: one with the row says so.)
        names.sort_by(|a, b| a.0.cmp(&b.0).then(b.1.cmp(&a.1)));
        names.dedup_by(|a, b| a.0 == b.0);
        names
    }

    fn vrr(&self, output: &Output) -> Option<bool> {
        use smithay::backend::drm::VrrSupport;
        let id = output.user_data().get::<UdevOutputId>()?;
        let surface = self.backends.get(&id.device_id)?.surfaces.get(&id.crtc)?;
        surface.drm_output.with_compositor(|c| {
            let conn = c.current_connectors().into_iter().next()?;
            match c.vrr_supported(conn) {
                Ok(VrrSupport::Supported | VrrSupport::RequiresModeset) => Some(c.vrr_enabled()),
                _ => None,
            }
        })
    }

    fn color_changed(&mut self, output: &Output) -> Result<(), String> {
        let Some(id) = output.user_data().get::<UdevOutputId>().cloned() else { return Ok(()) };
        let Some(backend) = self.backends.get_mut(&id.device_id) else { return Ok(()) };
        let Some(surface) = backend.surfaces.get_mut(&id.crtc) else { return Ok(()) };
        // Every pixel again, in the new colours.
        // (HDR's blending buffer too: what's in it was composed for the
        // colours before.)
        surface.drm_output.reset_buffers();
        surface.hdr = None;
        surface.color_pending = true;
        let set = set_connector_color(backend, id.crtc);
        // Night light's ramp for the signal it now takes (PQ or not).
        set_gamma(backend, id.crtc, self.white_point);
        // Its next frame now (turning it on again, if HDR's change took it
        // off).
        let (node, crtc) = (id.device_id, id.crtc);
        self.loop_handle.insert_idle(move |state| state.render(node, Some(crtc), state.clock.now()));
        set
    }

    fn sdr_white_changed(&mut self, output: &Output) -> Result<(), String> {
        // The signal, the connector and night light's ramp are as they
        // were: the blending buffer composed whole again (HDR content's
        // light in it is counted in SDR's white) and so every pixel
        // encoded again. Nothing made anew: dragging the slider did all of
        // `color_changed` some 30 times a second (the 51 MB blending buffer
        // and the display's buffers made again each time) and the
        // ThinkPad's OLED went dark (Ben, 2026-11-05).
        let Some(id) = output.user_data().get::<UdevOutputId>().cloned() else { return Ok(()) };
        let Some(surface) = self.backends.get_mut(&id.device_id).and_then(|b| b.surfaces.get_mut(&id.crtc)) else { return Ok(()) };
        match surface.hdr.as_mut() {
            Some(hdr) => hdr.compose_whole(),
            None => return self.color_changed(output),
        }
        let (node, crtc) = (id.device_id, id.crtc);
        self.loop_handle.insert_idle(move |state| state.render(node, Some(crtc), state.clock.now()));
        Ok(())
    }

    fn set_vrr(&mut self, output: &Output, on: bool) -> Result<(), String> {
        let id = output.user_data().get::<UdevOutputId>().ok_or("not a DRM output")?;
        let surface = self.backends.get(&id.device_id).and_then(|d| d.surfaces.get(&id.crtc)).ok_or("its CRTC is gone")?;
        // (Without a modeset where the driver can, else with the next
        // frame's.)
        surface.drm_output.with_compositor(|c| c.use_vrr(on)).map_err(|e| e.to_string())?;
        info!(output = output.name(), on, "variable refresh rate");
        self.wake(Some(std::slice::from_ref(output)));
        Ok(())
    }

    fn set_mode(&mut self, output: &Output, mode: WlMode) -> Result<(), String> {
        let id = output.user_data().get::<UdevOutputId>().ok_or("not a DRM output")?;
        let primary = self.primary_gpu;
        let device = self.backends.get_mut(&id.device_id).ok_or("its GPU is gone")?;
        let render_node = device.render_node.unwrap_or(primary);
        let surface = device.surfaces.get_mut(&id.crtc).ok_or("its CRTC is gone")?;
        let drm_mode = *surface.drm_modes.iter().find(|m| WlMode::from(**m) == mode).ok_or("the display doesn't offer that mode")?;
        let mut renderer = self.gpus.single_renderer(&render_node).map_err(|e| e.to_string())?;
        surface
            .drm_output
            .use_mode::<_, OutputRenderElements<UdevRenderer<'_>, WindowRenderElement<UdevRenderer<'_>>>>(drm_mode, &mut renderer, &DrmOutputRenderElements::default())
            .map_err(|e| e.to_string())?;
        output.change_current_state(Some(mode), None, None, None);
        info!(output = output.name(), ?mode, "mode changed");
        Ok(())
    }
}

/// A connector's EDID, from its DRM property.
fn edid_blob(drm: &impl smithay::reexports::drm::control::Device, connector: connector::Handle) -> Option<Vec<u8>> {
    let props = drm.get_properties(connector).ok()?;
    let (ids, values) = props.as_props_and_values();
    let blob = ids.iter().zip(values).find_map(|(id, v)| (drm.get_property(*id).ok()?.name().to_bytes() == b"EDID").then_some(*v))?;
    (blob != 0).then(|| drm.get_property_blob(blob).ok()).flatten().filter(|b| b.len() >= 128)
}

/// A connector's property by name: its handle, its value now, and (for
/// an enum) its values by name.
fn connector_prop(
    drm: &impl smithay::reexports::drm::control::Device,
    connector: connector::Handle,
    name: &[u8],
) -> Option<(smithay::reexports::drm::control::property::Handle, u64, Vec<(String, u64)>)> {
    use smithay::reexports::drm::control::property::ValueType;
    let props = drm.get_properties(connector).ok()?;
    let (ids, values) = props.as_props_and_values();
    ids.iter().zip(values).find_map(|(id, v)| {
        let info = drm.get_property(*id).ok()?;
        (info.name().to_bytes() == name).then(|| {
            let names = match info.value_type() {
                ValueType::Enum(e) => e.values().1.iter().map(|v| (v.name().to_string_lossy().into_owned(), v.value())).collect(),
                _ => Vec::new(),
            };
            (*id, *v, names)
        })
    })
}

/// Whether a connector takes HDR's metadata and BT.2020's colorimetry.
fn connector_takes_hdr(drm: &impl smithay::reexports::drm::control::Device, connector: connector::Handle) -> bool {
    connector_prop(drm, connector, b"HDR_OUTPUT_METADATA").is_some() && connector_prop(drm, connector, b"Colorspace").is_some_and(|(_, _, names)| names.iter().any(|(n, _)| n == "BT2020_RGB"))
}

/// Set a screen's connector for how its display is drawn (`color`): in
/// HDR, PQ metadata (the display's own primaries and luminance) and
/// BT.2020 colorimetry; else neither. A modeset of its own commit, as
/// the kernel has it (the screen goes dark a moment, as HDR turns on or
/// off anywhere); refused while a flip is in flight, it's tried again at
/// vblank (`color_pending`). Nothing is committed when the connector
/// already is so.
fn set_connector_color(backend: &mut BackendData, crtc: crtc::Handle) -> Result<(), String> {
    use smithay::reexports::drm::control::{atomic::AtomicModeReq, property};
    let device = backend.drm_output_manager.device();
    let fd = device.device_fd().clone();
    let Some(surface) = backend.surfaces.get_mut(&crtc) else { return Ok(()) };
    surface.color_pending = false;
    let Some(conn) = surface.drm_output.with_compositor(|c| c.surface().current_connectors().into_iter().next()) else { return Ok(()) };
    let output = surface.output.clone();
    let hdr = matches!(crate::color::drawing(&output), crate::color::Drawing::Hdr { .. });
    let (Some((meta_prop, meta_now, _)), Some((space_prop, space_now, spaces))) = (connector_prop(&fd, conn, b"HDR_OUTPUT_METADATA"), connector_prop(&fd, conn, b"Colorspace")) else {
        return if hdr { Err("this display's connector takes no HDR metadata".into()) } else { Ok(()) };
    };
    let value = |name: &str| spaces.iter().find(|(n, _)| n == name).map(|(_, v)| *v);
    // (A panel sent its own colours says so with Default: `signal_primaries`.)
    let bt2020 = crate::color::of(&output).is_some_and(|c| crate::color::signal_is_bt2020(&c.display));
    let space = if hdr && bt2020 { value("BT2020_RGB").ok_or("this display's connector has no BT.2020")? } else { value("Default").unwrap_or(0) };
    if !hdr && meta_now == 0 && space_now == space {
        return Ok(());
    }
    // (A change: the display off first, so the next frame enables it whole.
    // Intel's driver switches an eDP panel's HDR decoding, and sets its
    // brightness, only as it enables the display: changed while on, the
    // ThinkPad's OLED kept decoding SDR from a PQ signal, then went dark
    // as HDR went off. As idle sleep does: `clear`, the next frame on.)
    let off = |surface: &mut SurfaceData| {
        if let Err(e) = surface.drm_output.with_compositor(|c| c.clear()) {
            warn!(?e, "couldn't turn the display off to change its HDR");
        }
        surface.drm_output.reset_buffers();
    };
    let meta = if hdr {
        let display = crate::color::of(&output).map(|c| c.display.clone()).unwrap_or_default();
        let bytes = crate::color::hdr_metadata(&display);
        // (The same metadata already there: nothing to do.)
        if meta_now != 0 && space_now == space && fd.get_property_blob(meta_now).is_ok_and(|b| b == bytes) {
            return Ok(());
        }
        off(surface);
        match fd.create_property_blob(&bytes) {
            Ok(property::Value::Blob(b)) => b,
            Ok(_) => return Err("no HDR metadata blob".into()),
            Err(e) => return Err(format!("HDR metadata blob: {e}")),
        }
    } else {
        off(surface);
        0
    };
    let mut req = AtomicModeReq::new();
    req.add_property(conn, meta_prop, property::Value::Blob(meta));
    req.add_property(conn, space_prop, property::Value::UnsignedRange(space));
    match fd.atomic_commit(smithay::reexports::drm::control::AtomicCommitFlags::ALLOW_MODESET, req) {
        Ok(()) => {
            let old = std::mem::replace(&mut surface.hdr_blob, meta);
            if old != 0 && old != meta {
                let _ = fd.destroy_property_blob(old);
            }
            info!(output = output.name(), hdr, "HDR signal (the display on again with the next frame)");
            Ok(())
        }
        Err(e) => {
            if meta != 0 {
                let _ = fd.destroy_property_blob(meta);
            }
            if e.kind() == std::io::ErrorKind::ResourceBusy {
                surface.color_pending = true;
                Ok(())
            } else {
                Err(format!("the display refused its HDR signal: {e}"))
            }
        }
    }
}

/// Load a CRTC's gamma ramps scaled by `gains` (night light).
fn set_gamma(backend: &BackendData, crtc: crtc::Handle, gains: [f64; 3]) {
    let fd = backend.drm_output_manager.device().device_fd();
    let len = match fd.get_crtc(crtc) {
        Ok(info) => info.gamma_length() as usize,
        Err(e) => return warn!(?e, "no CRTC for night light"),
    };
    if len < 2 {
        return set_ctm(backend, crtc, gains, AtomicCommitFlags::NONBLOCK);
    }
    // (A display showing HDR takes PQ: its warmth scaled in light.)
    let hdr = backend.surfaces.get(&crtc).is_some_and(|s| matches!(crate::color::drawing(&s.output), crate::color::Drawing::Hdr { .. }));
    let [r, g, b] = if hdr { crate::night::ramps_pq(len, gains) } else { crate::night::ramps(len, gains) };
    if let Err(e) = fd.set_gamma(crtc, &r, &g, &b) {
        warn!(?e, "this display can't take a gamma ramp; night light is off");
    }
}

/// Night light on displays with no gamma ramp but a colour matrix (Apple's
/// display controller): a diagonal CTM scales the channels. It goes in an
/// atomic commit of its own, which mustn't block the compositor: when a
/// page flip is still in flight it is refused, and tried again at that
/// screen's next vblank (`retry_ctm`).
fn set_ctm(backend: &BackendData, crtc: crtc::Handle, gains: [f64; 3], flags: AtomicCommitFlags) {
    use smithay::reexports::drm::control::{atomic::AtomicModeReq, property};
    let device = backend.drm_output_manager.device();
    if !device.is_atomic() {
        return;
    }
    let fd = device.device_fd();
    let mut ctm = backend.ctm.borrow_mut();
    let state = ctm.entry(crtc).or_default();
    let prop = *state.prop.get_or_insert_with(|| {
        let props = fd.get_properties(crtc).ok()?;
        props.iter().map(|(p, _)| *p).find(|p| fd.get_property(*p).is_ok_and(|i| i.name().to_bytes() == b"CTM"))
    });
    let Some(prop) = prop else {
        state.pending = None;
        return;
    };
    let identity = gains.iter().all(|g| (g - 1.0).abs() < 1e-4);
    if identity && state.blob == 0 {
        state.pending = None;
        return;
    }
    let blob = if identity {
        0
    } else {
        match fd.create_property_blob(&crate::night::ctm(gains)) {
            Ok(property::Value::Blob(b)) => b,
            Ok(_) => return,
            Err(e) => return warn!(?e, "couldn't make a colour matrix for night light"),
        }
    };
    let mut req = AtomicModeReq::new();
    req.add_property(crtc, prop, property::Value::Blob(blob));
    match fd.atomic_commit(flags, req) {
        Ok(()) => {
            let old = std::mem::replace(&mut state.blob, blob);
            if old != 0 {
                let _ = fd.destroy_property_blob(old);
            }
            state.pending = None;
        }
        Err(e) => {
            if blob != 0 {
                let _ = fd.destroy_property_blob(blob);
            }
            if e.kind() == std::io::ErrorKind::ResourceBusy {
                state.pending = Some(gains);
            } else {
                state.pending = None;
                warn!(?e, "this display can't take a colour matrix; night light is off");
            }
        }
    }
}

/// A colour matrix refused while a flip was in flight, again (at vblank).
fn retry_ctm(backend: &BackendData, crtc: crtc::Handle) {
    let pending = backend.ctm.borrow().get(&crtc).and_then(|c| c.pending);
    if let Some(gains) = pending {
        set_ctm(backend, crtc, gains, AtomicCommitFlags::NONBLOCK);
    }
}

/// Night light's colour matrix on one screen.
#[derive(Default)]
struct Ctm {
    /// The CRTC's CTM property (`Some(None)`: it has none).
    prop: Option<Option<smithay::reexports::drm::control::property::Handle>>,
    /// The blob in use (0: none, the identity).
    blob: u64,
    /// Gains still to be set.
    pending: Option<[f64; 3]>,
}

/// Preferences ▸ Touchpad & Mouse into libinput: tapping, dragging, clicking,
/// scrolling, palm rejection while typing and speed for touchpads; speed
/// and acceleration for mice. Options a device lacks are skipped.
/// (Momentum and scrolling distance are app_server's own: `momentum.rs`,
/// `scroll.rs`; palm and hover filtering is `touch_filter`.)
pub(crate) fn configure_pointer(device: &mut smithay::reexports::input::Device, settings: &olo_protocol::Settings) {
    use smithay::reexports::input::{AccelProfile, ClickMethod, ClickfingerButtonMap, DragLockState, ScrollMethod, SendEventsMode, TapButtonMap, ThreeFingerDragState};
    let t = &settings.touchpad;
    let touchpad = device.config_tap_finger_count() > 0;
    let lrm = |map: &str| map != "lmr";
    if touchpad {
        let _ = device.config_tap_set_enabled(t.tap_to_click);
        let _ = device.config_tap_set_drag_enabled(t.tap_and_drag);
        let _ = device.config_tap_set_button_map(if lrm(&t.tap_button_map) { TapButtonMap::LeftRightMiddle } else { TapButtonMap::LeftMiddleRight });
        let _ = device.config_tap_set_drag_lock_enabled(match t.drag_lock.as_str() {
            "timeout" => DragLockState::EnabledTimeout,
            "sticky" => DragLockState::EnabledSticky,
            _ => DragLockState::Disabled,
        });
        if device.config_3fg_drag_get_finger_count() >= 3 {
            let _ = device.config_3fg_drag_set_enabled(match t.three_finger_drag {
                3 => ThreeFingerDragState::EnabledThreeFinger,
                4 => ThreeFingerDragState::EnabledFourFinger,
                _ => ThreeFingerDragState::Disabled,
            });
        }
        if device.config_dwt_is_available() {
            let _ = device.config_dwt_set_enabled(t.disable_while_typing);
            if t.dwt_timeout_ms > 0 {
                set_dwt_timeout(device, t.dwt_timeout_ms);
            }
        }
        if device.config_dwtp_is_available() {
            let _ = device.config_dwtp_set_enabled(t.dwtp);
        }
        let methods = device.config_click_methods();
        let method = if t.clickfinger { ClickMethod::Clickfinger } else { ClickMethod::ButtonAreas };
        if methods.contains(&method) {
            let _ = device.config_click_set_method(method);
        }
        let _ = device.config_click_clickfinger_set_button_map(if lrm(&t.clickfinger_button_map) { ClickfingerButtonMap::LeftRightMiddle } else { ClickfingerButtonMap::LeftMiddleRight });
        let scroll = if t.scroll_method == "edge" { ScrollMethod::Edge } else { ScrollMethod::TwoFinger };
        if device.config_scroll_methods().contains(&scroll) {
            let _ = device.config_scroll_set_method(scroll);
        }
        let modes = device.config_send_events_modes();
        if modes.contains(SendEventsMode::DISABLED_ON_EXTERNAL_MOUSE) {
            let _ = device.config_send_events_set_mode(if t.off_with_mouse { SendEventsMode::DISABLED_ON_EXTERNAL_MOUSE } else { SendEventsMode::ENABLED });
        }
    }
    // A pointing stick scrolls while its middle button is held (libinput
    // does so for those it knows; one the kernel took for a mouse, too).
    if !touchpad
        && pointing_stick(&device.name(), device.config_scroll_default_method() == Some(ScrollMethod::OnButtonDown), device.sysname())
        && device.config_scroll_methods().contains(&ScrollMethod::OnButtonDown)
    {
        let method = if t.pointing_stick_scroll { ScrollMethod::OnButtonDown } else { ScrollMethod::NoScroll };
        let _ = device.config_scroll_set_method(method);
        if t.pointing_stick_scroll {
            // (BTN_MIDDLE.)
            let _ = device.config_scroll_set_button(0x112);
        }
    }
    if device.config_middle_emulation_is_available() {
        let _ = device.config_middle_emulation_set_enabled(t.middle_emulation);
    }
    if device.config_left_handed_is_available() {
        let _ = device.config_left_handed_set(t.left_handed);
    }
    if device.config_scroll_has_natural_scroll() {
        // The touchpad's own way, or the mice's (a wheel and a pad often
        // scroll opposite ways).
        let _ = device.config_scroll_set_natural_scroll_enabled(if touchpad { t.natural_scroll } else { t.mouse_natural() });
    }
    if device.config_accel_is_available() {
        // A mouse: its own settings, its model's profile or the other
        // mice's (protocol mice.rs).
        let (speed, profile) = if touchpad { (t.speed, t.accel_profile.clone()) } else { olo_protocol::mice::effective(settings, &device.name(), device.id_vendor(), device.id_product()) };
        let _ = device.config_accel_set_speed(speed.clamp(-1.0, 1.0));
        let _ = device.config_accel_set_profile(if profile == "flat" { AccelProfile::Flat } else { AccelProfile::Adaptive });
    }
    info!(device = %device.name(), touchpad, "applied pointer settings");
}

/// How long after typing the touchpad stays ignored (libinput 1.31; looked
/// up at run time so an older libinput still works).
fn set_dwt_timeout(device: &mut smithay::reexports::input::Device, ms: u32) {
    use smithay::reexports::input::AsRaw;
    type SetTimeout = unsafe extern "C" fn(*mut smithay::reexports::input::ffi::libinput_device, u32) -> i32;
    static SET: std::sync::OnceLock<Option<SetTimeout>> = std::sync::OnceLock::new();
    let set = SET.get_or_init(|| {
        let name = c"libinput_device_config_dwt_set_timeout";
        let f = unsafe { libc::dlsym(libc::RTLD_DEFAULT, name.as_ptr()) };
        (!f.is_null()).then(|| unsafe { std::mem::transmute::<*mut libc::c_void, SetTimeout>(f) })
    });
    if let Some(set) = set {
        unsafe { set(device.as_raw_mut(), ms) };
    }
}

/// `--probe-gpus`: what each DRM device offers, as the session would
/// see it at start-up (diagnostics for new hardware). Opens the devices
/// unprivileged and leaves connectors alone, so it is safe beside a
/// running desktop.
pub fn probe_gpus() {
    let seat = std::env::var("XDG_SEAT").unwrap_or_else(|_| "seat0".into());
    println!("seat {seat}; boot GPU: {:?}", primary_gpu(&seat).ok().flatten());
    println!("chosen primary: {:?}", choose_primary_gpu(&seat));
    for path in all_gpus(&seat).unwrap_or_default() {
        println!("{}", path.display());
        let Ok(node) = DrmNode::from_path(&path) else {
            println!("  not a DRM node");
            continue;
        };
        println!("  render node: {:?}", node.node_with_type(NodeType::Render).and_then(|n| n.ok()));
        let file = match std::fs::OpenOptions::new().read(true).write(true).open(&path) {
            Ok(f) => f,
            Err(e) => {
                println!("  can't open: {e}");
                continue;
            }
        };
        let fd = DrmDeviceFd::new(DeviceFd::from(std::os::fd::OwnedFd::from(file)));
        match DrmDevice::new(fd.clone(), false) {
            Ok((drm, _)) => match drm.resource_handles() {
                Ok(r) => println!("  KMS: {} connectors, {} CRTCs", r.connectors().len(), r.crtcs().len()),
                Err(e) => println!("  KMS: no resources ({e})"),
            },
            Err(e) => println!("  KMS: {e}"),
        }
        match GbmDevice::new(fd) {
            Ok(gbm) => match unsafe { EGLDisplay::new(gbm) } {
                Ok(display) => {
                    match EGLDevice::device_for_display(&display) {
                        Ok(d) => println!("  EGL: software {}, render node {:?}", d.is_software(), d.try_get_render_node()),
                        Err(e) => println!("  EGL device: {e}"),
                    }
                    // What another GPU could share with it (a frame
                    // composed there, shown here): linear buffers it can
                    // render into, and import.
                    for code in [Fourcc::Argb8888, Fourcc::Abgr8888, Fourcc::Xrgb8888, Fourcc::Argb2101010, Fourcc::Abgr2101010] {
                        let linear = |set: &smithay::backend::allocator::format::FormatSet| set.iter().any(|f| f.code == code && f.modifier == Modifier::Linear);
                        let render = linear(display.dmabuf_render_formats());
                        let import = linear(display.dmabuf_texture_formats());
                        println!("  {code:?} linear: render {render}, import {import}; modifiers to render: {}", display.dmabuf_render_formats().iter().filter(|f| f.code == code).count());
                    }
                }
                Err(e) => println!("  EGL: {e}"),
            },
            Err(e) => println!("  GBM: {e}"),
        }
    }
}

/// `--probe-shared [FOLDER]`: a window's picture drawn by one GPU and
/// composed by another, as the session does for a window shown on a
/// display wired to a GPU its app doesn't draw with (a hybrid laptop:
/// apps draw with Intel's, the HDMI port is NVIDIA's). For each pair of
/// GPUs and a few sizes, a pattern is drawn into a buffer as an app's
/// would be, imported by the other GPU's renderer (`single_renderer`,
/// what `render_surface` composes with), drawn there, read back and
/// compared with what was drawn, pixel by pixel. It says what differs
/// and, given a folder, keeps both pictures there. It opens the devices
/// unprivileged and touches no display: safe beside a running desktop
/// (a sleeping GPU is awake for as long as it runs).
pub fn probe_shared(folder: Option<&str>, sizes: Option<&str>) {
    // (The sizes tried: a display's, two windows' and a small one's, of
    // which only the first two have rows a multiple of 64 bytes long; or
    // those given, "964x507,333x217".)
    let sizes: Vec<(u32, u32)> = match sizes {
        Some(given) => given.split(',').filter_map(|s| s.split_once('x')).filter_map(|(w, h)| Some((w.parse().ok()?, h.parse().ok()?))).filter(|(w, h)| *w >= 8 && *h >= 8).collect(),
        None => vec![(1920, 1080), (1408, 984), (964, 507), (333, 217)],
    };
    let seat = std::env::var("XDG_SEAT").unwrap_or_else(|_| "seat0".into());
    let mut gpus = GpuManager::new(GbmGlesBackend::with_factory(|display| {
        let context = EGLContext::new_with_priority(display, ContextPriority::High)?;
        let capabilities = unsafe { GlesRenderer::supported_capabilities(&context)? };
        Ok(unsafe { GlesRenderer::with_capabilities(context, capabilities)? })
    }))
    .unwrap();
    let mut cards: Vec<(DrmNode, GbmDevice<DrmDeviceFd>, String)> = Vec::new();
    for path in all_gpus(&seat).unwrap_or_default() {
        let name = path.file_name().map_or_else(|| path.display().to_string(), |n| n.to_string_lossy().into_owned());
        let Ok(node) = DrmNode::from_path(&path) else { continue };
        let Ok(file) = std::fs::OpenOptions::new().read(true).write(true).open(&path) else {
            println!("{name}: can't be opened");
            continue;
        };
        let Ok(gbm) = GbmDevice::new(DrmDeviceFd::new(DeviceFd::from(std::os::fd::OwnedFd::from(file)))) else { continue };
        let render = unsafe { EGLDisplay::new(gbm.clone()) }.ok().and_then(|display| {
            let device = EGLDevice::device_for_display(&display).ok()?;
            (!device.is_software()).then(|| device.try_get_render_node().ok().flatten().unwrap_or(node))
        });
        match render {
            Some(render) if gpus.as_mut().add_node(render, gbm.clone()).is_ok() => cards.push((render, gbm, name)),
            _ => println!("{name}: can't render"),
        }
    }
    let keep = folder.map(std::path::PathBuf::from);
    if let Some(keep) = &keep {
        let _ = std::fs::create_dir_all(keep);
    }
    for (from, from_gbm, from_name) in &cards {
        for (to, to_gbm, to_name) in &cards {
            println!("drawn by {from_name}, composed by {to_name}:");
            use shared_probe::Buffer;
            for (how, said_how) in [(Buffer::Its, "its own layout"), (Buffer::Linear, "linear"), (Buffer::LinearForComposer, "linear, for the composing GPU")] {
                // (A buffer for the composing GPU means something only
                // between two GPUs.)
                if how == Buffer::LinearForComposer && from == to {
                    continue;
                }
                for &(w, h) in &sizes {
                    let kept = keep.as_ref().map(|k| k.join(format!("{from_name}-to-{to_name}-{how:?}-{w}x{h}")));
                    match shared_probe::once(&mut gpus, (*from, from_gbm), (*to, to_gbm), w, h, how, kept.as_deref()) {
                        Ok(said) => println!("  {w} × {h}, {said_how}: {said}"),
                        Err(why) => println!("  {w} × {h}, {said_how}: couldn't be tried ({why})"),
                    }
                }
            }
        }
    }
}

/// The GPU to render with: the boot GPU's render node, or else the first
/// device that has a render node. (On Apple silicon there is no boot GPU,
/// and the display controller, apple-drm, is a DRM device that can't
/// render: asahi's node does that.)
fn choose_primary_gpu(seat: &str) -> Option<DrmNode> {
    if let Ok(var) = std::env::var("ANVIL_DRM_DEVICE") {
        return DrmNode::from_path(var).ok();
    }
    let render = |path: &Path| DrmNode::from_path(path).ok()?.node_with_type(NodeType::Render)?.ok();
    if let Some(node) = primary_gpu(seat).ok().flatten().and_then(|p| render(&p)) {
        return Some(node);
    }
    let all = all_gpus(seat).unwrap_or_default();
    all.iter().find_map(|p| render(p)).or_else(|| all.iter().find_map(|p| DrmNode::from_path(p).ok()))
}

#[derive(Debug, PartialEq, Eq)]
enum SeatActivationError {
    TimedOut,
    Loop(String),
}

enum SeatStartError<E> {
    Activation(SeatActivationError),
    Init(E),
}

/// LightDM starts the compositor before activating its login session.
/// Wait on `notifier` alone until `is_active()` becomes true so neither
/// Wayland clients nor IPC are dispatched before DRM, outputs, `wl_shm`
/// formats, `zwp_linux_dmabuf_v1`, and `syncobj` exist.
/// Returns `notifier` unregistered and ready for the main event loop.
fn wait_for_seat_activation<S>(notifier: S, mut is_active: impl FnMut() -> bool, timeout: Duration) -> Result<S, SeatActivationError>
where
    S: smithay::reexports::calloop::EventSource<Event = SessionEvent, Metadata = (), Ret = ()> + 'static,
    S::Error: std::fmt::Display,
{
    if is_active() {
        return Ok(notifier);
    }
    let mut wait_loop: EventLoop<'static, ()> = EventLoop::try_new().map_err(|e| SeatActivationError::Loop(e.to_string()))?;
    let dispatcher = smithay::reexports::calloop::Dispatcher::new(notifier, |_, &mut (), ()| {});
    let token = wait_loop.handle().register_dispatcher(dispatcher.clone()).map_err(|e| SeatActivationError::Loop(e.to_string()))?;
    let activate_by = Instant::now() + timeout;
    let mut result = Ok(());
    while !is_active() {
        let remaining = activate_by.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            result = Err(SeatActivationError::TimedOut);
            break;
        }
        if let Err(err) = wait_loop.dispatch(Some(remaining), &mut ()) {
            result = Err(SeatActivationError::Loop(err.to_string()));
            break;
        }
    }
    wait_loop.handle().remove(token);
    drop(wait_loop);
    let notifier = dispatcher.into_source_inner();
    result.map(|()| notifier)
}

/// Run the udev start-up sequence in order: wait for seat activation on
/// `notifier` alone, initialize compositor state, move `notifier` onto
/// the main event loop, and finish DRM/dmabuf initialization before the
/// main loop dispatches any client requests.
fn start_after_seat_activation<S, State, Init, OnSession, InitDrm, E>(
    event_loop: &mut EventLoop<'static, State>,
    notifier: S,
    is_active: impl FnMut() -> bool,
    timeout: Duration,
    init_state: Init,
    on_session: OnSession,
    init_drm: InitDrm,
) -> Result<State, SeatStartError<E>>
where
    S: smithay::reexports::calloop::EventSource<Event = SessionEvent, Metadata = (), Ret = ()> + 'static,
    S::Error: std::fmt::Display,
    State: 'static,
    Init: FnOnce(&mut EventLoop<'static, State>) -> Result<State, E>,
    OnSession: FnMut(SessionEvent, &mut (), &mut State) + 'static,
    InitDrm: FnOnce(&mut State) -> Result<(), E>,
{
    let notifier = wait_for_seat_activation(notifier, is_active, timeout).map_err(SeatStartError::Activation)?;
    let mut state = init_state(event_loop).map_err(SeatStartError::Init)?;
    event_loop.handle().insert_source(notifier, on_session).map_err(|e| SeatStartError::Activation(SeatActivationError::Loop(e.to_string())))?;
    init_drm(&mut state).map_err(SeatStartError::Init)?;
    Ok(state)
}

pub fn run_udev(running: std::sync::Arc<std::sync::atomic::AtomicBool>) {
    // Where each frame's time goes inside Smithay's compositor, for the
    // timings and the record of dropped frames (frames.rs).
    let _ = smithay::backend::renderer::PHASE_HOOK.set(crate::render::add_part);
    let mut event_loop = EventLoop::try_new().unwrap();
    let display = Display::new().unwrap();
    let mut display_handle = display.handle();

    /*
     * Initialize session
     */
    let (session, notifier) = match LibSeatSession::new() {
        Ok(ret) => ret,
        Err(err) => {
            error!("Could not initialize a session: {}", err);
            return;
        }
    };

    let session_active = session.clone();
    let drm_display_handle = display_handle.clone();
    let mut state = match start_after_seat_activation(
        &mut event_loop,
        notifier,
        move || session_active.is_active(),
        Duration::from_secs(10),
        |event_loop| {
            /*
             * Initialize the compositor
             */
            let Some(primary_gpu) = choose_primary_gpu(&test_seat().unwrap_or_else(|| session.seat())) else {
                error!("No GPU!");
                return Err(());
            };
            info!("Using {} as primary gpu.", primary_gpu);

            let gpus = GpuManager::new(GbmGlesBackend::with_factory(|display| {
                let context = EGLContext::new_with_priority(display, ContextPriority::High)?;
                let mut capabilities = unsafe { GlesRenderer::supported_capabilities(&context)? };
                if std::env::var("ANVIL_GLES_DISABLE_INSTANCING").is_ok() {
                    capabilities.retain(|capability| *capability != Capability::Instancing);
                }
                Ok(unsafe { GlesRenderer::with_capabilities(context, capabilities)? })
            }))
            .unwrap();

            let (pads_opened, pads) = smithay::reexports::calloop::channel::channel::<crate::contacts::Pad>();
            // libinput on a thread of its own (`input_thread`): its events, and
            // its asks for devices opened (the session is the loop's).
            // (Always: the switch can be turned on at any time. Two event sources
            // that cost nothing while there's nothing on them.)
            let ((events, events_in), (requests, requests_in)) =
                (smithay::reexports::calloop::channel::channel::<Vec<crate::input_thread::Item>>(), smithay::reexports::calloop::channel::channel::<crate::contacts::Request>());
            let (thread_senders, thread_receivers) = (Some((events, requests)), Some((events_in, requests_in)));
            let data = UdevData {
                dh: display_handle.clone(),
                dmabuf_state: None,
                dmabuf_checks: None,
                syncobj_state: None,
                session,
                primary_gpu,
                gpus,
                backends: HashMap::new(),
                pointer_element: PointerElement::default(),
                #[cfg(feature = "debug")]
                fps_texture: None,
                debug_flags: DebugFlags::empty(),
                keyboards: Vec::new(),
                pointers: Vec::new(),
                input_settings: None,
                white_point: [1.0; 3],
                displays_off: false,
                outputs_off: Default::default(),
                loop_handle: event_loop.handle(),
                libinput: None,
                touch_filter: None,
                touch: Default::default(),
                filter_restart: 0,
                pads_opened,
                pad_watches: HashMap::new(),
                input_thread: None,
                input_thread_stopping: false,
                thread_keyboards: Vec::new(),
                thread_pointers: Vec::new(),
                thread_senders,
                dormant: HashMap::new(),
            };
            let mut state = AnvilState::init(display, event_loop.handle(), data, true, running).map_err(|why| error!("{why}"))?;
            // (Before any display is set up: settings from before Olo fitted
            // new displays keep the displays this run sees at their scale.)
            state.keep_displays_from_before();

            // The pads libinput opens, each watched for its contacts while anyone
            // asks (`contacts`).
            if let Err(e) = event_loop.handle().insert_source(pads, |event, _, state| {
                if let smithay::reexports::calloop::channel::Event::Msg(pad) = event {
                    watch_pad(state, pad);
                }
            }) {
                warn!(%e, "touchpads' contacts can't be watched");
            }

            if let Some((events, requests)) = thread_receivers {
                let handle = event_loop.handle();
                let asked = handle.insert_source(requests, |event, _, state| match event {
                    // The thread has let go of the devices: libinput on the loop
                    // now (unless it went to a thread again meanwhile).
                    smithay::reexports::calloop::channel::Event::Msg(crate::contacts::Request::Stopped) => {
                        state.backend_data.input_thread_stopping = false;
                        if state.backend_data.input_thread.is_none() && state.backend_data.libinput.is_none() {
                            state.backend_data.start_libinput();
                        }
                    }
                    smithay::reexports::calloop::channel::Event::Msg(request) => request.answer(&mut state.backend_data.session),
                    smithay::reexports::calloop::channel::Event::Closed => {}
                });
                let read = handle.insert_source(events, |event, _, state| {
                    if let smithay::reexports::calloop::channel::Event::Msg(items) = event {
                        on_thread_input(state, items);
                    }
                });
                if asked.is_err() || read.is_err() {
                    error!("the input thread can't be heard: libinput on the loop");
                    state.backend_data.thread_senders = None;
                }
            }

            /*
             * Initialize libinput backend
             */
            state.backend_data.start_libinput();

            Ok(state)
        },
        move |event, &mut (), data| match event {
            SessionEvent::PauseSession => {
                data.corner_buttons.clear();
                // (A swipe going on goes back as it began: what libinput
                // says of its end now is no lift.)
                data.swipe_interrupted();
                if let Some((libinput, _)) = data.backend_data.libinput.as_mut() {
                    libinput.suspend();
                }
                if let Some(thread) = &data.backend_data.input_thread {
                    thread.send(crate::input_thread::Command::Suspend);
                    // (Another's screens now: no cursor of ours to move.)
                    thread.view.lock().unwrap_or_else(|e| e.into_inner()).plane = None;
                }
                info!("pausing session");

                for backend in data.backend_data.backends.values_mut() {
                    backend.drm_output_manager.pause();
                    backend.active_leases.clear();
                    if let Some(lease_global) = backend.leasing_global.as_mut() {
                        lease_global.suspend();
                    }
                }
            }
            SessionEvent::ActivateSession => {
                info!("resuming session");

                if let Some((libinput, _)) = data.backend_data.libinput.as_mut()
                    && let Err(err) = libinput.resume()
                {
                    error!("Failed to resume libinput context: {:?}", err);
                }
                if let Some(thread) = &data.backend_data.input_thread {
                    thread.send(crate::input_thread::Command::Resume);
                }
                if data.backend_data.libinput.is_none() && data.backend_data.input_thread.is_none() {
                    data.backend_data.start_libinput();
                }
                for (node, backend) in data.backend_data.backends.iter_mut().map(|(handle, backend)| (*handle, backend)) {
                    // if we do not care about flicking (caused by modesetting) we could just
                    // pass true for disable connectors here. this would make sure our drm
                    // device is in a known state (all connectors and planes disabled).
                    // but for demonstration we choose a more optimistic path by leaving the
                    // state as is and assume it will just work. If this assumption fails
                    // we will try to reset the state when trying to queue a frame.
                    backend.drm_output_manager.lock().activate(false).expect("failed to activate drm backend");
                    if let Some(lease_global) = backend.leasing_global.as_mut() {
                        lease_global.resume::<AnvilState<UdevData>>();
                    }
                    data.handle.insert_idle(move |data| data.render(node, None, data.clock.now()));
                }
                // Whoever had the screens may have changed their ramps.
                let gains = data.backend_data.white_point;
                data.backend_data.set_white_point(gains);
            }
        },
        move |state| {
            /*
             * Initialize the udev backend
             */
            let udev_backend = match UdevBackend::new(&state.seat_name) {
                Ok(ret) => ret,
                Err(err) => {
                    error!(error = ?err, "Failed to initialize udev backend");
                    return Err(());
                }
            };
            let primary_gpu = state.backend_data.primary_gpu;

            // We try to initialize the primary node before others to make sure
            // any display only node can fall back to the primary node for rendering
            let primary_node = primary_gpu.node_with_type(NodeType::Primary).and_then(|node| node.ok());
            let primary_device =
                udev_backend.device_list().find(|(device_id, _)| primary_node.map(|primary_node| *device_id == primary_node.dev_id()).unwrap_or(false) || *device_id == primary_gpu.dev_id());

            if let Some((device_id, path)) = primary_device {
                // A GPU without displays (Apple silicon's asahi) has no modesetting:
                // nothing to add, and the display devices render on it through
                // their own EGL (Mesa's kmsro), whose render node is this one.
                match DrmNode::from_dev_id(device_id).map_err(DeviceAddError::DrmNode).and_then(|node| state.device_added(node, path)) {
                    Ok(()) => {}
                    Err(err) => warn!("Primary GPU {device_id} has no displays of its own: {err}"),
                }
            }

            let primary_device_id = primary_device.map(|(device_id, _)| device_id);
            for (device_id, path) in udev_backend.device_list() {
                if Some(device_id) == primary_device_id {
                    continue;
                }
                if left_asleep(path)
                    && let Ok(node) = DrmNode::from_dev_id(device_id)
                {
                    info!("{} left asleep: nothing is plugged into it", path.display());
                    state.backend_data.dormant.insert(node, path.to_owned());
                    continue;
                }

                if let Err(err) = DrmNode::from_dev_id(device_id).map_err(DeviceAddError::DrmNode).and_then(|node| state.device_added(node, path)) {
                    error!("Skipping device {device_id}: {err}");
                }
            }
            let shm_formats = match state.backend_data.gpus.single_renderer(&primary_gpu) {
                Ok(r) => r.shm_formats(),
                Err(err) => {
                    error!("Nothing can render on {primary_gpu}: {err}");
                    return Err(());
                }
            };
            state.shm_state.update_formats(shm_formats);

            #[cfg_attr(not(feature = "egl"), allow(unused_mut))]
            let mut renderer = state.backend_data.gpus.single_renderer(&primary_gpu).unwrap();

            #[cfg(feature = "debug")]
            {
                #[allow(deprecated)]
                let fps_image = image::io::Reader::with_format(std::io::Cursor::new(FPS_NUMBERS_PNG), image::ImageFormat::Png).decode().unwrap();
                let fps_texture =
                    renderer.import_memory(&fps_image.to_rgba8(), Fourcc::Abgr8888, (fps_image.width() as i32, fps_image.height() as i32).into(), false).expect("Unable to upload FPS texture");

                for backend in state.backend_data.backends.values_mut() {
                    for surface in backend.surfaces.values_mut() {
                        surface.fps_element = Some(FpsElement::new(fps_texture.clone()));
                    }
                }
                state.backend_data.fps_texture = Some(fps_texture);
            }

            #[cfg(feature = "egl")]
            {
                info!(?primary_gpu, "Trying to initialize EGL Hardware Acceleration",);
                match renderer.bind_wl_display(&drm_display_handle) {
                    Ok(_) => info!("EGL hardware-acceleration enabled"),
                    Err(err) => info!(?err, "Failed to initialize EGL hardware-acceleration"),
                }
            }

            // Screen captures draw into dmabufs of what the primary GPU renders.
            state.captures.dma = crate::capture::dma_constraints(primary_gpu, AsRef::<GlesRenderer>::as_ref(&renderer).egl_context().dmabuf_render_formats());

            // init dmabuf support with format list from our primary gpu
            let dmabuf_formats = renderer.dmabuf_formats();
            let default_feedback = DmabufFeedbackBuilder::new(primary_gpu.dev_id(), dmabuf_formats).build().unwrap();
            let mut dmabuf_state = DmabufState::new();
            let global = dmabuf_state.create_global_with_default_feedback::<AnvilState<UdevData>>(&drm_display_handle, &default_feedback);
            state.backend_data.dmabuf_state = Some((dmabuf_state, global));
            let egl_display = AsRef::<GlesRenderer>::as_ref(&renderer).egl_context().display().clone();
            let (checked, answers) = smithay::reexports::calloop::channel::channel();
            let node = primary_gpu.dev_path_with_type(smithay::backend::drm::NodeType::Render).or_else(|| primary_gpu.dev_path());
            state.backend_data.dmabuf_checks = Some(crate::dmabuf_check::Checks::new(egl_display, node, checked));
            let _ = state.handle.insert_source(answers, |event, _, state: &mut AnvilState<UdevData>| {
                use crate::dmabuf_check::Answer;
                match event {
                    smithay::reexports::calloop::channel::Event::Msg(Answer::Checked { id, ok }) => {
                        if let Some((dmabuf, notifier, gate)) = state.backend_data.dmabuf_checks.as_mut().and_then(|c| c.finish(id)) {
                            state.dmabuf_checked(dmabuf, notifier, ok, Some(gate));
                        }
                    }
                    smithay::reexports::calloop::channel::Event::Msg(Answer::Bind) => {
                        let data = &mut state.backend_data;
                        if let Some(checks) = &data.dmabuf_checks {
                            let (gpus, primary) = (&mut data.gpus, data.primary_gpu);
                            checks.bind_renderer(|| {
                                if let Ok(mut renderer) = gpus.single_renderer(&primary) {
                                    let _ = smithay::backend::renderer::Renderer::cleanup_texture_cache(&mut renderer);
                                    let _ = AsMut::<GlesRenderer>::as_mut(&mut renderer).with_context(|gl| unsafe { gl.Finish() });
                                }
                            });
                        }
                    }
                    smithay::reexports::calloop::channel::Event::Closed => {}
                }
            });

            let gpus = &mut state.backend_data.gpus;
            state.backend_data.backends.iter_mut().for_each(|(node, backend_data)| {
                // Update the per drm surface dmabuf feedback
                backend_data.surfaces.values_mut().for_each(|surface_data| {
                    surface_data.dmabuf_feedback = surface_data
                        .dmabuf_feedback
                        .take()
                        .or_else(|| surface_data.drm_output.with_compositor(|compositor| get_surface_dmabuf_feedback(primary_gpu, surface_data.render_node, *node, gpus, compositor.surface())));
                });
            });

            // Expose syncobj protocol if supported by primary GPU
            if let Some(primary_node) = state.backend_data.primary_gpu.node_with_type(NodeType::Primary).and_then(|x| x.ok())
                && let Some(backend) = state.backend_data.backends.get(&primary_node)
            {
                let import_device = backend.drm_output_manager.device().device_fd().clone();
                if supports_syncobj_eventfd(&import_device) {
                    let syncobj_state = DrmSyncobjState::new::<AnvilState<UdevData>>(&drm_display_handle, import_device);
                    state.backend_data.syncobj_state = Some(syncobj_state);
                }
            }

            state
                .handle
                .insert_source(udev_backend, move |event, _, data| match event {
                    UdevEvent::Added { device_id, path } => {
                        if let Err(err) = DrmNode::from_dev_id(device_id).map_err(DeviceAddError::DrmNode).and_then(|node| data.device_added(node, &path)) {
                            error!("Skipping device {device_id}: {err}");
                        }
                    }
                    UdevEvent::Changed { device_id } => {
                        if let Ok(node) = DrmNode::from_dev_id(device_id) {
                            // A GPU left asleep with a display plugged in now:
                            // opened, and the display lit.
                            if let Some(path) = data.backend_data.dormant.get(&node).cloned() {
                                if !left_asleep(&path) {
                                    data.backend_data.dormant.remove(&node);
                                    info!("{}: a display plugged in, opening it", path.display());
                                    if let Err(err) = data.device_added(node, &path) {
                                        error!("Skipping device {device_id}: {err}");
                                    }
                                }
                                return;
                            }
                            data.device_changed(node)
                        }
                    }
                    UdevEvent::Removed { device_id } => {
                        if let Ok(node) = DrmNode::from_dev_id(device_id) {
                            data.backend_data.dormant.remove(&node);
                            data.device_removed(node)
                        }
                    }
                })
                .unwrap();

            Ok(())
        },
    ) {
        Ok(state) => state,
        Err(SeatStartError::Activation(SeatActivationError::TimedOut)) => {
            error!("the login session wasn't activated within 10 seconds; not opening DRM devices");
            return;
        }
        Err(SeatStartError::Activation(SeatActivationError::Loop(err))) => {
            error!("couldn't wait for login session activation: {err}");
            return;
        }
        Err(SeatStartError::Init(())) => return,
    };

    /*
     * And run our loop
     */

    while state.running.load(Ordering::SeqCst) {
        // Woken by what comes (clients, input, timers, the displays); the
        // timeout only for what looks now and then (`loop_timeout`): it
        // was 16 ms, sixty turns a second whatever happened.
        let result = event_loop.dispatch(Some(state.loop_timeout()), &mut state);
        if result.is_err() {
            state.running.store(false, Ordering::SeqCst);
        } else {
            let start = Instant::now();
            state.space.refresh();
            state.popups.cleanup();
            state.timings.phase("space refresh", start);
            let t = Instant::now();
            state.tick();
            state.timings.phase("tick", t);
            state.timings.handled(|| "tick".into(), start);
            let start = Instant::now();
            display_handle.flush_clients().unwrap();
            state.timings.handled(|| "flushing to clients".into(), start);
            state.timings.phase("flushing to clients", start);
        }
    }
    state.save_layout();
    state.save_handover();
    // The dmabuf worker ends while EGL is still up.
    if let Some(checks) = state.backend_data.dmabuf_checks.as_mut() {
        checks.stop();
    }
    // A colour matrix outlives us: leave the screens as they were.
    for backend in state.backend_data.backends.values() {
        let crtcs: Vec<crtc::Handle> = backend.ctm.borrow().keys().copied().collect();
        for crtc in crtcs {
            set_ctm(backend, crtc, [1.0; 3], AtomicCommitFlags::empty());
        }
    }
    // Leave the displays showing what they show: the next app_server (an
    // upgrade, a restart) or the greeter takes them from there. Smithay
    // would otherwise put back the state from before we started, which
    // flickers and, with DRM master already handed back, only fails
    // ("Failed to restore previous state … Permission denied").
    for backend in state.backend_data.backends.values_mut() {
        backend.drm_output_manager.pause();
    }
}

impl DrmLeaseHandler for AnvilState<UdevData> {
    fn drm_lease_state(&mut self, node: DrmNode) -> &mut DrmLeaseState {
        self.backend_data.backends.get_mut(&node).unwrap().leasing_global.as_mut().unwrap()
    }

    fn lease_request(&mut self, node: DrmNode, request: DrmLeaseRequest) -> Result<DrmLeaseBuilder, LeaseRejected> {
        let backend = self.backend_data.backends.get(&node).ok_or(LeaseRejected::default())?;

        let drm_device = backend.drm_output_manager.device();
        let mut builder = DrmLeaseBuilder::new(drm_device);
        for conn in request.connectors {
            if let Some((_, crtc)) = backend.non_desktop_connectors.iter().find(|(handle, _)| *handle == conn) {
                builder.add_connector(conn);
                builder.add_crtc(*crtc);
                let planes = drm_device.planes(crtc).map_err(LeaseRejected::with_cause)?;
                let (primary_plane, primary_plane_claim) =
                    planes.primary.iter().find_map(|plane| drm_device.claim_plane(plane.handle, *crtc).map(|claim| (plane, claim))).ok_or_else(LeaseRejected::default)?;
                builder.add_plane(primary_plane.handle, primary_plane_claim);
                if let Some((cursor, claim)) = planes.cursor.iter().find_map(|plane| drm_device.claim_plane(plane.handle, *crtc).map(|claim| (plane, claim))) {
                    builder.add_plane(cursor.handle, claim);
                }
            } else {
                tracing::warn!(?conn, "Lease requested for desktop connector, denying request");
                return Err(LeaseRejected::default());
            }
        }

        Ok(builder)
    }

    fn new_active_lease(&mut self, node: DrmNode, lease: DrmLease) {
        let backend = self.backend_data.backends.get_mut(&node).unwrap();
        backend.active_leases.push(lease);
    }

    fn lease_destroyed(&mut self, node: DrmNode, lease: u32) {
        let backend = self.backend_data.backends.get_mut(&node).unwrap();
        backend.active_leases.retain(|l| l.id() != lease);
    }
}

impl DrmSyncobjHandler for AnvilState<UdevData> {
    fn drm_syncobj_state(&mut self) -> Option<&mut DrmSyncobjState> {
        self.backend_data.syncobj_state.as_mut()
    }
}

/// What goes to a display with each frame, for when it is presented:
/// the windows' presentation feedback, and what the frame showed of the
/// windows programs watch (`surface_sight`).
pub type Presented = Option<(OutputPresentationFeedback, crate::surface_sight::Drawn)>;

pub type RenderSurface = GbmBufferedSurface<GbmAllocator<DrmDeviceFd>, Presented>;

pub type GbmDrmCompositor = DrmCompositor<GbmAllocator<DrmDeviceFd>, GbmDevice<DrmDeviceFd>, Presented, DrmDeviceFd>;

struct SurfaceData {
    dh: DisplayHandle,
    device_id: DrmNode,
    render_node: Option<DrmNode>,
    output: Output,
    /// The connector's modes, for `Backend::set_mode`.
    drm_modes: Vec<smithay::reexports::drm::control::Mode>,
    drm_output: DrmOutput<GbmAllocator<DrmDeviceFd>, GbmFramebufferExporter<DrmDeviceFd>, Presented, DrmDeviceFd>,
    disable_direct_scanout: bool,
    #[cfg(feature = "debug")]
    fps: fps_ticker::Fps,
    #[cfg(feature = "debug")]
    fps_element: Option<FpsElement<MultiTexture>>,
    dmabuf_feedback: Option<SurfaceDmabufFeedback>,
    last_presentation_time: Option<Time<Monotonic>>,
    vblank_throttle_timer: Option<RegistrationToken>,
    /// Looks in a row that found nothing new (`render::IDLE_FRAMES`).
    idle_frames: u32,
    /// Resting: its next look is `render::rest_for` away, unless woken
    /// (`Backend::wake`).
    asleep: bool,
    /// The timer for its next look when no frame is on its way (resting,
    /// woken, or after a frame with nothing new); a look sooner cancels it.
    retest: Option<(RegistrationToken, Instant)>,
    /// When a frame last couldn't be put on it and its card was looked
    /// at again for that (`frame_finish`): not again for a while, however
    /// many frames fail.
    doubted: Option<Instant>,
    /// When it last looked, so a wake comes no sooner than a frame after.
    last_look: Option<Instant>,
    /// Its frames' pacing and record (frames.rs).
    pacing: crate::frames::Pacing,
    /// The display refused a frame's commit (planes it wouldn't take):
    /// from then on everything is drawn into the frame, the pointer too.
    planes_refused: bool,
    /// The colours the pointer's pixels were last said to be copied into
    /// on its cursor plane (`color::cursor_pixels`; None inside: as they
    /// are). None: not said yet.
    cursor_color: Option<Option<smithay::backend::renderer::gles::color::ColorTarget>>,
    /// Its cursor plane is the CRTC's own (not an overlay plane standing in
    /// for one): the kernel's legacy cursor move reaches it
    /// (`input_thread`).
    real_cursor_plane: bool,
    /// HDR's blending buffer while it shows HDR (`color`).
    hdr: Option<crate::color::HdrFrame>,
    /// Its connector's HDR signal still to be set (a commit refused while
    /// a flip was in flight: again at vblank).
    color_pending: bool,
    /// The HDR metadata blob its connector holds (0: none).
    hdr_blob: u64,
}

/// If the driver refuses the queued frame, no flip may be left to wake us.
/// Reset that output's buffers and target the next vblank with the usual
/// pacing delay (immediately for a copy). An inactive device waits for resume.
fn finish_vblank(error: Option<SwapBuffersError>, reset_buffers: impl FnOnce(), schedule_render: impl FnOnce()) {
    match error {
        None | Some(SwapBuffersError::AlreadySwapped) => {}
        Some(SwapBuffersError::TemporaryFailure(e)) if matches!(e.downcast_ref::<DrmError>(), Some(DrmError::DeviceInactive)) => return,
        Some(SwapBuffersError::TemporaryFailure(_)) => reset_buffers(),
        Some(err @ SwapBuffersError::ContextLost(_)) => panic!("Rendering loop lost: {err}"),
    }
    schedule_render();
}

/// Look at `crtc`'s display when `timer` fires, for `target` (now, if
/// None). The token goes in `SurfaceData::retest`.
fn schedule_look(
    handle: &smithay::reexports::calloop::LoopHandle<'static, AnvilState<UdevData>>,
    node: DrmNode,
    crtc: crtc::Handle,
    timer: Timer,
    target: Option<Time<Monotonic>>,
) -> Option<(RegistrationToken, Instant)> {
    let due = timer.current_deadline()?;
    handle
        .insert_source(timer, move |_, _, data| {
            // (Fired: nothing to cancel.)
            if let Some(s) = data.backend_data.backends.get_mut(&node).and_then(|b| b.surfaces.get_mut(&crtc)) {
                s.retest = None;
            }
            let target = target.unwrap_or_else(|| data.clock.now());
            data.render(node, Some(crtc), target);
            TimeoutAction::Drop
        })
        .ok()
        .map(|token| (token, due))
}

fn cancel_look(handle: &smithay::reexports::calloop::LoopHandle<'static, AnvilState<UdevData>>, (token, due): (RegistrationToken, Instant), now: Instant) {
    if due > now {
        handle.remove(token);
    } else if handle.disable(&token).is_ok() {
        // Poll may already have collected this timeout. Disarm it now and
        // release its slot after dispatch has consumed the ready events.
        handle.insert_idle(move |state| state.handle.remove(token));
    }
}

impl Drop for SurfaceData {
    fn drop(&mut self) {
        self.output.leave_all();
        if let Some(global) = self.output.user_data().get::<crate::desktop::OutputGlobal>().and_then(|g| g.0.borrow_mut().take()) {
            self.dh.remove_global::<AnvilState<UdevData>>(global);
        }
    }
}

struct BackendData {
    surfaces: HashMap<crtc::Handle, SurfaceData>,
    non_desktop_connectors: Vec<(connector::Handle, crtc::Handle)>,
    leasing_global: Option<DrmLeaseState>,
    active_leases: Vec<DrmLease>,
    drm_output_manager: DrmOutputManager<GbmAllocator<DrmDeviceFd>, GbmFramebufferExporter<DrmDeviceFd>, Presented, DrmDeviceFd>,
    drm_scanner: DrmScanner,
    render_node: Option<DrmNode>,
    /// It renders in software (a test seat's vkms): its displays aren't
    /// screens a person sees (`Backend::output_local`).
    software: bool,
    /// The highest priority the GPU's driver gives this compositor's work
    /// on it, as the driver said when the device was taken up
    /// (`olo_system::gpus::xe_highest_priority`; None: not Intel's xe).
    queue_priority: Option<u8>,
    registration_token: RegistrationToken,
    /// Night light by colour matrix, per screen.
    ctm: std::cell::RefCell<HashMap<crtc::Handle, Ctm>>,
    /// Connectors with a monitor not yet telling who it is, since when
    /// (`connector_connected` waits for its EDID).
    identifying: HashMap<connector::Handle, Instant>,
    /// Displays set up by their connector after that wait, still looked
    /// at for their EDID (`look_for_edid`): connector, its screen, since.
    unidentified: Vec<(connector::Handle, crtc::Handle, String, Instant)>,
    /// Tiles of a monitor shown whole through another of its connectors,
    /// left off (`tiles`): connector, the screen it was given.
    covered: Vec<(connector::Handle, crtc::Handle)>,
    /// The card is being looked at again by itself, a display having
    /// left it (`look_again`): which of `LOOKS_AFTER_LEAVING` is next,
    /// and its timer.
    looking_again: Option<(usize, RegistrationToken)>,
}

/// After a display leaves a card, the card is looked at again, this long
/// after and then after each look, without being told to. A dock's
/// displays don't all leave in the one event, and the kernel doesn't
/// always say when the rest have: Ben's ThinkPad, 2026-11-10, a dock
/// unplugged with two displays on it. The scan its events asked for found
/// one gone; eleven seconds later the kernel gave up on the other ("Failed
/// to enable link training") and sent nothing, and for five minutes Olo
/// had a desktop on a display that wasn't there (and logind a computer
/// that was "docked", which wouldn't have slept with its lid shut).
/// Looking is a forced probe of the card's connectors, which says what's
/// so. Nothing runs unless a display has just left, or a frame couldn't
/// be put on one.
const LOOKS_AFTER_LEAVING: [Duration; 4] = [Duration::from_millis(1500), Duration::from_secs(4), Duration::from_secs(10), Duration::from_secs(20)];

/// How long a display is waited for to tell who it is (its EDID) before
/// it is set up by its connector alone.
const IDENTIFY_WAIT: Duration = Duration::from_secs(3);

#[derive(Debug, thiserror::Error)]
enum DeviceAddError {
    #[error("Failed to open device using libseat: {0}")]
    DeviceOpen(libseat::Error),
    #[error("Failed to initialize drm device: {0}")]
    DrmDevice(DrmError),
    #[error("Failed to initialize gbm device: {0}")]
    GbmDevice(std::io::Error),
    #[error("Failed to access drm node: {0}")]
    DrmNode(CreateDrmNodeError),
    #[error("Failed to add device to GpuManager: {0}")]
    AddNode(egl::Error),
    #[error("The device has no render node")]
    NoRenderNode,
    #[error("Primary GPU is missing")]
    PrimaryGpuMissing,
}

fn get_surface_dmabuf_feedback(
    primary_gpu: DrmNode,
    render_node: Option<DrmNode>,
    scanout_node: DrmNode,
    gpus: &mut GpuManager<GbmGlesBackend<GlesRenderer, DrmDeviceFd>>,
    surface: &DrmSurface,
) -> Option<SurfaceDmabufFeedback> {
    let primary_formats = gpus.single_renderer(&primary_gpu).ok()?.dmabuf_formats();
    let render_formats = if let Some(render_node) = render_node {
        let mut renderer = gpus.single_renderer(&render_node).ok()?;
        let formats = renderer.dmabuf_formats();
        // A display on a GPU apps don't draw with, whose driver reads a
        // linear buffer only where its rows are a length it takes
        // (NVIDIA's: `GlesRenderer::linear_rows`): apps aren't offered
        // linear buffers for it. An app drawing with the primary GPU
        // would take the offer (linear is the one layout both know), draw
        // slower for it, and its window come out sheared at most widths;
        // without it the app keeps its own layout and the frame is copied
        // into a buffer that GPU reads. An app drawing with that GPU
        // itself never chose linear (it can't draw into it).
        if render_node != primary_gpu && AsMut::<GlesRenderer>::as_mut(&mut renderer).linear_rows() > 1 {
            formats.iter().filter(|f| f.modifier != Modifier::Linear).copied().collect()
        } else {
            formats
        }
    } else {
        FormatSet::default()
    };

    let all_render_formats = primary_formats.iter().chain(render_formats.iter()).copied().collect::<FormatSet>();

    let planes = surface.planes().clone();

    // We limit the scan-out tranche to formats we can also render from
    // so that there is always a fallback render path available in case
    // the supplied buffer can not be scanned out directly
    let planes_formats =
        surface.plane_info().formats.iter().copied().chain(planes.overlay.into_iter().flat_map(|p| p.formats)).collect::<FormatSet>().intersection(&all_render_formats).copied().collect::<FormatSet>();

    let builder = DmabufFeedbackBuilder::new(primary_gpu.dev_id(), primary_formats);
    let render_feedback = if let Some(render_node) = render_node {
        builder.clone().add_preference_tranche(render_node.dev_id(), zwp_linux_dmabuf_feedback_v1::TrancheFlags::Sampling, render_formats.clone(), 3u32..=6).build().unwrap()
    } else {
        builder.clone().build().unwrap()
    };

    let scanout_feedback = builder
        .add_preference_tranche(surface.device_fd().dev_id().unwrap(), zwp_linux_dmabuf_feedback_v1::TrancheFlags::Scanout, planes_formats, 4u32..=6)
        .add_preference_tranche(scanout_node.dev_id(), zwp_linux_dmabuf_feedback_v1::TrancheFlags::Sampling, render_formats, 4u32..=6)
        .build()
        .unwrap();

    Some(SurfaceDmabufFeedback { render_feedback, scanout_feedback })
}

impl AnvilState<UdevData> {
    fn device_added(&mut self, node: DrmNode, path: &Path) -> Result<(), DeviceAddError> {
        // Try to open the device
        let fd = self.backend_data.session.open(path, OFlags::RDWR | OFlags::CLOEXEC | OFlags::NOCTTY | OFlags::NONBLOCK).map_err(DeviceAddError::DeviceOpen)?;

        let fd = DrmDeviceFd::new(DeviceFd::from(fd));

        // What Intel's driver gives this compositor's work on the GPU, in
        // the driver's own words, asked here on the thread that makes its
        // contexts as the device is taken up (two system calls, once a
        // device; nothing opened): the high priority only where this
        // process may set priorities (`olo_system::caps`, the login's
        // grant). EGL says High either way (HACKING, "The GPU has
        // priorities too"), so this is what Doctor and the log go by.
        let queue_priority = olo_system::gpus::xe_highest_priority(std::os::fd::AsFd::as_fd(&fd));
        // (And the GPUs' names looked up away from this loop, for the first
        // `Request::Gpus`: a megabyte and a half of the PCI database for
        // each new device, kept after: `olo_system::gpus::pci_name`.)
        let _ = std::thread::Builder::new().name("gpu-names".into()).spawn(|| drop(olo_system::gpus::list()));
        if let Some(highest) = queue_priority {
            let first = highest >= olo_system::gpus::XE_HIGH;
            info!(device = ?node, highest, "Intel's driver: the highest GPU priority this compositor's work may have (0 low, 1 normal, 2 high){}", if first { ": the desktop comes first on this GPU" } else { "" });
        }

        // `display.keep_modes` (or `OLO_KEEP_MODES=1`): the displays' modes kept as the last
        // app_server left them, no modeset at a restart (Olo's Smithay,
        // `keep_current_modes`); else every connector switched off and
        // each display modeset from dark, as ever.
        let keep = self.settings.display.keep_modes || std::env::var_os("OLO_KEEP_MODES").is_some_and(|v| v == "1");
        smithay::backend::drm::keep_current_modes(keep);
        let (drm, notifier) = DrmDevice::new(fd.clone(), !keep).map_err(DeviceAddError::DrmDevice)?;
        let gbm = GbmDevice::new(fd).map_err(DeviceAddError::GbmDevice)?;

        let registration_token = self
            .handle
            .insert_source(notifier, move |event, metadata, data: &mut AnvilState<_>| match event {
                DrmEvent::VBlank(crtc) => {
                    profiling::scope!("vblank", &format!("{crtc:?}"));
                    if let Some(backend) = data.backend_data.backends.get_mut(&node) {
                        retry_ctm(backend, crtc);
                        if backend.surfaces.get(&crtc).is_some_and(|s| s.color_pending)
                            && let Err(e) = set_connector_color(backend, crtc)
                        {
                            warn!(%e, "HDR signal");
                        }
                    }
                    data.frame_finish(node, crtc, metadata);
                }
                DrmEvent::Error(error) => {
                    error!("{:?}", error);
                }
            })
            .unwrap();

        let mut software = false;
        let mut try_initialize_gpu = || {
            let display = unsafe { EGLDisplay::new(gbm.clone()).map_err(DeviceAddError::AddNode)? };
            let egl_device = EGLDevice::device_for_display(&display).map_err(DeviceAddError::AddNode)?;
            software = egl_device.is_software();

            // (A test app_server's virtual display renders in software:
            // vkms has no GPU, and the person's isn't on its seat.)
            // (In a virtual machine with no GPU of its own, the person's
            // screen renders in software too: `software_rendering`.)
            if egl_device.is_software() && test_seat().is_none() && !software_rendering() {
                return Err(DeviceAddError::NoRenderNode);
            }

            let render_node = egl_device.try_get_render_node().ok().flatten().unwrap_or(node);
            self.backend_data.gpus.as_mut().add_node(render_node, gbm.clone()).map_err(DeviceAddError::AddNode)?;

            std::result::Result::<DrmNode, DeviceAddError>::Ok(render_node)
        };

        let render_node = try_initialize_gpu()
            .inspect_err(|err| {
                warn!(?err, "failed to initialize gpu");
            })
            .ok();

        let allocator = render_node
            .is_some()
            .then(|| GbmAllocator::new(gbm.clone(), GbmBufferFlags::RENDERING | GbmBufferFlags::SCANOUT))
            .or_else(|| {
                self.backend_data
                    .backends
                    .get(&self.backend_data.primary_gpu)
                    .or_else(|| self.backend_data.backends.values().find(|backend| backend.render_node == Some(self.backend_data.primary_gpu)))
                    .map(|backend| backend.drm_output_manager.allocator().clone())
            })
            .ok_or(DeviceAddError::PrimaryGpuMissing)?;

        let framebuffer_exporter = GbmFramebufferExporter::new(gbm.clone(), render_node.into());

        // A GPU that isn't the one apps draw with (a hybrid laptop's
        // NVIDIA, wired to the HDMI port) composes its own displays, at
        // 8-bit: 10-bit had no layout two GPUs share when one composed for
        // the other, and on a second GPU's own displays it hasn't been
        // tried. (A device that can't render, a USB display adapter, has
        // the primary GPU compose for it, in the primary's formats.)
        let second = render_node.is_some_and(|n| n != self.backend_data.primary_gpu);
        if second {
            info!(device = ?node, "a second GPU: it composes its own displays (8-bit frames); windows drawn by the primary are copied to it");
        } else if render_node.is_none() {
            info!(device = ?node, "can't render: the primary GPU composes its displays");
        }
        let color_formats = if std::env::var("ANVIL_DISABLE_10BIT").is_ok() || second { SUPPORTED_FORMATS_8BIT_ONLY } else { SUPPORTED_FORMATS };
        let mut renderer = self.backend_data.gpus.single_renderer(&render_node.unwrap_or(self.backend_data.primary_gpu)).unwrap();
        let render_formats =
            renderer.as_mut().egl_context().dmabuf_render_formats().iter().filter(|format| render_node.is_some() || format.modifier == Modifier::Linear).copied().collect::<FormatSet>();

        let drm_output_manager = DrmOutputManager::new(drm, allocator, framebuffer_exporter, Some(gbm), color_formats.iter().copied(), render_formats);

        self.backend_data.backends.insert(
            node,
            BackendData {
                registration_token,
                drm_output_manager,
                drm_scanner: DrmScanner::new(),
                non_desktop_connectors: Vec::new(),
                covered: Vec::new(),
                looking_again: None,
                render_node,
                software,
                queue_priority,
                surfaces: HashMap::new(),
                leasing_global: DrmLeaseState::new::<AnvilState<UdevData>>(&self.display_handle, &node)
                    .inspect_err(|err| {
                        warn!(?err, "Failed to initialize drm lease global for: {}", node);
                    })
                    .ok(),
                active_leases: Vec::new(),
                ctm: Default::default(),
                identifying: HashMap::new(),
                unidentified: Vec::new(),
            },
        );

        self.device_changed(node);

        Ok(())
    }

    /// Displays set up without knowing who they are: any whose EDID has
    /// come is now known by it (`display_identified`). Whether any are
    /// still to be looked at (for a minute at most).
    fn look_for_edid(&mut self, node: DrmNode) -> bool {
        let Some(device) = self.backend_data.backends.get_mut(&node) else { return false };
        device.unidentified.retain(|(_, crtc, _, since)| device.surfaces.contains_key(crtc) && since.elapsed() < Duration::from_secs(60));
        let mut told = Vec::new();
        device.unidentified.retain(|(handle, crtc, name, _)| {
            let info = display_info::for_connector(device.drm_output_manager.device(), *handle);
            let found = info
                .as_ref()
                .and_then(|i| Some((i.make()?, i.model()?, i.serial()?)))
                .or_else(|| olo_system::edid::for_connector(name).map(|e| (e.maker, e.model.unwrap_or_default(), e.serial.unwrap_or_default())));
            match found {
                Some(who) => {
                    told.push((*crtc, who));
                    false
                }
                None => true,
            }
        });
        let more = !device.unidentified.is_empty();
        for (crtc, (make, model, serial)) in told {
            let output = self.backend_data.backends.get(&node).and_then(|d| d.surfaces.get(&crtc)).map(|s| s.output.clone());
            if let Some(output) = output {
                self.display_identified(&output, make, model, serial);
            }
        }
        more
    }

    /// A display still to tell who it is (`IDENTIFY_WAIT`): looked at
    /// again, if it is still plugged in.
    fn identify_again(&mut self, node: DrmNode, handle: connector::Handle, crtc: crtc::Handle) {
        let Some(device) = self.backend_data.backends.get_mut(&node) else { return };
        if !device.identifying.contains_key(&handle) {
            return;
        }
        match device.drm_output_manager.device().get_connector(handle, false) {
            Ok(info) if info.state() == connector::State::Connected => self.connector_connected(node, info, crtc),
            _ => {
                device.identifying.remove(&handle);
            }
        }
    }

    fn connector_connected(&mut self, node: DrmNode, connector: connector::Info, crtc: crtc::Handle) {
        if !self.tile_to_show(node, &connector, crtc) {
            return;
        }
        let device = if let Some(device) = self.backend_data.backends.get_mut(&node) {
            device
        } else {
            return;
        };

        let render_node = device.render_node.unwrap_or(self.backend_data.primary_gpu);
        let mut renderer = self.backend_data.gpus.single_renderer(&render_node).unwrap();

        let output_name = format!("{}-{}", connector.interface().as_str(), connector.interface_id());
        info!(?crtc, "Trying to setup connector {}", output_name,);

        let drm_device = device.drm_output_manager.device();

        let non_desktop = drm_device
            .get_properties(connector.handle())
            .ok()
            .and_then(|props| {
                let (info, value) = props
                    .into_iter()
                    .filter_map(|(handle, value)| {
                        let info = drm_device.get_property(handle).ok()?;

                        Some((info, value))
                    })
                    .find(|(info, _)| info.name().to_str() == Ok("non-desktop"))?;

                info.value_type().convert_value(value).as_boolean()
            })
            .unwrap_or(false);

        let display_info = display_info::for_connector(drm_device, connector.handle());
        // The kernel's copy of the EDID when the DRM route gives nothing
        // (Apple Silicon's DCP).
        let edid = olo_system::edid::for_connector(&output_name);
        // Its colours and light, and whether it takes HDR (`color`).
        let display_color = edid_blob(drm_device, connector.handle()).or_else(|| olo_system::edid::bytes_for_connector(&output_name)).map(|b| olo_system::edid::color(&b)).unwrap_or_default();
        let takes_hdr = connector_takes_hdr(drm_device, connector.handle());
        // A test seat's display (vkms) may pretend to be wide or HDR, as a
        // headless screen does (`OLO_HEADLESS_COLOR`): its connector takes
        // no HDR signal, but it's drawn as one would be.
        let (display_color, takes_hdr) = match test_seat().and(crate::color::simulated()) {
            Some((display, hdr)) => (display, hdr),
            None => (display_color, takes_hdr),
        };

        // A monitor not telling yet who it is (Apple's DCP has its EDID a
        // second after a new app_server takes the displays over, as on an
        // upgrade): waited for, rather than set up by its connector, whose
        // saved place, scale, workspaces and tiles are another display's
        // or none. Windows coming back wait for it meanwhile. (A built-in
        // panel may have none to give.)
        let internal = matches!(connector.interface(), connector::Interface::EmbeddedDisplayPort | connector::Interface::LVDS | connector::Interface::DSI);
        if display_info.is_none() && edid.is_none() && !internal {
            let since = *device.identifying.entry(connector.handle()).or_insert_with(Instant::now);
            if since.elapsed() < IDENTIFY_WAIT {
                let handle = connector.handle();
                let _ = self.handle.insert_source(Timer::from_duration(Duration::from_millis(100)), move |_, _, data| {
                    data.identify_again(node, handle, crtc);
                    TimeoutAction::Drop
                });
                return;
            }
            warn!(connector = output_name, "no EDID after {IDENTIFY_WAIT:?}: set up by its connector, looking for it still");
            device.unidentified.push((connector.handle(), crtc, output_name.clone(), Instant::now()));
            let _ = self.handle.insert_source(Timer::from_duration(Duration::from_millis(500)), move |_, _, data| {
                if data.look_for_edid(node) { TimeoutAction::ToDuration(Duration::from_millis(500)) } else { TimeoutAction::Drop }
            });
        }
        if device.identifying.remove(&connector.handle()).is_some() {
            info!(connector = output_name, "the display told who it is");
        }

        let make = display_info.as_ref().and_then(|info| info.make()).or_else(|| edid.as_ref().map(|e| e.maker.clone())).unwrap_or_else(|| "Unknown".into());

        let model = display_info.as_ref().and_then(|info| info.model()).or_else(|| edid.as_ref().and_then(|e| e.model.clone())).unwrap_or_else(|| "Unknown".into());

        let serial_number = display_info.as_ref().and_then(|info| info.serial()).or_else(|| edid.as_ref().and_then(|e| e.serial.clone())).unwrap_or_else(|| "Unknown".into());

        if non_desktop {
            info!("Connector {} is non-desktop, setting up for leasing", output_name);
            device.non_desktop_connectors.push((connector.handle(), crtc));
            if let Some(lease_state) = device.leasing_global.as_mut() {
                lease_state.add_connector::<AnvilState<UdevData>>(connector.handle(), output_name, format!("{make} {model}"));
            }
        } else {
            let preferred = connector.modes().iter().position(|mode| mode.mode_type().contains(ModeTypeFlags::PREFERRED)).unwrap_or(0);
            // The mode chosen in Preferences ▸ Display, while the display offers it.
            let key = olo_protocol::display_key(&output_name, &make, &model, &serial_number);
            let saved = self.settings.display.config(&key, &output_name).and_then(|c| c.mode.clone());
            let mode_id = saved
                .and_then(|m| {
                    connector.modes().iter().position(|d| {
                        let w = WlMode::from(*d);
                        (w.size.w, w.size.h, w.refresh) == (m.width, m.height, m.refresh)
                    })
                })
                .unwrap_or(preferred);

            let drm_mode = connector.modes()[mode_id];
            let wl_mode = WlMode::from(drm_mode);

            let (phys_w, phys_h) = connector.size().unwrap_or((0, 0));
            // The order of its colour stripes for other programs too (in
            // wl_output): the person's setting, else the display's own,
            // else Olo's guess from what it is (`panels`).
            let told: smithay::output::Subpixel = connector.subpixel().into();
            let config = self.settings.display.config(&key, &output_name);
            let panel = crate::desktop::panel(&output_name, &make, &model, (phys_w as i32, phys_h as i32), Some(wl_mode.size.w), wl_mode.refresh, told, 1.0, 0, config.as_ref());
            let output =
                Output::new(output_name, PhysicalProperties { size: (phys_w as i32, phys_h as i32).into(), subpixel: crate::desktop::from_panel_subpixel(panel.subpixel), make, model, serial_number });
            let hdr_capable = crate::color::hdr_capable(&display_color, internal, takes_hdr);
            info!(output = output.name(), gamut = ?display_color.gamut(), peak = ?display_color.peak_nits, hdr_capable, "colours");
            let hdr_needs_boot = internal && takes_hdr && !hdr_capable && crate::color::panel_hdr(&display_color) && !display_color.pq;
            crate::color::init_waiting(&output, display_color, hdr_capable, hdr_needs_boot);
            output.user_data().insert_if_missing(|| crate::desktop::DrmSubpixel(told));
            let global = output.create_global::<AnvilState<UdevData>>(&self.display_handle);
            output.user_data().insert_if_missing(|| crate::desktop::OutputGlobal(std::cell::RefCell::new(Some(global))));

            // Right of the others until the saved arrangement is applied.
            let x = self.space.outputs().filter_map(|o| self.space.output_geometry(o)).map(|g| g.loc.x + g.size.w).max().unwrap_or(0);
            let position = (x, 0).into();

            for m in connector.modes() {
                output.add_mode(WlMode::from(*m));
            }
            output.set_preferred(WlMode::from(connector.modes()[preferred]));
            output.change_current_state(Some(wl_mode), None, None, Some(position));
            let key = crate::desktop::display_key(&output);
            // A display Olo hasn't used before: the scale for its size (a
            // 14" 1080p panel: 1.25×), kept in its settings
            // (`AnvilState::settle_scale`). The GPU's device is held here,
            // so the settings are saved and told once the loop is idle.
            let native = WlMode::from(connector.modes()[preferred]);
            let fitted = olo_protocol::fitted_scale((native.size.w, native.size.h), (phys_w as i32, phys_h as i32));
            if crate::desktop::settle_scale(&mut self.settings, self.rescue.as_mut(), self.keeps_displays, &key, &output.name(), fitted) {
                self.handle.insert_idle(|state| state.settings_changed());
            }
            let scale = self.settings.display.scale_for(&key, &output.name());
            let transform = crate::desktop::rotation_transform(self.settings.display.rotation_for(&key, &output.name()));
            output.change_current_state(None, Some(transform), Some(smithay::output::Scale::Fractional(scale)), None);
            self.space.map_output(&output, position);

            output.user_data().insert_if_missing(|| UdevOutputId { crtc, device_id: node });

            #[cfg(feature = "debug")]
            let fps_element = self.backend_data.fps_texture.clone().map(FpsElement::new);

            let driver = match drm_device.get_driver() {
                Ok(driver) => driver,
                Err(err) => {
                    warn!("Failed to query drm driver: {}", err);
                    return;
                }
            };

            let mut planes = match drm_device.planes(&crtc) {
                Ok(planes) => planes,
                Err(err) => {
                    warn!("Failed to query crtc planes: {}", err);
                    return;
                }
            };

            // Using an overlay plane on a nvidia card breaks
            if driver.name().to_string_lossy().to_lowercase().contains("nvidia") || driver.description().to_string_lossy().to_lowercase().contains("nvidia") {
                planes.overlay = vec![];
            }

            // A display without a cursor plane draws the pointer into every
            // frame: each move is a frame of the whole screen, and when one
            // runs long the pointer waits with it. Apple's display
            // controller (apple-drm) has no cursor plane but two overlay
            // planes a CRTC that take ARGB8888, which is how macOS shows
            // its pointer: the topmost of them becomes the cursor plane,
            // and Smithay draws the pointer into a buffer of its own and
            // moves that, the frame underneath untouched. One that refuses
            // the pointer (too big, or a client's cursor it can't hold) has
            // it drawn into the frame as before.
            //
            // The first try (2026-11-01) had apple-drm refuse the page
            // flip (EINVAL) as the pointer crossed a display's edge with
            // the plane hanging off it, and app_server took a refused
            // flip as fatal, so the desktop restarted over and over.
            // Olo's Smithay now keeps the plane on the display (clipped at
            // an edge, tested when its size changes), a refused commit is
            // drawn again without planes (`planes_refused`), and
            // OLO_CURSOR_PLANE=0 leaves the overlay planes as they are.
            let real_cursor_plane = !planes.cursor.is_empty();
            if planes.cursor.is_empty() && std::env::var_os("OLO_CURSOR_PLANE").is_none_or(|v| v != "0") {
                let wanted = smithay::backend::allocator::Format { code: Fourcc::Argb8888, modifier: Modifier::Linear };
                let topmost = planes.overlay.iter().enumerate().filter(|(_, p)| p.formats.contains(&wanted)).max_by_key(|(_, p)| p.zpos.unwrap_or_default()).map(|(i, _)| i);
                if let Some(i) = topmost {
                    let mut plane = planes.overlay.remove(i);
                    info!(output = output.name(), plane = ?plane.handle, zpos = ?plane.zpos, "no cursor plane; an overlay plane holds the pointer");
                    plane.type_ = smithay::reexports::drm::control::PlaneType::Cursor;
                    planes.cursor.push(plane);
                }
            }
            // The overlay planes: a window whose buffer changes every
            // frame (a video call) could go straight to one, and the
            // frame would cost app_server nothing (what macOS does). Off
            // until the pointer and such a plane agree: a client's cursor
            // is drawn into the frame (the primary plane), which a window
            // on an overlay plane covers, and the window flips between
            // the plane and the frame as the pointer crosses it (Ben,
            // 2026-11-01: "all messed up"). OLO_OVERLAY_PLANES=1 tries
            // them; the display's "scan-out" record says what happens.
            if std::env::var_os("OLO_OVERLAY_PLANES").is_none_or(|v| v != "1") {
                planes.overlay.clear();
            }

            let drm_output = match device.drm_output_manager.lock().initialize_output::<_, OutputRenderElements<UdevRenderer<'_>, WindowRenderElement<UdevRenderer<'_>>>>(
                crtc,
                drm_mode,
                &[connector.handle()],
                &output,
                Some(planes),
                &mut renderer,
                &DrmOutputRenderElements::default(),
            ) {
                Ok(drm_output) => drm_output,
                Err(err) => {
                    warn!("Failed to initialize drm output: {}", err);
                    return;
                }
            };

            let disable_direct_scanout = std::env::var("ANVIL_DISABLE_DIRECT_SCANOUT").is_ok();

            let dmabuf_feedback = drm_output.with_compositor(|compositor| {
                compositor.set_debug_flags(self.backend_data.debug_flags);

                get_surface_dmabuf_feedback(self.backend_data.primary_gpu, device.render_node, node, &mut self.backend_data.gpus, compositor.surface())
            });

            let surface = SurfaceData {
                dh: self.display_handle.clone(),
                device_id: node,
                render_node: device.render_node,
                output,
                drm_modes: connector.modes().to_vec(),
                drm_output,
                disable_direct_scanout,
                #[cfg(feature = "debug")]
                fps: fps_ticker::Fps::default(),
                #[cfg(feature = "debug")]
                fps_element,
                dmabuf_feedback,
                last_presentation_time: None,
                vblank_throttle_timer: None,
                idle_frames: 0,
                asleep: false,
                retest: None,
                doubted: None,
                last_look: None,
                pacing: Default::default(),
                planes_refused: false,
                cursor_color: None,
                real_cursor_plane,
                hdr: None,
                color_pending: false,
                hdr_blob: 0,
            };

            let shown = surface.output.clone();
            device.surfaces.insert(crtc, surface);
            // (Its variable refresh rate, if the person turned it on.)
            if self.settings.display.config(&crate::desktop::display_key(&shown), &shown.name()).and_then(|c| c.vrr) == Some(true)
                && let Err(e) = self.backend_data.set_vrr(&shown, true)
            {
                warn!(output = shown.name(), %e, "variable refresh rate");
            }
            // Its colours as set, and its connector's HDR signal as they
            // say (one left on by an app_server before is cleared).
            if let Err(e) = self.apply_color(&shown) {
                warn!(output = shown.name(), %e, "colours");
            }
            if let Err(e) = self.backend_data.color_changed(&shown) {
                warn!(output = shown.name(), %e, "colours");
            }

            // kick-off rendering, then warm it if night light is on
            self.handle.insert_idle(move |state| {
                state.render_surface(node, crtc, state.clock.now());
                if let Some(backend) = state.backend_data.backends.get(&node) {
                    set_gamma(backend, crtc, state.backend_data.white_point);
                }
            });
        }
    }

    /// Whether `connector` is to be a display: not when it's a tile of a
    /// monitor shown whole through another of its connectors (`tiles`).
    /// When it's the one showing it whole, the monitor's other tiles set
    /// up before it are taken down.
    fn tile_to_show(&mut self, node: DrmNode, connector: &connector::Info, crtc: crtc::Handle) -> bool {
        let Some(device) = self.backend_data.backends.get_mut(&node) else { return true };
        let drm = device.drm_output_manager.device();
        let Some(tile) = crate::tiles::of(drm, connector.handle()) else { return true };
        let group: Vec<(connector::Handle, crate::tiles::Tile, bool)> = device
            .drm_scanner
            .connectors()
            .values()
            .filter(|i| i.state() == connector::State::Connected)
            .filter_map(|i| {
                let t = crate::tiles::of(drm, i.handle())?;
                (t.group == tile.group).then(|| (i.handle(), t, crate::tiles::offers_whole(i, &t)))
            })
            .collect();
        let name = format!("{}-{}", connector.interface().as_str(), connector.interface_id());
        let Some(whole) = crate::tiles::whole_through(&group) else {
            info!(connector = name, ?tile, "a tile of a display that offers no whole picture: a display of its own");
            return true;
        };
        if whole != connector.handle() {
            info!(connector = name, ?tile, "a tile of a display shown whole through another connector: left off");
            if !device.covered.iter().any(|(c, _)| *c == connector.handle()) {
                device.covered.push((connector.handle(), crtc));
            }
            return false;
        }
        let up: Vec<(connector::Info, crtc::Handle)> = group
            .iter()
            .filter(|(c, ..)| *c != connector.handle())
            .filter_map(|(c, ..)| {
                let crtc = device.drm_scanner.crtc_for_connector(c)?;
                device.surfaces.contains_key(&crtc).then(|| (device.drm_scanner.connectors().get(c).cloned(), crtc))
            })
            .filter_map(|(info, crtc)| Some((info?, crtc)))
            .collect();
        for (info, other) in up {
            info!(connector = format!("{}-{}", info.interface().as_str(), info.interface_id()), whole = name, "a tile of a display now shown whole: left off");
            let handle = info.handle();
            self.connector_disconnected(node, info, other);
            if let Some(device) = self.backend_data.backends.get_mut(&node) {
                device.covered.push((handle, other));
            }
        }
        true
    }

    fn connector_disconnected(&mut self, node: DrmNode, connector: connector::Info, crtc: crtc::Handle) {
        // Its windows to the main display first, while it's still there
        // to leave, remembered for when it's plugged in again
        // (`display_leaving`).
        let leaving = self.backend_data.backends.get(&node).and_then(|d| d.surfaces.get(&crtc)).map(|s| s.output.clone());
        if let Some(output) = leaving.filter(|o| self.space.outputs().any(|x| x == o)) {
            self.display_leaving(&output);
        }
        let mut gone = None;
        let mut orphaned_fullscreen = None;
        let device = if let Some(device) = self.backend_data.backends.get_mut(&node) {
            device
        } else {
            return;
        };

        device.covered.retain(|(c, _)| *c != connector.handle());
        if let Some(pos) = device.non_desktop_connectors.iter().position(|(handle, _)| *handle == connector.handle()) {
            let _ = device.non_desktop_connectors.remove(pos);
            if let Some(leasing_state) = device.leasing_global.as_mut() {
                leasing_state.withdraw_connector(connector.handle());
            }
        } else if let Some(surface) = device.surfaces.remove(&crtc) {
            gone = Some(surface.output.clone());
            self.backend_data.outputs_off.remove(&surface.output.name());
            orphaned_fullscreen = surface.output.user_data().get::<crate::shell::FullscreenSurface>().and_then(crate::shell::FullscreenSurface::clear);
            self.space.unmap_output(&surface.output);
            self.mirrors.retain(|m| *m != surface.output);
            self.lid_hidden.retain(|o| *o != surface.output);
            crate::render::set_mirror_source(&surface.output, None);
            self.space.refresh();
        }

        let render_node = device.render_node.unwrap_or(self.backend_data.primary_gpu);
        let mut renderer = self.backend_data.gpus.single_renderer(&render_node).unwrap();
        let _ = device.drm_output_manager.lock().try_to_restore_modifiers::<_, OutputRenderElements<UdevRenderer<'_>, WindowRenderElement<UdevRenderer<'_>>>>(
            &mut renderer,
            // FIXME: For a flicker free operation we should return the actual elements for this output..
            // Instead we just use black to "simulate" a modeset :)
            &DrmOutputRenderElements::default(),
        );
        // Any live fullscreen window that could not migrate (e.g. last
        // display unplugged) leaves fullscreen cleanly so it is never
        // stranded invisible when a display returns.
        if let Some(w) = orphaned_fullscreen.filter(|w| w.alive()) {
            self.leave_fullscreen(&w);
        }
        // Deskbar and the desktop move to what is now the main display.
        if let Some(gone) = gone.clone() {
            self.move_auto_layers(&[gone]);
        }
        // Tiles left off while their monitor was shown whole through this
        // connector: displays of their own now, if still plugged in.
        if gone.is_some()
            && let Some(device) = self.backend_data.backends.get_mut(&node)
            && !device.covered.is_empty()
        {
            let covered = std::mem::take(&mut device.covered);
            let back: Vec<(connector::Info, crtc::Handle)> =
                covered.into_iter().filter_map(|(c, crtc)| device.drm_scanner.connectors().get(&c).filter(|i| i.state() == connector::State::Connected).map(|i| (i.clone(), crtc))).collect();
            for (info, crtc) in back {
                self.connector_connected(node, info, crtc);
            }
        }
    }

    fn device_changed(&mut self, node: DrmNode) {
        let device = if let Some(device) = self.backend_data.backends.get_mut(&node) {
            device
        } else {
            return;
        };

        let scan_result = match device.drm_scanner.scan_connectors(device.drm_output_manager.device()) {
            Ok(scan_result) => scan_result,
            Err(err) => {
                tracing::warn!(?err, "Failed to scan connectors");
                return;
            }
        };

        let mut left = false;
        for event in scan_result {
            match event {
                DrmScanEvent::Connected { connector, crtc: Some(crtc) } => {
                    self.connector_connected(node, connector, crtc);
                }
                DrmScanEvent::Disconnected { connector, crtc: Some(crtc) } => {
                    left = true;
                    self.connector_disconnected(node, connector, crtc);
                }
                // The connector's mode list changed while it stayed connected (e.g. EDID
                // arrived after the initial probe returned empty/fallback modes). Compositors
                // should re-evaluate the output's mode selection and recreate the surface here.
                DrmScanEvent::Changed { .. } => {}
                _ => {}
            }
        }

        // (Screens set to mirror, or whose source just left; windows back
        // before their display was found go to it now.)
        self.displays_settled();
        // One left: others on its dock may be leaving without a word.
        if left {
            self.look_again(node, 0);
        }
    }

    /// Have the card looked at again by itself, `LOOKS_AFTER_LEAVING[n]`
    /// from now and then at each time after it (a look already due is
    /// put off for this one: the last display to leave starts them
    /// over). A look that finds another gone starts them over too
    /// (`device_changed`).
    fn look_again(&mut self, node: DrmNode, n: usize) {
        let Some(device) = self.backend_data.backends.get_mut(&node) else { return };
        if let Some((_, timer)) = device.looking_again.take() {
            self.handle.remove(timer);
        }
        let Some(after) = LOOKS_AFTER_LEAVING.get(n).copied() else { return };
        let timer = self.handle.insert_source(Timer::from_duration(after), move |_, _, data| {
            if let Some(device) = data.backend_data.backends.get_mut(&node) {
                device.looking_again = None;
            }
            data.device_changed(node);
            // (Nothing more left: the next look. Something did: they've
            // started over.)
            if data.backend_data.backends.get(&node).is_some_and(|d| d.looking_again.is_none()) {
                data.look_again(node, n + 1);
            }
            TimeoutAction::Drop
        });
        if let (Ok(timer), Some(device)) = (timer, self.backend_data.backends.get_mut(&node)) {
            device.looking_again = Some((n, timer));
        }
    }

    fn device_removed(&mut self, node: DrmNode) {
        let device = if let Some(device) = self.backend_data.backends.get_mut(&node) {
            device
        } else {
            return;
        };

        let crtcs: Vec<_> = device.drm_scanner.crtcs().map(|(info, crtc)| (info.clone(), crtc)).collect();

        for (connector, crtc) in crtcs {
            self.connector_disconnected(node, connector, crtc);
        }

        debug!("Surfaces dropped");

        // drop the backends on this side
        if let Some(mut backend_data) = self.backend_data.backends.remove(&node) {
            if let Some(mut leasing_global) = backend_data.leasing_global.take() {
                leasing_global.disable_global::<AnvilState<UdevData>>();
            }

            if let Some(render_node) = backend_data.render_node {
                self.backend_data.gpus.as_mut().remove_node(&render_node);
            }

            self.handle.remove(backend_data.registration_token);

            debug!("Dropping device");
        }

        self.displays_settled();
    }

    fn frame_finish(&mut self, dev_id: DrmNode, crtc: crtc::Handle, metadata: &mut Option<DrmEventMetadata>) {
        profiling::scope!("frame_finish", &format!("{crtc:?}"));
        let t = Instant::now();
        self.frame_finish_inner(dev_id, crtc, metadata);
        self.timings.phase("vblank", t);
    }

    fn frame_finish_inner(&mut self, dev_id: DrmNode, crtc: crtc::Handle, metadata: &mut Option<DrmEventMetadata>) {
        let device_backend = match self.backend_data.backends.get_mut(&dev_id) {
            Some(backend) => backend,
            None => {
                error!("Trying to finish frame on non-existent backend {}", dev_id);
                return;
            }
        };

        let surface = match device_backend.surfaces.get_mut(&crtc) {
            Some(surface) => surface,
            None => {
                error!("Trying to finish frame on non-existent crtc {:?}", crtc);
                return;
            }
        };

        if let Some(timer_token) = surface.vblank_throttle_timer.take() {
            self.handle.remove(timer_token);
        }

        let output = if let Some(output) = self.space.outputs().find(|o| o.user_data().get::<UdevOutputId>() == Some(&UdevOutputId { device_id: surface.device_id, crtc })) {
            output.clone()
        } else {
            // somehow we got called with an invalid output
            return;
        };

        let Some(frame_duration) = output.current_mode().map(|mode| Duration::from_secs_f64(1_000f64 / mode.refresh as f64)) else {
            return;
        };

        let tp = metadata.as_ref().and_then(|metadata| match metadata.time {
            smithay::backend::drm::DrmEventTime::Monotonic(tp) => tp.is_zero().not().then_some(tp),
            smithay::backend::drm::DrmEventTime::Realtime(_) => None,
        });

        let seq = metadata.as_ref().map(|metadata| metadata.sequence).unwrap_or(0);

        // (A key or a click followed to the display: here it is.)
        crate::state::felt_shown(&mut self.felt, &output);

        let (clock, flags) = if let Some(tp) = tp {
            (tp.into(), wp_presentation_feedback::Kind::Vsync | wp_presentation_feedback::Kind::HwClock | wp_presentation_feedback::Kind::HwCompletion)
        } else {
            (self.clock.now(), wp_presentation_feedback::Kind::Vsync)
        };

        let vblank_remaining_time = surface.last_presentation_time.map(|last_presentation_time| frame_duration.saturating_sub(Time::elapsed(&last_presentation_time, clock)));

        if let Some(vblank_remaining_time) = vblank_remaining_time
            && vblank_remaining_time > frame_duration / 2
        {
            static WARN_ONCE: Once = Once::new();
            WARN_ONCE.call_once(|| warn!("display running faster than expected, throttling vblanks and disabling HwClock"));
            let throttled_time = tp.map(|tp| tp.saturating_add(vblank_remaining_time)).unwrap_or(Duration::ZERO);
            let throttled_metadata = DrmEventMetadata { sequence: seq, time: DrmEventTime::Monotonic(throttled_time) };
            let timer_token = self
                .handle
                .insert_source(Timer::from_duration(vblank_remaining_time), move |_, _, data| {
                    data.frame_finish(dev_id, crtc, &mut Some(throttled_metadata));
                    TimeoutAction::Drop
                })
                .expect("failed to register vblank throttle timer");
            surface.vblank_throttle_timer = Some(timer_token);
            return;
        }
        surface.last_presentation_time = Some(clock);
        // The frame on its way is up: on time, or a vblank late (dropped).
        if let Some(drop) = surface.pacing.presented(clock, frame_duration)
            && crate::frames::capture()
        {
            let held = self.timings.take_slowest().map(|(what, t)| format!("{what} {:.1} ms", t.as_secs_f64() * 1e3)).unwrap_or_else(|| "nothing".into());
            self.timings.watch_quietly();
            warn!(
                target: "frames",
                output = output.name(),
                late_ms = format_args!("{:.1}", drop.late.as_secs_f64() * 1e3),
                drew_ms = format_args!("{:.1}", drop.took.as_secs_f64() * 1e3),
                budget_ms = format_args!("{:.1}", drop.budget.as_secs_f64() * 1e3),
                parts = %drop.parts_text(),
                held = %held,
                "a frame dropped"
            );
        }

        let submit_result = surface.drm_output.frame_submitted().map_err(Into::<SwapBuffersError>::into);

        // What the frame showed of watched windows, told once the rest is
        // done with this display.
        let mut sight = None;
        let error = match submit_result {
            Ok(user_data) => {
                if let Some((mut feedback, drawn)) = user_data.flatten() {
                    feedback.presented(clock, Refresh::fixed(frame_duration), seq as u64, flags);
                    sight = Some(drawn);
                }
                None
            }
            Err(err) => {
                warn!(output = output.name(), crtc = ?crtc, "Error during rendering: {:?}", err);
                // A frame that couldn't be put on a display is reason to
                // doubt it's there: its card looked at again, once in ten
                // seconds however many frames fail (a look is a probe of
                // every connector, on this thread).
                if !matches!(err, SwapBuffersError::AlreadySwapped) && surface.doubted.is_none_or(|at| at.elapsed() > Duration::from_secs(10)) {
                    surface.doubted = Some(Instant::now());
                    let _ = self.handle.insert_source(Timer::from_duration(Duration::from_millis(300)), move |_, _, data| {
                        data.device_changed(dev_id);
                        TimeoutAction::Drop
                    });
                }
                Some(err)
            }
        };

        let schedule_render = || {
            let next_frame_target = clock + frame_duration;

            // What are we trying to solve by introducing a delay here:
            //
            // Basically it is all about latency of client provided buffers.
            // A client driven by frame callbacks will wait for a frame callback
            // to repaint and submit a new buffer. As we send frame callbacks
            // as part of the repaint in the compositor the latency would always
            // be approx. 2 frames. By introducing a delay before we repaint in
            // the compositor we can reduce the latency to approx. 1 frame + the
            // remaining duration from the repaint to the next VBlank.
            //
            // With the delay it is also possible to further reduce latency if
            // the client is driven by presentation feedback. As the presentation
            // feedback is directly sent after a VBlank the client can submit a
            // new buffer during the repaint delay that can hit the very next
            // VBlank, thus reducing the potential latency to below one frame.
            //
            // Choosing a good delay is a topic on its own so we just implement
            // a simple strategy here. We just split the duration between two
            // VBlanks into two steps, one for the client repaint and one for the
            // compositor repaint. Theoretically the repaint in the compositor should
            // be faster so we give the client a bit more time to repaint. On a typical
            // modern system the repaint in the compositor should not take more than 2ms
            // so this should be safe for refresh rates up to at least 120 Hz. For 120 Hz
            // this results in approx. 3.33ms time for repainting in the compositor.
            // A too big delay could result in missing the next VBlank in the compositor.
            //
            // A more complete solution could work on a sliding window analyzing past repaints
            // and do some prediction for the next repaint.
            //
            // (Olo: that is frames.rs. The split is this display's own,
            // from what its last frames cost and whether they made their
            // vblank; 60/40 when its frames are cheap.)
            let repaint_delay = surface.pacing.delay(frame_duration);

            // (A display composed by its own GPU copies nothing: paced as
            // any. One without a GPU of its own gets the primary's frame
            // copied.)
            let timer = if surface.render_node.is_none() {
                // However, if we need to do a copy, that might not be enough.
                // (And without actual comparison to previous frames we cannot really know.)
                // So lets ignore that in those cases to avoid thrashing performance.
                trace!("scheduling repaint timer immediately on {:?}", crtc);
                Timer::immediate()
            } else {
                trace!("scheduling repaint timer with delay {:?} on {:?}", repaint_delay, crtc);
                Timer::from_duration(repaint_delay)
            };

            self.handle
                .insert_source(timer, move |_, _, data| {
                    if let Some(s) = data.backend_data.backends.get_mut(&dev_id).and_then(|b| b.surfaces.get_mut(&crtc)) {
                        s.pacing.expect(next_frame_target);
                    }
                    data.render(dev_id, Some(crtc), next_frame_target);
                    TimeoutAction::Drop
                })
                .expect("failed to schedule frame timer");
        };
        finish_vblank(error, || surface.drm_output.reset_buffers(), schedule_render);
        if let Some(drawn) = sight {
            self.sight_presented(drawn, clock.into());
        }
    }

    // If crtc is `Some()`, render it, else render all crtcs
    fn render(&mut self, node: DrmNode, crtc: Option<crtc::Handle>, frame_target: Time<Monotonic>) {
        let t = Instant::now();
        self.render_inner(node, crtc, frame_target);
        self.timings.phase("look (whole)", t);
    }

    fn render_inner(&mut self, node: DrmNode, crtc: Option<crtc::Handle>, frame_target: Time<Monotonic>) {
        let device_backend = match self.backend_data.backends.get_mut(&node) {
            Some(backend) => backend,
            None => {
                error!("Trying to render on non-existent backend {}", node);
                return;
            }
        };

        if let Some(crtc) = crtc {
            self.render_surface(node, crtc, frame_target);
        } else {
            let crtcs: Vec<_> = device_backend.surfaces.keys().copied().collect();
            for crtc in crtcs {
                self.render_surface(node, crtc, frame_target);
            }
        };
    }

    fn render_surface(&mut self, node: DrmNode, crtc: crtc::Handle, frame_target: Time<Monotonic>) {
        profiling::scope!("render_surface", &format!("{crtc:?}"));
        if self.backend_data.displays_off {
            return;
        }

        let screen = if let Some(output) = self.space.outputs().chain(self.mirrors.iter()).find(|o| o.user_data().get::<UdevOutputId>() == Some(&UdevOutputId { device_id: node, crtc })) {
            output.clone()
        } else {
            // somehow we got called with an invalid output
            return;
        };
        // Switched off by itself (the panel at the bottom of its
        // brightness): nothing is drawn on it. (What mirrors it draws.)
        if self.backend_data.outputs_off.contains(&screen.name()) {
            return;
        }
        // (Something of ours moving: it doesn't rest.)
        let awake = self.keeps_awake();
        // A mirror draws its source's frame, fitted to its own mode.
        let source = crate::render::mirror_source(&screen);
        let fit = source.as_ref().map(|s| crate::render::fit_outputs(&screen, s, &self.space));
        let mirroring = fit.is_some();
        let output = source.unwrap_or(screen);

        let t = Instant::now();
        self.pre_repaint(&output, frame_target);
        self.timings.phase("pre_repaint", t);
        let desktop_color = self.desktop_color(&output);
        let twitcher = self.twitcher_entries();
        let output_geo = self.space.output_geometry(&output).unwrap_or_default();
        let output_size = output_geo.size;
        // The windows whose shares this frame draws (only while one waits).
        let here = if self.captures.pending() { self.capture_windows_on(&output, self.lock.locked()) } else { Vec::new() };
        let desk = if self.captures.workspace_pending() { self.capture_desk(&output) } else { Default::default() };
        // What this frame shows of the windows programs watch (nothing
        // while none does; a mirror's frames don't count).
        let sight = if mirroring { Default::default() } else { self.sight_drawn(&output) };

        let device = if let Some(device) = self.backend_data.backends.get_mut(&node) {
            device
        } else {
            return;
        };

        let surface = if let Some(surface) = device.surfaces.get_mut(&crtc) {
            surface
        } else {
            return;
        };
        // Looking now: a look due later isn't wanted.
        let now = Instant::now();
        if let Some(t) = surface.retest.take() {
            cancel_look(&self.handle, t, now);
        }
        surface.last_look = Some(now);
        // (Resting till now, and not woken: its every-so-often look.)
        let was_asleep = std::mem::replace(&mut surface.asleep, false);
        let mut resting = false;

        let start = Instant::now();

        // Each display is composed by the GPU wired to it (a hybrid laptop:
        // the built-in panel and USB-C ports by Intel's, the HDMI port by
        // NVIDIA's): no display's frame crosses between GPUs. Only a device
        // that can't render (a USB display adapter) has its frames composed
        // on the primary GPU and copied over. A window's buffer from
        // another GPU is copied to this one as it's imported
        // (`single_renderer` has the others; HACKING, "A window drawn by
        // one GPU, shown by another").
        let primary_gpu = self.backend_data.primary_gpu;
        let mut renderer = match surface.render_node {
            Some(own) => self.backend_data.gpus.single_renderer(&own),
            None => self.backend_data.gpus.single_renderer(&primary_gpu),
        }
        .unwrap();

        let locked = self.lock.locked();
        let shots_from = std::time::Instant::now();
        let mut shots = 0;
        for shot in self.ipc.shots_for(&output) {
            shots += 1;
            let overlays = if locked { crate::lock::elements(&self.lock, &mut renderer, &output) } else { Vec::new() };
            crate::screenshot::take::<_, smithay::backend::renderer::gles::GlesTexture>(
                &mut self.ipc,
                shot,
                &mut renderer,
                &output,
                &self.space,
                overlays,
                self.overview.as_ref(),
                desktop_color,
                locked,
                (self.pointer.current_location(), crate::cursor::pictured(&crate::saver::shown_cursor(&self.saver, &self.cursor_status))),
            );
        }
        if shots > 0 {
            self.timings.phase("screenshot", shots_from);
        }
        crate::render::let_go_of_kept_target();
        // Frames programs asked for (screen sharing).
        self.captures.finish();
        let on_output = |id| here.contains(&id);
        if self.captures.pending() && self.captures.wanted(&output, &on_output) {
            let pointer = (self.pointer.current_location(), crate::saver::shown_cursor(&self.saver, &self.cursor_status));
            let now = self.clock.now().into();
            let (space, overview, lock) = (&self.space, self.overview.as_ref(), &self.lock);
            let parked = self.parked.0.borrow();
            self.captures.take(&mut renderer, &output, now, on_output, |renderer, what, cursor| {
                // (Locked, a workspace's picture is the display's: the lock.)
                let overlays = if locked && !matches!(what, crate::capture::Target::Window(_)) { crate::lock::elements(lock, renderer, &output) } else { Vec::new() };
                crate::capture::picture(renderer, &output, space, &parked, &desk, what, locked, || (overlays, overview, desktop_color, cursor.then_some((pointer.0, &pointer.1))))
            });
        }
        // The cursor, apart, for those following it.
        if self.captures.has_cursors()
            && let Some(area) = self.space.output_geometry(&output)
        {
            let status = crate::saver::shown_cursor(&self.saver, &self.cursor_status);
            let now = self.clock.now().into();
            self.captures.cursors(&mut renderer, &output, area.to_f64(), now, self.pointer.current_location(), &status);
        }
        let overlays: Vec<CustomRenderElements<_>> = if locked {
            // (Never the veil over the lock screen, nor after it.)
            self.veil = None;
            crate::lock::elements(&self.lock, &mut renderer, &output)
        } else {
            let scale = output.current_scale().fractional_scale();
            let mut overlays: Vec<CustomRenderElements<_>> = self.hints.elements(&mut renderer, output_geo, scale).into_iter().map(CustomRenderElements::Overlay).collect();
            overlays.extend(twitcher.into_iter().flat_map(|shown| self.twitcher.elements(&mut renderer, &shown, &output.name(), output_size, scale)).map(CustomRenderElements::Overlay));
            overlays.extend(crate::private::shared_rings(&output, &self.space, &self.shared_windows).into_iter().map(CustomRenderElements::Warm));
            // "Upgrading Olo", in front of all, while a restart's windows
            // come back.
            let (displays, back) = (self.space.outputs().filter(|o| o.current_mode().is_some()).count(), self.space.elements().count());
            let shell = crate::veil::shell_up(&self.space);
            let (veiled, again) = crate::veil::frame(&mut self.veil, false, displays, back, shell, &mut renderer, &output);
            overlays.splice(0..0, veiled);
            if again {
                let _ = self.handle.insert_source(smithay::reexports::calloop::timer::Timer::immediate(), |_, _, state| {
                    state.backend_data.wake(None);
                    smithay::reexports::calloop::timer::TimeoutAction::Drop
                });
            }
            overlays
        };

        // The built-in cursor this pointer shows, at this screen's scale.
        let pointer_scale = output.current_scale().fractional_scale();
        let icon = crate::cursor::named(&self.cursor_status).unwrap_or(smithay::input::pointer::CursorIcon::Default);
        let pointer_image = crate::cursor::buffer(icon, pointer_scale);

        // The pointer drawn where it will be at this frame's vblank
        // (`cursor::Track`), kept on this display.
        let pointer_drawn = {
            let now = self.pointer.current_location();
            let ahead = self.pointer_track.at(Duration::from(frame_target), now);
            if output_geo.to_f64().contains(now) {
                let g = output_geo.to_f64();
                let drawn = Point::from((ahead.x.clamp(g.loc.x, g.loc.x + g.size.w - 1.0), ahead.y.clamp(g.loc.y, g.loc.y + g.size.h - 1.0)));
                let (age, interval) = self.pointer_track.last().map_or((0, 0), |(t1, dt)| (Duration::from(frame_target).as_micros() as i64 - t1.as_micros() as i64, dt.as_micros() as u64));
                surface.pacing.pointer_drawn(olo_protocol::PointerFrame {
                    vblank_us: Duration::from(frame_target).as_micros() as u64,
                    real: (now.x, now.y),
                    drawn: (drawn.x, drawn.y),
                    report_age_us: age,
                    report_interval_us: interval,
                });
                drawn
            } else {
                now
            }
        };
        let result = render_surface(
            surface,
            &mut renderer,
            &self.space,
            &output,
            pointer_drawn,
            &pointer_image,
            &mut self.backend_data.pointer_element,
            &self.dnd_icon,
            &mut self.cursor_status,
            // (Hidden while a finger is the pointer, too.)
            self.saver.running() || self.touch_hides_pointer,
            self.overview.as_ref(),
            desktop_color,
            overlays,
            locked,
            fit,
            sight,
        );
        let took = start.elapsed();
        self.timings.frame(&output.name(), took);
        // (A key or a click followed to the display: its program's
        // drawing went into this frame, if it shows here.)
        if matches!(&result, Ok((true, ..))) {
            crate::state::felt_framed(&mut self.felt, &self.space, &output);
        }
        if let Some(checks) = &self.backend_data.dmabuf_checks {
            checks.frame_done();
        }
        let parts = crate::render::take_parts();
        for (name, d) in &parts {
            self.timings.add(name, *d);
        }
        let reschedule = match result {
            Ok((has_rendered, states, cursor_on_plane)) => {
                surface.pacing.drawn(took, &parts, has_rendered);
                // What went to a plane of its own and what had to be
                // drawn, and why (Activity Monitor ▸ Displays).
                let scanout = crate::frames::scanout_summary(&states);
                if scanout != surface.pacing.scanout {
                    if crate::frames::capture() {
                        info!(target: "frames", output = output.name(), scanout = %scanout, "scan-out changed");
                    }
                    surface.pacing.scanout = scanout;
                }
                // Where the pointer's plane is, for the input thread to move
                // it from while the loop is held: a display's own cursor
                // plane, with the pointer where this frame drew it; none
                // while a mirror shows this display (its cursor wouldn't
                // follow) or only the loop may move the pointer.
                if let Some(thread) = &self.backend_data.input_thread {
                    let movable = cursor_on_plane && surface.real_cursor_plane && !surface.planes_refused && !mirroring && self.mirrors.is_empty();
                    let place = movable.then(|| surface.drm_output.with_compositor(|c| c.cursor_plane())).flatten();
                    let held = self.pointer_constrained || self.touch_hides_pointer || self.dnd_icon.is_some();
                    let mut view = thread.view.lock().unwrap_or_else(|e| e.into_inner());
                    match place {
                        Some((_, dst)) if !held => {
                            let place = crate::input_thread::Place {
                                output: output_geo,
                                scale: output.current_scale().fractional_scale(),
                                transform: output.current_transform(),
                                dst: dst.loc,
                                at: pointer_drawn,
                            };
                            view.plane = Some(crate::input_thread::Plane { fd: device.drm_output_manager.device().device_fd().clone(), crtc, place });
                        }
                        _ => {
                            if held || view.plane.as_ref().is_some_and(|p| p.crtc == crtc) {
                                view.plane = None;
                            }
                        }
                    }
                }
                if cursor_on_plane != surface.pacing.cursor_plane {
                    surface.pacing.cursor_plane = cursor_on_plane;
                    static FIRST: Once = Once::new();
                    if cursor_on_plane && !FIRST.is_completed() {
                        FIRST.call_once(|| info!(output = output.name(), "the pointer is on a plane of the display's own: moving it draws nothing"));
                    } else {
                        debug!(output = output.name(), on_plane = cursor_on_plane, "the pointer's plane");
                    }
                }
                let dmabuf_feedback = surface.dmabuf_feedback.clone();
                // (A resting look that found only the keep-warm pixel
                // changed rests on.)
                let new = has_rendered && !(was_asleep && crate::render::warm_changed(&output)) || crate::wallpaper::coming(&output) || awake;
                surface.idle_frames = if new { 0 } else { surface.idle_frames.saturating_add(1) };
                resting = surface.idle_frames >= crate::render::IDLE_FRAMES && crate::render::rests(true);
                if new && was_asleep {
                    // Something changed without waking it (worth a wake).
                    debug!(output = output.name(), "a resting display found something new at its look");
                }
                let t = Instant::now();
                self.post_repaint(&output, dmabuf_feedback, &states);
                self.timings.phase("post_repaint", t);
                !has_rendered
            }
            Err(err) => {
                warn!("Error during rendering: {:#?}", err);
                match err {
                    SwapBuffersError::AlreadySwapped => false,
                    // Nothing was queued, so no VBlank will come to drive the
                    // next frame: try again in a frame, from scratch. A flip
                    // refused with EBUSY (the previous master's last flip, or
                    // our own modeset, still in flight) would otherwise leave
                    // the screen black for good.
                    SwapBuffersError::TemporaryFailure(_) => {
                        surface.drm_output.reset_buffers();
                        true
                    }
                    SwapBuffersError::ContextLost(err) => match err.downcast_ref::<DrmError>() {
                        // The driver refused the commit (EINVAL from
                        // apple-drm for a plane off the screen): not the
                        // end of the loop. Start the surface over and
                        // draw again; whoever watches loses a frame, not
                        // the desktop.
                        Some(DrmError::Access(_)) => {
                            if surface.planes_refused {
                                warn!(output = output.name(), "the display refused the frame's commit again, with nothing on a plane; drawing it again from scratch");
                            } else {
                                warn!(output = output.name(), "the display refused the frame's commit: from now on everything on it is drawn into the frame, the pointer too");
                                surface.planes_refused = true;
                            }
                            surface.drm_output.reset_buffers();
                            true
                        }
                        Some(DrmError::TestFailed(_)) => {
                            // reset the complete state, disabling all connectors and planes in case we hit a test failed
                            // most likely we hit this after a tty switch when a foreign master changed CRTC <-> connector bindings
                            // and we run in a mismatch
                            device.drm_output_manager.device_mut().reset_state().expect("failed to reset drm device");
                            true
                        }
                        _ => panic!("Rendering loop lost: {err}"),
                    },
                }
            }
        };

        if reschedule {
            let output_refresh = match output.current_mode() {
                Some(mode) => mode.refresh,
                None => return,
            };

            // If reschedule is true we either hit a temporary failure or more likely rendering
            // did not cause any damage on the output. In this case we just re-schedule a repaint
            // after approx. one frame to re-test for damage; after `IDLE_FRAMES` of
            // nothing new, it rests: until `rest_for`, or when woken.
            let (next_frame_target, reschedule_timeout) = if resting {
                let rest = crate::render::rest_for();
                (frame_target + rest, rest)
            } else {
                let next = frame_target + Duration::from_micros(1_000_000_000 / output_refresh as u64);
                (next, Duration::from(next).saturating_sub(self.clock.now().into()))
            };
            trace!("reschedule repaint timer with delay {:?} on {:?}", reschedule_timeout, crtc,);
            let token = schedule_look(&self.handle, node, crtc, Timer::from_duration(reschedule_timeout), Some(next_frame_target));
            if let Some(s) = self.backend_data.backends.get_mut(&node).and_then(|b| b.surfaces.get_mut(&crtc)) {
                s.retest = token;
                s.asleep = resting;
            }
        } else {
            let elapsed = start.elapsed();
            tracing::trace!(?elapsed, "rendered surface");
        }

        profiling::finish_frame!();
    }
}

#[allow(clippy::too_many_arguments)]
#[profiling::function]
fn render_surface<'a>(
    surface: &'a mut SurfaceData,
    renderer: &mut UdevRenderer<'a>,
    space: &Space<WindowElement>,
    output: &Output,
    pointer_location: Point<f64, Logical>,
    pointer_image: &(MemoryRenderBuffer, std::sync::Arc<crate::cursor::Image>),
    pointer_element: &mut PointerElement,
    dnd_icon: &Option<DndIcon>,
    cursor_status: &mut CursorImageStatus,
    // While the screen saver runs (`saver::shown_cursor`).
    pointer_hidden: bool,
    overview: Option<&crate::overview::Overview>,
    desktop_color: smithay::backend::renderer::Color32F,
    overlays: Vec<CustomRenderElements<UdevRenderer<'a>>>,
    locked: bool,
    fit: Option<crate::render::Fit>,
    // What the frame shows of watched windows, kept with it until it is
    // presented.
    mut sight: crate::surface_sight::Drawn,
    // (Drawn anything, each element's state, the pointer went on the
    // cursor plane.)
) -> Result<(bool, RenderElementStates, bool), SwapBuffersError> {
    let output_geometry = space.output_geometry(output).unwrap();
    let scale = Scale::from(output.current_scale().fractional_scale());

    let mut custom_elements: Vec<CustomRenderElements<_>> = Vec::new();

    if output_geometry.to_f64().contains(pointer_location) {
        let cursor_pos = pointer_location - output_geometry.loc.to_f64();

        // set cursor
        pointer_element.set_buffer(pointer_image.0.clone(), &pointer_image.1);

        // draw the cursor as relevant
        {
            // reset the cursor if the surface is no longer alive
            let mut reset = false;
            if let CursorImageStatus::Surface(ref surface) = *cursor_status {
                reset = !surface.alive();
            }
            if reset {
                *cursor_status = CursorImageStatus::default_named();
            }

            pointer_element.set_status(if pointer_hidden { CursorImageStatus::Hidden } else { cursor_status.clone() });
        }

        let hotspot = crate::cursor::hotspot(cursor_status, scale.x, Some(&pointer_image.1));
        custom_elements.extend(pointer_element.render_elements(renderer, (cursor_pos.to_physical(scale) - hotspot).to_i32_round(), scale, 1.0));

        // draw the dnd icon if applicable
        {
            if let Some(icon) = dnd_icon.as_ref() {
                let dnd_icon_pos = (cursor_pos + icon.offset.to_f64()).to_physical(scale).to_i32_round();
                if icon.surface.alive() {
                    custom_elements.extend(AsRenderElements::<UdevRenderer<'a>>::render_elements(&SurfaceTree::from_surface(&icon.surface), renderer, dnd_icon_pos, scale, 1.0));
                }
            }
        }
    }

    // Twitcher (or the lock screen) sits under the pointer, over everything else.
    custom_elements.extend(overlays);

    #[cfg(feature = "debug")]
    if let Some(element) = surface.fps_element.as_mut() {
        element.update_fps(surface.fps.avg().round() as u32);
        surface.fps.tick();
        custom_elements.push(CustomRenderElements::Fps(element.clone()));
    }

    let t = Instant::now();
    let (elements, clear_color) = output_elements(output, space, custom_elements, renderer, overview, desktop_color, locked);
    let elements = crate::render::frame(elements, fit);
    crate::render::part("gather (all)", t);
    let t = Instant::now();

    let frame_mode = if surface.disable_direct_scanout || surface.planes_refused { FrameFlags::empty() } else { FrameFlags::DEFAULT };
    let failed = |err| match err {
        smithay::backend::drm::compositor::RenderFrameError::PrepareFrame(err) => SwapBuffersError::from(err),
        smithay::backend::drm::compositor::RenderFrameError::RenderFrame(OutputDamageTrackerError::Rendering(err)) => SwapBuffersError::from(err),
        _ => unreachable!(),
    };
    // How its colours are drawn (`color`): plain; converted into a wide
    // display's gamut (clients' buffers not straight to a plane then, as
    // they'd show unconverted; the pointer, grey and black, still may);
    // or composed for HDR and encoded into its signal.
    // (The screen's own: a mirror draws its source's picture in its own
    // colours.)
    let drawing = crate::color::drawing(&surface.output);
    if !matches!(drawing, crate::color::Drawing::Hdr { .. }) {
        surface.hdr = None;
    }
    // The pointer on the cursor plane is scanned out as its pixels are,
    // never through the renderer: copied into the display's colours
    // (its PQ signal in HDR, its gamut when converted).
    let cursor_color = match drawing {
        crate::color::Drawing::Plain => None,
        crate::color::Drawing::Sdr(target) => Some(target),
        crate::color::Drawing::Hdr { signal, .. } => Some(signal),
    };
    if surface.cursor_color != Some(cursor_color) {
        surface.cursor_color = Some(cursor_color);
        surface.drm_output.with_compositor(|c| c.set_cursor_pixels(cursor_color.map(crate::color::cursor_pixels)));
    }
    let (rendered, states, cursor_on_plane) = match drawing {
        crate::color::Drawing::Plain | crate::color::Drawing::Sdr(_) => {
            let (target, mode) = match drawing {
                crate::color::Drawing::Sdr(t) => (Some(t), frame_mode & FrameFlags::ALLOW_CURSOR_PLANE_SCANOUT),
                _ => (None, frame_mode),
            };
            AsMut::<GlesRenderer>::as_mut(renderer).set_color_target(target);
            let r = surface.drm_output.render_frame(renderer, &elements, clear_color, mode);
            AsMut::<GlesRenderer>::as_mut(renderer).set_color_target(None);
            r.map(|render_frame_result| {
                #[cfg(feature = "renderer_sync")]
                if let PrimaryPlaneElement::Swapchain(element) = render_frame_result.primary_element {
                    element.sync.wait();
                }
                crate::render::frame_done(!render_frame_result.is_empty);
                crate::render::part("drm render_frame", t);
                (!render_frame_result.is_empty, render_frame_result.states, render_frame_result.cursor_element.is_some())
            })
            .map_err(failed)?
        }
        crate::color::Drawing::Hdr { blend, signal } => {
            let mode = surface.output.current_mode().map(|m| m.size).unwrap_or_default();
            let size = surface.output.current_transform().transform_size(mode);
            if surface.hdr.as_ref().is_none_or(|h| h.size() != size) {
                let texture: smithay::backend::renderer::gles::GlesTexture =
                    smithay::backend::renderer::Offscreen::<smithay::backend::renderer::gles::GlesTexture>::create_buffer(renderer, Fourcc::Abgr16161616f, (size.w, size.h).into())
                        .map_err(|e| SwapBuffersError::TemporaryFailure(Box::new(e)))?;
                surface.hdr = Some(crate::color::HdrFrame::new(texture, size, scale.x));
                surface.drm_output.reset_buffers();
            }
            let hdr = surface.hdr.as_mut().expect("made above");
            // The pointer isn't composed: it goes to the display with the
            // encoded frame, onto its cursor plane (its pixels encoded into
            // the signal as they're copied there: `cursor_pixels`), so
            // moving it draws nothing; where the plane can't hold it (a
            // client's cursor), drawn over the frame, encoded as it's
            // drawn. (It's in front already, but for the keep-warm pixel.
            // A mirror's frame composes its source's pointer with the
            // rest.)
            let (pointer, rest): (Vec<_>, Vec<_>) =
                elements.into_iter().partition(|e| matches!(e, crate::render::FrameElements::Normal(OutputRenderElements::Custom(CustomRenderElements::Pointer(_)))));
            // Composed into the blending buffer (what changed)...
            AsMut::<GlesRenderer>::as_mut(renderer).set_color_target(Some(blend));
            let composed = match smithay::backend::renderer::Bind::bind(renderer, &mut hdr.texture) {
                Ok(mut fb) => hdr.tracker.render_output(renderer, &mut fb, 1, &rest, clear_color).map(|r| (r.damage.cloned(), r.states)).map_err(|e| SwapBuffersError::TemporaryFailure(Box::new(e))),
                Err(e) => Err(SwapBuffersError::TemporaryFailure(Box::new(e))),
            };
            let (damage, mut states) = match composed {
                Ok(c) => c,
                Err(e) => {
                    AsMut::<GlesRenderer>::as_mut(renderer).set_color_target(None);
                    return Err(e);
                }
            };
            hdr.drawn(damage.as_ref());
            // ...and that encoded into the display's signal, the pointer
            // over it.
            AsMut::<GlesRenderer>::as_mut(renderer).set_color_target(Some(signal));
            let signal_elements: Vec<HdrSignalElements<'_>> = pointer.into_iter().map(HdrSignalElements::Pointer).chain([HdrSignalElements::Hdr(hdr.element())]).collect();
            let r = surface.drm_output.render_frame(renderer, &signal_elements, smithay::backend::renderer::Color32F::BLACK, frame_mode & FrameFlags::ALLOW_CURSOR_PLANE_SCANOUT);
            AsMut::<GlesRenderer>::as_mut(renderer).set_color_target(None);
            let r = r.map_err(failed)?;
            crate::render::frame_done(!r.is_empty);
            crate::render::part("drm render_frame", t);
            // (The pointer's state with the rest's: a client's cursor
            // surface is told where it showed.)
            states.states.extend(r.states.states);
            (!r.is_empty, states, r.cursor_element.is_some())
        }
    };

    // Only from a frame that was drawn. One with nothing new (an idle
    // screen, every frame) reports nothing as presented, and every window
    // on the screen would lose it as its primary output: Smithay then
    // sends their frame callbacks once a second, and an idle window of
    // Olo's (which scrolls in its frames) barely scrolled when the wheel
    // or the touchpad turned over it, until something on that screen drew
    // (a click). Nothing on screen changed, so what showed where stands.
    if rendered {
        update_primary_scanout_output(space, output, dnd_icon, cursor_status, &states);
    }

    if rendered {
        let output_presentation_feedback = take_presentation_feedback(output, space, &states);
        // (A watched window counts as seen only where this frame drew it:
        // the states of the path taken, HDR's composition's with them.)
        sight.confirm(&states);
        surface.drm_output.queue_frame(Some((output_presentation_feedback, sight))).map_err(Into::<SwapBuffersError>::into)?;
    }

    Ok((rendered, states, cursor_on_plane))
}

smithay::backend::renderer::element::render_elements! {
    /// An HDR display's frame as it goes to the display: the pointer
    /// (onto its cursor plane, else drawn over), then HDR's blending
    /// buffer encoded into the signal.
    HdrSignalElements<='a, UdevRenderer<'a>>;
    Pointer=crate::render::FrameElements<UdevRenderer<'a>, WindowRenderElement<UdevRenderer<'a>>>,
    Hdr=crate::color::HdrElement,
}

// HDR's blending buffer drawn into a display's signal, by the GLES
// frame under the multi-GPU one.
impl<'a> smithay::backend::renderer::element::RenderElement<UdevRenderer<'a>> for crate::color::HdrElement {
    fn draw(
        &self,
        frame: &mut <UdevRenderer<'a> as smithay::backend::renderer::RendererSuper>::Frame<'_, '_>,
        src: smithay::utils::Rectangle<f64, smithay::utils::Buffer>,
        dst: smithay::utils::Rectangle<i32, smithay::utils::Physical>,
        damage: &[smithay::utils::Rectangle<i32, smithay::utils::Physical>],
        opaque_regions: &[smithay::utils::Rectangle<i32, smithay::utils::Physical>],
        _cache: Option<&smithay::utils::user_data::UserDataMap>,
    ) -> Result<(), <UdevRenderer<'a> as smithay::backend::renderer::RendererSuper>::Error> {
        self.draw_gles(frame.as_mut(), src, dst, damage, opaque_regions).map_err(smithay::backend::renderer::multigpu::Error::Render)
    }
}

#[cfg(test)]
mod tests {

    /// A display's mode is kept at a restart (`OLO_KEEP_MODES`) when the
    /// CRTC shows its timings, whatever the kernel's type bits and name
    /// say (a CRTC's mode and its connector's list differ in those).
    #[test]
    fn modes_kept_by_their_timings() {
        use smithay::reexports::drm::control::Mode;
        let raw = |clock: u32, name: &[u8], kind: u32| {
            let mut m: drm_ffi::drm_mode_modeinfo = unsafe { std::mem::zeroed() };
            (m.clock, m.hdisplay, m.hsync_start, m.hsync_end, m.htotal) = (clock, 5120, 5168, 5200, 5280);
            (m.vdisplay, m.vsync_start, m.vsync_end, m.vtotal, m.vrefresh) = (2880, 2883, 2888, 2962, 60);
            m.type_ = kind;
            for (k, b) in name.iter().enumerate() {
                m.name[k] = *b as _;
            }
            Mode::from(m)
        };
        let crtc = raw(938250, b"", 0);
        let listed = raw(938250, b"5120x2880", 0x48);
        assert!(crtc != listed, "the kernel's own equality tells them apart");
        assert!(smithay::backend::drm::same_timings(&crtc, &listed));
        assert!(!smithay::backend::drm::same_timings(&crtc, &raw(938000, b"5120x2880", 0x48)));
    }

    #[test]
    fn mouse_dpi_reads_the_default() {
        assert_eq!(super::mouse_dpi("800@1000"), Some(800));
        assert_eq!(super::mouse_dpi("400 *800 1600@1000"), Some(800));
        assert_eq!(super::mouse_dpi("1600"), Some(1600));
        assert_eq!(super::mouse_dpi(""), None);
    }

    /// Mirrors `LibSeatSessionNotifier`'s two-stage `EventSource`: a
    /// level-triggered fd whose read pushes into a `calloop::channel::Channel`,
    /// which updates the shared `active` flag and calls the session callback.
    struct FakeSeatNotifier {
        read_fd: std::os::fd::OwnedFd,
        tx: smithay::reexports::calloop::channel::Sender<super::SessionEvent>,
        rx: smithay::reexports::calloop::channel::Channel<super::SessionEvent>,
        active: std::sync::Arc<std::sync::atomic::AtomicBool>,
        token: Option<smithay::reexports::calloop::Token>,
    }

    impl FakeSeatNotifier {
        fn inactive() -> (Self, std::os::unix::net::UnixStream, std::sync::Arc<std::sync::atomic::AtomicBool>) {
            let (reader, writer) = std::os::unix::net::UnixStream::pair().unwrap();
            reader.set_nonblocking(true).unwrap();
            writer.set_nonblocking(true).unwrap();
            let (tx, rx) = smithay::reexports::calloop::channel::channel();
            let active = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
            let notifier = Self { read_fd: std::os::fd::OwnedFd::from(reader), tx, rx, active: active.clone(), token: None };
            (notifier, writer, active)
        }
    }

    impl smithay::reexports::calloop::EventSource for FakeSeatNotifier {
        type Event = super::SessionEvent;
        type Metadata = ();
        type Ret = ();
        type Error = std::io::Error;

        fn process_events<F>(
            &mut self,
            readiness: smithay::reexports::calloop::Readiness,
            token: smithay::reexports::calloop::Token,
            mut callback: F,
        ) -> std::io::Result<smithay::reexports::calloop::PostAction>
        where
            F: FnMut(Self::Event, &mut Self::Metadata) -> Self::Ret,
        {
            use std::os::fd::AsFd as _;
            if Some(token) == self.token {
                let mut byte = [0u8; 1];
                match smithay::reexports::rustix::io::read(self.read_fd.as_fd(), &mut byte) {
                    Ok(1) => match byte[0] {
                        b'A' => {
                            let _ = self.tx.send(super::SessionEvent::ActivateSession);
                        }
                        b'P' => {
                            let _ = self.tx.send(super::SessionEvent::PauseSession);
                        }
                        other => panic!("unexpected fake seat byte: {other}"),
                    },
                    Ok(_) => {}
                    Err(e) if e == smithay::reexports::rustix::io::Errno::AGAIN => {}
                    Err(e) => return Err(e.into()),
                }
            }
            let active = &self.active;
            self.rx
                .process_events(readiness, token, |event, _| {
                    if let smithay::reexports::calloop::channel::Event::Msg(ev) = event {
                        match ev {
                            super::SessionEvent::ActivateSession => {
                                active.store(true, std::sync::atomic::Ordering::SeqCst);
                                callback(super::SessionEvent::ActivateSession, &mut ());
                            }
                            super::SessionEvent::PauseSession => {
                                active.store(false, std::sync::atomic::Ordering::SeqCst);
                                callback(super::SessionEvent::PauseSession, &mut ());
                            }
                        }
                    }
                })
                .map_err(|e| std::io::Error::other(e.to_string()))
        }

        fn register(&mut self, poll: &mut smithay::reexports::calloop::Poll, factory: &mut smithay::reexports::calloop::TokenFactory) -> smithay::reexports::calloop::Result<()> {
            use std::os::fd::AsFd as _;
            self.rx.register(poll, factory)?;
            let token = factory.token();
            self.token = Some(token);
            unsafe { poll.register(self.read_fd.as_fd(), smithay::reexports::calloop::Interest::READ, smithay::reexports::calloop::Mode::Level, token) }
        }

        fn reregister(&mut self, poll: &mut smithay::reexports::calloop::Poll, factory: &mut smithay::reexports::calloop::TokenFactory) -> smithay::reexports::calloop::Result<()> {
            use std::os::fd::AsFd as _;
            self.rx.reregister(poll, factory)?;
            let token = factory.token();
            self.token = Some(token);
            poll.reregister(self.read_fd.as_fd(), smithay::reexports::calloop::Interest::READ, smithay::reexports::calloop::Mode::Level, token)
        }

        fn unregister(&mut self, poll: &mut smithay::reexports::calloop::Poll) -> smithay::reexports::calloop::Result<()> {
            use std::os::fd::AsFd as _;
            self.rx.unregister(poll)?;
            self.token = None;
            poll.unregister(self.read_fd.as_fd())
        }
    }

    struct DmabufTestServer {
        display_handle: super::DisplayHandle,
        dmabuf_state: Option<(super::DmabufState, super::DmabufGlobal)>,
    }

    impl smithay::wayland::buffer::BufferHandler for DmabufTestServer {
        fn buffer_destroyed(&mut self, _buffer: &smithay::reexports::wayland_server::protocol::wl_buffer::WlBuffer) {}
    }

    impl super::DmabufHandler for DmabufTestServer {
        fn dmabuf_state(&mut self) -> &mut super::DmabufState {
            &mut self.dmabuf_state.as_mut().unwrap().0
        }
        fn dmabuf_imported(&mut self, _global: &super::DmabufGlobal, _dmabuf: super::Dmabuf, notifier: super::ImportNotifier) {
            notifier.failed();
        }
    }

    smithay::delegate_dispatch2!(DmabufTestServer);

    struct DmabufTestClient {
        dmabuf_global: Option<(u32, u32)>,
        dmabuf_seen_before_sync: bool,
        sync_done: bool,
    }

    impl wayland_client::Dispatch<wayland_client::protocol::wl_registry::WlRegistry, ()> for DmabufTestClient {
        fn event(
            state: &mut Self,
            _proxy: &wayland_client::protocol::wl_registry::WlRegistry,
            event: wayland_client::protocol::wl_registry::Event,
            _: &(),
            _: &wayland_client::Connection,
            _: &wayland_client::QueueHandle<Self>,
        ) {
            if let wayland_client::protocol::wl_registry::Event::Global { name, interface, version } = event
                && interface == "zwp_linux_dmabuf_v1"
            {
                state.dmabuf_global = Some((name, version));
                if !state.sync_done {
                    state.dmabuf_seen_before_sync = true;
                }
            }
        }
    }

    impl wayland_client::Dispatch<wayland_client::protocol::wl_callback::WlCallback, ()> for DmabufTestClient {
        fn event(
            state: &mut Self,
            _proxy: &wayland_client::protocol::wl_callback::WlCallback,
            event: wayland_client::protocol::wl_callback::Event,
            _: &(),
            _: &wayland_client::Connection,
            _: &wayland_client::QueueHandle<Self>,
        ) {
            if matches!(event, wayland_client::protocol::wl_callback::Event::Done { .. }) {
                state.sync_done = true;
            }
        }
    }

    impl wayland_client::Dispatch<wayland_protocols::wp::linux_dmabuf::zv1::client::zwp_linux_dmabuf_v1::ZwpLinuxDmabufV1, ()> for DmabufTestClient {
        fn event(
            _state: &mut Self,
            _proxy: &wayland_protocols::wp::linux_dmabuf::zv1::client::zwp_linux_dmabuf_v1::ZwpLinuxDmabufV1,
            _event: wayland_protocols::wp::linux_dmabuf::zv1::client::zwp_linux_dmabuf_v1::Event,
            _: &(),
            _: &wayland_client::Connection,
            _: &wayland_client::QueueHandle<Self>,
        ) {
        }
    }

    /// A Wayland client connecting while the compositor waits for seat
    /// activation must see `zwp_linux_dmabuf_v1` during its initial
    /// registry roundtrip (just as Olo's kit binds it once in `Globals::new`).
    /// Waiting on the main event loop after registering the Wayland socket
    /// dispatches `get_registry` + `sync` before DRM creates the global,
    /// causing the client's initial roundtrip to finish without dmabuf.
    #[test]
    fn client_connecting_during_seat_wait_binds_linux_dmabuf() {
        use smithay::reexports::calloop::{Interest, Mode, PostAction, generic::Generic};
        use std::{
            io::Write as _,
            os::unix::net::{UnixListener, UnixStream},
        };

        let sock_path = std::env::temp_dir().join(format!("olo-udev-seat-dmabuf-{}.sock", std::process::id()));
        let _ = std::fs::remove_file(&sock_path);
        let listener = UnixListener::bind(&sock_path).unwrap();
        listener.set_nonblocking(true).unwrap();

        // Client connects before activation and queues get_registry + sync.
        let client_stream = UnixStream::connect(&sock_path).unwrap();
        let conn = wayland_client::Connection::from_socket(client_stream).unwrap();
        let mut queue = conn.new_event_queue::<DmabufTestClient>();
        let qh = queue.handle();
        let registry = conn.display().get_registry(&qh, ());
        let _sync = conn.display().sync(&qh, ());
        conn.flush().unwrap();

        let (notifier, mut seat_writer, active) = FakeSeatNotifier::inactive();
        // Pause then Activate so the activation wait must run multiple dispatches.
        seat_writer.write_all(b"PA").unwrap();

        let mut event_loop: super::EventLoop<'static, DmabufTestServer> = super::EventLoop::try_new().unwrap();
        let active_check = active.clone();
        let mut server = match super::start_after_seat_activation(
            &mut event_loop,
            notifier,
            move || active_check.load(std::sync::atomic::Ordering::SeqCst),
            super::Duration::from_secs(10),
            |event_loop| -> Result<DmabufTestServer, ()> {
                let display: super::Display<DmabufTestServer> = super::Display::new().unwrap();
                let display_handle = display.handle();
                event_loop
                    .handle()
                    .insert_source(Generic::new(listener, Interest::READ, Mode::Level), |_, listener, state: &mut DmabufTestServer| {
                        loop {
                            match listener.accept() {
                                Ok((stream, _)) => {
                                    state.display_handle.insert_client(stream, std::sync::Arc::new(crate::state::ClientState::default())).unwrap();
                                }
                                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => break,
                                Err(e) => return Err(e),
                            }
                        }
                        Ok(PostAction::Continue)
                    })
                    .unwrap();
                event_loop
                    .handle()
                    .insert_source(Generic::new(display, Interest::READ, Mode::Level), |_, display, state: &mut DmabufTestServer| {
                        unsafe {
                            display.get_mut().dispatch_clients(state).unwrap();
                        }
                        Ok(PostAction::Continue)
                    })
                    .unwrap();
                Ok(DmabufTestServer { display_handle, dmabuf_state: None })
            },
            |_, &mut (), _| {},
            |state| {
                let feedback = super::DmabufFeedbackBuilder::new(0, vec![]).build().unwrap();
                let mut dmabuf_state = super::DmabufState::new();
                let global = dmabuf_state.create_global_with_default_feedback::<DmabufTestServer>(&state.display_handle, &feedback);
                state.dmabuf_state = Some((dmabuf_state, global));
                Ok(())
            },
        ) {
            Ok(server) => server,
            Err(_) => panic!("seat activation startup failed"),
        };

        // Main loop runs once startup finished: accept client, dispatch registry + sync, flush.
        for _ in 0..4 {
            event_loop.dispatch(Some(super::Duration::ZERO), &mut server).unwrap();
            server.display_handle.flush_clients().unwrap();
        }

        let mut client_state = DmabufTestClient { dmabuf_global: None, dmabuf_seen_before_sync: false, sync_done: false };
        for _ in 0..8 {
            if let Some(guard) = queue.prepare_read() {
                let _ = guard.read();
            }
            queue.dispatch_pending(&mut client_state).unwrap();
            if client_state.sync_done {
                break;
            }
        }
        let _ = std::fs::remove_file(&sock_path);

        assert!(client_state.sync_done, "initial wl_display.sync must complete");
        assert!(client_state.dmabuf_seen_before_sync, "zwp_linux_dmabuf_v1 must be advertised before the initial sync completes");
        let (name, version) = client_state.dmabuf_global.expect("zwp_linux_dmabuf_v1 global missing");
        assert!(version >= 3, "expected zwp_linux_dmabuf_v1 >= v3, got v{version}");
        let bound = registry.bind::<wayland_protocols::wp::linux_dmabuf::zv1::client::zwp_linux_dmabuf_v1::ZwpLinuxDmabufV1, _, _>(name, 3, &qh, ());
        assert_eq!(wayland_client::Proxy::version(&bound), 3);
        conn.flush().unwrap();
        for _ in 0..2 {
            event_loop.dispatch(Some(super::Duration::ZERO), &mut server).unwrap();
            server.display_handle.flush_clients().unwrap();
        }
        assert!(conn.protocol_error().is_none(), "binding zwp_linux_dmabuf_v1 produced a protocol error");
    }

    /// An inactive seat that never activates before its deadline gives up
    /// without initializing compositor state or opening DRM devices.
    #[test]
    fn an_inactive_seat_gives_up_at_its_deadline() {
        let (notifier, _writer, active) = FakeSeatNotifier::inactive();
        let mut event_loop: super::EventLoop<'static, ()> = super::EventLoop::try_new().unwrap();
        let mut init_called = false;
        let mut drm_called = false;
        let active_check = active.clone();
        let result = super::start_after_seat_activation(
            &mut event_loop,
            notifier,
            move || active_check.load(std::sync::atomic::Ordering::SeqCst),
            super::Duration::ZERO,
            |_| -> Result<(), ()> {
                init_called = true;
                Ok(())
            },
            |_, &mut (), _| {},
            |_| {
                drm_called = true;
                Ok(())
            },
        );
        assert!(matches!(result, Err(super::SeatStartError::Activation(super::SeatActivationError::TimedOut))));
        assert!(!init_called, "compositor state must not initialize after seat activation times out");
        assert!(!drm_called, "DRM devices must not open after seat activation times out");
    }

    #[test]
    fn a_frame_refused_at_vblank_is_drawn_again() {
        use super::{DrmError, SwapBuffersError, finish_vblank};

        let effects = |error| {
            let calls = std::cell::RefCell::new(Vec::new());
            finish_vblank(error, || calls.borrow_mut().push("reset"), || calls.borrow_mut().push("schedule"));
            calls.into_inner()
        };

        // Smithay keeps two fields of its DRM access error private. Supply
        // EBUSY directly and exercise the DRM conversion with the other errors.
        let busy = SwapBuffersError::TemporaryFailure(Box::new(std::io::Error::from_raw_os_error(libc::EBUSY)));
        assert_eq!(effects(Some(busy)), ["reset", "schedule"]);
        assert_eq!(effects(Some(DrmError::DrmMasterFailed.into())), ["reset", "schedule"]);
        assert!(effects(Some(DrmError::DeviceInactive.into())).is_empty());
        assert_eq!(effects(Some(SwapBuffersError::AlreadySwapped)), ["schedule"]);
        assert_eq!(effects(None), ["schedule"]);
    }

    /// This computer's GPUs: which app_server leaves asleep
    /// (`cargo test -p app_server left_asleep -- --ignored --nocapture`).
    #[test]
    #[ignore]
    fn left_asleep_here() {
        for e in std::fs::read_dir("/sys/class/drm").unwrap().flatten() {
            let n = e.file_name().to_string_lossy().into_owned();
            if n.starts_with("card") && !n.contains('-') {
                let path = std::path::Path::new("/dev/dri").join(&n);
                eprintln!("{n}: left asleep {}", super::left_asleep(&path));
            }
        }
    }
}
