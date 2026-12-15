//! Drive the server with two live Wayland clients on its test outputs.

use super::touch_input_tests::Window;
use crate::{
    keymap::Action,
    test_panels::{Rig, isolated},
};

fn bundle(rig: &mut Rig) -> ([Window; 2], [crate::shell::WindowElement; 2]) {
    let clients = [Window::framed(rig, 0), Window::framed(rig, 1)];
    let state = &mut rig.state;
    let windows: Vec<_> = state.space.elements().cloned().collect();
    let [amber, blue] = &windows[..] else { panic!("expected two test windows") };
    for w in &windows {
        assert!(w.decorated());
        w.meta().placed.set(true);
        state.space.map_element(w.clone(), (0, 0), false);
    }
    assert!(state.put_in_group(blue, amber, None));
    state.sync_groups();
    let ids = state.bundle_frame(blue).unwrap().candidates(None).unwrap();
    state.bundle_tabs(blue, &ids).unwrap();
    (clients, [amber.clone(), blue.clone()])
}

#[test]
fn deskbar_raises_the_bundle_until_a_window_is_named() {
    isolated("input_handler::bundle_input_tests::deskbar_raises_the_bundle_until_a_window_is_named", || {
        use olo_protocol::Request;

        let mut rig = Rig::start();
        let (mut clients, windows) = bundle(&mut rig);
        let front = rig.state.focused_bundle().unwrap();
        let hidden = windows.iter().find(|w| **w != front).unwrap();
        clients[1].app_id(&mut rig, "olo.test.touch-0");
        assert_eq!(front.app_id(), hidden.app_id());
        for hide in [false, true] {
            if hide {
                rig.state.hide_bundle_group(&front).unwrap();
                rig.state.tick();
                assert!(windows.iter().all(|w| w.meta().minimized.get()));
            }
            let ids = windows.iter().map(|w| w.id()).collect();
            rig.request_ok(Request::ActivateAll { ids });
            rig.state.tick();
            assert!(windows.iter().all(|w| !w.meta().minimized.get()));
            assert!(rig.state.focused_bundle().is_some(), "the app row opened a tab");
            assert_eq!(rig.state.bundles.of(front.id()).unwrap().count(), 2);
        }

        // In a mixed bundle each app has its own row in Deskbar.
        clients[1].app_id(&mut rig, "olo.test.touch-1");
        assert_ne!(front.app_id(), hidden.app_id());
        rig.state.hide_bundle_group(&front).unwrap();
        rig.state.tick();
        assert!(windows.iter().all(|w| w.meta().minimized.get()));
        rig.request_ok(Request::ActivateAll { ids: vec![hidden.id()] });
        rig.state.tick();
        assert!(windows.iter().all(|w| !w.meta().minimized.get()));
        assert!(rig.state.focused_bundle().is_some(), "showing a hidden group opened a tab");
        rig.state.press_physical(&[45]);
        for client in &mut clients {
            assert!(client.take_keys(&mut rig).is_empty(), "a filter key reached a bundled app");
        }

        rig.request_ok(Request::Activate { id: front.id() });
        rig.state.tick();
        assert_eq!(rig.state.focused_window().as_ref(), Some(&front));
        assert!(rig.state.bundles.of(hidden.id()).unwrap().contains(hidden.id()));

        // The other app is still inside the bundle beside the exposed tab.
        for hide in [false, true] {
            if hide {
                rig.state.hide_bundle_group(&front).unwrap();
                rig.state.tick();
            }
            rig.request_ok(Request::ActivateAll { ids: vec![hidden.id()] });
            rig.state.tick();
            let panel = rig.state.focused_bundle().unwrap();
            assert!(panel.decoration().bundle.as_ref().unwrap().panel);
            assert!(rig.state.bundles.of(hidden.id()).unwrap().contains(hidden.id()));
            rig.request_ok(Request::Activate { id: front.id() });
            rig.state.tick();
            assert_eq!(rig.state.focused_window().as_ref(), Some(&front));
        }
    });
}

#[test]
fn cancelling_twitcher_leaves_a_bundled_tab_and_a_hidden_stack_alone() {
    isolated("input_handler::bundle_input_tests::cancelling_twitcher_leaves_a_bundled_tab_and_a_hidden_stack_alone", || {
        let mut rig = Rig::start();
        let (_clients, [amber, blue]) = bundle(&mut rig);
        let (amber, blue) = (&amber, &blue);
        let state = &mut rig.state;
        let windows = [amber, blue];
        state.restore(amber);

        let next = Action::NextApp { back: false, all: true };
        state.keymap_action(next);
        let t = state.twitch.as_ref().unwrap();
        assert_eq!(t.rows[t.row].1[t.index], blue.id());
        assert_eq!(state.focused_window().as_ref(), Some(amber), "a preview gave the bundled client the keyboard");
        state.keymap_action(Action::SwitchCancel);
        assert!(state.twitch.is_none());
        assert!(state.bundles.of(blue.id()).unwrap().contains(blue.id()));
        assert_eq!(state.focused_window().as_ref(), Some(amber));

        state.hide_bundle_group(amber).unwrap();
        state.keymap_action(next);
        assert!(state.twitch.is_some());
        assert!(windows.iter().all(|w| w.meta().minimized.get()));
        state.keymap_action(Action::SwitchCancel);
        assert!(state.twitch.is_none());
        assert!(windows.iter().all(|w| w.meta().minimized.get()));
        assert!(state.bundles.of(blue.id()).unwrap().contains(blue.id()));

        state.keymap_action(next);
        state.keymap_action(Action::SwitchDone);
        assert!(windows.iter().all(|w| state.space.element_location(w).is_some()));
        assert!(state.focused_window().is_some());
    });
}

#[test]
fn close_by_id_reaches_only_the_named_tab_and_the_panel_shortcut_closes_nothing() {
    isolated("input_handler::bundle_input_tests::close_by_id_reaches_only_the_named_tab_and_the_panel_shortcut_closes_nothing", || {
        let mut rig = Rig::start();
        let (mut clients, windows) = bundle(&mut rig);
        let front = rig.state.focused_bundle().unwrap();
        let hidden = windows.iter().find(|w| **w != front).unwrap();
        assert!(rig.state.bundles.of(front.id()).unwrap().contains(hidden.id()));

        rig.state.run_shortcut(olo_protocol::Shortcut::CloseWindow, None);
        assert_eq!(clients.each_mut().map(|client| client.closes(&mut rig)), [0, 0]);

        rig.request_ok(olo_protocol::Request::Close { id: hidden.id() });
        if hidden.app_id() == "olo.test.touch-1" {
            clients.swap(0, 1);
        }
        assert_eq!(clients.each_mut().map(|client| client.closes(&mut rig)), [1, 0]);
        rig.request_ok(olo_protocol::Request::Close { id: front.id() });
        assert_eq!(clients.each_mut().map(|client| client.closes(&mut rig)), [1, 1]);

        clients[1].accept_close(&mut rig);
        rig.state.tick();
        assert!(!hidden.has_bundle());
        assert_eq!(rig.state.focused_window().as_ref(), Some(hidden), "the survivor lost the keyboard");
    });
}

#[test]
fn typing_after_switching_from_a_bundle_has_no_stuck_modifier() {
    isolated("input_handler::bundle_input_tests::typing_after_switching_from_a_bundle_has_no_stuck_modifier", || {
        use super::InputTime;
        let mut rig = Rig::start();
        let (mut clients, _) = bundle(&mut rig);
        let panel = rig.state.focused_bundle().unwrap();
        let mut app = Window::framed(&mut rig, 3);
        let window = rig.state.space.elements().find(|w| w.app_id() == "olo.test.touch-3").unwrap().clone();
        rig.state.focus_window(&window);

        let mut releases = Vec::new();
        // Super reaches apps as Ctrl. Alt stays Alt.
        for (key, mask) in [(125, 4), (56, 8)] {
            for cancel in [true, false] {
                rig.state.focus_window(&panel);
                assert!(rig.state.focused_bundle().is_some());
                app.take_modifiers(&mut rig);
                rig.state.physical_key(key, true, InputTime::now());
                rig.state.press_physical(&[15]); // Tab
                // The two bundled clients have different app IDs. Twitcher
                // can offer the hidden one before the other window.
                if rig.state.focused_bundle().is_some() {
                    rig.state.press_physical(&[15]);
                }
                assert_eq!(rig.state.focused_window().as_ref(), Some(&window));
                assert_eq!(app.take_modifiers(&mut rig), [mask], "the modifier is down on enter");
                if cancel {
                    rig.state.press_physical(&[1]); // Escape returns to the panel while the key is down.
                    assert!(rig.state.focused_bundle().is_some());
                }
                rig.state.physical_key(key, false, InputTime::now());
                if cancel {
                    assert!(app.take_modifiers(&mut rig).is_empty(), "the preview lost focus before release");
                    rig.state.focus_window(&window);
                }
                releases.push(app.take_modifiers(&mut rig));
                rig.state.press_physical(&[36]); // j
                assert_eq!(app.take_keys(&mut rig), [36, 36], "only j belongs to the app");
            }
        }
        for client in &mut clients {
            assert!(client.take_keys(&mut rig).is_empty(), "a panel key reached a bundled app");
        }
        assert_eq!(releases, [[0]; 4], "Ctrl or Alt was still down when the app received j");
    });
}

#[test]
fn typing_and_return_belong_to_the_panel_until_the_window_has_focus() {
    isolated("input_handler::bundle_input_tests::typing_and_return_belong_to_the_panel_until_the_window_has_focus", || {
        use super::InputTime;
        let mut rig = Rig::start();
        let (mut clients, windows) = bundle(&mut rig);
        assert!(rig.state.focused_bundle().is_some());
        assert!(rig.state.focused_window().is_none());
        let front = rig.state.focused_bundle().unwrap();
        let at = (32., 70.).into();
        assert!(matches!(front.surface_under(at, smithay::desktop::WindowSurfaceType::ALL), Some((crate::focus::PointerFocusTarget::SSD(_), _))));
        rig.state.press_physical(&[45]); // x matches neither window
        rig.state.press_physical(&[28]);
        rig.step();
        assert!(rig.state.focused_bundle().is_some());
        rig.state.press_physical(&[1]); // Escape clears the filter.
        rig.state.press_physical(&[107]); // End
        rig.state.physical_key(28, true, InputTime::now());
        rig.step();
        let last = crate::shell::groups::in_tab_order(&windows).pop().unwrap();
        assert_eq!(rig.state.focused_window(), Some(last.clone()));
        rig.state.physical_key(28, false, InputTime::now());
        for client in &mut clients {
            assert_eq!(client.take_keys(&mut rig), Vec::<u32>::new(), "a panel key reached an app");
        }
        rig.state.press_physical(&[30]);
        let mut seen: Vec<_> = clients.iter_mut().map(|client| client.take_keys(&mut rig)).collect();
        seen.sort();
        assert_eq!(seen, [vec![], vec![30, 30]], "only the chosen window gets the next key");
        assert_eq!(rig.state.bundles.of(last.id()).unwrap().count(), 1);
        rig.state.run_shortcut(olo_protocol::Shortcut::NextTab, None);
        assert!(rig.state.focused_bundle().is_some());
        rig.state.run_shortcut(olo_protocol::Shortcut::PreviousTab, None);
        assert_eq!(rig.state.focused_window().as_ref(), Some(&last));
        rig.state.open_bundle(&last).unwrap();
        assert!(rig.state.focused_bundle().is_some());
        rig.state.press_physical(&[1]);
        rig.step();
        assert_eq!(rig.state.focused_window(), Some(last));
    });
}

#[test]
fn the_strip_and_rows_take_clicks_and_show_the_last_tab() {
    isolated("input_handler::bundle_input_tests::the_strip_and_rows_take_clicks_and_show_the_last_tab", || {
        use super::{InputTime, wl_pointer::ButtonState};
        use crate::shell::{deco, groups};
        let mut rig = Rig::start();
        let (mut clients, windows) = bundle(&mut rig);
        let tabs = groups::in_tab_order(&windows);
        let click = |rig: &mut Rig, pos| {
            rig.state.warp_pointer(pos);
            for phase in [ButtonState::Pressed, ButtonState::Released] {
                rig.state.pointer_button(0x110, phase, InputTime::now());
            }
            rig.step();
        };
        for (i, tab) in tabs.iter().enumerate() {
            rig.state.sync_groups();
            if i != 0 {
                let window = rig.state.focused_window().unwrap();
                let at = rig.state.space.element_location(&window).unwrap();
                click(&mut rig, (at + smithay::utils::Point::from((12, 8))).to_f64());
                rig.state.sync_groups();
            }
            let front = rig.state.focused_bundle().expect("the bundle tab must open its panel");
            let at = rig.state.space.element_location(&front).unwrap() + deco::content_offset();
            let face = front.decoration().bundle.as_ref().unwrap().face.clone();
            // The fixture's process guard catches a stuck painter.
            while !face.ready() {
                rig.step();
            }
            assert!(face.body().is_some());
            assert!(face.tab(true).is_some());
            let (id, row, _) = face.layout().rows[0];
            assert_eq!(id, tab.id());
            click(&mut rig, (at + smithay::utils::Point::from((row.x + row.w / 2, row.y + row.h / 2))).to_f64());
            assert_eq!(rig.state.focused_window().as_ref(), Some(tab));
            for client in &mut clients {
                assert!(client.take_buttons(&mut rig).is_empty(), "an app received the click on the bundle");
            }
        }
        assert!(tabs.iter().all(|w| !w.has_bundle()));
    });
}

#[test]
fn resizing_a_bundle_without_changing_tabs_repaints_the_panel_at_the_new_size() {
    isolated("input_handler::bundle_input_tests::resizing_a_bundle_without_changing_tabs_repaints_the_panel_at_the_new_size", || {
        let mut rig = Rig::start();
        let (mut clients, _) = bundle(&mut rig);
        let infos = rig.state.window_infos();
        rig.state.sync_bundles(&infos, true);
        let front = rig.state.focused_bundle().unwrap();
        for c in &mut clients {
            c.resize(&mut rig, 310, 222);
        }
        rig.state.sync_groups();
        assert_eq!(front.content_size(), (310, 222).into());
        let infos = rig.state.window_infos();
        rig.state.sync_bundles(&infos, false);
        let face = front.decoration().bundle.as_ref().unwrap().face.clone();
        while !face.ready() {
            rig.step();
        }
        let (_, size) = face.body().unwrap();
        assert_eq!((size.w, size.h), (310, 222), "the frame would discard the old picture and show a blank panel");

        rig.state.restore(&front);
        assert_eq!(rig.state.focused_window(), Some(front.clone()));
        for c in &mut clients {
            c.resize(&mut rig, 95, 210);
        }
        rig.state.sync_groups();
        let infos = rig.state.window_infos();
        rig.state.sync_bundles(&infos, false);
        let strip = front.decoration();
        assert!(strip.tab_offset + strip.tab_width.unwrap() <= 105, "the exposed tab extends beyond the resized strip");
    });
}

#[test]
fn a_tab_menu_cannot_substitute_a_different_window_or_hide_a_new_screen_share() {
    isolated("input_handler::bundle_input_tests::a_tab_menu_cannot_substitute_a_different_window_or_hide_a_new_screen_share", || {
        use olo_protocol::{TabChoice, TabMenu};
        let mut rig = Rig::start();
        let (_clients, [amber, blue]) = bundle(&mut rig);
        let state = &mut rig.state;
        let front = state.focused_bundle().unwrap();
        let (all, menu) = state.offer_tabs(&front, true).unwrap();
        assert_eq!(menu, TabMenu::Show { count: 2, selected: false });
        state.menus.begun(None);
        state.choose_tabs(all, TabChoice::ShowAll, Some(1)).unwrap();
        assert!(state.focused_window().is_some());
        let front = state.focused_window().unwrap();
        let (offer, menu) = state.offer_tabs(&front, false).unwrap();
        assert_eq!(menu, TabMenu::Bundle { count: 2, outside: vec![], put: None });
        state.menus.begun(None);
        state.shared_windows.push(amber.id());
        assert!(state.choose_tabs(offer, TabChoice::Bundle, Some(1)).is_err());
        assert!(!amber.has_bundle() && !blue.has_bundle());

        state.shared_windows.clear();
        let (offer, _) = state.offer_tabs(&front, false).unwrap();
        state.menus.begun(None);
        let other = if front == amber { blue } else { amber };
        state.restore(&other);
        assert!(state.choose_tabs(offer, TabChoice::Bundle, Some(1)).is_err());
        assert_eq!(state.focused_window(), Some(other));
    });
}

#[test]
fn filtering_keeps_the_panel_until_a_row_must_disappear() {
    isolated("input_handler::bundle_input_tests::filtering_keeps_the_panel_until_a_row_must_disappear", || {
        enum Change {
            Sharing,
            Grab,
            Mask,
        }
        for change in [Change::Sharing, Change::Grab, Change::Mask] {
            let mut rig = Rig::start();
            let (_clients, windows) = bundle(&mut rig);
            let front = rig.state.focused_bundle().unwrap();
            let face = || front.decoration().bundle.as_ref().unwrap().face.clone();
            let full = face();
            while !full.ready() {
                rig.step();
            }
            assert_eq!(full.layout().rows.len(), 2);
            // Hold the next picture in the painter's queue so a fast worker
            // cannot hide a blank frame or a row that should have gone.
            let painting = rig.state.pause_bundle_painter();
            rig.state.press_physical(&[45]); // x matches neither window
            assert!(face().layout().rows.is_empty());
            assert!(!face().ready());
            assert!(face().body().is_some(), "typing cleared the whole panel before the new picture arrived");
            let other = windows.iter().find(|w| **w != front).unwrap();
            rig.state.tick();
            assert!(face().body().is_some(), "the next frame lost the permitted picture");
            match change {
                Change::Sharing => {
                    let (connection, _peer) = crate::ipc::Conn::test_pair();
                    let share = olo_protocol::Request::SharedWindows { ids: vec![other.id()] };
                    assert!(matches!(rig.state.handle_ipc(share, &connection), Some(olo_protocol::Reply::Ok)));
                    assert!(face().body().is_none(), "the previous picture still shows the shared window");
                }
                Change::Grab => {
                    rig.state.pointer_constrained = true;
                    rig.state.tick();
                    assert!(face().body().is_none(), "a grab left the previous picture on screen");
                }
                Change::Mask => {
                    rig.state.bundles.session.use_app_names_only(&other.app_id(), true);
                    let infos = rig.state.window_infos();
                    rig.state.sync_bundles(&infos, true);
                    assert!(face().body().is_none(), "a filtered row still shows its old title");
                }
            }
            drop(painting);
        }
    });
}

#[test]
fn only_the_panels_own_scroll_press_keeps_the_previous_picture() {
    isolated("input_handler::bundle_input_tests::only_the_panels_own_scroll_press_keeps_the_previous_picture", || {
        use super::{InputTime, wl_pointer::ButtonState};
        use crate::shell::deco;

        for button in [0x111, 0x110] {
            let mut rig = Rig::start();
            let (mut clients, _) = bundle(&mut rig);
            for c in &mut clients {
                c.resize(&mut rig, 530, 148);
            }
            rig.state.sync_groups();
            let infos = rig.state.window_infos();
            rig.state.sync_bundles(&infos, true);
            let front = rig.state.focused_bundle().unwrap();
            let face = || front.decoration().bundle.as_ref().unwrap().face.clone();
            while !face().ready() {
                rig.step();
            }
            let bar = face().layout().scroll;
            assert!(bar.w > 0);
            let at = rig.state.space.element_location(&front).unwrap() + deco::content_offset();
            rig.state.warp_pointer((at + smithay::utils::Point::from((bar.x + bar.w / 2, bar.y + bar.h - 3))).to_f64());
            let painting = rig.state.pause_bundle_painter();
            if button == 0x111 {
                // Leave a picture waiting before a different button takes the pointer.
                rig.state.press_physical(&[45]);
            } else {
                // Finish an app lookup between the first paint and the scroll press.
                let before = crate::twitcher::app_generation();
                crate::twitcher::prewarm(["olo.terminal"]);
                while crate::twitcher::app_generation() == before {
                    rig.step();
                }
            }
            rig.state.pointer_button(button, ButtonState::Pressed, InputTime::now());
            assert!(!face().ready());
            assert!(face().body().is_some());
            rig.state.tick();
            assert!(rig.state.bundle_frame(&front).unwrap().candidates(None).is_err(), "a held button allowed a command");
            if button == 0x110 {
                assert_eq!(face().layout().first, 1);
                assert!(face().body().is_some(), "the scroll arrow blanked the panel");
            } else {
                assert!(face().body().is_none(), "an unrelated grab kept the panel");
            }
            rig.state.pointer_button(button, ButtonState::Released, InputTime::now());
            drop(painting);
        }
    });
}

#[test]
fn shift_click_checks_a_range_and_return_gives_the_last_window_focus() {
    isolated("input_handler::bundle_input_tests::shift_click_checks_a_range_and_return_gives_the_last_window_focus", || {
        use super::{InputTime, wl_pointer::ButtonState};
        use crate::shell::deco;
        let mut rig = Rig::start();
        let (mut clients, tabs) = bundle(&mut rig);
        let front = rig.state.focused_bundle().unwrap();
        let at = rig.state.space.element_location(&front).unwrap() + deco::content_offset();
        let face = front.decoration().bundle.as_ref().unwrap().face.clone();
        while !face.ready() {
            rig.step();
        }
        let (last, row, _) = face.layout().rows[1];
        rig.state.warp_pointer((at + smithay::utils::Point::from((row.x + row.w / 2, row.y + row.h / 2))).to_f64());
        rig.state.physical_key(42, true, InputTime::now());
        rig.state.pointer_button(0x110, ButtonState::Pressed, InputTime::now());
        rig.state.physical_key(42, false, InputTime::now());
        rig.state.pointer_button(0x110, ButtonState::Released, InputTime::now());
        rig.step();
        assert!(rig.state.focused_bundle().is_some(), "the click opened a window instead of checking the range");
        rig.state.press_physical(&[28]);
        rig.step();
        assert_eq!(rig.state.focused_window().unwrap().id(), last);
        assert!(tabs.iter().all(|w| !w.has_bundle()));
        for client in &mut clients {
            assert!(client.take_keys(&mut rig).is_empty());
            assert!(client.take_buttons(&mut rig).is_empty());
        }
    });
}

#[test]
fn a_bundle_menu_returns_one_tab_and_undo_leaves_it_alone() {
    isolated("input_handler::bundle_input_tests::a_bundle_menu_returns_one_tab_and_undo_leaves_it_alone", || {
        use olo_protocol::{TabChoice, TabMenu, TabPut};
        let mut rig = Rig::start();
        let (_clients, [amber, blue]) = bundle(&mut rig);
        let state = &mut rig.state;
        let front = state.focused_bundle().unwrap();
        let ticket = state.reserve_bundle_menu(&front, Some(amber.id()));
        let (show, menu) = state.claim_bundle_menu(&front, ticket).unwrap();
        assert!(matches!(menu, TabMenu::Panel { row: true, count: 2, undo: true, .. }));
        assert!(state.claim_bundle_menu(&front, ticket).is_err());
        state.menus.begun(None);
        state.choose_tabs(show, TabChoice::ShowRow, Some(1)).unwrap();
        assert_eq!(state.focused_window().as_ref(), Some(&amber));

        let (put, menu) = state.offer_tabs(&amber, false).unwrap();
        assert!(matches!(menu, TabMenu::Bundle { put: Some(TabPut::Back), .. }));
        state.menus.begun(None);
        state.choose_tabs(put, TabChoice::Put, Some(1)).unwrap();
        let front = state.focused_bundle().unwrap();
        let ticket = state.reserve_bundle_menu(&front, None);
        let (undo, _) = state.claim_bundle_menu(&front, ticket).unwrap();
        state.menus.begun(None);
        state.choose_tabs(undo, TabChoice::Undo, Some(1)).unwrap();
        assert_eq!(state.focused_window().as_ref(), Some(&blue));
        let b = state.bundles.of(amber.id()).unwrap();
        assert!(b.contains(amber.id()) && !b.contains(blue.id()));
        assert!(!b.can_undo());

        let ticket = state.reserve_bundle_menu(&blue, None);
        let (hide, menu) = state.claim_bundle_menu(&blue, ticket).unwrap();
        assert!(matches!(menu, TabMenu::Panel { row: false, undo: false, count: 1, .. }));
        state.menus.begun(None);
        state.choose_tabs(hide, TabChoice::HideGroup, Some(1)).unwrap();
        assert!(amber.meta().minimized.get() && blue.meta().minimized.get());
        state.restore(&blue);
        assert!(!amber.meta().minimized.get() && !blue.meta().minimized.get());
        assert!(state.bundles.of(amber.id()).unwrap().contains(amber.id()));
    });
}

#[test]
fn a_row_menu_detaches_only_the_window_at_the_press() {
    isolated("input_handler::bundle_input_tests::a_row_menu_detaches_only_the_window_at_the_press", || {
        use olo_protocol::TabChoice;
        let mut rig = Rig::start();
        let (mut clients, [amber, blue]) = bundle(&mut rig);
        let state = &mut rig.state;
        let front = state.focused_bundle().unwrap();
        let old = state.reserve_bundle_menu(&front, Some(blue.id()));
        let ticket = state.reserve_bundle_menu(&front, Some(amber.id()));
        assert!(state.claim_bundle_menu(&front, old).is_err());
        let (separate, _) = state.claim_bundle_menu(&front, ticket).unwrap();
        state.menus.begun(None);
        state.shared_windows.push(amber.id());
        assert!(state.choose_tabs(separate, TabChoice::Separate, Some(1)).is_err());
        assert_eq!(state.focused_bundle().as_ref(), Some(&front));
        assert_eq!(state.bundles.of(amber.id()).unwrap().count(), 2);
        state.shared_windows.clear();

        let ticket = state.reserve_bundle_menu(&front, Some(amber.id()));
        let (separate, _) = state.claim_bundle_menu(&front, ticket).unwrap();
        state.menus.begun(None);
        state.choose_tabs(separate, TabChoice::Separate, Some(1)).unwrap();
        assert_eq!(state.focused_window().as_ref(), Some(&amber));
        state.sync_groups();
        state.sync_bundles(&state.window_infos(), true);
        assert!(!amber.has_bundle() && !blue.has_bundle());
        assert!(state.bundle_frame(&blue).is_none());
        for client in &mut clients {
            assert!(client.take_keys(&mut rig).is_empty());
            assert!(client.take_buttons(&mut rig).is_empty());
        }
    });
}

fn panel_choice(rig: &mut Rig, row: Option<u64>, choice: olo_protocol::TabChoice) {
    let state = &mut rig.state;
    let front = state.focused_bundle().unwrap();
    let ticket = state.reserve_bundle_menu(&front, row);
    let (offer, _) = state.claim_bundle_menu(&front, ticket).unwrap();
    state.menus.begun(None);
    state.choose_tabs(offer, choice, Some(1)).unwrap();
}

#[test]
fn a_title_change_cannot_move_the_pointed_row_or_reassign_its_check() {
    isolated("input_handler::bundle_input_tests::a_title_change_cannot_move_the_pointed_row_or_reassign_its_check", || {
        use crate::shell::{deco, groups};
        use olo_protocol::{TabChoice::Order, TabOrder};
        let mut rig = Rig::start();
        let (mut clients, windows) = bundle(&mut rig);
        let strip = groups::in_tab_order(&windows);
        let front = rig.state.focused_bundle().unwrap();
        let face = || front.decoration().bundle.as_ref().unwrap().face.clone();
        let shown = || face().layout().rows.iter().map(|r| r.0).collect::<Vec<_>>();
        let amber = windows.iter().find(|w| w.title() == "Amber").unwrap();
        let blue = windows.iter().find(|w| w.title() == "Blue").unwrap();
        panel_choice(&mut rig, None, Order(TabOrder::Name));
        assert_eq!(shown(), [amber.id(), blue.id()]);
        rig.state.press_physical(&[102]); // Home
        rig.state.press_physical(&[57]); // Space
        let row = face().layout().rows[0].1;
        let at = deco::content_offset() + smithay::utils::Point::from((row.x + 12, row.y + 10));
        rig.state.deco_motion(&front, at.to_f64());
        clients[0].title(&mut rig, "zoe");
        rig.state.tick();
        assert_eq!(shown(), [amber.id(), blue.id()], "the pointer moved to a different window");
        rig.state.deco_leave(&front);
        assert_eq!(shown(), [blue.id(), amber.id()]);
        panel_choice(&mut rig, None, Order(TabOrder::App));
        assert_eq!(shown(), [amber.id(), blue.id()]);
        clients[0].title(&mut rig, "Blue");
        panel_choice(&mut rig, None, Order(TabOrder::Name));
        assert_eq!(shown(), strip.iter().map(|w| w.id()).collect::<Vec<_>>());
        assert_eq!(groups::in_tab_order(&windows), strip);
        rig.state.press_physical(&[28]);
        rig.step();
        assert_eq!(rig.state.focused_window().as_ref(), Some(amber));
    });
}

#[test]
fn an_app_mask_reaches_parked_frames_and_survives_removing_a_bundle_mask() {
    isolated("input_handler::bundle_input_tests::an_app_mask_reaches_parked_frames_and_survives_removing_a_bundle_mask", || {
        use olo_protocol::TabChoice::{HideGroup, NamesOnly};
        let mut rig = Rig::start();
        let (_parked, _) = bundle(&mut rig);
        let old = rig.state.focused_bundle().unwrap();
        let parked = old.decoration().bundle.as_ref().unwrap().face.clone();
        while !parked.ready() {
            rig.step();
        }
        assert!(parked.body().is_some());
        panel_choice(&mut rig, None, HideGroup);
        rig.step();
        let (_clients, windows) = bundle(&mut rig);
        let front = rig.state.focused_bundle().unwrap();
        let amber = windows.iter().find(|w| w.title() == "Amber").unwrap();
        let blue = windows.iter().find(|w| w.title() == "Blue").unwrap();
        let face = || front.decoration().bundle.as_ref().unwrap().face.clone();
        while !face().ready() {
            rig.step();
        }
        let painting = rig.state.pause_bundle_painter();
        panel_choice(&mut rig, Some(amber.id()), NamesOnly);
        assert!(parked.body().is_none(), "a parked panel kept the old app title");
        assert!(face().body().is_none(), "the visible panel kept the old app title");
        assert!(old.frame_keyboard());
        panel_choice(&mut rig, None, NamesOnly);
        rig.state.press_physical(&[48]); // b
        rig.state.press_physical(&[38]); // l in Blue
        assert!(face().layout().rows.is_empty());
        panel_choice(&mut rig, None, NamesOnly);
        assert_eq!(face().layout().rows[0].0, blue.id());
        rig.state.press_physical(&[1]);
        rig.state.press_physical(&[50]); // m in Amber
        assert!(face().layout().rows.is_empty(), "the app setting was lost");
        rig.state.press_physical(&[1]);
        panel_choice(&mut rig, Some(amber.id()), NamesOnly);
        rig.state.press_physical(&[50]);
        assert_eq!(face().layout().rows[0].0, amber.id());
        drop(painting);
    });
}

#[test]
fn renaming_a_bundle_keeps_the_keys_and_the_draft_in_the_frame() {
    isolated("input_handler::bundle_input_tests::renaming_a_bundle_keeps_the_keys_and_the_draft_in_the_frame", || {
        use olo_protocol::TabChoice::Rename;
        let mut rig = Rig::start();
        let (mut clients, _) = bundle(&mut rig);
        let front = rig.state.focused_bundle().unwrap();
        let name = |r: &Rig| r.state.bundles.of(front.id()).unwrap().name(crate::twitcher::app_label, &[]);
        let automatic = name(&rig);
        panel_choice(&mut rig, None, Rename);
        for k in [31, 30, 50] {
            // sam replaces the selected name
            rig.state.press_physical(&[k]);
        }
        assert_eq!(name(&rig), automatic);
        rig.state.press_physical(&[28]);
        assert_eq!(name(&rig), "sam");
        panel_choice(&mut rig, None, Rename);
        rig.state.press_physical(&[14]);
        rig.state.press_physical(&[1]);
        assert_eq!(name(&rig), "sam");
        panel_choice(&mut rig, None, Rename);
        rig.state.press_physical(&[14]);
        rig.state.press_physical(&[28]);
        assert_eq!(name(&rig), automatic);
        // A held key stops at 100 characters. Replacing a selection
        // still works there, even with multibyte letters on both sides.
        use smithay::input::keyboard::Keysym;
        panel_choice(&mut rig, None, Rename);
        for _ in 0..110 {
            rig.state.bundle_key(&front, Keysym::eacute, false);
        }
        rig.state.bundle_key(&front, Keysym::Left, false);
        rig.state.bundle_key(&front, Keysym::Left, true);
        rig.state.press_physical(&[31]);
        rig.state.press_physical(&[28]);
        assert_eq!(name(&rig), format!("{}sé", "é".repeat(98)));
        assert_eq!(rig.state.focused_bundle(), Some(front.clone()));
        for client in &mut clients {
            assert!(client.take_keys(&mut rig).is_empty());
        }
    });
}

#[test]
fn a_cut_row_shows_its_full_label_until_the_app_is_masked() {
    isolated("input_handler::bundle_input_tests::a_cut_row_shows_its_full_label_until_the_app_is_masked", || {
        use crate::shell::deco;
        let mut rig = Rig::start();
        let (mut clients, [amber, _]) = bundle(&mut rig);
        let front = rig.state.focused_bundle().unwrap();
        clients[0].title(&mut rig, &"Amber ".repeat(45));
        rig.state.tick();
        let face = || front.decoration().bundle.as_ref().unwrap().face.clone();
        let tip = || face().tip((0, 0).into(), true);
        let guard = std::time::Instant::now() + std::time::Duration::from_secs(75);
        let row = face().layout().rows.iter().find(|r| r.0 == amber.id()).unwrap().1;
        let p = deco::content_offset() + smithay::utils::Point::from((row.x + 25, row.y + 6));
        rig.state.deco_motion(&front, p.to_f64());
        while tip().is_none() {
            assert!(std::time::Instant::now() < guard, "waiting for the pointed row's full label");
            rig.step();
        }
        let (_, (_, size)) = tip().unwrap();
        assert!(size.h > 30, "the tip cut a long title at the display edge");
        rig.state.deco_leave(&front);
        assert!(tip().is_none());
        rig.state.press_physical(&[107]); // End
        rig.state.press_physical(&[102]); // Home
        while tip().is_none() {
            assert!(std::time::Instant::now() < guard, "waiting for the focused row's full label");
            rig.step();
        }
        let old = face();
        let paint = rig.state.pause_bundle_painter();
        panel_choice(&mut rig, Some(amber.id()), olo_protocol::TabChoice::NamesOnly);
        assert!(old.tip((0, 0).into(), true).is_none(), "the old tip still names the masked window");
        assert!(tip().is_none());
        drop(paint);
    });
}

#[test]
fn dragging_the_bundle_tab_moves_the_frame_and_escape_puts_it_back() {
    isolated("input_handler::bundle_input_tests::dragging_the_bundle_tab_moves_the_frame_and_escape_puts_it_back", || {
        use super::{InputTime, wl_pointer::ButtonState};
        use smithay::utils::Point;
        let mut rig = Rig::start();
        let (mut clients, windows) = bundle(&mut rig);
        let front = rig.state.focused_bundle().unwrap();
        let start = rig.state.space.element_location(&front).unwrap();
        let delta = Point::from((42, 33));
        for cancel in [false, true] {
            let from = rig.state.space.element_location(&front).unwrap();
            let press = from + Point::from((12, 8));
            rig.state.warp_pointer(press.to_f64());
            rig.state.pointer_button(0x110, ButtonState::Pressed, InputTime::now());
            rig.step();
            rig.state.warp_pointer((press + delta).to_f64());
            rig.step();
            assert_eq!(rig.state.space.element_location(&front), Some(from + delta), "the bundle tab did not move the frame");
            if cancel {
                rig.state.press_physical(&[1]);
            }
            rig.state.pointer_button(0x110, ButtonState::Released, InputTime::now());
            rig.step();
            rig.state.glide_finish(&front);
            rig.state.sync_groups();
            for w in &windows {
                assert_eq!(rig.state.space.element_location(w), Some(start + delta));
                assert!(rig.state.bundles.of(front.id()).unwrap().contains(w.id()));
            }
            assert_eq!(rig.state.focused_bundle().as_ref(), Some(&front));
        }
        for client in &mut clients {
            assert!(client.take_buttons(&mut rig).is_empty());
            assert!(client.take_keys(&mut rig).is_empty());
        }
    });
}

#[test]
fn a_window_drop_over_a_panel_cannot_reach_the_app_behind_it() {
    isolated("input_handler::bundle_input_tests::a_window_drop_over_a_panel_cannot_reach_the_app_behind_it", || {
        let mut rig = Rig::start();
        let (_clients, _) = bundle(&mut rig);
        let panel = rig.state.focused_bundle().unwrap();
        let _other = Window::framed(&mut rig, 3);
        let other = rig.state.space.elements().find(|w| w.app_id() == "olo.test.touch-3").unwrap().clone();
        // Give the third window the same owner as the front one, as
        // when one app opens another window on its connection.
        *other.meta().owner.borrow_mut() = panel.meta().owner.borrow().clone();
        let over = (32., 70.).into();
        assert!(rig.state.own_window_under(&other, over).is_none(), "the panel offered an app drop");
        rig.state.restore(&panel);
        rig.state.sync_groups();
        assert_eq!(rig.state.own_window_under(&other, over).map(|(w, _)| w), Some(panel.clone()));

        // Watch the kit socket in this fixture's private runtime directory.
        // The app drew its insertion mark, then the panel covered the tab.
        use std::{io::BufRead, os::unix::net::UnixListener};
        let rt = std::path::PathBuf::from(std::env::var_os("XDG_RUNTIME_DIR").unwrap());
        let pid = std::process::id() as i32;
        let socket = UnixListener::bind(rt.join(format!("olo-menus-{pid}.sock"))).unwrap();
        other.meta().owner.borrow_mut().as_mut().unwrap().0 = pid;
        let read = || {
            let (stream, _) = socket.accept().unwrap();
            let line = std::io::BufReader::new(stream).lines().next().unwrap().unwrap();
            serde_json::from_str::<serde_json::Value>(&line).unwrap()
        };
        let on = Some((&panel, over));
        crate::window_drop::tell(&other, on, false);
        assert!(read()["window_over"]["onto"].is_number());
        rig.state.open_bundle(&panel).unwrap();
        crate::window_drop::tell(&other, on, true);
        // The worker sends menu commands in order, so a missing leave
        // fails on the next command without waiting for a timeout.
        crate::window_drop::invoke(pid, 1, "next");
        let leave = read();
        assert!(leave.get("window_over").is_some_and(|msg| msg["onto"].is_null() && msg["x"] == 0.0 && msg["y"] == 0.0), "left the app's drop mark on screen: {leave}");
    });
}

fn drag_first_row(rig: &mut Rig, to: (i32, i32), before_release: impl FnOnce(&mut Rig)) -> u64 {
    use super::{InputTime, wl_pointer::ButtonState};
    use smithay::utils::Point;

    let front = rig.state.focused_bundle().unwrap();
    let at = rig.state.space.element_location(&front).unwrap() + crate::shell::deco::content_offset();
    let face = front.decoration().bundle.as_ref().unwrap().face.clone();
    while !face.ready() {
        rig.step();
    }
    let (id, row, _) = face.layout().rows[0];
    rig.state.warp_pointer((at + Point::from((row.x + row.w / 2, row.y + row.h / 2))).to_f64());
    rig.state.pointer_button(0x110, ButtonState::Pressed, InputTime::now());
    rig.step();
    rig.state.warp_pointer(Point::from(to).to_f64());
    rig.step();
    assert!(rig.state.bundles.of(id).unwrap().contains(id), "preview removed the tab before release");
    before_release(rig);
    rig.state.pointer_button(0x110, ButtonState::Released, InputTime::now());
    rig.step();
    rig.state.sync_groups();
    rig.state.sync_bundles(&rig.state.window_infos(), true);
    id
}

#[test]
fn dragging_a_row_out_only_detaches_on_a_valid_drop() {
    isolated("input_handler::bundle_input_tests::dragging_a_row_out_only_detaches_on_a_valid_drop", || {
        use crate::test_panels::{HEIGHT, WIDTH};

        let mut rig = Rig::start();
        let (mut clients, windows) = bundle(&mut rig);
        let far = (2 * WIDTH - 1, HEIGHT - 5);
        for (point, cancel) in [((-100, 230), false), (far, true)] {
            drag_first_row(&mut rig, point, |rig| {
                if cancel {
                    rig.state.press_physical(&[1]);
                }
            });
            assert!(rig.state.focused_bundle().is_some(), "cancelling a row drag revealed a tab");
            assert!(windows.iter().all(|w| rig.state.bundles.of(w.id()).unwrap().contains(w.id())));
        }
        drag_first_row(&mut rig, far, |rig| rig.state.pointer_constrained = true);
        rig.state.pointer_constrained = false;
        assert!(rig.state.focused_bundle().is_some(), "a new hold must invalidate the preview");
        let id = drag_first_row(&mut rig, far, |_| {});
        let w = rig.state.focused_window().expect("the detached window takes focus");
        assert_eq!(w.id(), id);
        assert_eq!(rig.state.space.element_location(&w).unwrap().x, WIDTH);
        assert!(windows.iter().all(|w| !w.has_bundle()));
        for client in &mut clients {
            assert!(client.take_buttons(&mut rig).is_empty());
            assert!(client.take_keys(&mut rig).is_empty());
        }
    });
}

#[test]
fn dragging_a_row_to_another_strip_transfers_only_that_tab() {
    isolated("input_handler::bundle_input_tests::dragging_a_row_to_another_strip_transfers_only_that_tab", || {
        use crate::test_panels::WIDTH;

        let mut rig = Rig::start();
        let (_clients, windows) = bundle(&mut rig);
        let front = rig.state.focused_bundle().unwrap();
        let mut destination = Window::framed(&mut rig, 3);
        let onto = rig.state.space.elements().find(|w| w.app_id() == "olo.test.touch-3").unwrap().clone();
        rig.state.open_bundle(&front).unwrap();
        let id = drag_first_row(&mut rig, (WIDTH + 42, 9), |_| {});
        let w = rig.state.focused_window().expect("the transferred tab takes focus");
        assert_eq!(w.id(), id);
        let members = rig.state.groups.mates(&onto);
        assert_eq!(members.len(), 2);
        assert!(members.contains(&w));
        assert!(windows.iter().all(|w| !w.has_bundle()));
        assert!(destination.take_buttons(&mut rig).is_empty());
    });
}

fn command_drag(rig: &mut Rig, window: &crate::shell::WindowElement, to: (i32, i32), cancel: bool) {
    use super::{InputTime, wl_pointer::ButtonState};
    use smithay::utils::Point;
    let at = rig.state.space.element_location(window).unwrap();
    let t = window.decoration().tab_layout(&window.title(), window.content_size());
    let from = at + Point::from((t.x + t.width / 2, 9));
    rig.state.warp_pointer(from.to_f64());
    let _ = rig.state.physical_key(125, true, InputTime::now());
    assert!(rig.state.command_held());
    rig.state.pointer_button(0x110, ButtonState::Pressed, InputTime::now());
    rig.step();
    rig.state.warp_pointer(Point::from(to).to_f64());
    rig.step();
    if cancel {
        rig.state.press_physical(&[1]);
    }
    rig.state.pointer_button(0x110, ButtonState::Released, InputTime::now());
    let _ = rig.state.physical_key(125, false, InputTime::now());
    rig.step();
    rig.state.sync_groups();
    rig.state.sync_bundles(&rig.state.window_infos(), true);
}

#[test]
fn only_the_bundle_mark_puts_a_command_dragged_tab_away() {
    isolated("input_handler::bundle_input_tests::only_the_bundle_mark_puts_a_command_dragged_tab_away", || {
        let mut rig = Rig::start();
        let (_clients, [amber, blue]) = bundle(&mut rig);
        let _extra = Window::framed(&mut rig, 3);
        let third = rig.state.space.elements().find(|w| w.app_id() == "olo.test.touch-3").unwrap().clone();
        let start = rig.state.space.element_location(&third).unwrap();
        command_drag(&mut rig, &third, (12, 10), true);
        assert_eq!(rig.state.space.element_location(&third), Some(start));
        assert!(!rig.state.groups.has(&third), "Escape joined the group");
        rig.state.shared_windows.push(third.id());
        command_drag(&mut rig, &third, (12, 10), false);
        assert_eq!(rig.state.space.element_location(&third), Some(start), "a shared tab moved on a refused drag");
        rig.state.shared_windows.clear();
        command_drag(&mut rig, &third, (180, 10), false);
        let b = rig.state.bundles.of(amber.id()).unwrap();
        assert!(b.contains(amber.id()) && b.contains(blue.id()) && !b.contains(third.id()));
        assert_eq!(rig.state.focused_window().as_ref(), Some(&third));
        command_drag(&mut rig, &third, (12, 10), false);
        assert!(rig.state.bundles.of(amber.id()).unwrap().contains(third.id()), "the mark left the dropped tab exposed");
        assert!(rig.state.focused_bundle().is_some());
        let _other = Window::framed(&mut rig, 5);
        let fourth = rig.state.space.elements().find(|w| w.app_id() == "olo.test.touch-5").unwrap().clone();
        command_drag(&mut rig, &fourth, (12, 10), false);
        let b = rig.state.bundles.of(amber.id()).unwrap();
        assert!(b.contains(fourth.id()) && b.count() == 4, "the transferred tab must join the same bundle");
        assert!(rig.state.focused_bundle().is_some());
    });
}

#[test]
fn command_drag_reorders_exposed_slots_without_reordering_the_bundle() {
    isolated("input_handler::bundle_input_tests::command_drag_reorders_exposed_slots_without_reordering_the_bundle", || {
        use crate::shell::groups;
        let mut rig = Rig::start();
        let (_clients, [amber, blue]) = bundle(&mut rig);
        let _extra = Window::framed(&mut rig, 3);
        let third = rig.state.space.elements().find(|w| w.app_id() == "olo.test.touch-3").unwrap().clone();
        rig.state.restore(&amber);
        assert!(rig.state.put_in_group(&third, &amber, None));
        rig.state.focus_window(&third);
        rig.state.sync_groups();
        rig.state.sync_bundles(&rig.state.window_infos(), true);
        let order = |rig: &Rig| groups::in_tab_order(&rig.state.groups.mates(&amber));
        assert_eq!(order(&rig), [amber.clone(), blue.clone(), third.clone()]);
        // The press raises the other exposed tab before its next paint.
        rig.state.focus_window(&amber);
        rig.state.sync_groups();
        rig.state.sync_bundles(&rig.state.window_infos(), true);
        groups::mark_behind(&rig.state.space);
        let x = amber.decoration().tab_offset;
        command_drag(&mut rig, &third, (x + 3, 9), false);
        assert_eq!(order(&rig), [third, blue.clone(), amber.clone()]);
        assert!(rig.state.bundles.of(amber.id()).unwrap().contains(blue.id()));
    });
}

#[cfg(feature = "udev")]
#[test]
fn a_shortened_bundle_name_shows_above_the_open_document() {
    isolated("input_handler::bundle_input_tests::a_shortened_bundle_name_shows_above_the_open_document", || {
        use crate::shell::{WindowRenderElement, groups};
        use smithay::backend::renderer::{element::Element, pixman::PixmanRenderer};
        let mut rig = Rig::start();
        let (_clients, [amber, _]) = bundle(&mut rig);
        panel_choice(&mut rig, None, olo_protocol::TabChoice::Rename);
        for _ in 0..40 {
            rig.state.press_physical(&[50]);
        }
        rig.state.press_physical(&[28]);
        rig.state.restore(&amber);
        rig.state.sync_groups();
        rig.state.sync_bundles(&rig.state.window_infos(), true);
        groups::mark_behind(&rig.state.space);
        rig.state.deco_motion(&amber, (28., 10.).into());
        let origin = (0, 0).into();
        let tip = loop {
            if let Some((at, (_, size))) = amber.decoration().bundle.as_ref().unwrap().face.tip(origin, false) {
                break smithay::utils::Rectangle::new(at, size);
            }
            rig.step();
        };
        let mut renderer = PixmanRenderer::new().unwrap();
        let scale = 1.0.into();
        let drawn: Vec<WindowRenderElement<_>> = amber.render_parts(&mut renderer, origin, scale, 1., false);
        let label = drawn.iter().position(|e| matches!(e, WindowRenderElement::Tab(_)) && e.geometry(scale) == tip).unwrap();
        let document = drawn.iter().position(|e| matches!(e, WindowRenderElement::Window(_)) && e.geometry(scale).overlaps(tip)).unwrap();
        assert!(label < document, "the document covers the bundle tip");
    });
}

#[test]
fn overview_names_and_picks_the_panel_instead_of_its_backing_client() {
    isolated("input_handler::bundle_input_tests::overview_names_and_picks_the_panel_instead_of_its_backing_client", || {
        let mut rig = Rig::start();
        let (_clients, _) = bundle(&mut rig);
        panel_choice(&mut rig, None, olo_protocol::TabChoice::NamesOnly);
        let state = &mut rig.state;
        let front = state.focused_bundle().unwrap();
        let name = state.bundles.of(front.id()).unwrap().automatic_name(crate::twitcher::app_label);
        state.open_overview();
        let info = state.overview_info();
        let [panel] = info.windows.as_slice() else { panic!("expected one bundle panel") };
        assert_eq!(panel.title, name);
        assert!(panel.chosen);
        let f = panel.frame;
        state.warp_pointer(((f.x + f.width / 2) as f64, (f.y + f.height + 14) as f64).into());
        for down in [true, false] {
            assert!(state.overview_button(0x110, down));
        }
        assert!(!state.overview_info().shown);
        assert_eq!(state.focused_bundle(), Some(front));
    });
}

#[test]
fn overview_drag_by_caption_moves_only_the_picked_twin() {
    isolated("input_handler::bundle_input_tests::overview_drag_by_caption_moves_only_the_picked_twin", || {
        let mut rig = Rig::start();
        let mut a = Window::framed(&mut rig, 0);
        let mut b = Window::framed(&mut rig, 1);
        let title = "Cafe\u{301} 👩🏽‍💻";
        a.title(&mut rig, title);
        b.title(&mut rig, title);
        let state = &mut rig.state;
        state.open_overview();
        let info = state.overview_info();
        let [first, second] = info.windows.as_slice() else { panic!("expected both windows") };
        assert_eq!(first.title, title);
        assert_eq!(second.title, title);
        assert_ne!(first.letter, second.letter);
        let f = first.frame;
        state.warp_pointer(((f.x + f.width / 2) as f64, (f.y + f.height + 14) as f64).into());
        state.overview_pointer();
        assert!(state.overview_info().windows[0].chosen);
        assert!(state.overview_button(0x110, true));
        let target = info.panes.iter().find(|p| p.new && p.output == second.output).unwrap();
        let p = target.frame;
        state.warp_pointer(((p.x + p.width / 2) as f64, (p.y + p.height / 2) as f64).into());
        state.overview_pointer();
        assert!(state.overview_button(0x110, false));
        let after = state.overview_info();
        let moved = after.windows.iter().find(|w| w.id == first.id).unwrap();
        assert_eq!((&moved.output, moved.workspace), (&target.output, target.workspace));
        assert!(after.windows.iter().any(|w| w.id == second.id && w.workspace == second.workspace && w.output == second.output));
        a.title(&mut rig, "Garden");
        rig.state.tick();
        let info = rig.state.overview_info();
        assert_eq!(info.windows.iter().find(|w| w.id == first.id).unwrap().title, "Garden");
        assert_eq!(info.windows.iter().find(|w| w.id == second.id).unwrap().title, title);
    });
}
