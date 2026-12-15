//! A pin drawn for its agent (`ServerPush::PinDraw`): the daemon asks this app, where the
//! pin is seen, to draw it as the Pins tab does, in a window nothing shows
//! (`olo_kit::offscreen`), and the PNG and what was cut go back to it (`Request::PinDrawn`)
//! for the agent that asked. Only the pin's box, as it was set: nothing the person typed,
//! ticked or chose (a pane of its own, its fields as the view starts them), no presence
//! mark, nothing else of the window. One ask is drawn at a time, at the narrowest width the
//! tab gives a pin and at the person's own where that is another; asks past a few waiting
//! are let go (the daemon's own wait ends them).

use std::cell::RefCell;
use std::collections::VecDeque;
use std::rc::Rc;
use std::sync::Arc;

use base64::Engine as _;
use olo_armada_proto::{PIN_DRAWN_MAX_BYTES, PinDrawnPicture, PinInfo, Request};
use olo_kit::metrics as m;
use olo_kit::{Cx, Element, IntoElement as _, ParentElement as _, Styled as _, View, div, px};

use crate::pins::{PinHost, PinsMsg, PinsPane};
use crate::{ArmadaApp, ArmadaConn, Msg};

/// The narrowest a column of pins is: two columns at their least (the tab's two-column
/// width, 600 points within its well, less its gutter, halved).
pub(crate) const NARROWEST_COLUMN: f32 = 290.0;
/// Asks waiting at most: past it the oldest is let go.
const WAITING_MOST: usize = 4;
/// A width is drawn again only where it differs from the narrowest by this much.
const WIDTHS_DIFFER: f32 = 8.0;

/// The asks to draw, and the one being drawn.
#[derive(Default)]
pub(crate) struct Drawing {
    waiting: VecDeque<Now>,
    now: Option<Now>,
}

struct Now {
    // Each daemon numbers its own requests. Keep its connection through every
    // width, including a second attempt after the person switches hosts.
    conn: Arc<ArmadaConn>,
    owner: Option<(olo_armada_proto::CliKind, bool)>,
    ask: u64,
    pin: Box<PinInfo>,
    /// The widths left to draw, the last first.
    widths: Vec<Width>,
    drawn: Vec<PinDrawnPicture>,
    /// Why each width not sent wasn't, naming the width: said with a picture that is, or
    /// as the answer's error where none is (one a width: two at most).
    not_sent: Vec<String>,
}

/// A width to draw a pin at: a column's (the box and its insets), at a scale.
struct Width {
    column: f32,
    scale: f32,
    /// Drawn again at 1×: the scale it was first drawn at and its PNG's bytes there, past
    /// [`PIN_DRAWN_MAX_BYTES`].
    past: Option<(f32, usize)>,
}

impl ArmadaApp {
    /// The daemon asks this app to draw pin `pin` for its agent (ask `ask`).
    pub(crate) fn pin_draw_asked(&mut self, ask: u64, pin: Box<PinInfo>, cx: &mut Cx<Self>) {
        if let Some(conn) = self.conn.clone() {
            let owner = self.agents.iter().find(|a| a.tree_id == pin.tree_id && a.handle == pin.owner).map(|a| (a.cli, a.state.is_live()));
            self.pin_draw_on(conn, ask, pin, owner, cx);
        }
    }

    pub(super) fn pin_draw_on(&mut self, conn: Arc<ArmadaConn>, ask: u64, pin: Box<PinInfo>, owner: Option<(olo_armada_proto::CliKind, bool)>, cx: &mut Cx<Self>) {
        let mut columns = vec![NARROWEST_COLUMN];
        if let Some((column, wide)) = self.pins_pane.widths {
            let theirs = if pin.is_wide() { wide } else { column };
            if (theirs - NARROWEST_COLUMN).abs() >= WIDTHS_DIFFER {
                columns.push(theirs);
            }
        }
        let scale = olo_kit::scale_factor();
        let widths = columns.into_iter().rev().map(|column| Width { column, scale, past: None }).collect();
        if self.pin_drawing.waiting.len() >= WAITING_MOST {
            self.pin_drawing.waiting.pop_front();
        }
        self.pin_drawing.waiting.push_back(Now { conn, owner, ask, pin, widths, drawn: Vec::new(), not_sent: Vec::new() });
        self.pin_draw_next(cx);
    }

    fn pin_draw_next(&mut self, cx: &mut Cx<Self>) {
        if self.pin_drawing.now.is_none() {
            self.pin_drawing.now = self.pin_drawing.waiting.pop_front();
            self.pin_draw_one(cx);
        }
    }

    /// The next width of the ask being drawn; once all are, the answer sent.
    fn pin_draw_one(&mut self, cx: &mut Cx<Self>) {
        let Some(now) = self.pin_drawing.now.as_mut() else { return };
        let Some(Width { column, scale, past }) = now.widths.pop() else {
            let Some(mut now) = self.pin_drawing.now.take() else { return };
            // (A width not sent: why, in the words of a picture that is; none sent, all of
            // why as the answer's error.)
            let error = match now.drawn.first_mut() {
                Some(first) => {
                    first.decided.append(&mut now.not_sent);
                    None
                }
                None => (!now.not_sent.is_empty()).then(|| now.not_sent.join("; ")),
            };
            Self::pin_drawn_send(now.conn, now.ask, now.drawn, error);
            self.pin_draw_next(cx);
            return;
        };
        let (ask, pin) = (now.ask, now.pin.clone());
        // A second host can have a pin with the same name, owner and picture IDs.
        let seeds = if self.conn.as_ref().is_some_and(|current| Arc::ptr_eq(current, &now.conn)) {
            pin.pictures.iter().filter_map(|p| self.pins_pane.pictures.bytes(&p.sha256).map(|bytes| (p.sha256.clone(), p.item_id.clone(), bytes))).collect()
        } else {
            Vec::new()
        };
        let conn = Some(now.conn.clone());
        let said: Rc<RefCell<Vec<String>>> = Rc::default();
        let decided = said.clone();
        let to = cx.messenger();
        let owners = now.owner.map(|owner| (pin.owner.clone(), owner)).into_iter().collect();
        let folded = pin.is_folded();
        let most = PIN_DRAWN_MAX_BYTES / 1024;
        // (Which width, said where it isn't sent.)
        let width_said = if column == NARROWEST_COLUMN { format!("at the narrowest column, {column} points") } else { format!("at the person’s width, {column} points") };
        let started = olo_kit::offscreen::draw(
            cx,
            column + 2.0 * PAD,
            scale,
            move |_| PinDrawing::fresh(*pin, column, seeds, conn, decided).owned_by(owners),
            move |drawn| {
                let mut decided = said.take();
                if folded {
                    decided.insert(0, "it is folded now (its title and its foot alone show to the person): drawn open here".into());
                }
                if let Some((at, bytes)) = past {
                    decided.insert(0, format!("drawn at 1×: at {at}× its PNG is {} KiB, more than {most}", bytes / 1024));
                }
                let picture = drawn.picture.map_err(Said).and_then(|png| {
                    // (Past the bound at the person's scale, drawn again at 1×; past it
                    // there too, none, and why.)
                    match (png.png.len() > PIN_DRAWN_MAX_BYTES, past) {
                        (false, _) => {}
                        (true, None) if scale > 1.0 => return Err(Again(column, scale, png.png.len())),
                        (true, None) => return Err(format!("its PNG is {} KiB, more than {most}: none is sent", png.png.len() / 1024).into()),
                        (true, Some((at, bytes))) => {
                            return Err(format!("its PNG is {} KiB at {at}× and {} KiB at 1×, more than {most} at each: none is sent", bytes / 1024, png.png.len() / 1024).into());
                        }
                    }
                    Ok(PinDrawnPicture {
                        png: base64::engine::general_purpose::STANDARD.encode(&png.png),
                        width: drawn.width,
                        height: drawn.height,
                        scale: drawn.scale,
                        dark: olo_kit::theme::palette().mode != olo_theme::ThemeMode::Light,
                        taller: drawn.taller,
                        decided,
                        findings: drawn.findings,
                    })
                });
                let msg = match picture {
                    Ok(picture) => PinsMsg::DrawnForAgent(ask, Ok(picture)),
                    Err(Again(column, at, bytes)) => PinsMsg::DrawnAgain(ask, column, at, bytes),
                    Err(Said(why)) => PinsMsg::DrawnForAgent(ask, Err(format!("{width_said}: {why}"))),
                };
                to.send(Msg::Pins(msg));
            },
        );
        if !started {
            Self::pin_drawn_send(now.conn.clone(), ask, Vec::new(), Some("a window to draw it in couldn’t be made".into()));
            self.pin_drawing.now = None;
            self.pin_draw_next(cx);
        }
    }

    /// A width of ask `ask` drawn at `at`× was a PNG of `bytes`, past what is sent: drawn
    /// again at 1×, next.
    pub(crate) fn pin_draw_again(&mut self, ask: u64, column: f32, at: f32, bytes: usize, cx: &mut Cx<Self>) {
        let Some(now) = self.pin_drawing.now.as_mut().filter(|n| n.ask == ask) else { return };
        now.widths.push(Width { column, scale: 1.0, past: Some((at, bytes)) });
        self.pin_draw_one(cx);
    }

    /// One width of ask `ask` drawn, or why not: the next drawn, or the answer sent.
    pub(crate) fn pin_drawn_here(&mut self, ask: u64, picture: Result<PinDrawnPicture, String>, cx: &mut Cx<Self>) {
        let Some(now) = self.pin_drawing.now.as_mut().filter(|n| n.ask == ask) else { return };
        match picture {
            Ok(picture) => now.drawn.push(picture),
            // (One width not drawn: the others are still sent, and why it wasn't said with
            // them; none, and why, once all are tried.)
            Err(why) => now.not_sent.push(why),
        }
        self.pin_draw_one(cx);
    }

    /// The answer to ask `ask`, sent on a thread of its own (it is up to 2 MiB).
    fn pin_drawn_send(conn: Arc<ArmadaConn>, ask: u64, drawn: Vec<PinDrawnPicture>, error: Option<String>) {
        let sent = std::thread::Builder::new().name("armada-pin-drawn".into()).spawn(move || {
            // (Not taken, the agent is told by the daemon's own wait.)
            let _ = conn.call_reply(Request::PinDrawn { ask, drawn, error });
        });
        if let Err(e) = sent {
            eprintln!("olo-armada: a pin drawn for its agent wasn't sent: {e}");
        }
    }
}

/// Why a width's picture isn't sent as drawn.
enum NotSent {
    /// Its PNG was past the bound at a scale above 1×: its column, that scale and its bytes.
    Again(f32, f32, usize),
    /// Why there is none, in words.
    Said(String),
}
use NotSent::{Again, Said};

impl From<String> for NotSent {
    fn from(why: String) -> Self {
        Said(why)
    }
}

/// Room around the pin's box: a window's inset (the layout review's own edge, so what it
/// finds is the pin's, never the picture's frame).
const PAD: f32 = m::WINDOW_INSET;

/// A pin's box drawn for its agent: a pane of its own (its fields as the view starts
/// them), the pin as it was set.
pub(crate) struct PinDrawing {
    pane: PinsPane,
    pin: PinInfo,
    column: f32,
    /// What its blocks decided to fit, for the agent.
    decided: Rc<RefCell<Vec<String>>>,
}

impl PinDrawing {
    /// Pin `pin`'s box as its agent is shown it, `column` across: a pane of its own, built
    /// from the pin as set and nothing else (its fields as its view starts them, nothing a
    /// person typed, ticked or chose in the tab), its pictures' bytes where the tab has them
    /// (`seeds`: hash, item and bytes), fetched over `conn` where not, from the pin's own
    /// project (which the app may not be showing: the daemon asks the app whose person moved
    /// last where none shows it); what its blocks decide is said in `decided`.
    pub(crate) fn fresh(
        pin: PinInfo,
        column: f32,
        seeds: Vec<(String, String, std::sync::Arc<Vec<u8>>)>,
        conn: Option<std::sync::Arc<crate::transport::ArmadaConn>>,
        decided: Rc<RefCell<Vec<String>>>,
    ) -> PinDrawing {
        let mut pane = PinsPane::default();
        (pane.conn, pane.tree) = (conn, Some(pin.tree_id.clone()));
        for (sha256, item_id, bytes) in seeds {
            pane.pictures.seed(&sha256, &item_id, bytes);
        }
        PinDrawing { pane, pin, column, decided }
    }

    /// Its owner as the app knows it (`owners`: handle, program, whether it runs), said as
    /// the tab says it: a program's attach blocks as taking no files, a press's receipt.
    pub(crate) fn owned_by(mut self, owners: std::collections::HashMap<String, (olo_armada_proto::CliKind, bool)>) -> PinDrawing {
        self.pane.owners = owners;
        self
    }
}

impl PinHost for PinDrawing {
    fn pin_msg(msg: PinsMsg) -> PinsMsg {
        msg
    }
}

impl View for PinDrawing {
    type Message = PinsMsg;

    fn message(&mut self, msg: PinsMsg, cx: &mut Cx<Self>) {
        // (Its pictures coming; nothing pressed, typed or folded here is anyone's.)
        match msg {
            PinsMsg::Fetched(sha256, got) => self.pane.pictures.fetched(&sha256, got),
            PinsMsg::Made(sha256, device, img) => {
                self.pane.pictures.made(&sha256, device, img);
                self.pane.make_pictures(cx);
            }
            PinsMsg::Rested(sha256, device) => {
                self.pane.pictures.rested(&sha256, device);
                self.pane.make_pictures(cx);
            }
            _ => return,
        }
        cx.invalidate();
    }

    fn body(&mut self, cx: &mut Cx<Self>) -> Element {
        self.pane.decided = Some(Vec::new());
        self.pane.pictures.begin_drawing();
        let pin = self.pin.clone();
        let boxed = self.pane.pin_box(cx, &pin, self.column - 2.0 * m::BOX_INSET, true, false);
        self.pane.make_pictures(cx);
        *self.decided.borrow_mut() = self.pane.decided.take().unwrap_or_default();
        // (Drawn once its pictures have come: at the deadline, if they never do.)
        cx.hold_offscreen(self.pane.pictures.waiting());
        div().w_full().p(px(PAD)).child(div().w(px(self.column)).child(boxed)).into_element()
    }
}

#[cfg(test)]
mod tests {
    use std::io::{BufRead as _, Write as _};
    use std::sync::{Arc, mpsc};
    use std::time::Duration;

    use olo_armada_proto::{AuthLevel, ResponseData, RpcEnvelope, RpcReply, UserIdentity};
    use olo_kit::WindowOptions;

    use super::*;

    /// A pin drawn for its agent at two widths, one of them not sent (its PNG past what is
    /// sent at every scale): the answer carries the other's picture and, in its words, why
    /// that width isn't there, naming it. Neither sent: why each wasn't, as the answer's
    /// error. (Fault: a width silently missing, the agent left to guess whether the person
    /// sees the pin at it.)
    #[test]
    fn a_width_not_sent_says_why_with_the_one_that_is() {
        let _lint = olo_kit::lint::Lint::new();
        let dir = crate::test_dir::TestDir::new("pin-drawn-widths");
        let sock = dir.join("d.sock");
        let listener = std::os::unix::net::UnixListener::bind(&sock).unwrap();
        let (tx, told) = mpsc::channel();
        std::thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let tx = tx.clone();
                std::thread::spawn(move || {
                    let mut out = stream.try_clone().unwrap();
                    for line in std::io::BufReader::new(stream).lines() {
                        let Ok(env) = serde_json::from_str::<RpcEnvelope>(&line.unwrap_or_default()) else { return };
                        let reply = RpcReply::ok(env.id, ResponseData::Ok);
                        let _ = tx.send(env.request);
                        let _ = out.write_all(format!("{}\n", serde_json::to_string(&reply).unwrap()).as_bytes());
                    }
                });
            }
        });
        let user = UserIdentity { handle: "sam".into(), email: String::new(), display_name: String::new(), auth_level: AuthLevel::LocalPeer { uid: 0 } };
        let conn = Arc::new(crate::transport::ArmadaConn::LocalUnix { sock_path: sock.clone(), user, next_id: Default::default(), wait: crate::transport::ANSWER_WAIT });
        let window = olo_kit::open_window(WindowOptions::new("Olo Agent Armada", 900.0, 600.0), move |cx| {
            let config = crate::ClientConfig { hosts: Vec::new(), active_host_id: None, ..Default::default() };
            let mut app = ArmadaApp::with_config(None, config, cx);
            app.conn = Some(conn);
            app
        });
        let pin: PinInfo = serde_json::from_value(serde_json::json!({ "tree_id": "t", "name": "standup", "title": "Standup", "owner": "b-x", "view": { "type": "text", "text": "Shipped" }, "data": {}, "created_at": 1, "updated_at": 1, "data_updated_at": 1 })).unwrap();
        let picture =
            PinDrawnPicture { png: String::new(), width: 290.0, height: 80.0, scale: 2.0, dark: false, taller: None, decided: vec!["text 1: its words on two lines".into()], findings: Vec::new() };
        let too_big = "at the person’s width, 400 points: its PNG is 1500 KiB at 2× and 1100 KiB at 1×, more than 1024 at each: none is sent";
        let answer = |told: &mpsc::Receiver<Request>| loop {
            match told.recv_timeout(Duration::from_secs(10)).expect("the answer sent") {
                Request::PinDrawn { ask, drawn, error } => break (ask, drawn, error),
                _ => continue,
            }
        };
        // (The narrowest drawn, the person's width not sent.)
        let (first, second) = (pin.clone(), picture.clone());
        window.update(move |app, cx| {
            app.pin_drawing.now = Some(Now { conn: app.conn.clone().unwrap(), owner: None, ask: 7, pin: Box::new(first), widths: Vec::new(), drawn: vec![second], not_sent: Vec::new() });
            app.message(Msg::Pins(PinsMsg::DrawnForAgent(7, Err(too_big.into()))), cx);
        });
        let (ask, drawn, error) = answer(&told);
        assert_eq!((ask, drawn.len(), error), (7, 1, None));
        assert_eq!(drawn[0].decided, vec!["text 1: its words on two lines".to_owned(), too_big.to_owned()], "why the other width is missing, with the one sent");
        // (Neither sent: why each, as the error.)
        let narrowest = "at the narrowest column, 290 points: its PNG is 1200 KiB, more than 1024: none is sent";
        window.update(move |app, cx| {
            app.pin_drawing.now = Some(Now { conn: app.conn.clone().unwrap(), owner: None, ask: 8, pin: Box::new(pin), widths: Vec::new(), drawn: Vec::new(), not_sent: vec![narrowest.into()] });
            app.message(Msg::Pins(PinsMsg::DrawnForAgent(8, Err(too_big.into()))), cx);
        });
        let (ask, drawn, error) = answer(&told);
        assert_eq!((ask, drawn.len(), error.as_deref()), (8, 0, Some(format!("{narrowest}; {too_big}").as_str())));
        window.close();
    }
}
