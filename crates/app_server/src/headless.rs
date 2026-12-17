//! A headless backend: renders offscreen on a GPU render node with no
//! window or display, driven by a 60 Hz timer. Input comes only from the
//! IPC `Synthetic` request, and screenshots work as on the other backends.
//! Used for automated UI testing without touching the user's screen:
//!
//! ```text
//! olo-app-server --headless [WIDTHxHEIGHT[,WIDTHxHEIGHT…]]   (physical pixels)
//! ```
//!
//! Each size is a screen (HEADLESS-1, HEADLESS-2, …), offering that size
//! and a few smaller modes so Preferences ▸ Display can be tested.

use std::{fs::OpenOptions, sync::atomic::Ordering, time::Duration};

use smithay::{
    backend::{
        allocator::{Fourcc, dmabuf::Dmabuf, gbm::GbmDevice},
        egl::{EGLContext, EGLDevice, EGLDisplay},
        renderer::{
            Bind, ImportDma, ImportMemWl, Offscreen,
            damage::OutputDamageTracker,
            gles::{GlesMapping, GlesRenderer, GlesTexture},
        },
    },
    input::keyboard::LedState,
    output::{Mode, Output, PhysicalProperties, Subpixel},
    reexports::{
        calloop::{
            EventLoop, LoopHandle, RegistrationToken,
            timer::{TimeoutAction, Timer},
        },
        wayland_protocols::wp::presentation_time::server::wp_presentation_feedback,
        wayland_server::{Display, protocol::wl_surface},
    },
    utils::{Buffer, Size, Transform},
    wayland::{
        dmabuf::{DmabufGlobal, DmabufHandler, DmabufState, ImportNotifier},
        presentation::Refresh,
    },
};
use tracing::{debug, error, info, warn};

use crate::render::render_output;
use crate::state::{AnvilState, Backend, take_presentation_feedback, update_primary_scanout_output};

/// The first headless screen's name.
pub const OUTPUT_NAME: &str = "HEADLESS-1";

/// The screen a headless test uses as its built-in panel.
pub(crate) static INTERNAL_OUTPUT: std::sync::OnceLock<String> = std::sync::OnceLock::new();

/// One offscreen screen.
struct Screen {
    output: Output,
    target: GlesTexture,
    damage_tracker: OutputDamageTracker,
    /// When its next frame is due.
    due: std::time::Instant,
    /// When the GPU has finished its last frame. A display takes a frame
    /// only once it has shown the last; drawing on before the GPU is done
    /// piles frames up, and each new one then needs memory of its own
    /// (Mesa's for its commands: bound into the GPU's address space, which
    /// can hold the CPU for tens of milliseconds while the GPU is busy).
    drawn: Option<smithay::backend::renderer::sync::SyncPoint>,
    /// Looks in a row that found nothing new (`render::IDLE_FRAMES`).
    idle_frames: u32,
    /// Resting: its next look is `render::rest_for` away, unless woken.
    asleep: bool,
    /// When it last looked, so a wake comes no sooner than a frame after.
    looked: Option<std::time::Instant>,
    /// Its variable refresh rate, simulated (every screen has one, so
    /// Preferences' switch can be tried and reviewed).
    vrr: bool,
    /// HDR's blending buffer, while it shows HDR (`color`).
    hdr: Option<crate::color::HdrFrame>,
}

/// The GPU priority a headless app_server asks for its drawing: ordinary
/// (EGL's Medium), or High as the person's does (`as_the_persons`:
/// `OLO_REALTIME=1`, to measure). Never Low. It asked Low from
/// 2026-11-15 to 2026-11-20, so that agents' screens drew after the
/// person's desktop, and that is what froze the person's desktop for
/// seconds at a time and restarted its programs (2026-11-20, Ben:
/// "something is really broken my desktop is lagging", "deskbar keeps
/// crashing"):
///
/// * Intel's firmware scheduler (GuC) runs strictly by priority: a
///   queue below ordinary gets the GPU only when no ordinary queue has
///   work. Measured (`tools/dev/gpu-priority-check`): one ordinary
///   program kept the GPU busy for 2.0 s, and a Low context's 0.2 ms
///   draw waited 2012 ms, all of it; an ordinary context's waited 12 ms
///   at the worst.
/// * xe (Linux 7.2) takes a job that hasn't started five seconds after
///   it was handed over for the firmware having failed, and resets the
///   whole GPU (`check_timeout`: "GuC never scheduled this job - let
///   the caller trigger a GT reset"). Every program's work in flight is
///   lost with it: windows lose their GPU device and start again, and
///   the person's screen stands still meanwhile.
///
/// So a busy GPU (a push's live lint: a dozen test desktops) plus one
/// waiting Low job (every agent's screen had one a second) was a reset:
/// fifteen that day, each begun by a headless app_server's job that
/// "never started". Putting the person's desktop first is done from the
/// other side: its own compositor above ordinary (udev.rs, with the
/// capability the driver wants for it), nothing below.
fn gpu_priority(as_the_persons: bool) -> smithay::backend::egl::context::ContextPriority {
    if as_the_persons { smithay::backend::egl::context::ContextPriority::High } else { smithay::backend::egl::context::ContextPriority::Medium }
}

/// The most frames a second an agent's screen is drawn at, whatever its
/// mode says (Ben, 2026-11-20: "agent screens can be 30 fps they don't
/// need to ever be higher than that"). Nobody sits at one; what watches
/// it (the viewer, a recording, a look) is served well at thirty; and a
/// page that animates there (one screen drew 115 frames a second for a
/// browser nobody was looking at, ten such screens beside the person's
/// desktop on the same GPU) costs a quarter of what it did.
const UNATTENDED_MHZ: i32 = 30_000;

/// How long a frame of `output` lasts, at its mode's rate (60 or 120 Hz;
/// an agent's screen: thirty at the most).
fn frame_time(output: &Output) -> Duration {
    frame_time_at(output.current_mode().map_or(60_000, |m| m.refresh), crate::power::unattended())
}

fn frame_time_at(mode_mhz: i32, unattended: bool) -> Duration {
    let mhz = if unattended { mode_mhz.min(UNATTENDED_MHZ) } else { mode_mhz }.max(1_000);
    Duration::from_nanos(1_000_000_000_000 / mhz as u64)
}

pub struct HeadlessData {
    renderer: GlesRenderer,
    screens: Vec<Screen>,
    /// (No global and no checks where it draws in software,
    /// `RENDERER_ENV`: clients hand in memory, not GPU buffers.)
    dmabuf_state: (DmabufState, Option<DmabufGlobal>),
    dmabuf_checks: Option<crate::dmabuf_check::Checks>,
    handle: LoopHandle<'static, AnvilState<HeadlessData>>,
    /// The timer for the screen due next (`frames_due`), and when it fires.
    frame_timer: Option<(RegistrationToken, std::time::Instant)>,
    /// In `frames_due`: a wake there only moves screens' times up.
    in_frames: bool,
    /// Shots drawn, their pixels on their way back from the GPU: saved as
    /// the fence after them signals (`read_back`), so a shot doesn't hold
    /// the loop waiting for the GPU.
    readbacks: Vec<crate::screenshot::Pending<GlesMapping>>,
    /// A fence's source is in the loop for them.
    readbacks_waiting: bool,
}

impl DmabufHandler for AnvilState<HeadlessData> {
    fn dmabuf_state(&mut self) -> &mut DmabufState {
        &mut self.backend_data.dmabuf_state.0
    }

    fn dmabuf_imported(&mut self, _global: &DmabufGlobal, dmabuf: Dmabuf, notifier: ImportNotifier) {
        // Checked off the loop (`dmabuf_check`); here only if that can't be.
        let Some(checks) = self.backend_data.dmabuf_checks.as_mut() else {
            notifier.failed();
            return;
        };
        if let Some((dmabuf, notifier)) = checks.start(dmabuf, notifier) {
            self.dmabuf_checked(dmabuf, notifier, true, None);
        }
    }
}

impl AnvilState<HeadlessData> {
    /// Import a checked buffer, tell the client whether it is good, and let
    /// its commits waiting for that through.
    fn dmabuf_checked(&mut self, dmabuf: Dmabuf, notifier: ImportNotifier, ok: bool, gate: Option<crate::dmabuf_check::Gate>) {
        let imported = ok && self.backend_data.renderer.import_dmabuf(&dmabuf, None).is_ok();
        if let Some(checks) = &self.backend_data.dmabuf_checks {
            checks.bound();
        }
        if imported {
            let _ = notifier.successful::<AnvilState<HeadlessData>>();
        } else {
            notifier.failed();
        }
        if let Some(gate) = gate {
            self.gate_opened(&gate);
        }
    }
}

impl Backend for HeadlessData {
    // (A synthetic touch screen's two fingers pinch: `input_handler`.)
    const HAS_GESTURES: bool = true;
    fn dmabuf_gate(&self, dmabuf: &Dmabuf) -> Option<crate::dmabuf_check::Gate> {
        self.dmabuf_checks.as_ref()?.gate(dmabuf)
    }
    fn buffer_gone(&self) {
        if let Some(checks) = &self.dmabuf_checks {
            checks.gone();
        }
    }
    fn seat_name(&self) -> String {
        "headless".into()
    }
    /// (Tests: the pointing devices a JSON file names, as
    /// `Reply::InputDevices` has them: `OLO_HEADLESS_INPUT_DEVICES`. Read
    /// when asked.)
    fn input_devices(&self) -> Vec<olo_protocol::touchpad::InputDeviceInfo> {
        std::env::var_os("OLO_HEADLESS_INPUT_DEVICES").and_then(|p| std::fs::read_to_string(p).ok()).and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default()
    }
    fn reset_buffers(&mut self, _output: &Output) {}
    fn wake(&mut self, outputs: Option<&[Output]>) {
        let now = std::time::Instant::now();
        let mut first = None::<std::time::Instant>;
        for s in &mut self.screens {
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
            // (A frame after its last look at least: a storm of wakes, the
            // pointer moving, stays a look a frame.)
            s.due = s.looked.map_or(now, |l| (l + frame_time(&s.output)).max(now));
            first = Some(first.map_or(s.due, |f| f.min(s.due)));
        }
        // The timer set for later: sooner.
        if let Some(at) = first
            && !self.in_frames
            && self.frame_timer.as_ref().is_none_or(|(_, when)| *when > at)
        {
            if let Some((token, _)) = self.frame_timer.take() {
                self.handle.remove(token);
            }
            schedule_frames(self, at);
        }
    }
    fn early_import(&mut self, _surface: &wl_surface::WlSurface) {}
    fn update_led_state(&mut self, _led_state: LedState) {}

    fn set_displays_on(&mut self, on: bool) {
        tracing::info!(on, "displays (simulated)");
    }

    fn set_output_on(&mut self, output: &Output, on: bool) -> bool {
        tracing::info!(output = output.name(), on, "a display (simulated)");
        true
    }

    /// No scan-out to warm; logged so tests can follow a fade.
    fn set_white_point(&mut self, gains: [f64; 3]) {
        tracing::info!(r = gains[0], g = gains[1], b = gains[2], "white point");
    }

    fn test_display(&self, name: &str) -> Result<Output, String> {
        self.screens.iter().find(|s| s.output.name() == name).map(|s| s.output.clone()).ok_or_else(|| format!("no screen {name}"))
    }

    fn vrr(&self, output: &Output) -> Option<bool> {
        self.screens.iter().find(|s| s.output == *output).map(|s| s.vrr)
    }

    fn color_changed(&mut self, output: &Output) -> Result<(), String> {
        let screen = self.screens.iter_mut().find(|s| s.output == *output).ok_or("no such screen")?;
        // Every pixel again, in the new colours.
        screen.damage_tracker = OutputDamageTracker::from_output(output);
        screen.hdr = None;
        info!(output = output.name(), drawing = ?crate::color::drawing(output), "colours (simulated)");
        Ok(())
    }

    fn sdr_white_changed(&mut self, output: &Output) -> Result<(), String> {
        // As udev's: the blending buffer composed whole again, nothing
        // made anew.
        let screen = self.screens.iter_mut().find(|s| s.output == *output).ok_or("no such screen")?;
        match screen.hdr.as_mut() {
            Some(hdr) => hdr.compose_whole(),
            None => return self.color_changed(output),
        }
        debug!(output = output.name(), "SDR's white (simulated)");
        Ok(())
    }

    fn set_vrr(&mut self, output: &Output, on: bool) -> Result<(), String> {
        let screen = self.screens.iter_mut().find(|s| s.output == *output).ok_or("no such screen")?;
        screen.vrr = on;
        info!(output = output.name(), on, "variable refresh rate (simulated)");
        Ok(())
    }

    fn set_mode(&mut self, output: &Output, mode: Mode) -> Result<(), String> {
        if !output.modes().contains(&mode) {
            return Err("the screen doesn't offer that mode".into());
        }
        let screen = self.screens.iter_mut().find(|s| s.output == *output).ok_or("no such screen")?;
        let size: Size<i32, Buffer> = (mode.size.w, mode.size.h).into();
        screen.target = self.renderer.create_buffer(Fourcc::Abgr8888, size).map_err(|e| e.to_string())?;
        output.change_current_state(Some(mode), None, None, None);
        screen.damage_tracker = OutputDamageTracker::from_output(output);
        info!(output = output.name(), ?mode, "mode changed");
        Ok(())
    }
}

/// The GPU a headless app_server draws on, as its render node: the one
/// named (`OLO_RENDER_NODE`); else the GPU the computer started on,
/// which is the one the person's desktop draws on (programs move
/// between an agent's screen and theirs with their buffers); else the
/// first there is. It was the first by number whatever it was: on a
/// computer whose second card's driver happened to come up first, every
/// agent's screen would have drawn on that card and kept it awake.
pub(crate) fn render_node() -> Option<std::path::PathBuf> {
    if let Ok(p) = std::env::var("OLO_RENDER_NODE") {
        return Some(p.into());
    }
    if let Some(node) = boot_gpu_node(std::path::Path::new("/sys")) {
        return Some(node);
    }
    let mut nodes: Vec<_> = std::fs::read_dir("/dev/dri").ok()?.flatten().map(|e| e.path()).filter(|p| p.file_name().is_some_and(|n| n.to_string_lossy().starts_with("renderD"))).collect();
    nodes.sort();
    nodes.into_iter().next()
}

/// The render node of the boot GPU or the rendering preference,
/// if it is known and has one.
fn boot_gpu_node(sys: &std::path::Path) -> Option<std::path::PathBuf> {
    olo_boot_gpu::started_on(sys)?.gpu.render_node()
}

/// "2560x1600,1920x1080" → one size per screen; nothing usable → one 2560×1600.
fn parse_sizes(arg: Option<&str>) -> Vec<(i32, i32)> {
    let sizes: Vec<(i32, i32)> = arg
        .unwrap_or_default()
        .split(',')
        .filter_map(|s| s.split_once('x'))
        .filter_map(|(w, h)| Some((w.trim().parse().ok()?, h.trim().parse().ok()?)))
        .filter(|&(w, h): &(i32, i32)| w > 0 && h > 0)
        .collect();
    if sizes.is_empty() { vec![(2560, 1600)] } else { sizes }
}

/// The modes a screen of `size` offers: its own at 60 and 120 Hz, then
/// common smaller sizes at 60 Hz.
fn modes_for((w, h): (i32, i32)) -> Vec<Mode> {
    let mut modes = vec![Mode { size: (w, h).into(), refresh: 60_000 }, Mode { size: (w, h).into(), refresh: 120_000 }];
    for (mw, mh) in [(1920, 1200), (1920, 1080), (1680, 1050), (1280, 800), (1280, 720)] {
        if mw < w && mh <= h {
            modes.push(Mode { size: (mw, mh).into(), refresh: 60_000 });
        }
    }
    modes
}

/// The variable that says where a headless app_server and the programs
/// on it draw: "software" (Mesa's own drawing on the processors: its
/// llvmpipe for app_server and GL programs, lavapipe for the kit's
/// Vulkan), anything else or unset the GPU. A test desktop draws in
/// software (`tools/dev/tsession` sets it, with what makes Mesa's
/// programs follow; `TSESSION_GPU=1` for a check of the GPU itself):
/// what tests draw then touches the person's GPU not at all. A push's
/// live lint, a dozen desktops drawing at once on the GPU the person's
/// desktop draws on, froze that desktop and restarted its programs
/// fifteen times on 2026-11-20 (`gpu_priority`); and at the ordinary
/// priority it would still take the GPU's turns from them. On the
/// processors, tests are ordinary work, which the desktop's realtime
/// threads never wait for. An agent's screen stays on the GPU: programs
/// are moved between it and the person's screen with their GPU buffers.
pub const RENDERER_ENV: &str = "OLO_HEADLESS_RENDERER";

/// The EGL display a headless app_server draws on, and the GPU's render
/// node where that is a GPU's (None: in software, `RENDERER_ENV`).
fn headless_display() -> Result<(EGLDisplay, Option<std::path::PathBuf>), String> {
    let asked = std::env::var(RENDERER_ENV).as_deref() == Ok("software");
    // A computer with no GPU draws in software without being told: a
    // server, where an agent's screens are the only desktops there are
    // (a Rex host's own Agent Screens; the README's pictures taken on a
    // dev server). It refused before ("no GPU render node in /dev/dri")
    // unless whoever started it knew to set the variable.
    let node = if asked { None } else { render_node() };
    let Some(node) = node else {
        if !asked {
            info!("no GPU render node in /dev/dri: drawing in software");
        }
        let device = EGLDevice::enumerate().map_err(|e| format!("no EGL devices: {e}"))?.find(EGLDevice::is_software).ok_or("Mesa's software EGL device isn't here (mesa-dri-drivers)")?;
        // SAFETY: the display keeps the device it was made from.
        let egl = unsafe { EGLDisplay::new(device) }.map_err(|e| format!("the software EGL display: {e}"))?;
        return Ok((egl, None));
    };
    let file = OpenOptions::new().read(true).write(true).open(&node).map_err(|e| format!("cannot open render node {}: {e}", node.display()))?;
    let gbm = GbmDevice::new(file).map_err(|e| format!("gbm device: {e}"))?;
    // SAFETY: the gbm device outlives the display (moved into it).
    let egl = unsafe { EGLDisplay::new(gbm) }.map_err(|e| format!("EGL display: {e}"))?;
    Ok((egl, Some(node)))
}

pub fn run_headless(size_arg: Option<&str>, running: std::sync::Arc<std::sync::atomic::AtomicBool>) {
    let sizes = parse_sizes(size_arg);
    if let Ok(name) = std::env::var("OLO_INTERNAL_OUTPUT")
        && !name.is_empty()
    {
        let _ = INTERNAL_OUTPUT.set(name);
    }

    let mut event_loop = EventLoop::<AnvilState<HeadlessData>>::try_new().unwrap();
    let display = Display::new().unwrap();
    let display_handle = display.handle();

    let (egl, node) = match headless_display() {
        Ok(found) => found,
        Err(why) => {
            error!("{why}");
            return;
        }
    };
    // A headless app_server (an agent's screen, a test session) draws at
    // the GPU's ordinary priority: never above the person's desktop
    // (it asked High once, as the person's does), and **never below
    // ordinary** (`gpu_priority`, which says why: a queue below is given
    // nothing while any ordinary one has work, and Intel's driver resets
    // the whole GPU when a job has waited five seconds to start).
    // `OLO_REALTIME=1`, to measure one as the person's: High.
    let priority = gpu_priority(std::env::var("OLO_REALTIME").as_deref() == Ok("1"));
    let context = EGLContext::new_with_priority(&egl, priority).expect("EGL context");
    // SAFETY: the context is current only on this thread.
    let mut renderer = unsafe { GlesRenderer::new(context) }.expect("GLES renderer");
    // (Asked for software and given a GPU, or the other way about, is
    // not what was asked: a test must not draw on the person's GPU
    // believing it doesn't.)
    if node.is_none() != renderer.is_software() {
        error!(software = renderer.is_software(), "the headless renderer isn't the kind asked for ({RENDERER_ENV})");
        return;
    }
    info!(?node, software = renderer.is_software(), "headless renderer ready");

    // The displays come this long after the start, one after another (a
    // test of what a real one sees: windows reconnecting before DRM has
    // found the displays).
    let late = std::env::var("OLO_HEADLESS_LATE_MS").ok().and_then(|v| v.parse::<u64>().ok()).filter(|&ms| ms > 0).map(Duration::from_millis);
    // The displays don't say who they are until this long after they're
    // found (a test of a monitor whose EDID comes late, as Apple's DCP
    // gives it after an upgrade: `display_identified`).
    let anonymous = std::env::var("OLO_HEADLESS_ANONYMOUS_MS").ok().and_then(|v| v.parse::<u64>().ok()).filter(|&ms| ms > 0).map(Duration::from_millis);
    let mut screens = Vec::new();
    for (i, &size) in sizes.iter().enumerate() {
        let modes = modes_for(size);
        let (make, model) = if anonymous.is_some() { ("Unknown", "Unknown") } else { ("Olo", "Headless") };
        // A panel to test display-aware drawing with: its size in
        // millimetres and its stripes' order, for every screen
        // (`OLO_HEADLESS_PANEL=530x300,rgb`, a 24" 1080p LCD's).
        let (mm, subpixel) = headless_panel();
        let output = Output::new(format!("HEADLESS-{}", i + 1), PhysicalProperties { size: mm.into(), subpixel, make: make.into(), model: model.into(), serial_number: i.to_string() });
        output.user_data().insert_if_missing(|| crate::desktop::DrmSubpixel(subpixel));
        // Its colours: what `OLO_HEADLESS_COLOR` pretends ("p3",
        // "p3-hdr"), for trying wide colour and HDR; else sRGB.
        if let Some((display, hdr)) = crate::color::simulated() {
            crate::color::init(&output, display, hdr);
        }
        // (Late, as DRM's come, for tests: `OLO_HEADLESS_LATE_MS`.)
        if late.is_none() {
            let global = output.create_global::<AnvilState<HeadlessData>>(&display_handle);
            output.user_data().insert_if_missing(|| crate::desktop::OutputGlobal(std::cell::RefCell::new(Some(global))));
        }
        for &m in &modes {
            output.add_mode(m);
        }
        output.change_current_state(Some(modes[0]), Some(Transform::Normal), None, Some((0, 0).into()));
        output.set_preferred(modes[0]);
        let buffer_size: Size<i32, Buffer> = size.into();
        let target: GlesTexture = renderer.create_buffer(Fourcc::Abgr8888, buffer_size).expect("offscreen buffer");
        let damage_tracker = OutputDamageTracker::from_output(&output);
        screens.push(Screen { output, target, damage_tracker, due: std::time::Instant::now(), drawn: None, idle_frames: 0, asleep: false, looked: None, vrr: false, hdr: None });
    }

    // Feedback naming the render node: Mesa's EGL finds the GPU through it
    // (without, GL clients fall back to software rendering). In software
    // there is no global at all: clients draw on the processors too and
    // hand in memory (wl_shm).
    let mut dmabuf_state = DmabufState::new();
    let dmabuf_global = node.as_ref().map(|node| {
        let formats = renderer.dmabuf_formats();
        let feedback = smithay::backend::drm::DrmNode::from_path(node).ok().and_then(|n| smithay::wayland::dmabuf::DmabufFeedbackBuilder::new(n.dev_id(), formats.clone()).build().ok());
        match &feedback {
            Some(f) => dmabuf_state.create_global_with_default_feedback::<AnvilState<HeadlessData>>(&display_handle, f),
            None => dmabuf_state.create_global::<AnvilState<HeadlessData>>(&display_handle, formats),
        }
    });

    let dmabuf_checks = node.as_ref().map(|node| {
        let (checked, answers) = smithay::reexports::calloop::channel::channel();
        let checks = crate::dmabuf_check::Checks::new(renderer.egl_context().display().clone(), Some(node.clone()), checked);
        event_loop
            .handle()
            .insert_source(answers, |event, _, state: &mut AnvilState<HeadlessData>| {
                use crate::dmabuf_check::Answer;
                match event {
                    smithay::reexports::calloop::channel::Event::Msg(Answer::Checked { id, ok }) => {
                        if let Some((dmabuf, notifier, gate)) = state.backend_data.dmabuf_checks.as_mut().and_then(|checks| checks.finish(id)) {
                            state.dmabuf_checked(dmabuf, notifier, ok, Some(gate));
                        }
                    }
                    smithay::reexports::calloop::channel::Event::Msg(Answer::Bind) => {
                        let data = &mut state.backend_data;
                        let Some(checks) = data.dmabuf_checks.as_mut() else { return };
                        checks.bind_renderer(|| {
                            let _ = smithay::backend::renderer::Renderer::cleanup_texture_cache(&mut data.renderer);
                            let _ = data.renderer.with_context(|gl| unsafe { gl.Finish() });
                        });
                    }
                    smithay::reexports::calloop::channel::Event::Closed => {}
                }
            })
            .expect("dmabuf checks");
        checks
    });

    // Screen captures draw into dmabufs of what this GPU renders.
    let capture_dma =
        node.as_ref().and_then(|node| smithay::backend::drm::DrmNode::from_path(node).ok()).and_then(|n| crate::capture::dma_constraints(n, renderer.egl_context().dmabuf_render_formats()));
    let outputs: Vec<Output> = screens.iter().map(|s| s.output.clone()).collect();
    let data = HeadlessData {
        renderer,
        screens,
        dmabuf_state: (dmabuf_state, dmabuf_global),
        dmabuf_checks,
        handle: event_loop.handle(),
        frame_timer: None,
        in_frames: false,
        readbacks: Vec::new(),
        readbacks_waiting: false,
    };
    let mut state = match AnvilState::init(display, event_loop.handle(), data, true, running) {
        Ok(state) => state,
        Err(why) => {
            error!("{why}");
            return;
        }
    };
    state.sensors = crate::sensors::Sensors::stand_in();
    if state.sensors.reads() {
        state.listen_to_sensors();
    }
    state.captures.dma = capture_dma;
    let shm_formats = state.backend_data.renderer.shm_formats();
    state.shm_state.update_formats(shm_formats);
    match late {
        None => {
            for output in &outputs {
                add_output(&mut state, output);
            }
            state.displays_changed();
        }
        Some(after) => {
            for (i, output) in outputs.iter().enumerate() {
                let output = output.clone();
                let _ = event_loop.handle().insert_source(Timer::from_duration(after * (i as u32 + 1)), move |_, _, state| {
                    let global = output.create_global::<AnvilState<HeadlessData>>(&state.display_handle);
                    output.user_data().insert_if_missing(|| crate::desktop::OutputGlobal(std::cell::RefCell::new(Some(global))));
                    info!(output = output.name(), "headless display added late");
                    add_output(state, &output);
                    state.displays_changed();
                    TimeoutAction::Drop
                });
            }
        }
    }

    // A touch screen on the seat (`OLO_HEADLESS_TOUCH`: "0" at once, or
    // after that many ms, as libinput finds a real one seconds after
    // app_server starts): programs then ask for touches (wl_touch), and an
    // upgrade's replay of them is tried as on the ThinkPad.
    if let Some(ms) = std::env::var("OLO_HEADLESS_TOUCH").ok().and_then(|v| v.parse::<u64>().ok()) {
        let _ = event_loop.handle().insert_source(Timer::from_duration(Duration::from_millis(ms)), |_, _, state| {
            if state.seat.get_touch().is_none() {
                state.seat.add_touch();
                info!("headless touch screen added");
            }
            TimeoutAction::Drop
        });
    }

    // A named fixture also tells Preferences which displays take touch.
    // The numeric value above keeps the old seat-only fixture.
    if let Ok(named) = std::env::var("OLO_HEADLESS_TOUCH") {
        for name in named.split(',') {
            if outputs.iter().any(|output| output.name() == name) {
                state.touch_screen_added(name, Some(name.to_owned()), 0);
            }
        }
    }

    // A pen tablet on the seat (`OLO_HEADLESS_TABLET`), as the ThinkPad's
    // screen has: programs bind it and keep a cursor of their own for it,
    // and an upgrade tells them it went (it comes again from the next
    // app_server).
    if std::env::var_os("OLO_HEADLESS_TABLET").is_some() {
        use smithay::input::tablet::{TabletDescriptor, TabletSeatTrait as _};
        let dh = state.display_handle.clone();
        state.seat.tablet_seat().add_wp_tablet(&dh, &TabletDescriptor { name: "Headless Pen".into(), usb_id: None, syspath: None });
        info!("headless pen tablet added");
    }

    // Each screen draws at its mode's rate, on time (`frames_due`).
    schedule_frames(&mut state.backend_data, std::time::Instant::now());

    info!("Initialization completed, starting the main loop.");
    while state.running.load(Ordering::SeqCst) {
        // (As udev's: the timeout only for what looks now and then.)
        if event_loop.dispatch(Some(state.loop_timeout()), &mut state).is_err() {
            state.running.store(false, Ordering::SeqCst);
            break;
        }
        let start = std::time::Instant::now();
        state.space.refresh();
        state.popups.cleanup();
        state.timings.phase("space refresh", start);
        let t = std::time::Instant::now();
        state.tick();
        state.timings.phase("tick", t);
        state.timings.handled(|| "tick".into(), start);
        for output in &outputs {
            for shot in state.ipc.shots_for(output) {
                // The screen's own buffer, as a display would be sent it.
                if shot.as_shown && shot.window.is_none() {
                    let data = &mut state.backend_data;
                    let img = match data.screens.iter_mut().find(|s| s.output == *output) {
                        Some(screen) => read_target(&mut data.renderer, &mut screen.target),
                        None => Err("no such screen".into()),
                    };
                    let hdr = matches!(crate::color::drawing(output), crate::color::Drawing::Hdr { .. });
                    crate::screenshot::save_taken(&mut state.ipc, shot, img, state.white_point, hdr);
                    continue;
                }
                let color = state.desktop_color(output);
                let mut overlays = twitcher_overlay(&mut state, output);
                let locked = state.lock.locked();
                let pointer = state.pointer.current_location();
                // What is being dragged, under the pointer (on top).
                if let Some(icon) = state.dnd_icon.as_ref().filter(|i| smithay::utils::IsAlive::alive(&i.surface) && !locked) {
                    use smithay::backend::renderer::element::AsRenderElements;
                    let origin = state.space.output_geometry(output).map(|g| g.loc).unwrap_or_default();
                    let scale = output.current_scale().fractional_scale();
                    let at = (pointer - origin.to_f64() + icon.offset.to_f64()).to_physical(scale).to_i32_round();
                    let tree = smithay::desktop::space::SurfaceTree::from_surface(&icon.surface);
                    let dragged: Vec<crate::render::CustomRenderElements<GlesRenderer>> =
                        AsRenderElements::<GlesRenderer>::render_elements(&tree, &mut state.backend_data.renderer, at, scale.into(), 1.0);
                    overlays.splice(0..0, dragged);
                }
                let t = std::time::Instant::now();
                let pending = crate::screenshot::start::<_, GlesTexture>(
                    shot,
                    &mut state.backend_data.renderer,
                    output,
                    &state.space,
                    overlays,
                    state.overview.as_ref(),
                    color,
                    locked,
                    (pointer, crate::cursor::pictured(&crate::saver::shown_cursor(&state.saver, &state.cursor_status))),
                );
                state.backend_data.readbacks.push(pending);
                state.timings.phase("screenshot", t);
            }
            read_back(&mut state);
            crate::render::let_go_of_kept_target();
            // Frames programs asked for (screen sharing).
            state.captures.finish();
            let here = if state.captures.pending() { state.capture_windows_on(output, state.lock.locked()) } else { Vec::new() };
            let desk = if state.captures.workspace_pending() { state.capture_desk(output) } else { Default::default() };
            let on_output = |id| here.contains(&id);
            if state.captures.pending() && state.captures.wanted(output, &on_output) {
                let color = state.desktop_color(output);
                let mut overlays = [Some(twitcher_overlay(&mut state, output)), Some(twitcher_overlay(&mut state, output))];
                let locked = state.lock.locked();
                let pointer = (state.pointer.current_location(), crate::saver::shown_cursor(&state.saver, &state.cursor_status));
                let now = state.clock.now().into();
                let (space, overview) = (&state.space, state.overview.as_ref());
                let parked = state.parked.0.borrow();
                state.captures.take(&mut state.backend_data.renderer, output, now, on_output, |renderer, what, cursor| {
                    crate::capture::picture(renderer, output, space, &parked, &desk, what, locked, || {
                        let overlays = overlays[cursor as usize].take().unwrap_or_default();
                        (overlays, overview, color, cursor.then_some((pointer.0, &pointer.1)))
                    })
                });
            }
            // The cursor, apart, for those following it.
            if state.captures.has_cursors()
                && let Some(area) = state.space.output_geometry(output)
            {
                let status = crate::saver::shown_cursor(&state.saver, &state.cursor_status);
                let now = state.clock.now().into();
                let at = state.pointer.current_location();
                state.captures.cursors(&mut state.backend_data.renderer, output, area.to_f64(), now, at, &status);
            }
        }
        // Recording (finding flicker): what this turn left on screen.
        if let Some(name) = state.ipc.recording.as_ref().map(|r| r.output.clone()) {
            let output = outputs.iter().find(|o| name.as_ref().is_none_or(|n| *n == o.name())).cloned();
            if let Some(output) = output {
                let color = state.desktop_color(&output);
                let overlays = twitcher_overlay(&mut state, &output);
                let locked = state.lock.locked();
                let shot = crate::render::capture::<_, GlesTexture>(&mut state.backend_data.renderer, &output, &state.space, overlays, state.overview.as_ref(), color, locked);
                let more = match shot {
                    Ok(img) => state.ipc.recording.as_mut().is_some_and(|r| r.add(img)),
                    Err(e) => {
                        warn!(%e, "recording failed");
                        false
                    }
                };
                if !more {
                    state.ipc.recording = None;
                }
            }
        }
        let start = std::time::Instant::now();
        let _ = state.display_handle.flush_clients();
        state.timings.handled(|| "flushing to clients".into(), start);
    }
    state.save_layout();
    state.save_handover();
    // The dmabuf worker ends while EGL is still up.
    if let Some(checks) = state.backend_data.dmabuf_checks.as_mut() {
        checks.stop();
    }
}

/// Keyboard hints and Twitcher, if they are up, as elements for `output`
/// (or, while locked, the lock screen).
fn twitcher_overlay(state: &mut AnvilState<HeadlessData>, output: &Output) -> Vec<crate::render::CustomRenderElements<GlesRenderer>> {
    if state.lock.locked() {
        // (Never the veil over the lock screen, nor after it.)
        state.veil = None;
        return crate::lock::elements(&state.lock, &mut state.backend_data.renderer, output);
    }
    let geo = state.space.output_geometry(output).unwrap_or_default();
    let scale = output.current_scale().fractional_scale();
    // "Upgrading Olo", in front of all, while a restart's windows come back.
    let (displays, back) = (state.space.outputs().filter(|o| o.current_mode().is_some()).count(), state.space.elements().count());
    let shell = crate::veil::shell_up(&state.space);
    let (mut out, again) = crate::veil::frame(&mut state.veil, false, displays, back, shell, &mut state.backend_data.renderer, output);
    if again {
        let _ = state.handle.insert_source(smithay::reexports::calloop::timer::Timer::immediate(), |_, _, state| {
            state.backend_data.wake(None);
            smithay::reexports::calloop::timer::TimeoutAction::Drop
        });
    }
    out.extend(state.hints.elements(&mut state.backend_data.renderer, geo, scale).into_iter().map(crate::render::CustomRenderElements::Overlay));
    out.extend(crate::private::shared_rings(output, &state.space, &state.shared_windows).into_iter().map(crate::render::CustomRenderElements::Warm));
    let Some(shown) = state.twitcher_entries() else { return out };
    out.extend(state.twitcher.elements(&mut state.backend_data.renderer, &shown, &output.name(), geo.size, scale).into_iter().map(crate::render::CustomRenderElements::Overlay));
    out
}

/// Put `output` in the layout, as a DRM display is once found: its
/// resolution chosen in Preferences, its settings, its place.
fn add_output(state: &mut AnvilState<HeadlessData>, output: &Output) {
    if let Some(after) = std::env::var("OLO_HEADLESS_ANONYMOUS_MS").ok().and_then(|v| v.parse::<u64>().ok()).filter(|&ms| ms > 0) {
        let (output, serial) = (output.clone(), output.physical_properties().serial_number);
        let _ = state.handle.insert_source(Timer::from_duration(Duration::from_millis(after)), move |_, _, state| {
            state.display_identified(&output, "Olo".into(), "Headless".into(), serial.clone());
            TimeoutAction::Drop
        });
    }
    let saved = state.settings.display.config(&crate::desktop::display_key(output), &output.name()).and_then(|c| c.mode.clone());
    if let Some(m) = saved {
        let mode = Mode { size: (m.width, m.height).into(), refresh: m.refresh };
        if output.current_mode() != Some(mode)
            && let Err(e) = state.backend_data.set_mode(output, mode)
        {
            warn!(output = output.name(), "can't restore the saved mode: {e}");
        }
    }
    state.apply_output_settings(output);
    if let Err(e) = state.apply_color(output) {
        warn!(output = output.name(), "colours: {e}");
    }
    state.space.map_output(output, (0, 0));
    crate::shell::fixup_positions(&mut state.space, &state.settings.display, state.pointer.current_location());
    state.apply_mirroring();
}

/// Each screen draws at its mode's rate, on time; one that found nothing
/// new for `render::IDLE_FRAMES` rests, looking after `render::rest_for`
/// until woken (`Backend::wake`). The timer wakes for whichever is due
/// next.
fn schedule_frames(data: &mut HeadlessData, at: std::time::Instant) {
    let token = data.handle.insert_source(Timer::from_deadline(at), move |_, _, state| {
        state.backend_data.frame_timer = None;
        let next = frames_due(state);
        schedule_frames(&mut state.backend_data, next);
        TimeoutAction::Drop
    });
    data.frame_timer = token.ok().map(|t| (t, at));
}

/// Draw the screens due; when the next is due.
fn frames_due(state: &mut AnvilState<HeadlessData>) -> std::time::Instant {
    let now = std::time::Instant::now();
    state.backend_data.in_frames = true;
    for i in 0..state.backend_data.screens.len() {
        let screen = &mut state.backend_data.screens[i];
        if screen.due > now + Duration::from_micros(500) {
            continue;
        }
        let frame = frame_time(&screen.output);
        // Late by more than a frame (a stall): start afresh.
        screen.due = if screen.due + frame < now { now + frame } else { screen.due + frame };
        // The GPU still on the last: this one waits for the next
        // tick (its damage kept, its clients' frames not yet done).
        if screen.drawn.as_ref().is_some_and(|s| !s.is_reached()) {
            tracing::debug!(output = screen.output.name(), "frame skipped: the GPU is still drawing the last one");
            continue;
        }
        let was_asleep = std::mem::replace(&mut screen.asleep, false);
        screen.looked = Some(now);
        // (Something of ours moving: it doesn't rest.)
        let awake = state.keeps_awake();
        let t = std::time::Instant::now();
        RESTING_LOOK.set(was_asleep);
        let new = render_frame(state, i);
        state.timings.phase("look (whole)", t);
        for (name, took) in crate::render::take_parts() {
            state.timings.add(name, took);
        }
        let screen = &mut state.backend_data.screens[i];
        // (A resting look that found only the keep-warm pixel changed
        // rests on.)
        let output = screen.output.clone();
        // A disconnected output keeps its decoded picture. It cannot
        // upload any strips until it returns, so let it sleep meanwhile.
        let uploading = crate::wallpaper::coming(&output) && state.space.output_geometry(&output).is_some();
        let new = new && !(was_asleep && crate::render::warm_changed(&output)) || uploading || awake;
        screen.idle_frames = if new { 0 } else { screen.idle_frames.saturating_add(1) };
        if new && was_asleep {
            // Something changed without waking it (worth a wake): where.
            let damage = RESTING_DAMAGE.take();
            tracing::debug!(output = screen.output.name(), ?damage, "a resting display found something new at its look");
        }
        if screen.idle_frames >= crate::render::IDLE_FRAMES && crate::render::rests(false) {
            screen.asleep = true;
            screen.due = now + crate::render::rest_for();
        }
    }
    state.backend_data.in_frames = false;
    state.backend_data.screens.iter().map(|s| s.due).min().unwrap_or(now + Duration::from_millis(16))
}

thread_local! {
    /// The look being drawn is a resting display's, and what it found
    /// damaged (for the debug line saying what changed without a wake).
    static RESTING_LOOK: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    static RESTING_DAMAGE: std::cell::RefCell<Vec<smithay::utils::Rectangle<i32, smithay::utils::Physical>>> = const { std::cell::RefCell::new(Vec::new()) };
}

/// What a resting look found damaged, kept for its debug line.
/// Shots drawn this turn: saved once the GPU has their pixels, as a fence
/// after them signals (its fd readable in the loop); with no fence to wait
/// on, at once (waiting for the GPU here, as shots did before).
fn read_back(state: &mut AnvilState<HeadlessData>) {
    if state.backend_data.readbacks.is_empty() || state.backend_data.readbacks_waiting {
        return;
    }
    let fd = {
        let renderer = &mut state.backend_data.renderer;
        let display = renderer.egl_context().display().clone();
        smithay::backend::egl::fence::EGLFence::create(&display).ok().and_then(|fence| {
            // (A native fence's fd is there once it's flushed.)
            let _ = renderer.with_context(|gl| unsafe { gl.Flush() });
            fence.export().ok()
        })
    };
    let Some(fd) = fd else {
        finish_readbacks(state);
        return;
    };
    let source = smithay::reexports::calloop::generic::Generic::new(fd, smithay::reexports::calloop::Interest::READ, smithay::reexports::calloop::Mode::OneShot);
    let inserted = state.handle.insert_source(source, |_, _, state| {
        state.backend_data.readbacks_waiting = false;
        let t = std::time::Instant::now();
        finish_readbacks(state);
        state.timings.phase("screenshot read back", t);
        // More drawn meanwhile: their own fence.
        read_back(state);
        Ok(smithay::reexports::calloop::PostAction::Remove)
    });
    match inserted {
        Ok(_) => state.backend_data.readbacks_waiting = true,
        Err(_) => finish_readbacks(state),
    }
}

fn finish_readbacks(state: &mut AnvilState<HeadlessData>) {
    for pending in std::mem::take(&mut state.backend_data.readbacks) {
        crate::screenshot::finish(&mut state.ipc, &mut state.backend_data.renderer, pending);
    }
}

fn note_resting_damage(damage: Option<&Vec<smithay::utils::Rectangle<i32, smithay::utils::Physical>>>) {
    if RESTING_LOOK.get() {
        RESTING_DAMAGE.set(damage.cloned().unwrap_or_default());
    }
}

/// Draw screen `index`; whether anything on it was new.
fn render_frame(state: &mut AnvilState<HeadlessData>, index: usize) -> bool {
    let screen = state.backend_data.screens[index].output.clone();
    // (Not found yet: `OLO_HEADLESS_LATE_MS`.)
    if state.space.output_geometry(&screen).is_none() {
        return false;
    }
    // A mirror draws its source's frame, fitted.
    let source = crate::render::mirror_source(&screen);
    let fit = source.as_ref().map(|s| crate::render::fit_outputs(&screen, s, &state.space));
    let output = source.as_ref().unwrap_or(&screen);
    let (start, name) = (std::time::Instant::now(), output.name());
    let now = state.clock.now();
    let frame = frame_time(output);
    let frame_target = now + frame;
    let t = std::time::Instant::now();
    state.pre_repaint(output, frame_target);
    state.timings.phase("pre_repaint", t);
    let desktop_color = state.desktop_color(output);
    let overlay = twitcher_overlay(state, output);
    let locked = state.lock.locked();
    // (Compared with the last frame only while someone watches.)
    let watched = state.ipc.wanted(olo_protocol::EventKind::Painted);
    crate::render::watch_content(watched);
    let data = &mut state.backend_data;
    let screen = &mut data.screens[index];
    let result = {
        let bind = std::time::Instant::now();
        let Ok(mut fb) = data.renderer.bind(&mut screen.target) else {
            warn!("cannot bind offscreen target");
            return false;
        };
        // (Binding should be nothing; when it isn't, the GPU was busy.)
        if bind.elapsed() > std::time::Duration::from_millis(4) {
            tracing::info!("slow frame on {name}: {:.1} ms binding the target", bind.elapsed().as_secs_f64() * 1e3);
        }
        if let Some(checks) = &data.dmabuf_checks {
            checks.frame_done();
        }
        match crate::color::drawing(output) {
            crate::color::Drawing::Plain => render_output(
                output,
                &state.space,
                overlay,
                &mut data.renderer,
                &mut fb,
                &mut screen.damage_tracker,
                // The single offscreen buffer always holds the last frame.
                1,
                state.overview.as_ref(),
                desktop_color,
                locked,
                fit,
            )
            .map(|r| {
                note_resting_damage(r.damage);
                (r.damage.is_some(), r.sync, r.states)
            }),
            crate::color::Drawing::Sdr(target) => {
                data.renderer.set_color_target(Some(target));
                let r = render_output(output, &state.space, overlay, &mut data.renderer, &mut fb, &mut screen.damage_tracker, 1, state.overview.as_ref(), desktop_color, locked, fit)
                    .map(|r| (r.damage.is_some(), r.sync, r.states));
                data.renderer.set_color_target(None);
                r
            }
            crate::color::Drawing::Hdr { blend, signal } => {
                drop(fb);
                // Composed into the blending buffer, then what changed
                // encoded into the screen's signal.
                let size = smithay::backend::renderer::Texture::size(&screen.target);
                let size: Size<i32, smithay::utils::Physical> = (size.w, size.h).into();
                if screen.hdr.as_ref().is_none_or(|h| h.size() != size) {
                    let Ok(t) = data.renderer.create_buffer(Fourcc::Abgr16161616f, (size.w, size.h).into()) else {
                        warn!("no float buffer for HDR");
                        return false;
                    };
                    screen.hdr = Some(crate::color::HdrFrame::new(t, size, output.current_scale().fractional_scale()));
                }
                let hdr = screen.hdr.as_mut().expect("made above");
                data.renderer.set_color_target(Some(blend));
                let composed = match data.renderer.bind(&mut hdr.texture) {
                    Ok(mut fb) => render_output(output, &state.space, overlay, &mut data.renderer, &mut fb, &mut hdr.tracker, 1, state.overview.as_ref(), desktop_color, locked, fit)
                        .map(|r| (r.damage.cloned(), r.states)),
                    Err(e) => Err(smithay::backend::renderer::damage::Error::Rendering(e)),
                };
                data.renderer.set_color_target(Some(signal));
                let out = composed.and_then(|(damage, states)| {
                    hdr.drawn(damage.as_ref());
                    let element = hdr.element();
                    let mut fb = data.renderer.bind(&mut screen.target).map_err(smithay::backend::renderer::damage::Error::Rendering)?;
                    let r = screen.damage_tracker.render_output(&mut data.renderer, &mut fb, 1, &[element], smithay::backend::renderer::Color32F::BLACK)?;
                    Ok((damage.is_some(), r.sync, states))
                });
                data.renderer.set_color_target(None);
                out
            }
        }
    };
    let new = match result {
        Ok((damaged, sync, states)) => {
            // Something new to see, not just the keep-warm pixel.
            let seen = damaged && watched && crate::render::content_changed();
            state.backend_data.screens[index].drawn = Some(sync);
            // Without this every surface counts as off-screen and Smithay
            // throttles its frame callbacks to one a second.
            update_primary_scanout_output(&state.space, output, &state.dnd_icon, &state.cursor_status, &states);
            if damaged {
                let mut feedback = take_presentation_feedback(output, &state.space, &states);
                feedback.presented(frame_target, Refresh::fixed(frame), 0, wp_presentation_feedback::Kind::empty());
                // (A key or a click followed to the display: a screen with
                // no display shows a frame as it is drawn.)
                crate::state::felt_framed(&mut state.felt, &state.space, output);
                crate::state::felt_shown(&mut state.felt, output);
                // So do the windows programs watch (a mirror's frames
                // don't count).
                if source.is_none() {
                    let mut drawn = state.sight_drawn(output);
                    drawn.confirm(&states);
                    state.sight_presented(drawn, frame_target.into());
                }
            }
            let t = std::time::Instant::now();
            state.post_repaint(output, None, &states);
            state.timings.phase("post_repaint", t);
            // Watchers take a picture now (Agent Screens' Live).
            if seen {
                state.ipc.broadcast(olo_protocol::Event::Painted { output: name.clone() });
            }
            damaged
        }
        Err(e) => {
            warn!("headless render: {e:?}");
            false
        }
    };
    state.timings.frame(&name, start.elapsed());
    new
}

#[cfg(test)]
mod render_node_tests {
    /// A headless app_server draws on the card the computer started
    /// on, whichever card's driver took the lower number.
    #[test]
    fn the_boot_gpus_node_whatever_its_number() {
        let scratch = tempfile::tempdir().unwrap();
        let sys = scratch.path();
        let pci = sys.join("bus/pci/devices");
        let (first, second) = (pci.join("0000:00:02.0"), pci.join("0000:01:00.0"));
        for (dir, card, class, boot, node) in [(&first, "card1", "0x038000", None, "renderD129"), (&second, "card0", "0x030000", Some("0"), "renderD128")] {
            let card = sys.join("class/drm").join(card);
            std::fs::create_dir_all(&card).unwrap();
            std::fs::create_dir_all(dir.join("drm").join(node)).unwrap();
            std::os::unix::fs::symlink(dir, card.join("device")).unwrap();
            std::fs::write(dir.join("class"), class).unwrap();
            if let Some(boot) = boot {
                std::fs::write(dir.join("boot_vga"), boot).unwrap();
            }
        }
        assert_eq!(super::boot_gpu_node(sys), Some("/dev/dri/renderD129".into()));
        std::fs::write(sys.join("class/drm/card0/boot_display"), "1").unwrap();
        assert_eq!(super::boot_gpu_node(sys), Some("/dev/dri/renderD128".into()));
        // The boot card has no render node. Use the normal EGL fallback.
        std::fs::remove_dir(second.join("drm/renderD128")).unwrap();
        assert_eq!(super::boot_gpu_node(sys), None);
    }
}

#[cfg(test)]
mod gpu_timing {
    use smithay::{
        backend::{
            allocator::{Fourcc, gbm::GbmDevice},
            egl::{EGLContext, EGLDisplay},
            renderer::{
                Bind, Color32F, Frame, ImportMem, Offscreen, Renderer,
                gles::{GlesRenderer, GlesTexture},
            },
        },
        utils::{Buffer, Rectangle, Size, Transform},
    };
    use std::time::Instant;

    /// What putting small pictures (a tab's look) on the GPU costs: new
    /// textures against writing into one made before, with the GPU idle
    /// and busy drawing a full frame (`cargo test --release -p app_server
    /// gpu_upload_timing -- --ignored --nocapture`).
    #[test]
    #[ignore]
    fn gpu_upload_timing() {
        let node = super::render_node().expect("a render node");
        let file = std::fs::OpenOptions::new().read(true).write(true).open(&node).unwrap();
        let gbm = GbmDevice::new(file).unwrap();
        let egl = unsafe { EGLDisplay::new(gbm) }.unwrap();
        let context = EGLContext::new(&egl).unwrap();
        let mut r = unsafe { GlesRenderer::new(context) }.unwrap();
        let (w, h) = (147, 31);
        let data = vec![0x80u8; (w * h * 4) as usize];
        let size: Size<i32, Buffer> = (w, h).into();
        let screen: Size<i32, Buffer> = (3456, 2234).into();
        let mut target: GlesTexture = r.create_buffer(Fourcc::Abgr8888, screen).unwrap();
        let big = r.import_memory(&vec![0x40u8; (1600 * 1000 * 4) as usize], Fourcc::Abgr8888, (1600, 1000).into(), false).unwrap();
        let mut busy = |r: &mut GlesRenderer| {
            let mut fb = r.bind(&mut target).unwrap();
            let s = (3456, 2234).into();
            let mut f = r.render(&mut fb, s, Transform::Normal).unwrap();
            let all = Rectangle::from_size(s);
            f.clear(Color32F::new(0.2, 0.2, 0.2, 1.0), &[all]).unwrap();
            for _ in 0..20 {
                f.render_texture_from_to(&big, Rectangle::from_size((1600.0, 1000.0).into()), all, &[all], &[], Transform::Normal, 0.5, None, &[]).unwrap();
            }
            let _ = f.finish().unwrap();
        };
        let ms = |t: Instant| t.elapsed().as_secs_f64() * 1e3;
        let report = |what: &str, times: &mut Vec<f64>| {
            times.sort_by(f64::total_cmp);
            eprintln!("{what:40} median {:.3} ms, worst {:.3} ms", times[times.len() / 2], times[times.len() - 1]);
        };
        for gpu_busy in [false, true] {
            let mut fresh = Vec::new();
            let mut kept = Vec::new();
            let reused = r.import_memory(&data, Fourcc::Abgr8888, size, false).unwrap();
            let mut textures = Vec::new();
            for _ in 0..60 {
                if gpu_busy {
                    busy(&mut r);
                }
                let t = Instant::now();
                textures.push(r.import_memory(&data, Fourcc::Abgr8888, size, false).unwrap());
                fresh.push(ms(t));
                if textures.len() > 6 {
                    textures.remove(0);
                }
                if gpu_busy {
                    busy(&mut r);
                }
                let t = Instant::now();
                r.update_memory(&reused, &data, Rectangle::from_size(size)).unwrap();
                kept.push(ms(t));
            }
            let when = if gpu_busy { "GPU busy" } else { "GPU idle" };
            report(&format!("new texture, {when}"), &mut fresh);
            report(&format!("into one made before, {when}"), &mut kept);
        }
        let mut frames = Vec::new();
        for _ in 0..30 {
            let t = Instant::now();
            busy(&mut r);
            frames.push(ms(t));
        }
        report("a full frame's commands", &mut frames);
    }
}

/// `OLO_HEADLESS_PANEL`: "WxH" millimetres, then a stripe order (`rgb`,
/// `bgr`, `vrgb`, `vbgr`, `none`), for every headless screen.
fn headless_panel() -> ((i32, i32), Subpixel) {
    let Ok(v) = std::env::var("OLO_HEADLESS_PANEL") else {
        return ((0, 0), Subpixel::Unknown);
    };
    let mut parts = v.split(',');
    let mm = parts.next().and_then(|s| s.split_once('x')).and_then(|(w, h)| Some((w.trim().parse().ok()?, h.trim().parse().ok()?))).unwrap_or((0, 0));
    let subpixel = match parts.next().map(str::trim) {
        Some("rgb") => Subpixel::HorizontalRgb,
        Some("bgr") => Subpixel::HorizontalBgr,
        Some("vrgb") => Subpixel::VerticalRgb,
        Some("vbgr") => Subpixel::VerticalBgr,
        Some("none") => Subpixel::None,
        _ => Subpixel::Unknown,
    };
    (mm, subpixel)
}

/// A screen's buffer as it holds it (8 bits a channel, top row first).
fn read_target(renderer: &mut GlesRenderer, target: &mut GlesTexture) -> Result<image::RgbaImage, String> {
    use smithay::backend::renderer::{ExportMem, Texture, TextureMapping};
    let size = target.size();
    let fb = renderer.bind(target).map_err(|e| e.to_string())?;
    let mapping = renderer.copy_framebuffer(&fb, smithay::utils::Rectangle::from_size(size), Fourcc::Abgr8888).map_err(|e| e.to_string())?;
    drop(fb);
    let flipped = mapping.flipped();
    let bytes = renderer.map_texture(&mapping).map_err(|e| e.to_string())?.to_vec();
    let mut img = image::RgbaImage::from_raw(size.w as u32, size.h as u32, bytes).ok_or("the screen's size")?;
    // (GL's rows come bottom up from a texture drawn into as the screen
    // is: the mapping says unflipped.)
    if !flipped {
        img = image::imageops::flip_vertical(&img);
    }
    Ok(img)
}

#[cfg(test)]
mod gpu_priority_tests {
    use smithay::backend::egl::context::ContextPriority;

    /// A headless desktop never asks the GPU for less than the ordinary
    /// priority: below it a job can wait for as long as the GPU is busy,
    /// and the driver resets the GPU for everyone at five seconds.
    #[test]
    fn a_headless_desktop_never_asks_for_less_than_ordinary() {
        assert!(matches!(super::gpu_priority(false), ContextPriority::Medium));
        assert!(matches!(super::gpu_priority(true), ContextPriority::High));
    }
}

#[cfg(test)]
mod frame_time_tests {
    use super::*;

    /// A screen nobody sits at is drawn thirty times a second at the
    /// most, at 60 and at 120 Hz; the person's own at its mode's rate.
    #[test]
    fn an_agents_screen_is_never_drawn_faster_than_thirty() {
        let ms = |mhz, unattended| frame_time_at(mhz, unattended).as_micros();
        assert_eq!((ms(60_000, true), ms(120_000, true), ms(24_000, true)), (33_333, 33_333, 41_666));
        assert_eq!((ms(60_000, false), ms(120_000, false)), (16_666, 8_333));
    }
}
