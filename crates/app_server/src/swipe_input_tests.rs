//! A touchpad's own swipes (libinput's events, as the input thread hands
//! them over) on an app_server in this process: what an agent's
//! synthetic swipes can't show headless. libinput calling a swipe off,
//! of app_server's and of a window's, the screen locking with the fingers
//! down or begun behind it, a swipe taken over by another hand, what
//! holds the pointer, Olo Rescue, before or during a swipe, and the
//! display sliding not as it was.

use std::{
    io::{BufRead, BufReader, Read, Write},
    net::Shutdown,
    os::unix::net::UnixStream,
    time::Instant,
};

use olo_protocol::{Reply, Request, SyntheticEvent as S};
use smithay::{
    output::{Mode, Output, PhysicalProperties, Scale, Subpixel},
    utils::Transform,
};

use super::touch_input_tests::Window;
use crate::{
    desktop::display_key,
    input_thread::{Begin, Dev, End, Ev, Swipe as Moved, Threaded, test_touch_device},
    swipe::{OVERVIEW_TRAVEL, WORKSPACE_TRAVEL},
    test_panels::{HANG_GUARD, HEIGHT, Rig, WIDTH, isolated},
};

/// evdev's left button.
const LEFT: u32 = 0x110;

/// A touchpad's swipe events, each `ms` after the one before.
struct Pad {
    device: Dev,
    time: u64,
}

impl Pad {
    fn new() -> Self {
        Self { device: test_touch_device(7, "touchpad", "touchpad"), time: 1_000_000 }
    }

    fn ev<T>(&mut self, ms: u64, data: T) -> Ev<T> {
        self.time += ms * 1000;
        Ev { time: self.time, device: self.device.clone(), data }
    }

    fn begin(&mut self, rig: &mut Rig, fingers: u32) {
        let e = self.ev(0, Begin { fingers });
        rig.state.on_gesture_swipe_begin::<Threaded>(e);
    }

    /// The fingers moved `dx` to the side and `dy` down in all, a report
    /// every 10 ms.
    fn moved(&mut self, rig: &mut Rig, dx: f64, dy: f64) {
        for _ in 0..10 {
            let e = self.ev(10, Moved { dx: dx / 10.0, dy: dy / 10.0 });
            rig.state.on_gesture_swipe_update::<Threaded>(e);
        }
    }

    fn across(&mut self, rig: &mut Rig, dx: f64) {
        self.moved(rig, dx, 0.0);
    }

    /// The fingers lifted after resting (no flick), `cancelled` as
    /// libinput says it.
    fn end(&mut self, rig: &mut Rig, cancelled: bool) {
        let e = self.ev(150, End { cancelled });
        rig.state.on_gesture_swipe_end::<Threaded>(e);
    }
}

/// An agent's connection to the rig's app_server.
struct Agent(BufReader<UnixStream>);

impl Agent {
    fn connect() -> Self {
        let stream = UnixStream::connect(olo_protocol::socket_path().unwrap()).unwrap();
        stream.set_nonblocking(true).unwrap();
        Self(BufReader::new(stream))
    }

    fn ask(&mut self, rig: &mut Rig, request: &Request) {
        serde_json::to_writer(self.0.get_mut(), request).unwrap();
        self.0.get_mut().write_all(b"\n").unwrap();
        let deadline = Instant::now() + HANG_GUARD;
        let mut line = String::new();
        loop {
            rig.step();
            match self.0.read_line(&mut line) {
                Ok(0) => panic!("the IPC connection closed before its reply"),
                Ok(_) if line.ends_with('\n') => break,
                Ok(_) => {}
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {}
                Err(e) => panic!("{e}"),
            }
            assert!(Instant::now() < deadline, "hit the IPC reply hang guard");
        }
        let reply: Reply = serde_json::from_str(&line).unwrap();
        assert!(matches!(reply, Reply::Ok), "{request:?} answered {reply:?}");
    }

    /// Gone, as an agent killed outright: its side shut, and waited for
    /// until app_server has ended its own, which it does once it has let
    /// go of what the connection held.
    fn end(mut self, rig: &mut Rig) {
        self.0.get_mut().shutdown(Shutdown::Write).unwrap();
        let deadline = Instant::now() + HANG_GUARD;
        let mut buf = [0; 256];
        loop {
            rig.step();
            match self.0.get_mut().read(&mut buf) {
                Ok(0) => return,
                Ok(_) => {}
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {}
                Err(e) if e.kind() == std::io::ErrorKind::ConnectionReset => return,
                Err(e) => panic!("{e}"),
            }
            assert!(Instant::now() < deadline, "hit the hang guard waiting for app_server to end the connection");
        }
    }
}

#[test]
fn only_a_display_that_went_away_loses_its_swipe() {
    isolated("input_handler::swipe_input_tests::only_a_display_that_went_away_loses_its_swipe", || {
        let mut rig = Rig::start();
        rig.state.settings.display.scale = 1.0;
        rig.state.displays_changed();
        let panel = rig.panels[0].clone();
        let mut pad = Pad::new();
        let off = olo_protocol::OutputConfig { enabled: Some(false), ..Default::default() };
        for refuse in [false, true] {
            rig.state.pointer.set_location((100.0, 100.0).into());
            pad.begin(&mut rig, 4);
            pad.across(&mut rig, -0.75 * WORKSPACE_TRAVEL);
            assert!(crate::swipe::slides(&panel));
            if refuse {
                rig.state.backend_data.refuses_vrr = true;
                let rejected = olo_protocol::OutputConfig { vrr: Some(true), ..off.clone() };
                assert!(rig.state.configure_output(&panel.name(), rejected).is_err());
            } else {
                rig.state.configure_output(&panel.name(), off.clone()).unwrap();
                rig.state.configure_output(&panel.name(), olo_protocol::OutputConfig { enabled: Some(true), ..Default::default() }).unwrap();
            }
            pad.end(&mut rig, false);
            assert_eq!(rig.state.showing(&panel), u32::from(refuse));
        }
    });
}

/// libinput calls a swipe off when its fingers lift one by one, the last
/// more than 100 ms after the first, which people do all the time: past
/// half, app_server's switches the workspace all the same, as on a lift.
/// The screen locking with the fingers down (`cover_screen`, which Olo's
/// lock screen and a lock client both go through) takes the swipe: the
/// workspace it held past half springs back, and the fingers lifting
/// switch nothing behind the lock. A touchpad's call-off taken back, or a
/// lift that still switched behind the lock, would fail here.
#[test]
fn a_touchpads_call_off_lands_and_the_lock_takes_a_swipe() {
    isolated("input_handler::swipe_input_tests::a_touchpads_call_off_lands_and_the_lock_takes_a_swipe", || {
        let mut rig = Rig::start();
        let mut pad = Pad::new();
        let panel = rig.panels[0].clone();
        pad.begin(&mut rig, 4);
        pad.across(&mut rig, -0.75 * WORKSPACE_TRAVEL);
        pad.end(&mut rig, true);
        assert_eq!(rig.state.showing(&panel), 1, "a swipe libinput called off as its fingers lifted was taken back");

        pad.begin(&mut rig, 4);
        pad.across(&mut rig, -0.75 * WORKSPACE_TRAVEL);
        rig.state.cover_screen();
        pad.end(&mut rig, false);
        assert_eq!(rig.state.showing(&panel), 1, "a swipe lifted behind the lock switched the workspace");
    });
}

#[test]
fn opening_app_overview_takes_the_workspace_swipe() {
    isolated("input_handler::swipe_input_tests::opening_app_overview_takes_the_workspace_swipe", || {
        let mut rig = Rig::start();
        let mut pad = Pad::new();
        let panel = rig.panels[0].clone();
        let _window = Window::framed(&mut rig, 0);
        pad.begin(&mut rig, 4);
        pad.across(&mut rig, -0.75 * WORKSPACE_TRAVEL);
        rig.state.open_app_overview("olo.test.touch-0".into());
        assert!(rig.state.overview_info().shown);
        pad.end(&mut rig, false);
        assert_eq!(rig.state.showing(&panel), 0, "lifting switched workspaces behind App Overview");
    });
}

/// A swipe begun behind the lock screen reaches no window, not the one
/// the pointer was over as the screen locked, even once it is unlocked
/// before the fingers lift. One sent there would fail here.
#[test]
fn a_swipe_begun_behind_the_lock_reaches_no_window() {
    isolated("input_handler::swipe_input_tests::a_swipe_begun_behind_the_lock_reaches_no_window", || {
        let mut rig = Rig::start();
        let mut pad = Pad::new();
        let mut window = Window::on_panel(&mut rig, 0, false);
        rig.state.synthetic_input(S::Move { x: f64::from(WIDTH / 2), y: f64::from(HEIGHT / 2) });
        rig.state.cover_screen();
        pad.begin(&mut rig, 3);
        smithay::wayland::session_lock::SessionLockHandler::unlock(&mut rig.state);
        pad.across(&mut rig, 200.0);
        pad.end(&mut rig, false);
        assert_eq!(window.take_swipes(&mut rig), [], "a swipe begun behind the lock reached the window under the pointer");
    });
}

/// An agent that owns its input and goes mid-swipe calls its swipe off:
/// the workspace it held past half goes back. When the person's touchpad
/// began a swipe after the agent's, the agent going calls off nothing of
/// the person's, which lands where the fingers take it. When another
/// agent that owns its input took the swipe over, the first one's late
/// lift leaves it the second's, whose going still calls it off. An
/// owner's going that landed its swipe, called off the touchpad's, or
/// left a slide held halfway after a late lift took it from its owner,
/// would fail here.
#[test]
fn an_agent_going_calls_off_only_its_own_swipe() {
    isolated("input_handler::swipe_input_tests::an_agent_going_calls_off_only_its_own_swipe", || {
        let mut rig = Rig::start();
        let mut pad = Pad::new();
        let panel = rig.panels[0].clone();
        let mut agent = Agent::connect();
        agent.ask(&mut rig, &Request::OwnInput);
        agent.ask(&mut rig, &Request::Synthetic { events: vec![S::SwipeBegin { fingers: 4 }, S::SwipeMove { dx: -0.75 * WORKSPACE_TRAVEL, dy: 0.0, ms: None }] });
        agent.end(&mut rig);
        assert_eq!(rig.state.showing(&panel), 0, "an agent that went mid-swipe left its workspace switched");

        let mut agent = Agent::connect();
        agent.ask(&mut rig, &Request::OwnInput);
        agent.ask(&mut rig, &Request::Synthetic { events: vec![S::SwipeBegin { fingers: 4 }] });
        pad.begin(&mut rig, 4);
        pad.across(&mut rig, -0.75 * WORKSPACE_TRAVEL);
        agent.end(&mut rig);
        pad.end(&mut rig, false);
        assert_eq!(rig.state.showing(&panel), 1, "the agent's going called off the touchpad's swipe");

        rig.state.switch_workspace_on(&panel, 0);
        let (mut first, mut second) = (Agent::connect(), Agent::connect());
        first.ask(&mut rig, &Request::OwnInput);
        second.ask(&mut rig, &Request::OwnInput);
        first.ask(&mut rig, &Request::Synthetic { events: vec![S::SwipeBegin { fingers: 4 }] });
        second.ask(&mut rig, &Request::Synthetic { events: vec![S::SwipeBegin { fingers: 4 }, S::SwipeMove { dx: -0.75 * WORKSPACE_TRAVEL, dy: 0.0, ms: None }] });
        first.ask(&mut rig, &Request::Synthetic { events: vec![S::SwipeEnd { cancelled: false, ms: None }] });
        second.end(&mut rig);
        let held = crate::swipe::sliding(&panel.name()) && !crate::swipe::settling();
        assert!(rig.state.swipe.is_none() && !held, "an owner's going after another's late lift left its slide held");
        assert_eq!(rig.state.showing(&panel), 0);
        first.end(&mut rig);
    });
}

/// Another monitor put on the connector of the display sliding ends the
/// slide, though it comes back on the workspace the slide began on (the
/// old monitor's second, kept for the new one from before): the fingers
/// lifting past half switch nothing on it. A slide kept by the connector's name alone switched the new
/// monitor to its third workspace (and, from its first with the fingers
/// to the right, app_server panicked at `0 - 1`).
#[test]
fn another_monitor_on_the_connector_ends_its_slide() {
    isolated("input_handler::swipe_input_tests::another_monitor_on_the_connector_ends_its_slide", || {
        let mut rig = Rig::start();
        let mut pad = Pad::new();
        let panel = rig.panels[0].clone();
        rig.state.switch_workspace_on(&panel, 1);
        pad.begin(&mut rig, 4);
        pad.across(&mut rig, -0.75 * WORKSPACE_TRAVEL);

        rig.state.space.unmap_output(&panel);
        let properties = PhysicalProperties { size: (150, 100).into(), subpixel: Subpixel::Unknown, make: "Test".into(), model: "Another".into(), serial_number: "9".into() };
        let other = Output::new(panel.name(), properties);
        let mode = Mode { size: (WIDTH, HEIGHT).into(), refresh: 60_000 };
        other.change_current_state(Some(mode), Some(Transform::Normal), Some(Scale::Integer(1)), Some((0, 0).into()));
        other.set_preferred(mode);
        rig.state.space.map_output(&other, (0, 0));
        assert_ne!(crate::desktop::display_key(&other), crate::desktop::display_key(&panel));
        rig.state.showing.insert(crate::desktop::display_key(&other), 1);
        rig.state.displays_changed();

        pad.end(&mut rig, false);
        assert_eq!(rig.state.showing(&other), 1, "the new monitor was switched by a slide begun on the old one");
    });
}

/// libinput calls a swipe off as a finger is put down or lifted to make a
/// swipe of another count. A window's swipe it calls off reaches the
/// window called off, so the window makes no Back or Forward of it, and
/// the swipe of the new count does what it does: three fingers that a
/// fourth joins, then four switching workspaces; and with workspaces on
/// three, four fingers that lose one, then three switching. A window's
/// swipe sent as lifted when libinput called it off would fail here.
#[test]
fn a_touchpads_call_off_of_a_windows_swipe_reaches_it_called_off() {
    isolated("input_handler::swipe_input_tests::a_touchpads_call_off_of_a_windows_swipe_reaches_it_called_off", || {
        let mut rig = Rig::start();
        let mut pad = Pad::new();
        let panel = rig.panels[0].clone();
        let mut window = Window::on_panel(&mut rig, 0, false);
        for (window_fingers, workspace_fingers) in [(3, 4), (4, 3)] {
            rig.state.settings.touchpad.workspace_swipe = Some(workspace_fingers);
            rig.state.switch_workspace_on(&panel, 0);
            rig.state.synthetic_input(S::Move { x: f64::from(WIDTH / 2), y: f64::from(HEIGHT / 2) });
            pad.begin(&mut rig, window_fingers);
            pad.across(&mut rig, 200.0);
            pad.end(&mut rig, true);
            pad.begin(&mut rig, u32::from(workspace_fingers));
            pad.across(&mut rig, -0.75 * WORKSPACE_TRAVEL);
            pad.end(&mut rig, false);
            assert_eq!(window.take_swipes(&mut rig), [(window_fingers, 200.0, true)], "the window's swipe of {window_fingers} fingers libinput called off");
            assert_eq!(rig.state.showing(&panel), 1, "{workspace_fingers} fingers after it switched no workspace");
        }
    });
}

/// A swipe is the hand's that began it: the touchpad's, a connection's
/// that owns its input, or the one every other connection shares. A
/// newer begin takes it over, and moves and lifts that come late from the
/// hand it was taken from do nothing to it. The touchpad takes an
/// agent's, an agent takes the touchpad's, and an agent takes the swipe
/// of one that owns its input, whose call-off and going after leave it
/// be: each lands where its own fingers take it. A late move or lift that
/// drove or ended the newer swipe would fail here.
#[test]
fn only_the_hand_that_began_a_swipe_moves_and_ends_it() {
    isolated("input_handler::swipe_input_tests::only_the_hand_that_began_a_swipe_moves_and_ends_it", || {
        let mut rig = Rig::start();
        let mut pad = Pad::new();
        let panel = rig.panels[0].clone();
        let (past_half, back) = (-0.75 * WORKSPACE_TRAVEL, 0.5 * WORKSPACE_TRAVEL);
        let swipe = |events: Vec<S>| Request::Synthetic { events };
        let mut agent = Agent::connect();
        agent.ask(&mut rig, &swipe(vec![S::SwipeBegin { fingers: 4 }]));
        pad.begin(&mut rig, 4);
        pad.across(&mut rig, past_half);
        agent.ask(&mut rig, &swipe(vec![S::SwipeMove { dx: back, dy: 0.0, ms: None }, S::SwipeEnd { cancelled: false, ms: None }]));
        pad.end(&mut rig, false);
        assert_eq!(rig.state.showing(&panel), 1, "an agent's late move and lift drove the touchpad's swipe");

        rig.state.switch_workspace_on(&panel, 0);
        pad.begin(&mut rig, 4);
        agent.ask(&mut rig, &swipe(vec![S::SwipeBegin { fingers: 4 }, S::SwipeMove { dx: past_half, dy: 0.0, ms: None }]));
        pad.across(&mut rig, back);
        pad.end(&mut rig, false);
        agent.ask(&mut rig, &swipe(vec![S::SwipeEnd { cancelled: false, ms: None }]));
        assert_eq!(rig.state.showing(&panel), 1, "the touchpad's late moves and lift drove an agent's swipe");

        rig.state.switch_workspace_on(&panel, 0);
        let mut first = Agent::connect();
        first.ask(&mut rig, &Request::OwnInput);
        first.ask(&mut rig, &swipe(vec![S::SwipeBegin { fingers: 4 }]));
        agent.ask(&mut rig, &swipe(vec![S::SwipeBegin { fingers: 4 }, S::SwipeMove { dx: past_half, dy: 0.0, ms: None }]));
        first.ask(&mut rig, &swipe(vec![S::SwipeEnd { cancelled: true, ms: None }]));
        first.end(&mut rig);
        agent.ask(&mut rig, &swipe(vec![S::SwipeEnd { cancelled: false, ms: None }]));
        assert_eq!(rig.state.showing(&panel), 1, "an agent's late call-off called off another's swipe");
    });
}

/// A swipe does none of app_server's work over what holds the pointer,
/// or in Olo Rescue. A press while a swipe is still being decided leaves
/// it nothing to do, even once the button is up: four fingers then going
/// across switch no workspace. Three fingers up in Rescue open no
/// Overview, as its shortcut doesn't there. Three fingers down while a
/// window of the Overview is held down on and dragged leave the Overview
/// out, for the window to be let go on. Each would fail here without its
/// check.
#[test]
fn a_swipe_does_nothing_over_a_press_rescue_or_a_held_window() {
    isolated("input_handler::swipe_input_tests::a_swipe_does_nothing_over_a_press_rescue_or_a_held_window", || {
        let mut rig = Rig::start();
        let mut pad = Pad::new();
        let panel = rig.panels[0].clone();
        let _window = Window::on_panel(&mut rig, 0, false);
        let click = |rig: &mut Rig, pressed| {
            rig.state.synthetic_input(S::Button { button: LEFT, pressed });
        };
        pad.begin(&mut rig, 4);
        pad.across(&mut rig, 4.0);
        click(&mut rig, true);
        click(&mut rig, false);
        pad.across(&mut rig, -0.75 * WORKSPACE_TRAVEL);
        pad.end(&mut rig, false);
        assert_eq!(rig.state.showing(&panel), 0, "a swipe a press interrupted while it was being decided switched the workspace");

        rig.state.enter_rescue();
        pad.begin(&mut rig, 3);
        pad.moved(&mut rig, 0.0, -0.75 * OVERVIEW_TRAVEL);
        pad.end(&mut rig, false);
        assert!(rig.state.overview.is_none(), "three fingers up opened the Overview over Olo Rescue");
        rig.state.leave_rescue();

        rig.state.hold_overview(1.0, None);
        rig.state.let_go_overview(true);
        let frame = rig.state.overview_info().windows[0].frame;
        let (x, y) = (f64::from(frame.x) + f64::from(frame.width) / 2.0, f64::from(frame.y) + f64::from(frame.height) / 2.0);
        rig.state.synthetic_input(S::Move { x, y });
        click(&mut rig, true);
        rig.state.synthetic_input(S::Move { x: x + 40.0, y });
        pad.begin(&mut rig, 3);
        pad.moved(&mut rig, 0.0, 0.75 * OVERVIEW_TRAVEL);
        pad.end(&mut rig, false);
        assert!(rig.state.overview.as_ref().is_some_and(|o| !o.leaving()), "three fingers down put the Overview away under a window held down on");
        click(&mut rig, false);
    });
}

/// Olo Rescue entered while a swipe goes on calls it off. Three fingers
/// that began opening the Overview and go on up open no Overview in
/// Rescue, and a window's swipe reaches the window called off, so it
/// makes no Back or Forward behind Rescue. An Overview opened again in
/// Rescue, or a window's swipe that went on into it, would fail here.
#[test]
fn entering_rescue_calls_a_swipe_off() {
    isolated("input_handler::swipe_input_tests::entering_rescue_calls_a_swipe_off", || {
        let mut rig = Rig::start();
        let mut pad = Pad::new();
        let mut window = Window::on_panel(&mut rig, 0, false);
        rig.state.synthetic_input(S::Move { x: f64::from(WIDTH / 2), y: f64::from(HEIGHT / 2) });
        pad.begin(&mut rig, 3);
        pad.across(&mut rig, 200.0);
        rig.state.enter_rescue();
        pad.across(&mut rig, 100.0);
        pad.end(&mut rig, false);
        assert_eq!(window.take_swipes(&mut rig), [(3, 200.0, true)], "a window's swipe went on into Rescue");
        rig.state.leave_rescue();

        pad.begin(&mut rig, 3);
        pad.moved(&mut rig, 0.0, -0.25 * OVERVIEW_TRAVEL);
        assert!(rig.state.overview.is_some());
        rig.state.enter_rescue();
        pad.moved(&mut rig, 0.0, -0.5 * OVERVIEW_TRAVEL);
        pad.end(&mut rig, false);
        assert!(rig.state.overview.as_ref().is_none_or(|o| o.leaving()), "an Overview swipe begun before Rescue opened the Overview in it");
    });
}

/// A slide ends when its display isn't as it was: one of the same width
/// and another height, or the same monitor plugged in again in one pass
/// (another display on the connector, as like the old one as can be).
/// The fingers lifting past half switch nothing on it. A slide kept by
/// the connector, the monitor's identity and the width alone switched
/// both.
#[test]
fn another_height_or_the_same_monitor_again_ends_its_slide() {
    isolated("input_handler::swipe_input_tests::another_height_or_the_same_monitor_again_ends_its_slide", || {
        let mut rig = Rig::start();
        let mut pad = Pad::new();
        let panel = rig.panels[0].clone();
        pad.begin(&mut rig, 4);
        pad.across(&mut rig, -0.75 * WORKSPACE_TRAVEL);
        let shorter = Mode { size: (WIDTH, HEIGHT - 100).into(), refresh: 60_000 };
        panel.change_current_state(Some(shorter), None, None, None);
        rig.state.outputs_resized();
        pad.end(&mut rig, false);
        assert_eq!(rig.state.showing(&panel), 0, "a display of another height was switched by a slide begun before");

        pad.begin(&mut rig, 4);
        pad.across(&mut rig, -0.75 * WORKSPACE_TRAVEL);
        rig.state.space.unmap_output(&panel);
        let again = Output::new(panel.name(), panel.physical_properties());
        again.change_current_state(Some(shorter), Some(Transform::Normal), Some(Scale::Integer(1)), Some((0, 0).into()));
        again.set_preferred(shorter);
        rig.state.space.map_output(&again, (0, 0));
        assert_eq!(display_key(&again), display_key(&panel));
        rig.state.displays_changed();
        pad.end(&mut rig, false);
        assert_eq!(rig.state.showing(&again), 0, "the same monitor plugged in again was switched by a slide begun before");
    });
}

/// A slide ends as its display is set another way in the settings
/// (`SetSettings`), though it is set back before the fingers lift, and
/// as its monitor tells who it is late, its own settings taking it to
/// another scale. The fingers lifting past half after the first switch
/// nothing, and the second display no longer slides. A slide that
/// outlived the settings set and back, or a monitor told late, would
/// fail here.
#[test]
fn a_display_set_another_way_ends_its_slide() {
    isolated("input_handler::swipe_input_tests::a_display_set_another_way_ends_its_slide", || {
        let mut rig = Rig::start();
        let mut pad = Pad::new();
        let panel = rig.panels[0].clone();
        let mut settings = rig.state.settings.clone();
        settings.display.scale = 1.0;
        rig.state.set_settings(settings.clone());
        pad.begin(&mut rig, 4);
        pad.across(&mut rig, -0.75 * WORKSPACE_TRAVEL);
        let mut larger = settings.clone();
        larger.display.scale = 2.0;
        rig.state.set_settings(larger);
        rig.state.set_settings(settings);
        pad.end(&mut rig, false);
        assert_eq!(rig.state.showing(&panel), 0, "a display set another way and back was switched by a slide begun before");

        let key = olo_protocol::display_key(&panel.name(), "Test", "Late", "7");
        rig.state.settings.display.outputs.insert(key, olo_protocol::OutputConfig { scale: Some(2.0), ..Default::default() });
        pad.begin(&mut rig, 4);
        pad.across(&mut rig, -0.75 * WORKSPACE_TRAVEL);
        rig.state.display_identified(&panel, "Test".into(), "Late".into(), "7".into());
        assert!(!crate::swipe::sliding(&panel.name()), "a display its monitor's settings scaled went on sliding");
        pad.end(&mut rig, false);
    });
}
