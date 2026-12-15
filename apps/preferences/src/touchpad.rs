//! Touchpad and mouse. The Touchpad tab names the pad app_server found and
//! the tuning profile that suits it; Touch is Olo's palm and hover filter
//! and the click pressure; Gestures is scrolling, momentum, dragging and
//! what two and three fingers do; Mouse is each mouse by make and model,
//! with the profile that suits it, what is known about it and what gets
//! in its way (fixed by Olo Doctor), then the other mice. The profile
//! sets how the pad feels (protocol `touchpad.rs`; mice: `mice.rs`);
//! changing any of that by hand makes it "Custom". See docs/TOUCHPAD.md.

use std::{sync::Arc, time::Duration};

use olo_kit::{
    Cx, ParentElement as _, SharedString, Styled as _, div, metrics as m, px, style, theme,
    widgets::{Button, StringView, TabView},
};
use olo_protocol::{
    Client, Event, EventKind, Reply, Request, Settings, TouchpadSettings,
    mice::{self, Class, MouseTuning, Quirk},
    touchpad::{CLICK_PRESSURES, DeviceKind, InputDeviceInfo, PROFILES},
};
use olo_sync::Mutex;

use crate::{Msg, PanelView, form::Ui, panel};

/// The pointing devices app_server last reported: None until it has.
type Shared = Arc<Mutex<Option<Vec<InputDeviceInfo>>>>;

pub struct State {
    tab: usize,
    devices: Shared,
}

impl State {
    pub fn new(_cx: &mut Cx<PanelView>) -> State {
        State { tab: 0, devices: watch(olo_kit::proxy()) }
    }
}

fn state_of(v: &mut PanelView) -> Option<&mut State> {
    match &mut v.state {
        panel::State::Touchpad(st) => Some(st),
        _ => None,
    }
}

/// Asks app_server for its devices, then hears of each one that comes or
/// goes (an event: nothing is polled). The thread waits on app_server and
/// ends at the first event after the panel has closed.
fn watch(proxy: olo_kit::Proxy) -> Shared {
    let devices: Shared = Default::default();
    // Tests (the layout lint): a MacBook's pad and a mouse named as
    // long as they come, and no app_server.
    if cfg!(test) {
        let device = |name: &str, kind, size_mm, pressure, recommended: &str, vendor, product, bus: &str, dpi, may_sleep| InputDeviceInfo {
            name: name.into(),
            kind,
            size_mm,
            pressure,
            recommended: recommended.into(),
            // (The Apple driver's thresholds: the Click box's note.)
            driver_click: (kind == olo_protocol::touchpad::DeviceKind::AppleMtp).then_some((1200, 800)),
            vendor,
            product,
            bus: bus.into(),
            dpi,
            may_sleep,
            // (A ThinkPad's TrackPoint, as the kernel names the P1 Gen 9's.)
            pointing_stick: name.starts_with("PS/2 "),
        };
        *devices.lock().unwrap() = Some(vec![
            device("Apple MTP multi-touch", olo_protocol::touchpad::DeviceKind::AppleMtp, Some((160.0, 100.0)), false, "macbook", 0x05ac, 0x0342, "spi", None, false),
            device("Logitech G309 LIGHTSPEED Wireless Gaming Mouse (USB Receiver)", olo_protocol::touchpad::DeviceKind::Mouse, None, false, "mouse", 0x046d, 0x40b1, "usb", Some(1600), true),
            device("PS/2 Logitech Mouse", olo_protocol::touchpad::DeviceKind::Mouse, None, false, "mouse", 0x0002, 0x0001, "i8042", None, false),
        ]);
        return devices;
    }
    let out = Arc::downgrade(&devices);
    std::thread::Builder::new()
        .name("input-devices".into())
        .spawn(move || {
            let store = |found: Vec<InputDeviceInfo>| {
                let Some(shared) = out.upgrade() else { return false };
                let mut slot = shared.lock().unwrap();
                if slot.as_ref() != Some(&found) {
                    *slot = Some(found);
                    proxy.send(Msg::Redraw);
                }
                true
            };
            loop {
                // Subscribed before asking, so nothing comes between.
                let events = Client::connect().ok().and_then(|c| c.into_events_of(&[EventKind::InputDevices]).ok());
                let now = Client::connect().ok().and_then(|mut c| match c.request(&Request::InputDevices) {
                    Ok(Reply::InputDevices { devices }) => Some(devices),
                    _ => None,
                });
                if let Some(now) = now
                    && !store(now)
                {
                    return;
                }
                for e in events.into_iter().flatten() {
                    let Ok(Event::InputDevicesChanged { devices }) = e else { break };
                    if !store(devices) {
                        return;
                    }
                }
                if out.strong_count() == 0 {
                    return;
                }
                // app_server went (a restart): connect again once it's back.
                std::thread::sleep(Duration::from_secs(1));
            }
        })
        .expect("thread");
    devices
}

/// A change to the pad's tuning: by hand, it makes the profile "Custom"
/// (unless it still matches it).
fn tuned(s: &mut Settings, f: impl FnOnce(&mut TouchpadSettings)) {
    let before = s.touchpad.clone();
    f(&mut s.touchpad);
    let t = &mut s.touchpad;
    if *t != before && t.profile == before.profile && t.profile != "custom" && !t.matches_profile(&t.profile) {
        t.profile = "custom".into();
    }
}

pub fn ui(ui: &mut Ui, st: &mut State) {
    let devices = st.devices.lock().unwrap().clone();
    let pad = devices.as_ref().and_then(|d| d.iter().find(|d| d.kind != DeviceKind::Mouse).cloned());
    let t = ui.s.touchpad.clone();
    let items = ui.collect(|ui| match st.tab {
        0 => touchpad(ui, &t, devices.is_some(), pad.as_ref()),
        1 => touch(ui, &t, pad.as_ref()),
        2 => gestures(ui, &t),
        _ => {
            // (As many mice as there are: the window grows to them,
            // `panel::Fit`.)
            mice_boxes(ui, devices.as_deref());
        }
    });
    let pick = ui.on_view(|v, i: &usize, cx| {
        if let Some(st) = state_of(v) {
            st.tab = *i;
        }
        cx.notify();
    });
    let tabs: Vec<SharedString> = ["Touchpad", "Touch", "Gestures", "Mouse"].into_iter().map(SharedString::from).collect();
    ui.add(div().flex_1().flex().flex_col().child(TabView::new("touchpad-tabs", tabs, st.tab).grows().on_select(pick).child(div().flex_1().flex().flex_col().gap(px(m::SPACING)).children(items))));
}

fn profile_name(id: &str) -> &str {
    PROFILES.iter().find(|(p, _, _)| *p == id).map_or(id, |(_, name, _)| name)
}

const ACCELS: [(&str, &str); 2] = [("adaptive", "Adaptive"), ("flat", "None (flat)")];
const SCROLL_METHODS: [(&str, &str); 2] = [("two-finger", "Two fingers"), ("edge", "The right edge")];
const BUTTON_MAPS: [(&str, &str); 2] = [("lrm", "Secondary click (three: middle)"), ("lmr", "Middle click (three: secondary)")];
const DRAGS: [(u8, &str); 3] = [(0, "Click and hold"), (3, "Three fingers"), (4, "Four fingers")];
/// What three fingers swiped sideways do, by the fingers that switch
/// workspaces (`TouchpadSettings::workspace_swipe`): four leave three
/// going Back and Forward.
const SWIPES: [(u8, &str); 2] = [(4, "Go back and forward"), (3, "Switch workspaces")];
const DRAG_LOCKS: [(&str, &str); 3] = [("off", "Drop on lift"), ("timeout", "Keep briefly"), ("sticky", "Keep until tapped")];
const WHILE_TYPING: [(u32, &str); 5] = [(0, "libinput's default"), (300, "0.3 seconds"), (500, "0.5 seconds"), (1000, "1 second"), (2000, "2 seconds")];
const MOUSE_SETTINGS: [(&str, &str); 3] = [("recommended", "Recommended for it"), ("others", "As the other mice"), ("custom", "Its own")];

/// Where the panel's pop-ups' fields begin after their labels.
const DIVIDER: f32 = 130.0;

/// The panel's pop-ups: each one's label and its choices (Click
/// pressure's own, made, at its longest).
fn menus() -> Vec<(&'static str, Vec<&'static str>)> {
    let names = |choices: &[(&'static str, &'static str)]| choices.iter().map(|(_, n)| *n).collect::<Vec<_>>();
    vec![
        ("Profile:", PROFILES.iter().map(|(_, n, _)| *n).collect()),
        ("Click pressure:", CLICK_PRESSURES.iter().map(|(n, _, _)| *n).chain(["Custom (999/999)"]).collect()),
        ("For:", WHILE_TYPING.iter().map(|(_, n)| *n).collect()),
        ("Scroll with:", names(&SCROLL_METHODS)),
        ("Two fingers:", names(&BUTTON_MAPS)),
        ("Drag with:", DRAGS.iter().map(|(_, n)| *n).collect()),
        ("Three fingers:", SWIPES.iter().map(|(_, n)| *n).collect()),
        ("After tap and drag:", names(&DRAG_LOCKS)),
        ("Acceleration:", names(&ACCELS)),
        ("Settings:", names(&MOUSE_SETTINGS)),
        ("Tooltips show after:", TIP_WAITS.iter().map(|(_, n)| *n).collect()),
    ]
}

/// How wide a box's inside must be for a pop-up labelled `label` with
/// `choices`: its label's column (the divider, or the label and its gap
/// where wider: the field is pushed over), its text's inset, its longest
/// choice (as written or in the language shown, the wider) and its mark's
/// room.
fn popup_needs(label: &'static str, choices: &[&'static str]) -> f32 {
    let font = style::ui_font(olo_kit::FontWeight::NORMAL);
    let w = |s: SharedString| f32::from(style::text_width(s, style::PLAIN_SIZE, font.clone()));
    let label = (w(olo_kit::words::of_text(label)) + m::LABEL_GAP).max(DIVIDER);
    let widest = choices.iter().map(|c| w(SharedString::from(*c)).max(w(olo_kit::words::of_text(c)))).fold(0.0, f32::max);
    label + m::TEXT_INSET + widest + POPUP_MARK
}

/// The window's width: its two columns as wide as a box needs for the
/// most any of its pop-ups needs in the language shown (a pop-up fills its
/// box: `popup_width`), 784 at the least. At 784, "Secondary click
/// (three: middle)" was cut short in Gestures' box. Measured once for each
/// language.
pub fn window_width() -> u32 {
    thread_local! {
        static KEPT: std::cell::Cell<Option<(&'static str, u32)>> = const { std::cell::Cell::new(None) };
    }
    let code = olo_kit::words::current().code;
    KEPT.with(|kept| match kept.get() {
        Some((of, width)) if of == code => width,
        _ => {
            let popup = menus().iter().map(|(label, choices)| popup_needs(label, choices)).fold(0.0, f32::max);
            // (Then the box's insets, two columns, the gutter, the page's.)
            let width = (2.0 * (popup + 2.0 * m::BOX_INSET) + crate::form::COLUMN_GAP + 4.0 * m::WINDOW_INSET).max(784.0);
            let width = ((width / 2.0).ceil() * 2.0) as u32;
            kept.set(Some((code, width)));
            width
        }
    })
}

/// What a pop-up's field has after its words (`MenuField`'s own room for
/// its mark).
const POPUP_MARK: f32 = 30.0;

/// How wide a pop-up is in one of the panel's boxes: the whole of the
/// box's inside, so its right edge is its sliders' (every tab is two
/// columns, the tab's page inside the window's inset and the tab view's,
/// split by the gutter). As wide as its words, "the `Adaptive` dropdown
/// sits floating partway across the box … its right edge stops well short
/// of aligning with the `Mouse speed` slider's right edge" (Gemini 4
/// Neon's look, 2026-11-26).
fn popup_width(ui: &Ui) -> f32 {
    let page = f32::from(ui.cx.viewport_size().width) - 4.0 * m::WINDOW_INSET;
    // (Its label and a field, at the least, before the window has a size
    // to go by.)
    ((page - crate::form::COLUMN_GAP) / 2.0 - 2.0 * m::BOX_INSET).floor().max(DIVIDER + 80.0)
}

/// A menu of `choices` (value, name) for a string setting.
fn strings(ui: &mut Ui, id: &str, label: &str, choices: &[(&str, &str)], value: &str, set: impl Fn(&mut Settings, String) + 'static) {
    let owned: Vec<(String, &str)> = choices.iter().map(|(v, n)| (v.to_string(), *n)).collect();
    let label = olo_kit::words::of_text(label);
    let width = popup_width(ui);
    ui.choose(id, &owned, &value.to_owned(), |f| f.label(label).divider(DIVIDER).width(width), set);
}

fn touchpad(ui: &mut Ui, t: &TouchpadSettings, asked: bool, pad: Option<&InputDeviceInfo>) {
    ui.columns(
        |ui| {
            ui.bbox("This Touchpad", |ui| {
                match pad {
                    Some(pad) => {
                        let size = pad.size_mm.map(|(w, h)| format!(" · {w:.0} × {h:.0} mm")).unwrap_or_default();
                        ui.label(format!("{}{size}", pad.kind.describe()));
                        ui.note(pad.name.clone());
                    }
                    None if asked => ui.note("No touchpad found. These settings are used when one is connected."),
                    None => ui.note("Looking…"),
                }
                let names: Vec<SharedString> = PROFILES.iter().map(|(_, name, _)| SharedString::from(*name)).collect();
                let i = PROFILES.iter().position(|(id, _, _)| *id == t.profile).unwrap_or(PROFILES.len() - 1);
                // (On the panel's one divider, as wide as the box, as every
                // pop-up of the panel's.)
                let width = popup_width(ui);
                ui.menu(
                    "profile",
                    names,
                    i,
                    |f| f.label("Profile:").divider(DIVIDER).width(width),
                    |s, i| {
                        if let Some((id, _, _)) = PROFILES.get(i)
                            && *id != s.touchpad.profile
                        {
                            s.touchpad.apply_profile(id);
                        }
                    },
                );
                if let Some((_, _, about)) = PROFILES.get(i) {
                    ui.note(*about);
                }
                if let Some(pad) = pad {
                    let recommended = pad.recommended.clone();
                    if t.profile == recommended {
                        ui.note("This is the recommended profile for this touchpad.");
                    } else {
                        let name = format!("Use {}", profile_name(&recommended));
                        let use_it = ui.edit_click(move |s| s.touchpad.apply_profile(&recommended));
                        ui.row(|ui| {
                            ui.button(name, use_it);
                            ui.note("recommended for this touchpad");
                        });
                    }
                }
            });
        },
        |ui| {
            ui.bbox("Basics", |ui| {
                ui.slider("tracking-speed", t.speed as f32, -1.0..=1.0, |s| s.step(0.05).label("Tracking speed").limits("Slow", "Fast"), |s, v| tuned(s, |t| t.speed = v as f64));
                ui.check("Tap to click", t.tap_to_click, |s, v| tuned(s, |t| t.tap_to_click = v));
                ui.enabled_if(t.tap_to_click, |ui| ui.check("Tap and drag", t.tap_and_drag, |s, v| tuned(s, |t| t.tap_and_drag = v)));
                ui.check("Natural scrolling (content follows your fingers)", t.natural_scroll, |s, v| tuned(s, |t| t.natural_scroll = v));
                ui.check("Click with two fingers for a secondary click", t.clickfinger, |s, v| tuned(s, |t| t.clickfinger = v));
            });
        },
    );
}

fn touch(ui: &mut Ui, t: &TouchpadSettings, pad: Option<&InputDeviceInfo>) {
    let f = t.filter.clone();
    let recognised = pad.and_then(olo_palm::Kind::for_device);
    let uses_libinput = pad.is_some() && recognised.is_none();
    let kind = recognised.unwrap_or(olo_palm::Kind::MacBook);
    let model = kind.saved_model(&f);
    let trained = model.is_some();
    // A ThinkPad's pad: no hover, no size, its click its own: palms only.
    let pressure_pad = kind.sized();
    ui.columns(
        |ui| {
            ui.bbox(if pressure_pad && !uses_libinput { "Palms and Hovering Fingers" } else { "Palms" }, |ui| {
                if uses_libinput {
                    ui.note("This touchpad uses libinput's palm rejection.");
                    return;
                }
                if pressure_pad {
                    ui.check("Ignore hovering fingers and palms", f.enabled, |s, v| tuned(s, |t| t.filter.enabled = v));
                } else {
                    ui.check("Keep palms from moving the pointer", f.enabled, |s, v| tuned(s, |t| t.filter.enabled = v));
                    ui.note("The touchpad says which touches are palms, but lets a resting palm go back to being a finger; Olo keeps it a palm until it lifts.");
                }
                if pressure_pad && pad.is_some_and(|p| !p.pressure) {
                    ui.note("This touchpad doesn't report pressure, so it is left to libinput.");
                }
                ui.enabled_if(f.enabled, |ui| {
                    if !pressure_pad {
                        ui.check("Tell palms apart with a palm model too", f.use_palm_model, |s, v| tuned(s, |t| t.filter.use_palm_model = v));
                        ui.note(model_status(model, f.use_palm_model, kind));
                        let (palm_size, press) = (f.palm_size, f.click_press);
                        ui.row(|ui| {
                            ui.button(if trained { "Train Again…" } else { "Train for Your Palm…" }, move |_, cx| {
                                crate::palm_trainer::open(palm_size, press, cx);
                            });
                            ui.enabled_if(trained, |ui| ui.button("Forget My Model", ui.edit_click(move |s| kind.save_model(&mut s.touchpad.filter, None))));
                        });
                        return;
                    }
                    let on = f.touch_on as f32;
                    ui.slider(
                        "touch-on",
                        on,
                        1.0..=40.0,
                        |s| s.step(1.0).label("A touch starts at pressure").value_text(format!("{on:.0}")).limits("Any touch", "Firmer"),
                        |s, v| tuned(s, |t| t.filter.touch_on = v as u32),
                    );
                    // The model and the size rule work together: a contact is a
                    // palm if either says so. The model first (it catches what
                    // size alone misses), then the size every contact as large as
                    // is a palm regardless.
                    // Olo's own model until the person trains theirs (on by
                    // default: it's made from real hands).
                    ui.check("Tell palms apart with a palm model", f.use_palm_model, |s, v| tuned(s, |t| t.filter.use_palm_model = v));
                    ui.note(model_status(model, f.use_palm_model, kind));
                    let (palm_size, press) = (f.palm_size, f.click_press);
                    ui.row(|ui| {
                        // The trainer: full screen, driven from the keyboard.
                        ui.button(if trained { "Train Again…" } else { "Train for Your Palm…" }, move |_, cx| {
                            crate::palm_trainer::open(palm_size, press, cx);
                        });
                        ui.enabled_if(trained, |ui| ui.button("Forget My Model", ui.edit_click(move |s| kind.save_model(&mut s.touchpad.filter, None))));
                    });
                    let palm = f.palm_size as f32;
                    ui.slider(
                        "palm-size",
                        palm,
                        600.0..=2000.0,
                        |s| s.step(50.0).label("Always a palm when as large as").value_text(format!("{palm:.0}")).limits("Smaller", "Larger"),
                        |s, v| tuned(s, |t| t.filter.palm_size = v as u32),
                    );
                    ui.note(if f.use_palm_model { "Whatever the model says: it adds palms, never takes these away." } else { "Without a palm model, size alone tells a palm." });
                    ui.check("A resting palm can't click (its pressure doesn't count)", f.palm_proof_click, |s, v| tuned(s, |t| t.filter.palm_proof_click = v));
                });
            });
        },
        |ui| {
            if !uses_libinput {
                ui.bbox("Click", |ui| {
                    // (A ThinkPad's click is its own button: nothing to set.)
                    if !pressure_pad {
                        ui.note("Its click is its own: a resting palm can't press.");
                        return;
                    }
                    let mut names: Vec<SharedString> = CLICK_PRESSURES.iter().map(|(n, _, _)| SharedString::from(*n)).collect();
                    let i = match CLICK_PRESSURES.iter().position(|(_, p, r)| *p == f.click_press && *r == f.click_release) {
                        Some(i) => i,
                        None => {
                            names.push(format!("Custom ({}/{})", f.click_press, f.click_release).into());
                            names.len() - 1
                        }
                    };
                    // (On the panel's one divider, as wide as its box, as
                    // every pop-up of the panel's.)
                    let width = popup_width(ui);
                    ui.enabled_if(f.enabled && f.palm_proof_click, |ui| {
                        ui.menu(
                            "click-pressure",
                            names,
                            i,
                            |m| m.label("Click pressure:").divider(DIVIDER).width(width),
                            |s, i| {
                                if let Some((_, press, release)) = CLICK_PRESSURES.get(i) {
                                    tuned(s, |t| (t.filter.click_press, t.filter.click_release) = (*press, *release));
                                }
                            },
                        );
                    });
                    if let Some((press, release)) = pad.and_then(|p| p.driver_click) {
                        ui.note(olo_kit::tr!("The pad clicks at {}/{} (all contacts together); with a palm on it, Olo counts the click only if the fingers press that hard alone.", press, release));
                    }
                });
            }
            ui.bbox("While Typing", |ui| {
                ui.check("Ignore the touchpad while typing", t.disable_while_typing, |s, v| tuned(s, |t| t.disable_while_typing = v));
                ui.enabled_if(t.disable_while_typing, |ui| {
                    let choices = WHILE_TYPING;
                    let width = popup_width(ui);
                    ui.choose("dwt-timeout", &choices, &t.dwt_timeout_ms, |f| f.label("For:").divider(DIVIDER).width(width), |s, v| tuned(s, |t| t.dwt_timeout_ms = v));
                });
                ui.check("Ignore the touchpad while the pointing stick is used", t.dwtp, |s, v| tuned(s, |t| t.dwtp = v));
                ui.check("Turn the touchpad off while a mouse is plugged in", t.off_with_mouse, |s, v| tuned(s, |t| t.off_with_mouse = v));
            });
        },
    );
}

fn gestures(ui: &mut Ui, t: &TouchpadSettings) {
    ui.columns(
        |ui| {
            ui.bbox("Scrolling", |ui| {
                let speed = t.scroll_speed as f32;
                ui.slider(
                    "scroll-speed",
                    speed,
                    0.25..=3.0,
                    |s| s.step(0.05).label("Scrolling speed").value_text(format!("{speed:.2}×")).limits("Slow", "Fast"),
                    |s, v| tuned(s, |t| t.scroll_speed = v as f64),
                );
                ui.check("Keep scrolling after a flick", t.momentum, |s, v| tuned(s, |t| t.momentum = v));
                let glide = t.glide as f32;
                ui.enabled_if(t.momentum, |ui| {
                    ui.slider("glide", glide, 0.25..=3.0, |s| s.step(0.05).label("Glide").value_text(format!("{glide:.2}×")).limits("Short", "Long"), |s, v| tuned(s, |t| t.glide = v as f64));
                });
                strings(ui, "scroll-method", "Scroll with:", &SCROLL_METHODS, &t.scroll_method, |s, v| tuned(s, |t| t.scroll_method = v));
                ui.check("Pinch to zoom", t.pinch_zoom, |s, v| tuned(s, |t| t.pinch_zoom = v));
            });
        },
        |ui| {
            ui.bbox("Clicking and Dragging", |ui| {
                strings(ui, "button-map", "Two fingers:", &BUTTON_MAPS, &t.tap_button_map, |s, v| {
                    tuned(s, |t| {
                        t.clickfinger_button_map = v.clone();
                        t.tap_button_map = v;
                    })
                });
                let drags = DRAGS;
                let width = popup_width(ui);
                ui.choose("three-finger-drag", &drags, &t.three_finger_drag, |f| f.label("Drag with:").divider(DIVIDER).width(width), |s, v| tuned(s, |t| t.three_finger_drag = v));
                ui.enabled_if(t.tap_to_click && t.tap_and_drag, |ui| {
                    strings(ui, "drag-lock", "After tap and drag:", &DRAG_LOCKS, &t.drag_lock, |s, v| tuned(s, |t| t.drag_lock = v));
                });
                strings(ui, "accel", "Acceleration:", &ACCELS, &t.accel_profile, |s, v| tuned(s, |t| t.accel_profile = v));
            });
            // Swipes app_server keeps (its `swipe.rs`): workspaces on
            // three fingers or four, both overviews on three. A personal
            // choice: no profile sets it.
            ui.bbox("Swiping", |ui| {
                let three = t.workspace_fingers();
                let swipes = SWIPES;
                let width = popup_width(ui);
                ui.choose("three-finger-swipe", &swipes, &three, |f| f.label("Three fingers:").divider(DIVIDER).width(width), |s, v| tuned(s, |t| t.workspace_swipe = Some(v)));
                ui.note(if three == 3 { "Four fingers sideways go back and forward." } else { "Four fingers sideways switch workspaces." });
                ui.note("Three fingers up open the Overview, and down close it.");
                ui.note("With no Overview open, three fingers down open the Overview of the application's windows, and up close it.");
                // (libinput makes a drag of what the fingers dragging take
                // would swipe: none of it reaches app_server or a window.)
                match t.three_finger_drag {
                    3 => ui.note("Dragging with three fingers is on, so three-finger swipes do nothing."),
                    4 => ui.note("Dragging with four fingers is on, so four-finger swipes do nothing."),
                    _ => {}
                }
                // (Which way the workspaces and Back and Forward go; the
                // note says what it does now, wrapping in any language.)
                ui.check("Natural swiping", t.natural_swiping(), |s, v| tuned(s, |t| t.natural_swipe = Some(v)));
                ui.note(if t.natural_swiping() { "Workspaces and pages follow your fingers." } else { "Fingers to the right bring in the next workspace and go forward." });
            });
        },
    );
}

/// A remapper's own pointer ("keyd virtual pointer"): the mice it has
/// grabbed move through it.
fn remapper(d: &InputDeviceInfo) -> Option<&str> {
    d.name.strip_suffix(" virtual pointer").filter(|_| d.kind == DeviceKind::Mouse)
}

/// A problem in `failure`'s colour, and the button that fixes it.
fn problem(ui: &mut Ui, text: String) {
    let p = theme::palette();
    ui.add(StringView::new(text).color(style::c(p.failure)).wrap(true));
    ui.add(Button::new("Fix in Olo Doctor…").on_click(|_, _| {
        let _ = olo_xdg::open::spawn_app(&["olo-doctor".into()], "olo.doctor");
    }));
}

fn mice_boxes(ui: &mut Ui, devices: Option<&[InputDeviceInfo]>) {
    let all = devices.unwrap_or(&[]);
    if let Some(r) = all.iter().find_map(remapper) {
        problem(ui, olo_kit::tr!("{} is grabbing input devices: a mouse it has grabbed moves through its virtual pointer, and settings made here don't reach it.", r));
    }
    let found: Vec<&InputDeviceInfo> = all.iter().filter(|d| d.kind == DeviceKind::Mouse && remapper(d).is_none() && d.bus != "virtual").collect();
    // (Two columns: the mice found, and what's for every mouse, the
    // computer's own pointing stick above it.)
    // (The wheel's speed under the mice: the other column has the
    // pointing stick and what's for every mouse.)
    let mice = ui.collect(|ui| {
        for d in found.iter().filter(|d| !d.pointing_stick) {
            one_mouse(ui, d);
        }
        wheel(ui);
    });
    let every = ui.collect(|ui| {
        for d in found.iter().filter(|d| d.pointing_stick) {
            one_mouse(ui, d);
        }
        every_mouse(ui, devices, found.is_empty());
    });
    if mice.is_empty() {
        for e in every {
            ui.add(e);
        }
    } else {
        ui.add_columns(mice, every);
    }
}

/// What's for every mouse: how the others move, the buttons, focus.
fn every_mouse(ui: &mut Ui, devices: Option<&[InputDeviceInfo]>, none: bool) {
    let s = ui.s.clone();
    ui.bbox(if none { "Mice" } else { "Other Mice" }, |ui| {
        match devices {
            None => ui.note("Looking…"),
            Some(_) if none => ui.note("No mouse is connected. These settings are for any you connect."),
            Some(_) => ui.note("For the mice set to follow the others, and any you connect."),
        }
        ui.slider("mouse-speed", s.mouse_speed as f32, -1.0..=1.0, |sl| sl.step(0.05).label("Mouse speed").limits("Slow", "Fast"), |s, v| s.mouse_speed = v as f64);
        strings(ui, "mouse-accel", "Acceleration:", &ACCELS, &s.touchpad.mouse_accel_profile, |s, v| s.touchpad.mouse_accel_profile = v);
    });

    ui.bbox("Buttons", |ui| {
        ui.check("Left-handed (swap the buttons)", s.touchpad.left_handed, |s, v| s.touchpad.left_handed = v);
        ui.check("Press both buttons for a middle click", s.touchpad.middle_emulation, |s, v| s.touchpad.middle_emulation = v);
    });
    // What is the pointer's, whichever device moves it: where the focus
    // goes, and how long it rests on something before its tooltip shows
    // (Ben, 2026-11-26: "add a pref to be able to change it
    // system-wide"). One box, "Pointer" (it was "Focus", of the one
    // check box): a box of the tips' own, with a slider, stood 111
    // points past the window with mice connected, and 50 in the other
    // column (the lint's fixture: both columns are near the screen's
    // height then); and the two pointer-wide settings stood apart
    // (Opus 5.5's look). A row with a menu is 30 points.
    ui.bbox("Pointer", |ui| {
        ui.check("Focus follows the pointer", s.focus_follows_mouse, |s, v| s.focus_follows_mouse = v);
        tips(ui);
        ui.note("Both are for every program, and for the touchpad too.");
    });
}

/// How far a wheel's notch scrolls, every program alike.
fn wheel(ui: &mut Ui) {
    let speed = ui.s.wheel_speed as f32;
    let natural = ui.s.touchpad.mouse_natural();
    ui.bbox("Wheel", |ui| {
        ui.slider("wheel-speed", speed, 0.25..=3.0, |sl| sl.step(0.05).label("Scrolling speed").value_text(format!("{speed:.2}×")).limits("Slow", "Fast"), |s, v| s.wheel_speed = v as f64);
        ui.note("A notch scrolls as far in Chrome and other programs as in Olo’s apps.");
        // Apart from the touchpad's: a pad scrolled naturally and a wheel
        // the usual way is a common pairing.
        ui.check("Natural scrolling (content follows the wheel)", natural, |s, v| s.touchpad.mouse_natural_scroll = Some(v));
    });
}

/// The waits a tooltip's menu offers, in milliseconds, with their
/// names: closer together where a difference is felt (0.2 to 0.5 s is
/// more than twice as long; 2 to 3 s is hardly another wait).
const TIP_WAITS: [(u32, &str); 8] =
    [(200, "0.2 seconds"), (300, "0.3 seconds"), (500, "0.5 seconds"), (700, "0.7 seconds"), (1000, "1 second"), (1500, "1.5 seconds"), (2000, "2 seconds"), (3000, "3 seconds")];

/// The choice nearest a wait of `ms`.
fn tip_choice(ms: u32) -> usize {
    (0..TIP_WAITS.len()).min_by_key(|&i| TIP_WAITS[i].0.abs_diff(ms)).unwrap_or(0)
}

/// How long the pointer rests on something before its tooltip shows,
/// in every program of Olo's: a row with a menu.
fn tips(ui: &mut Ui) {
    let chosen = tip_choice(ui.s.tip_delay_ms);
    let names = TIP_WAITS.iter().map(|(_, name)| olo_kit::words::of_text(*name)).collect();
    let label = olo_kit::words::of_text("Tooltips show after:");
    // (Its menu under Acceleration's, a box up: one divider for both, and
    // one right edge, the box's.)
    // (Written only as the choice changes: a wait set elsewhere to what
    // is between two of them stays as it is until another is chosen.)
    let width = popup_width(ui);
    ui.menu(
        "tip-delay",
        names,
        chosen,
        |f| f.label(label).divider(DIVIDER).width(width),
        |s, i| {
            let to = i.min(TIP_WAITS.len() - 1);
            if tip_choice(s.tip_delay_ms) != to {
                s.tip_delay_ms = TIP_WAITS[to].0;
            }
        },
    );
}

/// A mouse: what it is, how it's set up, what is known about it.
fn one_mouse(ui: &mut Ui, d: &InputDeviceInfo) {
    let model = mice::identify(&d.name, d.vendor, d.product);
    // (A ThinkPad's pointing stick, whatever the kernel named it.)
    let title = if d.pointing_stick { "TrackPoint".to_owned() } else { model.map_or_else(|| d.name.clone(), mice::Model::full_name) };
    let key = mice::key(d.vendor, d.product);
    let s = ui.s.clone();
    ui.bbox(&title, |ui| {
        let mut facts: Vec<String> = Vec::new();
        match model {
            Some(m) => {
                facts.extend(m.sensor.map(|s| format!("{s} sensor")));
                facts.extend(m.max_dpi.map(|n| olo_kit::tr!("up to {} dpi", mice::thousands(n))));
            }
            None => facts.extend(mice::maker(d.vendor).filter(|maker| !d.name.contains(maker)).map(str::to_owned)),
        }
        facts.extend(d.dpi.map(|n| olo_kit::tr!("{} dpi as it comes", mice::thousands(n))));
        let receiver = model.is_some_and(|m| m.quirks.contains(&Quirk::Receiver));
        match d.bus.as_str() {
            "usb" if receiver => facts.push(olo_kit::words::tr("USB receiver").into()),
            "usb" => facts.push("USB".into()),
            "bluetooth" => facts.push("Bluetooth".into()),
            _ => {}
        }
        if d.pointing_stick {
            // (Its ids are PS/2's, the same for every one.)
            facts = vec![olo_kit::words::tr("Built into the keyboard").into()];
        } else if d.vendor != 0 {
            facts.push(key.clone());
        }
        ui.note(facts.join(" · "));
        // Following the others, its model's profile, or its own.
        let current = match s.mice.get(&key) {
            None => "others",
            Some(t) if t.profile == "custom" => "custom",
            Some(_) => "recommended",
        };
        let (k, name, vendor, product) = (key.clone(), d.name.clone(), d.vendor, d.product);
        strings(ui, &format!("mouse-{key}"), "Settings:", &MOUSE_SETTINGS, current, move |s, chosen| {
            match chosen.as_str() {
                "others" => drop(s.mice.remove(&k)),
                "recommended" => drop(s.mice.insert(k.clone(), MouseTuning::default())),
                _ => {
                    // Its own, starting from what it has now.
                    let (speed, accel) = mice::effective(s, &name, vendor, product);
                    s.mice.insert(k.clone(), MouseTuning { profile: "custom".into(), speed, accel });
                }
            }
        });
        let class = model.map_or(Class::Everyday, |m| m.class);
        match s.mice.get(&key) {
            None => ui.note(olo_kit::tr!("Follows Other Mice below. Recommended for it: {}.", class.short())),
            Some(t) if t.profile == "custom" => {
                let k = key.clone();
                ui.slider(
                    &format!("mouse-speed-{key}"),
                    t.speed as f32,
                    -1.0..=1.0,
                    |sl| sl.step(0.05).label("Speed").limits("Slow", "Fast"),
                    move |s, v| {
                        if let Some(t) = s.mice.get_mut(&k) {
                            t.speed = v as f64;
                        }
                    },
                );
                let k = key.clone();
                strings(ui, &format!("mouse-accel-{key}"), "Acceleration:", &ACCELS, &t.accel, move |s, v| {
                    if let Some(t) = s.mice.get_mut(&k) {
                        t.accel = v;
                    }
                });
            }
            Some(_) => ui.note(format!("{}.", class.describe())),
        }
        if d.pointing_stick {
            ui.check("Scroll while the middle button is held", s.touchpad.pointing_stick_scroll, |s, v| s.touchpad.pointing_stick_scroll = v);
        }
        for q in model.map_or(&[][..], |m| m.quirks) {
            ui.add(StringView::new(format!("• {}", q.describe())).wrap(true));
        }
        if d.may_sleep {
            problem(ui, olo_kit::words::tr("USB power management may put it to sleep, and then it loses the first movement when the hand moves again.").into());
        }
    });
}

/// Which palm model the filter uses on a `kind` of pad (each kind its
/// own), and how the person's did when it was trained.
fn model_status(trained: Option<&olo_protocol::touchpad::PalmModel>, on: bool, kind: olo_palm::Kind) -> String {
    match trained {
        _ if !on && kind.sized() => olo_kit::words::tr("Off: palms are told apart by their size alone.").into(),
        _ if !on => olo_kit::words::tr("Off: palms are what the touchpad says they are.").into(),
        None => {
            let own = kind.base_model();
            let name = match kind {
                olo_palm::Kind::MacBookSpi => olo_kit::words::tr("MacBook trackpad (M1)").to_string(),
                _ => kind.name().to_owned(),
            };
            olo_kit::tr!(
                "In use: Olo's own for a {}, made from {} touches of real hands on one; it caught {}% of palms and took {}% of fingers for palms. Train for Your Palm fits it to yours.",
                name,
                own.contacts,
                format!("{:.0}", own.palms_caught * 100.0),
                format!("{:.0}", own.fingers_lost * 100.0)
            )
        }
        Some(m) => {
            let when = jiff::Timestamp::from_second(m.trained as i64).ok().map(|t| olo_kit::when::local_day(t.as_second()).written(false, true)).unwrap_or_default();
            olo_kit::tr!(
                "In use: yours, trained {} on {} touches; on touches kept back it caught {}% of palms and took {}% of fingers for palms.",
                when,
                m.contacts,
                format!("{:.0}", m.palms_caught * 100.0),
                format!("{:.0}", m.fingers_lost * 100.0)
            )
        }
    }
}

#[cfg(test)]
mod tip_tests {
    use super::{TIP_WAITS, tip_choice};

    /// The default wait is one of the menu's choices; every choice is
    /// its own nearest; a wait between two goes to the nearer, one past
    /// either end to that end; the longest is the most a wait may be.
    #[test]
    fn the_tooltips_menu_offers_the_default_and_takes_any_wait() {
        assert_eq!(TIP_WAITS[tip_choice(olo_protocol::TIP_DELAY_MS)], (olo_protocol::TIP_DELAY_MS, "1 second"));
        for (i, (ms, _)) in TIP_WAITS.iter().enumerate() {
            assert_eq!(tip_choice(*ms), i);
        }
        let ms = |of: u32| TIP_WAITS[tip_choice(of)].0;
        assert_eq!((ms(1100), ms(590), ms(0), ms(9000)), (1000, 500, 200, 3000));
        assert_eq!(TIP_WAITS.last().unwrap().0, olo_protocol::TIP_DELAY_MOST_MS);
        assert!(TIP_WAITS.windows(2).all(|w| w[0].0 < w[1].0));
    }
}

#[cfg(test)]
mod width_tests {
    use super::*;

    /// The window leaves each of its pop-ups, a box's width, room for its
    /// label and the longest of its choices: none of them cut short
    /// ("Secondary click (three: middle)" was, at 784). Every menu of the
    /// panel's is in `menus` (Click pressure and Profile were left out).
    #[test]
    fn every_choice_fits_its_popup() {
        let width = window_width() as f32;
        assert!(width >= 784.0 && width % 2.0 == 0.0, "{width}");
        let room = ((width - 4.0 * m::WINDOW_INSET - crate::form::COLUMN_GAP) / 2.0 - 2.0 * m::BOX_INSET).floor();
        let menus = menus();
        assert_eq!(menus.len(), 11);
        let font = style::ui_font(olo_kit::FontWeight::NORMAL);
        for (label, choices) in &menus {
            for choice in choices {
                let needs = DIVIDER.max(f32::from(style::text_width(*label, style::PLAIN_SIZE, font.clone())) + m::LABEL_GAP)
                    + m::TEXT_INSET
                    + f32::from(style::text_width(*choice, style::PLAIN_SIZE, font.clone()))
                    + POPUP_MARK;
                assert!(needs <= room, "{label} {choice}: needs {needs}, has {room}");
            }
        }
    }
}
