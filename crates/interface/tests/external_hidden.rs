//! Another program's picture (`Painter::place_external`, as Agent Screens
//! places a screen's live picture) shows only while the window shows the
//! view that placed it. A view taken out of the window keeps its node and
//! its last drawing for when it is placed again, so the window has to
//! leave that view's picture out of what it tells the compositor. The
//! same goes for a view held hidden, as a tab view's other pages are.
//!
//! Each step runs on the window's looper: the change, a flush made there
//! (`flush_now`), then what the display thread was last told. The test
//! starts the headless display, so it has a program to itself.

use std::{sync::mpsc, time::Duration};

use olo_interface::{Child, Cx, Element, IntoElement as _, ParentElement as _, Styled as _, View, WindowHandle, WindowSpec, canvas, div, px};

/// What places the picture: a well the size of the window's page.
struct Live;

impl View for Live {
    type Message = ();

    fn body(&mut self, _: &mut Cx<Self>) -> Element {
        canvas(|g, b| g.place_external(7, b)).size_full().into_element()
    }
}

/// A window with the Live view, or another page in its place, or the
/// Live view held hidden.
struct Pane {
    live: Child<Live>,
    on_live: bool,
    hidden: bool,
}

impl View for Pane {
    type Message = ();

    fn body(&mut self, _: &mut Cx<Self>) -> Element {
        let page = if self.on_live { div().size_full().child(&self.live) } else { div().size_full().child("History") };
        let page = if self.hidden { page.invisible() } else { page };
        div().w(px(200.0)).h(px(120.0)).child(page).into_element()
    }
}

const WAIT: Duration = Duration::from_secs(10);

/// The pictures the compositor is told to show after a step, by key.
fn step(window: &WindowHandle<Pane>, change: impl FnOnce(&mut Pane, &mut Cx<Pane>) + Send + 'static) -> Vec<u64> {
    window.update(move |pane, cx| {
        change(pane, cx);
        cx.invalidate();
    });
    window.with(|cx| assert!(cx.flush_now()));
    let (tx, rx) = mpsc::channel();
    window.with(move |cx| {
        let placed = cx.headless_externals();
        std::thread::spawn(move || {
            let _ = tx.send(placed.recv_timeout(WAIT).map(|p| p.into_iter().map(|(key, _)| key).collect::<Vec<_>>()));
        });
    });
    rx.recv_timeout(WAIT).expect("the window answers").expect("the display answers")
}

#[test]
fn a_picture_shows_only_while_its_view_is_shown() {
    // SAFETY: this program's only test, before it starts any thread.
    unsafe { std::env::set_var("OLO_HEADLESS", "1") };
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        olo_interface::run("olo.external-hidden-test", |_| {
            olo_interface::stay_resident();
            let _ = tx.send(());
        })
    });
    rx.recv_timeout(WAIT).expect("the program runs");
    let window: WindowHandle<Pane> = olo_interface::open_window(WindowSpec::new("Pictures", 240.0, 160.0), |cx| Pane { live: cx.new_view(|_| Live), on_live: true, hidden: false });
    assert_eq!(step(&window, |_, _| {}), [7], "shown on the Live page");
    assert_eq!(step(&window, |pane, _| pane.on_live = false), [] as [u64; 0], "another page in its place");
    assert_eq!(step(&window, |pane, _| pane.on_live = true), [7], "back on the Live page");
    assert_eq!(step(&window, |pane, _| pane.hidden = true), [] as [u64; 0], "held hidden");
    assert_eq!(step(&window, |pane, _| pane.hidden = false), [7], "shown again");
}
