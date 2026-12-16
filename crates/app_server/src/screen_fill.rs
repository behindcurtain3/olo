//! Guarded text delivery for Agent Screens. The pin lives in this
//! compositor and is withdrawn when its keyboard focus leaves. Each
//! dispatch checks the actual seat and text-input surface in one turn.

use std::time::{Duration, Instant};

use olo_protocol::{
    Reply, WindowId,
    screen_fill::{Refusal, SecretText},
};
use smithay::{
    backend::renderer::utils::with_renderer_surface_state,
    desktop::PopupManager,
    reexports::{
        calloop::{
            RegistrationToken,
            timer::{TimeoutAction, Timer},
        },
        wayland_server::{Resource, protocol::wl_surface::WlSurface},
    },
    utils::IsAlive,
    wayland::{input_method::InputMethodSeat, text_input::TextInputSeat},
};

use crate::{
    focus::KeyboardFocusTarget,
    state::{AnvilState, Backend},
};

const LIFETIME: Duration = Duration::from_secs(90);

#[derive(Default)]
pub(crate) struct State {
    pin: Option<Pin>,
    timer: Option<RegistrationToken>,
    offered: bool,
}

impl State {
    /// Whether app_server offers to be the focused window's input method
    /// for a fill.
    pub(crate) fn offering(&self) -> bool {
        self.offered
    }

    /// Whether a fill holds the keyboard on a window (from its begin to
    /// its end): no accents show meanwhile.
    pub(crate) fn pinned(&self) -> bool {
        self.pin.is_some()
    }
}

impl std::fmt::Debug for State {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ScreenFill").field("pinned", &self.pin.is_some()).field("offered", &self.offered).finish()
    }
}

struct Pin {
    // New for each pin, even across compositor restarts. A token from an
    // earlier focus generation can never authorize a later window.
    guard: String,
    window: WindowId,
    surface: WlSurface,
    until: Instant,
}

impl<B: Backend> AnvilState<B> {
    fn fill_surface(&self, window: WindowId) -> Result<WlSurface, Refusal> {
        if self.lock.locked() {
            return Err(Refusal::Locked);
        }
        let keyboard = self.seat.get_keyboard().ok_or(Refusal::WindowNotFocused)?;
        if keyboard.is_grabbed() || self.pointer.is_grabbed() || self.seat.input_method().keyboard_grabbed() {
            return Err(Refusal::KeyboardGrabbed);
        }
        let focused = match keyboard.current_focus() {
            Some(KeyboardFocusTarget::Window(w)) => w,
            Some(KeyboardFocusTarget::Popup(_)) => return Err(Refusal::PopupOpen),
            _ => return Err(Refusal::WindowNotFocused),
        };
        let window = self.space.elements().find(|w| w.id() == window && w.0 == focused).ok_or(Refusal::WindowNotFocused)?;
        let surface = window.wl_surface().filter(|w| w.is_alive()).ok_or(Refusal::WindowNotFocused)?;
        if !with_renderer_surface_state(&surface, |s| s.buffer().is_some()).unwrap_or(false) {
            return Err(Refusal::WindowNotFocused);
        }
        // A window with a live popup may route keyboard input there. Keep
        // the guard off even if the seat still names the toplevel.
        if PopupManager::popups_for_surface(&surface).any(|(p, _)| p.alive()) {
            return Err(Refusal::PopupOpen);
        }
        Ok(surface.into_owned())
    }

    pub(crate) fn screen_fill_begin(&mut self, window: WindowId) -> Reply {
        let surface = match self.fill_surface(window) {
            Ok(surface) => surface,
            Err(reason) => return Reply::ScreenFillRefused { reason },
        };
        let mut random = [0u8; 16];
        if getrandom::fill(&mut random).is_err() {
            return Reply::ScreenFillRefused { reason: Refusal::Unsupported };
        }
        self.screen_fill_cancel();
        // A held letter's accents put away: the fill goes in where the
        // caret is (`accents`).
        self.accents_reset();
        let Ok(timer) = self.handle.insert_source(Timer::from_duration(LIFETIME), |_, _, state| {
            state.screen_fill.timer = None;
            state.screen_fill_cancel();
            TimeoutAction::Drop
        }) else {
            return Reply::ScreenFillRefused { reason: Refusal::Unsupported };
        };
        let guard = format!("{:032x}", u128::from_ne_bytes(random));
        self.screen_fill.pin = Some(Pin { guard: guard.clone(), window, surface, until: Instant::now() + LIFETIME });
        self.screen_fill.timer = Some(timer);
        Reply::ScreenFillStarted { guard }
    }

    fn pinned_fill_surface(&self, guard: &str) -> Result<WlSurface, Refusal> {
        let pin = self.screen_fill.pin.as_ref().filter(|p| p.guard == guard && Instant::now() < p.until).ok_or(Refusal::FocusChanged)?;
        let surface = self.fill_surface(pin.window)?;
        if surface != pin.surface {
            return Err(Refusal::FocusChanged);
        }
        if self.inserting.pending() || self.seat.input_method().has_instance() {
            return Err(Refusal::KeyboardGrabbed);
        }
        Ok(surface)
    }

    pub(crate) fn screen_fill_ready(&mut self, guard: &str) -> Reply {
        let surface = match self.pinned_fill_surface(guard) {
            Ok(surface) => surface,
            Err(reason) => return Reply::ScreenFillRefused { reason },
        };
        let input = self.seat.text_input().clone();
        let mut supported = false;
        input.with_focused_text_input(|_, owner| supported |= owner == &surface);
        if !supported {
            return Reply::ScreenFillRefused { reason: Refusal::NoTextInput };
        }
        if !self.screen_fill.offered {
            self.screen_fill.offered = true;
            input.set_compositor_input_method(true);
        }
        let mut ready = false;
        input.with_active_text_input(|_, owner| ready = owner == &surface);
        Reply::ScreenFillReady { ready }
    }

    pub(crate) fn screen_fill_chunk(&mut self, guard: &str, text: &mut SecretText) -> Reply {
        if text.0.len() > 4 || text.0.chars().count() != 1 || text.0.chars().any(char::is_control) {
            return Reply::ScreenFillRefused { reason: Refusal::InvalidInput };
        }
        let surface = match self.pinned_fill_surface(guard) {
            Ok(surface) => surface,
            Err(reason) => return Reply::ScreenFillRefused { reason },
        };
        let input = self.seat.text_input();
        let mut dispatched = false;
        input.with_active_text_input(|field, owner| {
            if owner == &surface && self.screen_fill.offered {
                field.commit_string(Some(std::mem::take(&mut text.0)));
                dispatched = true;
            }
        });
        if !dispatched {
            return Reply::ScreenFillRefused { reason: Refusal::NoTextInput };
        }
        input.done(false);
        Reply::ScreenFillDispatched
    }

    pub(crate) fn screen_fill_end(&mut self, guard: &str) -> Reply {
        if self.screen_fill.pin.as_ref().is_some_and(|p| p.guard == guard) {
            self.screen_fill_cancel();
        }
        Reply::Ok
    }

    pub(crate) fn screen_fill_surface_gone(&mut self, surface: &WlSurface) {
        if self.screen_fill.pin.as_ref().is_some_and(|p| &p.surface == surface) {
            self.screen_fill_cancel();
        }
    }

    pub(crate) fn screen_fill_cancel(&mut self) {
        if self.screen_fill.pin.take().is_none() {
            return;
        }
        if let Some(timer) = self.screen_fill.timer.take() {
            self.handle.remove(timer);
        }
        if std::mem::take(&mut self.screen_fill.offered) {
            // (Still the input method while accents may show: `accents`.)
            self.input_method_settle();
        }
    }
}
