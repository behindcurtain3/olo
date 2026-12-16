use olo_sync::Mutex;
use std::mem;
use std::sync::Arc;

use tracing::debug;
use wayland_protocols::wp::text_input::zv3::server::zwp_text_input_v3::{
    self, ChangeCause, ContentHint, ContentPurpose, ZwpTextInputV3,
};
use wayland_server::backend::{ClientId, ObjectId};
use wayland_server::{Resource, protocol::wl_surface::WlSurface};

use crate::input::SeatHandler;
use crate::utils::{Logical, Rectangle};
use crate::wayland::{Dispatch2, input_method::InputMethodHandle, text_input::TextInputActivation};

#[derive(Default, Debug)]
pub(crate) struct TextInput {
    instances: Vec<Instance>,
    focus: Option<WlSurface>,
    active_text_input_id: Option<ObjectId>,
    compositor_input_method: bool,
    /// (Olo) A client's input method (`zwp_input_method_v2`) is bound.
    input_method: bool,
}

impl TextInput {
    /// (Olo) Whether an input method serves the focused client's
    /// text-inputs: a client's, or the compositor acting as one. They have
    /// heard `enter` while one does.
    fn served(&self) -> bool {
        self.input_method || self.compositor_input_method
    }

    fn with_focused_client_all_text_inputs<F>(&mut self, mut f: F)
    where
        F: FnMut(&ZwpTextInputV3, &WlSurface, u32),
    {
        if let Some(surface) = self.focus.as_ref().filter(|surface| surface.is_alive()) {
            for text_input in self.instances.iter() {
                let instance_id = text_input.instance.id();
                if instance_id.same_client_as(&surface.id()) {
                    f(&text_input.instance, surface, text_input.serial);
                }
            }
        };
    }

    fn with_active_text_input<F>(&mut self, mut f: F)
    where
        F: FnMut(&ZwpTextInputV3, &WlSurface, u32),
    {
        let active_id = match &self.active_text_input_id {
            Some(active_text_input_id) => active_text_input_id,
            None => return,
        };

        let surface = match self.focus.as_ref().filter(|surface| surface.is_alive()) {
            Some(surface) => surface,
            None => return,
        };

        let surface_id = surface.id();
        if let Some(text_input) = self
            .instances
            .iter()
            .filter(|instance| instance.instance.id().same_client_as(&surface_id))
            .find(|instance| &instance.instance.id() == active_id)
        {
            f(&text_input.instance, surface, text_input.serial);
        }
    }
}

/// Handle to text input instances
#[derive(Default, Debug, Clone)]
pub struct TextInputHandle {
    pub(crate) inner: Arc<Mutex<TextInput>>,
}

impl TextInputHandle {
    pub(super) fn add_instance(&self, instance: &ZwpTextInputV3) {
        let mut inner = self.inner.lock().unwrap();
        inner.instances.push(Instance {
            instance: instance.clone(),
            serial: 0,
            pending_state: Default::default(),
            committed: Default::default(),
        });
        // (Olo) One made by the client with the keyboard (clients bind
        // text-input lazily) hears `enter` now if an input method serves
        // the client, the compositor too: itself alone, as the others
        // heard theirs already.
        if inner.served() {
            if let Some(focus) = inner
                .focus
                .as_ref()
                .filter(|focus| focus.is_alive() && focus.id().same_client_as(&instance.id()))
            {
                instance.enter(focus);
            }
        }
    }

    fn increment_serial(&self, text_input: &ZwpTextInputV3) {
        if let Some(instance) = self
            .inner
            .lock()
            .unwrap()
            .instances
            .iter_mut()
            .find(|instance| instance.instance == *text_input)
        {
            instance.serial += 1
        }
    }

    /// Return the currently focused surface.
    pub fn focus(&self) -> Option<WlSurface> {
        self.inner.lock().unwrap().focus.clone()
    }

    /// Advance the focus for the client to `surface`.
    ///
    /// This doesn't send any 'enter' or 'leave' events.
    pub fn set_focus(&self, surface: Option<WlSurface>) {
        self.inner.lock().unwrap().focus = surface;
    }

    /// Send `leave` on the text-input instance for the currently focused
    /// surface.
    pub fn leave(&self) {
        let mut inner = self.inner.lock().unwrap();
        // Leaving clears the active text input.
        inner.active_text_input_id = None;
        // (Olo) And what its client said of its fields: it says it again
        // when it next enables one.
        if let Some(focus) = inner.focus.clone() {
            for instance in inner
                .instances
                .iter_mut()
                .filter(|instance| instance.instance.id().same_client_as(&focus.id()))
            {
                instance.committed = Committed::default();
            }
        }
        // NOTE: we implement it in a symmetrical way with `enter`.
        inner.with_focused_client_all_text_inputs(|text_input, focus, _| {
            text_input.leave(focus);
        });
    }

    /// Send `enter` on the text-input instance for the currently focused
    /// surface.
    pub fn enter(&self) {
        let mut inner = self.inner.lock().unwrap();
        // NOTE: protocol states that if we have multiple text inputs enabled, `enter` must
        // be send for each of them.
        inner.with_focused_client_all_text_inputs(|text_input, focus, _| {
            text_input.enter(focus);
        });
    }

    /// Have the compositor act as the input method for this seat.
    ///
    /// While enabled, `enter` is delivered to the focused text-input even when no real
    /// `zwp_input_method_v2` is bound, so the compositor can `commit_string` into it (e.g. for
    /// remote-desktop text injection). Toggling this sends `enter`/`leave` for the current
    /// focus immediately; subsequent focus changes are handled by the keyboard focus logic.
    ///
    /// (Olo) While a client's input method is bound, it serves the text-inputs either way:
    /// toggling this then sends nothing, and a field of the focused client stays on.
    pub fn set_compositor_input_method(&self, active: bool) {
        let (was, now) = {
            let mut inner = self.inner.lock().unwrap();
            if inner.compositor_input_method == active {
                return;
            }
            let was = inner.served();
            inner.compositor_input_method = active;
            (was, inner.served())
        };
        match (was, now) {
            (false, true) => self.enter(),
            (true, false) => self.leave(),
            _ => {}
        }
    }

    /// (Olo) A client's input method was bound (`true`) or went
    /// (`false`). The focused client's text-inputs hear `enter` when one
    /// serves them now and none did, and `leave` when none does now.
    /// Where the compositor serves them before and after, they hear
    /// `leave` and then `enter`: they turn their field on afresh for the
    /// input method that serves it now, which hears what it is
    /// (`activate`), and what the one before was composing goes.
    pub(crate) fn set_input_method_bound(&self, bound: bool) {
        let was = {
            let mut inner = self.inner.lock().unwrap();
            if inner.input_method == bound {
                return;
            }
            let was = inner.served();
            inner.input_method = bound;
            was
        };
        if was {
            self.leave();
        }
        if self.inner.lock().unwrap().served() {
            self.enter();
        }
    }

    /// Whether the compositor is currently acting as the input method for this seat
    /// (see [`set_compositor_input_method`](Self::set_compositor_input_method)).
    pub fn compositor_input_method(&self) -> bool {
        self.inner.lock().unwrap().compositor_input_method
    }

    /// The `discard_state` is used when the input-method signaled that
    /// the state should be discarded and wrong serial sent.
    pub fn done(&self, discard_state: bool) {
        let mut inner = self.inner.lock().unwrap();
        inner.with_active_text_input(|text_input, _, serial| {
            if discard_state {
                debug!("discarding text-input state due to serial");
                // Discarding is done by sending non-matching serial.
                text_input.done(0);
            } else {
                text_input.done(serial);
            }
        });
    }

    /// Access the text-input instances for the currently focused surface.
    pub fn with_focused_text_input<F>(&self, mut f: F)
    where
        F: FnMut(&ZwpTextInputV3, &WlSurface),
    {
        let mut inner = self.inner.lock().unwrap();
        inner.with_focused_client_all_text_inputs(|ti, surface, _| {
            f(ti, surface);
        });
    }

    /// (Olo) What the active text-input for the currently focused surface
    /// last committed since it was enabled: its content type, its cursor
    /// rectangle (surface-local) and the text around its cursor, as its
    /// client said them. None while no text-input is active there.
    pub fn active_state(&self) -> Option<ActiveTextInput> {
        let inner = self.inner.lock().unwrap();
        let active = inner.active_text_input_id.clone()?;
        let surface = inner.focus.clone().filter(|surface| surface.is_alive())?;
        let mut found = None;
        if let Some(instance) = inner
            .instances
            .iter()
            .filter(|instance| instance.instance.id().same_client_as(&surface.id()))
            .find(|instance| instance.instance.id() == active)
        {
            found = Some(ActiveTextInput {
                id: active,
                surface,
                content_type: instance.committed.content_type,
                cursor_rectangle: instance.committed.cursor_rectangle,
                surrounding_text: instance.committed.surrounding_text.clone(),
            });
        }
        found
    }

    /// Access the active text-input instance for the currently focused surface.
    pub fn with_active_text_input<F>(&self, mut f: F)
    where
        F: FnMut(&ZwpTextInputV3, &WlSurface),
    {
        let mut inner = self.inner.lock().unwrap();
        inner.with_active_text_input(|ti, surface, _| {
            f(ti, surface);
        });
    }

    /// Call the callback with the serial of the active text_input or with the passed
    /// `default` one when empty.
    pub(crate) fn active_text_input_serial_or_default<F>(&self, default: u32, mut callback: F)
    where
        F: FnMut(u32),
    {
        let mut inner = self.inner.lock().unwrap();
        let mut should_default = true;
        inner.with_active_text_input(|_, _, serial| {
            should_default = false;
            callback(serial);
        });
        if should_default {
            callback(default)
        }
    }
}

/// User data of ZwpTextInputV3 object
#[derive(Debug)]
pub struct TextInputUserData {
    pub(super) handle: TextInputHandle,
    pub(crate) input_method_handle: InputMethodHandle,
}

impl<D> Dispatch2<ZwpTextInputV3, D> for TextInputUserData
where
    D: SeatHandler,
    D: TextInputActivation,
    D: 'static,
{
    fn request(
        &self,
        state: &mut D,
        _client: &wayland_server::Client,
        resource: &ZwpTextInputV3,
        request: zwp_text_input_v3::Request,
        _dhandle: &wayland_server::DisplayHandle,
        _data_init: &mut wayland_server::DataInit<'_, D>,
    ) {
        // Always increment serial to not desync with clients.
        if matches!(request, zwp_text_input_v3::Request::Commit) {
            self.handle.increment_serial(resource);
        }

        // Discard requests without any active input method instance, unless the compositor
        // itself is acting as the input method for this seat (the text-injection escape hatch).
        // In that case we still process enable/commit so the focused client becomes the active
        // text input and the compositor can `commit_string` into it.
        if !self.input_method_handle.has_instance() && !self.handle.compositor_input_method() {
            debug!("discarding text-input request without IME running");
            return;
        }

        let focus = match self.handle.focus() {
            Some(focus) if focus.id().same_client_as(&resource.id()) => focus,
            _ => {
                debug!("discarding text-input request for unfocused client");
                return;
            }
        };

        let mut guard = self.handle.inner.lock().unwrap();
        let pending_state = match guard.instances.iter_mut().find_map(|instance| {
            if instance.instance == *resource {
                Some(&mut instance.pending_state)
            } else {
                None
            }
        }) {
            Some(pending_state) => pending_state,
            None => {
                debug!("got request for untracked text-input");
                return;
            }
        };

        match request {
            zwp_text_input_v3::Request::Enable => {
                pending_state.enable = Some(true);
            }
            zwp_text_input_v3::Request::Disable => {
                pending_state.enable = Some(false);
            }
            zwp_text_input_v3::Request::SetSurroundingText { text, cursor, anchor } => {
                pending_state.surrounding_text = Some((text, cursor as u32, anchor as u32));
            }
            zwp_text_input_v3::Request::SetTextChangeCause { cause } => {
                // Guard against clients sending us unknown values from future versions.
                let cause = cause.into_result().unwrap_or(ChangeCause::Other);
                pending_state.text_change_cause = Some(cause);
            }
            zwp_text_input_v3::Request::SetContentType { hint, purpose } => {
                // Guard against clients sending us unknown values from future versions.
                let hint = ContentHint::from_bits_truncate(u32::from(hint));
                let purpose = purpose.into_result().unwrap_or(ContentPurpose::Normal);
                pending_state.content_type = Some((hint, purpose));
            }
            zwp_text_input_v3::Request::SetCursorRectangle { x, y, width, height } => {
                pending_state.cursor_rectangle = Some(Rectangle::new((x, y).into(), (width, height).into()));
            }
            zwp_text_input_v3::Request::Commit => {
                let mut new_state = mem::take(pending_state);
                let _ = pending_state;
                if guard.active_text_input_id.is_some() && guard.active_text_input_id != Some(resource.id()) {
                    debug!("discarding text_input request since we already have an active one");
                    return;
                }

                // (Olo) What it says from now on, kept for the compositor to
                // read (`active_state`): enabling (or disabling) starts it
                // afresh, as the protocol resets the state then, and a field
                // turned off keeps nothing.
                if new_state.enable.is_some() || guard.active_text_input_id == Some(resource.id()) {
                    if let Some(instance) = guard
                        .instances
                        .iter_mut()
                        .find(|instance| instance.instance == *resource)
                    {
                        if new_state.enable.is_some() {
                            instance.committed = Committed::default();
                        }
                        if new_state.enable != Some(false) {
                            instance.committed.keep(&new_state);
                        }
                    }
                }
                let active_text_input_id = &mut guard.active_text_input_id;

                match new_state.enable {
                    Some(true) => {
                        *active_text_input_id = Some(resource.id());
                        // Drop the guard before calling to other subsystem.
                        drop(guard);
                        self.input_method_handle.activate_input_method(state, &focus);
                        state.activated(new_state.content_type);
                    }
                    Some(false) => {
                        *active_text_input_id = None;
                        // Drop the guard before calling to other subsystem.
                        drop(guard);
                        self.input_method_handle.deactivate_input_method(state);
                        state.deactivated();
                        return;
                    }
                    None => {
                        if *active_text_input_id != Some(resource.id()) {
                            debug!("discarding text_input requests before enabling it");
                            return;
                        }

                        // Let the compositor read the new state without holding the lock.
                        drop(guard);
                        state.text_input_updated();
                    }
                }

                if let Some((text, cursor, anchor)) = new_state.surrounding_text.take() {
                    self.input_method_handle.with_instance(move |input_method| {
                        input_method.object.surrounding_text(text, cursor, anchor)
                    });
                }

                if let Some(cause) = new_state.text_change_cause.take() {
                    self.input_method_handle.with_instance(move |input_method| {
                        input_method.object.text_change_cause(cause);
                    });
                }

                if let Some((hint, purpose)) = new_state.content_type.take() {
                    self.input_method_handle.with_instance(move |input_method| {
                        input_method.object.content_type(hint, purpose);
                    });
                }

                if let Some(rect) = new_state.cursor_rectangle.take() {
                    self.input_method_handle
                        .set_text_input_rectangle::<D>(state, rect);
                }

                self.input_method_handle.with_instance(|input_method| {
                    input_method.done();
                });
            }
            zwp_text_input_v3::Request::Destroy => {
                // Nothing to do
            }
            _ => unreachable!(),
        }
    }

    fn destroyed(&self, state: &mut D, _client: ClientId, text_input: &ZwpTextInputV3) {
        let destroyed_id = text_input.id();
        let deactivate_im = {
            let mut inner = self.handle.inner.lock().unwrap();
            inner.instances.retain(|inst| inst.instance.id() != destroyed_id);
            let destroyed_focused = inner
                .focus
                .as_ref()
                .map(|focus| focus.id().same_client_as(&destroyed_id))
                .unwrap_or(true);

            // Deactivate IM when we either lost focus entirely or destroyed text-input for the
            // currently focused client.
            destroyed_focused
                && !inner
                    .instances
                    .iter()
                    .any(|inst| inst.instance.id().same_client_as(&destroyed_id))
        };

        if deactivate_im {
            self.input_method_handle.deactivate_input_method(state);
            state.deactivated();
        }
    }
}

#[derive(Debug)]
struct Instance {
    instance: ZwpTextInputV3,
    serial: u32,
    pending_state: TextInputState,
    /// (Olo) What it committed since it was last enabled.
    committed: Committed,
}

/// (Olo) A text-input's state as committed: what [`TextInputHandle::active_state`]
/// tells of the active one.
#[derive(Debug, Default)]
struct Committed {
    content_type: Option<(ContentHint, ContentPurpose)>,
    cursor_rectangle: Option<Rectangle<i32, Logical>>,
    surrounding_text: Option<(String, u32, u32)>,
}

impl Committed {
    /// What a commit says, kept. A field for a password, a PIN or
    /// anything hidden or sensitive keeps no text round its caret, whatever
    /// its client sends.
    fn keep(&mut self, state: &TextInputState) {
        if let Some(content_type) = state.content_type {
            self.content_type = Some(content_type);
        }
        if let Some(rect) = state.cursor_rectangle {
            self.cursor_rectangle = Some(rect);
        }
        if self.secret() {
            self.surrounding_text = None;
        } else if let Some(text) = &state.surrounding_text {
            self.surrounding_text = Some(text.clone());
        }
    }

    fn secret(&self) -> bool {
        self.content_type.is_some_and(|(hint, purpose)| {
            hint.intersects(ContentHint::SensitiveData | ContentHint::HiddenText)
                || matches!(purpose, ContentPurpose::Password | ContentPurpose::Pin)
        })
    }
}

/// (Olo) The active text-input of the focused surface, as its client last
/// committed it: see [`TextInputHandle::active_state`].
#[derive(Debug, Clone, PartialEq)]
pub struct ActiveTextInput {
    /// The text input object that owns this state.
    pub id: ObjectId,
    /// The surface it types into.
    pub surface: WlSurface,
    /// Its content hint and purpose, if it said them.
    pub content_type: Option<(ContentHint, ContentPurpose)>,
    /// Its cursor rectangle, surface-local, if it said one.
    pub cursor_rectangle: Option<Rectangle<i32, Logical>>,
    /// The text around its cursor (UTF-8), and the cursor's and the
    /// selection anchor's byte offsets in it, if it said them.
    pub surrounding_text: Option<(String, u32, u32)>,
}

#[derive(Debug, Default)]
struct TextInputState {
    enable: Option<bool>,
    surrounding_text: Option<(String, u32, u32)>,
    content_type: Option<(ContentHint, ContentPurpose)>,
    cursor_rectangle: Option<Rectangle<i32, Logical>>,
    text_change_cause: Option<ChangeCause>,
}
