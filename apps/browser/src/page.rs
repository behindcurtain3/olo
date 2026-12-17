//! The page is an input target and a place for Stage to show a buffer.
//! Scrolling and text layout belong to WebContent.

use super::{Browser, Msg};
use olo_browser_engine::{Action, Pointer, Viewport};
use olo_kit::{
    Bounds, Cx, Element, FocusHandle, InteractiveElement as _, KeyDownEvent, KeyUpEvent, Keystroke, Modifiers, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, NavigationDirection,
    ParentElement as _, Pixels, Point, ScrollDelta, ScrollKind, ScrollWheelEvent, Styled as _, TextInput, TouchPhase, agent, menu, metrics as m, point, px, style, theme,
};
use std::cell::Cell;

#[derive(Default)]
pub struct Page {
    pub focus: FocusHandle,
    pub viewport: Option<Viewport>,
    measured: Cell<Option<(u64, Viewport, bool, f64)>>,
    window_size: Cell<Option<olo_kit::Size<Pixels>>>,
    pub redisplay: bool,
    pub hz: f64,
    bounds: Cell<Bounds<Pixels>>,
    pressed: u8,
    preedit: String,
    pub dark: bool,
}

impl Page {
    pub fn origin(&self) -> Point<Pixels> {
        self.bounds.get().origin
    }

    pub fn composing(&self) -> bool {
        !self.preedit.is_empty()
    }

    pub fn current_viewport(&self, tab: u64, cx: &Cx<Browser>) -> Option<Viewport> {
        let (measured_tab, viewport, _, _) = self.measured.get()?;
        let size = cx.viewport_size();
        (measured_tab == tab
            && self.viewport == Some(viewport)
            && self.window_size.get() == Some(size)
            && f32::from(size.height) > super::ui::STATUS_LINE_THRESHOLD
            && viewport.scale == f64::from(cx.scale_factor()))
        .then_some(viewport)
    }

    pub fn reset(&mut self) {
        self.pressed = 0;
        self.preedit.clear();
        self.redisplay = false;
        self.measured.set(None);
        self.window_size.set(None);
        self.viewport = None;
    }
}

fn bits(m: Modifiers) -> u8 {
    (m.alt as u8) | ((m.control as u8) << 1) | ((m.shift as u8) << 2) | ((m.platform as u8) << 3)
}

fn button(button: MouseButton) -> u8 {
    match button {
        MouseButton::Left => 1,
        MouseButton::Right => 2,
        MouseButton::Middle => 4,
        MouseButton::Navigate(NavigationDirection::Back) => 8,
        MouseButton::Navigate(NavigationDirection::Forward) => 16,
    }
}

fn key_name(key: &str) -> String {
    match key {
        "enter" | "return" => "Return".to_owned(),
        "pageup" => "PageUp".to_owned(),
        "pagedown" => "PageDown".to_owned(),
        " " => "Space".to_owned(),
        "shift" => "LeftShift".to_owned(),
        "ctrl" | "control" => "LeftControl".to_owned(),
        "alt" => "LeftAlt".to_owned(),
        _ => {
            let mut result = key.to_string();
            if let Some(first) = result.get_mut(..1) {
                first.make_ascii_uppercase();
            }
            result
        }
    }
}

impl Browser {
    pub fn page_body(&self, body: Element, cx: &mut Cx<Self>) -> Element {
        let target = cx.messenger();
        let hz = cx.display_refresh_hz().unwrap_or(60.);
        let window_size = cx.viewport_size();
        let canvas = cx.canvas(move |v, g, area| {
            // Wayland places a subsurface at whole logical coordinates.
            // Use the rounded device bounds for input and viewport size too.
            let area = area.intersect(&g.clip());
            let place =
                Bounds::from_corners(point(px(f32::from(area.left()).ceil()), px(f32::from(area.top()).ceil())), point(px(f32::from(area.right()).floor()), px(f32::from(area.bottom()).floor())));
            if place.size.width < px(1.) || place.size.height < px(1.) {
                return;
            }
            let bounds = g.external_bounds(place);
            let scale = g.scale_factor();
            let pixels = |v: Pixels| (f32::from(v) * scale).round() as u32;
            let viewport = Viewport { width: pixels(bounds.size.width), height: pixels(bounds.size.height), scale: scale.into() };
            let palette = theme::palette();
            let tab = v.tab();
            let dark = palette.is_dark();
            let key = (tab.record.tab, viewport, dark, hz);
            if v.page.measured.replace(Some(key)) != Some(key) {
                target.send(Msg::Geometry(key.0, viewport, dark));
            }
            v.page.window_size.set(Some(window_size));
            v.page.bounds.set(bounds);
            style::fill_rect(g, bounds, style::c(palette.document_background));
            g.place_external(tab.surface, place);
            if !v.profile.private {
                agent::record(g, agent::Node { role: "Document", name: Some(tab.label().into()), value: Some(tab.origin().into()), bounds, enabled: true, ..Default::default() });
            }
        });
        let body = if self.tab().state.editing {
            let sensitive = self.tab().state.sensitive || self.tab().login.protecting();
            let purpose = if sensitive { olo_kit::TextPurpose::Password } else { olo_kit::TextPurpose::Normal };
            body.on_text_input(cx.text_input()).text_purpose(purpose)
        } else {
            body
        };
        body.on_focus_changed(cx.listener(|v, focused: &bool, cx| {
            if *focused {
                v.end_address_edit(cx);
            } else {
                if !v.tab().login.in_field_menu() && (cx.is_window_active() || !v.tab().login.authorizing_field()) {
                    v.interrupt_sign_in(cx);
                }
                v.cancel_input(cx);
            }
            v.action(Action::Focus { focused: *focused && cx.is_window_active() }, cx);
            v.sync_protection(cx);
        }))
        .on_any_mouse_down(cx.listener(|v, e: &MouseDownEvent, cx| {
            v.end_address_edit(cx);
            v.close_suggestions(cx);
            let b = button(e.button);
            if b >= 8 {
                v.action(if b == 8 { Action::Back } else { Action::Forward }, cx);
            } else {
                v.page.focus.focus(cx);
                v.page.pressed |= b;
                let mut input = v.pointer(0, e.position, e.modifiers);
                input.button = b;
                input.count = e.click_count.clamp(1, 3) as u8;
                v.input(Action::Pointer(input), cx);
            }
            cx.stop_propagation();
        }))
        .on_window_mouse_up(cx.listener(|v, e: &MouseUpEvent, cx| {
            let b = button(e.button);
            if v.page.pressed & b != 0 {
                v.page.pressed &= !b;
                let mut input = v.pointer(1, e.position, e.modifiers);
                input.button = b;
                input.count = e.click_count.clamp(1, 3) as u8;
                v.input(Action::Pointer(input), cx);
                if e.button == MouseButton::Left {
                    v.scan_after_action(false, cx);
                }
            }
        }))
        .on_window_mouse_move(cx.listener(|v, e: &MouseMoveEvent, cx| {
            if v.page.pressed != 0 || v.page.bounds.get().contains(&e.position) {
                let motion = v.pointer(2, e.position, e.modifiers);
                v.action(Action::Pointer(motion), cx);
            }
        }))
        .on_hover(cx.listener(|v, hover: &bool, cx| {
            if !hover && v.page.pressed == 0 {
                v.action(Action::Pointer(Pointer { kind: 3, ..Default::default() }), cx);
            }
        }))
        .on_scroll_wheel(cx.listener(|v, e: &ScrollWheelEvent, cx| {
            if v.credentials.is_some() {
                v.dismiss_suggestions(cx);
            }
            let mut event = v.pointer(5, e.position, e.modifiers);
            let delta = e.delta.pixel_delta(px(m::LIST_ROW));
            event.dx = -f64::from(f32::from(delta.x));
            event.dy = -f64::from(f32::from(delta.y));
            if let ScrollDelta::Lines(lines) = e.delta {
                event.ticks_x = -120. * f64::from(lines.x);
                event.ticks_y = -120. * f64::from(lines.y);
            }
            event.precise = e.delta.precise();
            event.phase = match (e.touch_phase, e.kind) {
                (TouchPhase::Ended, _) => 3,
                (_, ScrollKind::Wheel) => 0,
                (_, ScrollKind::Fingers) => 1,
                (_, ScrollKind::Glide) => 2,
            };
            #[cfg(any(debug_assertions, feature = "development"))]
            v.profile.trace.scroll();
            v.input(Action::Pointer(event), cx);
            cx.stop_propagation();
        }))
        .on_key_down(cx.listener(|v, event: &KeyDownEvent, cx| v.key(&event.keystroke, true, event.is_held, cx)))
        .on_key_up(cx.listener(|v, event: &KeyUpEvent, cx| v.key(&event.keystroke, false, false, cx)))
        .child(canvas.size_full())
    }

    pub fn drop_position(&self, at: Point<Pixels>) -> Option<(i32, i32)> {
        let size = self.page.viewport?;
        let pointer = self.pointer(0, at, Modifiers::default());
        let (x, y) = (pointer.x.round() as i32, pointer.y.round() as i32);
        (self.page.bounds.get().contains(&at) && (x as u32) < size.width && (y as u32) < size.height).then_some((x, y))
    }

    fn pointer(&self, kind: u8, at: Point<Pixels>, modifiers: Modifiers) -> Pointer {
        let origin = self.page.bounds.get().origin;
        let scale = self.page.viewport.map_or(1., |v| v.scale);
        Pointer {
            kind,
            x: f64::from(f32::from(at.x - origin.x)) * scale,
            y: f64::from(f32::from(at.y - origin.y)) * scale,
            modifiers: bits(modifiers),
            buttons: self.page.pressed,
            ..Default::default()
        }
    }

    fn key(&mut self, k: &Keystroke, down: bool, repeat: bool, cx: &mut Cx<Self>) {
        if !self.page.composing() && (menu::shortcut_command(cx, k).is_some() || olo_kit::tab_step(k) != 0) {
            return;
        }
        let code = k.key_char.as_deref().or_else(|| (k.key.len() == 1).then_some(k.key.as_str())).and_then(|s| s.chars().next());
        let code = code.unwrap_or(match k.key.as_str() {
            "space" => ' ',
            "enter" => '\r',
            "tab" => '\t',
            "backspace" => '\u{8}',
            _ => '\0',
        });
        if down && (matches!(k.key.as_str(), "backspace" | "delete") || (!code.is_control() && !k.modifiers.platform && !k.modifiers.control)) {
            self.interrupt_sign_in(cx);
        }
        self.input(
            Action::Key {
                down,
                key: key_name(&k.key),
                code: code.into(),
                physical: cx.physical_keycode(),
                modifiers: bits(k.modifiers),
                repeat,
                insert: down && !self.page.composing() && !k.modifiers.platform && !k.modifiers.control,
            },
            cx,
        );
        if !down && k.key == "enter" {
            self.scan_after_action(false, cx);
        }
        // A handled key must not also arrive as a text insertion.
        cx.stop_propagation();
    }

    pub fn sync_input_method(&self, protected: bool, cx: &mut Cx<Self>) {
        // The address bar and Find publish their own selections.
        if !self.page.focus.is_focused(cx) {
            return;
        }
        if protected || !self.showing_page() || !cx.is_window_active() || !self.tab().state.editing {
            cx.set_ime_surrounding_text(None);
        } else {
            cx.set_ime_surrounding_text(self.tab().state.surrounding.as_ref().and_then(|context| context.selection()));
        }
    }

    pub fn cancel_input(&mut self, cx: &mut Cx<Self>) {
        if self.page.focus.is_focused(cx) {
            cx.set_ime_surrounding_text(None);
        }
        if self.page.pressed != 0 {
            self.page.pressed = 0;
            self.action(Action::Pointer(Pointer { kind: 4, ..Default::default() }), cx);
        }
        if self.page.composing() {
            self.page.preedit.clear();
            self.action(Action::Preedit { text: String::new() }, cx);
        }
    }
}

impl TextInput for Browser {
    fn insert_text(&mut self, text: &str, cx: &mut Cx<Self>) {
        self.interrupt_sign_in(cx);
        self.page.preedit.clear();
        self.input(Action::Commit { text: text.to_owned(), start: 0, length: 0 }, cx);
    }

    fn replace_surrounding_text(&mut self, before: usize, after: usize, text: &str, cx: &mut Cx<Self>) {
        // Wayland counts bytes on either side of the selection. Reject an
        // edit extending beyond what we offered or into a UTF-8 character.
        let Some((around, cursor, anchor)) = self.tab().state.surrounding.as_ref().and_then(|context| context.selection()) else { return };
        let Some(first) = cursor.min(anchor).checked_sub(before) else { return };
        let Some(last) = cursor.max(anchor).checked_add(after) else { return };
        let (Some(before), Some(after)) = (around.get(first..cursor), around.get(cursor..last)) else { return };
        // LibWeb measures the range from the start of its current preedit.
        let start = -(before.encode_utf16().count() as i32);
        let length = -start + (self.page.preedit.encode_utf16().count() + after.encode_utf16().count()) as i32;
        self.interrupt_sign_in(cx);
        self.page.preedit.clear();
        self.input(Action::Commit { text: text.to_owned(), start, length }, cx);
    }

    fn set_marked_text(&mut self, text: &str, cx: &mut Cx<Self>) {
        self.interrupt_sign_in(cx);
        self.page.preedit = text.to_owned();
        self.input(Action::Preedit { text: text.to_owned() }, cx);
    }

    fn unmark_text(&mut self, cx: &mut Cx<Self>) {
        let text = std::mem::take(&mut self.page.preedit);
        if !text.is_empty() {
            self.insert_text(&text, cx);
        }
    }

    fn delete_marked_text(&mut self, cx: &mut Cx<Self>) {
        // Wayland clears preedit on every keyboard leave, including when
        // Passwords takes focus to confirm a choice. Only a real edit
        // should interrupt that request.
        if self.page.composing() {
            self.set_marked_text("", cx);
        }
    }
}
