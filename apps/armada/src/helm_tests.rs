use super::*;

#[test]
fn helm_keeps_older_hosts_and_explains_the_missing_coverage() {
    let _lint = olo_kit::lint::Lint::new();
    let dir = crate::test_dir::TestDir::new("helm");
    let sock = dir.join("a.sock");
    let _host = host(&sock, true, vec![ServerPush::AgentUpdated(working("a", "first", 4))], vec![], vec![]);
    let window = window_of(vec![local("A", &sock)]);
    assert!(comes_saying(&window, "a", "first", || ()));
    assert!(ask(&window, |app, cx| app.command("helm", cx)), "Helm did not open");
    let names = olo_kit::lint::nodes(&window).into_iter().filter_map(|n| n.name).collect::<Vec<_>>().join(" ");
    assert!(names.contains("Update") && !names.contains("Nothing needs you"), "{names}");
    assert!(ask(&window, |app, _| app.connections.route("A").is_some()));
    ask(&window, |app, cx| app.message(Msg::Go(-1), cx));
    assert!(comes_saying(&window, "a", "first", || ()));
    window.close();
}

use olo_armada_proto::helm::{Frame, Host, Lead, Need, Project, State, Target};
use std::os::unix::net::{UnixListener, UnixStream};
use std::sync::mpsc;

type Preview = (std::io::Lines<std::io::BufReader<UnixStream>>, UnixStream);

struct HostFixture {
    previews: mpsc::Receiver<Preview>,
    entry: HostEntry,
    listings: mpsc::Receiver<UnixStream>,
    marks: mpsc::Receiver<()>,
    private: mpsc::Receiver<&'static str>,
}

impl HostFixture {
    // Keep the answers to Project independent of Helm. A row may be out
    // of date by the time the person chooses it.
    fn new(id: &'static str, lead: &'static str, path: &std::path::Path) -> Self {
        Self::serving(id, lead, path, 0)
    }

    fn serving(id: &'static str, lead: &'static str, path: &std::path::Path, version: u8) -> Self {
        let (preview, previews) = mpsc::channel();
        let listener = UnixListener::bind(path).unwrap();
        let (tx, listings) = mpsc::channel();
        let (read, marks) = mpsc::channel();
        let (record, private) = mpsc::channel();
        std::thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let mut lines = std::io::BufReader::new(stream.try_clone().unwrap()).lines();
                let Some(Ok(first)) = lines.next() else { continue };
                if first == "end" {
                    break;
                }
                if first.starts_with("HELM_PREVIEW ") {
                    stream.set_read_timeout(Some(WAIT)).unwrap();
                    let _ = preview.send((lines, stream));
                    continue;
                }
                let (tx, read, record) = (tx.clone(), read.clone(), record.clone());
                std::thread::spawn(move || {
                    let mut out = stream;
                    if first.starts_with("HELM ") {
                        let _ = tx.send(out);
                        return;
                    }
                    if first.starts_with("PRESENT ") {
                        let _ = writeln!(out, "{}", serde_json::to_string(&ServerPush::Present { conn: 1 }).unwrap());
                        for _ in lines.map_while(Result::ok) {}
                        return;
                    }
                    let mut status = crate::projects::test_host::status(true);
                    status.presence_channel = true;
                    status.helm = 1;
                    status.helm_preview = version;
                    let mut tree = project("t", "Site", 2);
                    tree.lead = Some(lead.into());
                    for line in std::iter::once(first).chain(lines.map_while(Result::ok)) {
                        let Ok(env) = serde_json::from_str::<RpcEnvelope>(&line) else { break };
                        match &env.request {
                            Request::Hello { .. } => record.send("Hello").unwrap(),
                            Request::AgentList { .. } => record.send("AgentList").unwrap(),
                            Request::ProviderList => record.send("ProviderList").unwrap(),
                            Request::VaultList { .. } => record.send("VaultList").unwrap(),
                            _ => {}
                        }
                        let data = match env.request {
                            Request::ProfileGet { handle } => ResponseData::Profile(UserProfile { handle, ..Default::default() }),
                            Request::Hello { .. } => {
                                ResponseData::Hello { status: status.clone(), profile: Default::default(), trees: vec![tree.clone()], presence: vec![], queued_notifications: vec![] }
                            }
                            Request::DaemonStatus => ResponseData::DaemonStatus(status.clone()),
                            Request::TreeList => ResponseData::Trees(vec![tree.clone()]),
                            Request::AgentList { .. } => ResponseData::Agents(vec![working("a", id, 2), working("c", id, 2)]),
                            Request::BoardGet { .. } => ResponseData::Board(Vec::new()),
                            Request::JobList { .. } => ResponseData::Jobs(Vec::new()),
                            Request::PinList { .. } => ResponseData::Pins(Vec::new()),
                            Request::ActivityMark { .. } => {
                                let _ = read.send(());
                                ResponseData::Ok
                            }
                            _ => ResponseData::Ok,
                        };
                        if writeln!(out, "{}", serde_json::to_string(&RpcReply::ok(env.id, data)).unwrap()).is_err() {
                            break;
                        }
                    }
                });
            }
        });
        Self { entry: local(id, path), listings, marks, private, previews }
    }

    fn listing(&self, epoch: &str, lead: &str, note: &str) -> UnixStream {
        let mut stream = self.listings.recv_timeout(WAIT).expect("a passive listing");
        let project = Project {
            tree: "t".into(),
            name: "Site".into(),
            working: 1,
            handles: vec![lead.into()],
            lead: Some(Lead { id: lead.into(), handle: lead.into(), run: Some("pty-1".into()), spawn: Some(7), state: State::Working, note: note.into() }),
            requests: vec![Need { at: 1, by: None, text: "Keep the old build?".into(), target: Target::Pin { name: "release".into(), created: 1 } }],
            ..Default::default()
        };
        send(&mut stream, Frame { epoch: epoch.into(), cursor: 0, host: Some(Host::default()), projects: vec![project], removed: vec![] });
        stream
    }
}

impl Drop for HostFixture {
    fn drop(&mut self) {
        if let Ok(mut peer) = UnixStream::connect(self.entry.socket_path.as_ref().unwrap()) {
            let _ = writeln!(peer, "end");
        }
    }
}

fn send(stream: &mut UnixStream, frame: Frame) {
    writeln!(stream, "{}", serde_json::to_string(&frame).unwrap()).unwrap();
}

#[test]
fn helm_keeps_the_pin_button_in_its_column_when_tiled_to_a_half() {
    let _lint = olo_kit::lint::Lint::new();
    let dir = crate::test_dir::TestDir::new("helm");
    let host = HostFixture::new("Office", "a", &dir.join("office.sock"));
    let window = window_of(vec![host.entry.clone()]);
    let _watch = host.listing("office", "a", "Testing");
    assert!(comes_saying(&window, "a", "Office", || ()));
    ask(&window, |app, cx| app.command("helm", cx));
    assert!(comes_to_show(&window, "Open Pin"));

    // Read the first layout at the new size. A review would redraw the
    // window and put the button back before we got to see it.
    let half = olo_kit::size(px(618.), px(753.));
    ask(&window, move |_, cx| cx.resize_window(half));
    let guard = std::time::Instant::now() + WAIT;
    while !ask(&window, move |_, cx| cx.viewport_size() == half) {
        assert!(std::time::Instant::now() < guard, "the window never reached a half");
    }
    let nodes = olo_kit::lint::nodes(&window);
    window.close();
    let action = nodes.iter().find(|n| n.role == "ColumnHeader" && n.name.as_deref() == Some("Action")).expect("Action column");
    let pin = nodes.iter().find(|n| n.role == "Button" && n.name.as_deref() == Some("Open Pin")).expect("Open Pin button");
    assert!(pin.width > 0. && pin.x >= action.x && pin.x + pin.width <= action.x + action.width, "Open Pin at {} falls outside Action at {} (width {})", pin.x, action.x, action.width);
}

#[test]
fn helm_keeps_the_top_host_through_two_reloads_before_its_projects_arrive() {
    let _lint = olo_kit::lint::Lint::new();
    let dir = crate::test_dir::TestDir::new("helm");
    let a = HostFixture::new("Office", "a", &dir.join("a.sock"));
    let b = HostFixture::new("Studio", "c", &dir.join("b.sock"));
    let open = |state: Option<String>| {
        let mut config = ClientConfig { active_host_id: Some("Office".into()), hosts: vec![a.entry.clone(), b.entry.clone()], ..Default::default() };
        config.user.handle = "dana".into();
        olo_kit::open_window(WindowOptions::new("Olo Agent Armada", 640., 400.), move |cx| ArmadaApp::with_config(state.as_ref().map(|s| serde_json::from_str(s).unwrap()), config, cx))
    };
    let list = |host: &HostFixture, count: usize| {
        let mut stream = host.listings.recv_timeout(WAIT).expect("a passive listing");
        let projects = (0..count).map(|i| Project { tree: i.to_string(), name: format!("Project {i}"), ..Default::default() }).collect();
        send(&mut stream, Frame { epoch: "first".into(), cursor: 0, host: Some(Host::default()), projects, removed: vec![] });
        stream
    };
    let heading = |w: &WindowHandle<ArmadaApp>, host: &str| olo_kit::lint::nodes(w).into_iter().find(|n| n.role == "Row" && n.name.as_deref().is_some_and(|s| s.starts_with(host))).unwrap();
    let window = open(None);
    let _office = list(&a, 2);
    let _studio = list(&b, 12);
    ask(&window, |app, cx| app.command("helm", cx));
    assert!(comes_to_show(&window, "Projects (14)"));
    let first = heading(&window, "Office");
    let at = point(px(first.x + 10.), px(first.y + 10.));
    let scroll = |w: &WindowHandle<ArmadaApp>, offset: f32| {
        let down = heading(w, "Studio").y - first.y + offset;
        ask(w, move |_, cx| cx.headless_wheel(at, point(px(0.), px(down)))).recv_timeout(WAIT).expect("the wheel reached the list");
        let top = heading(w, "Studio");
        assert_eq!((top.y, top.height), (first.y, first.height - offset));
    };
    scroll(&window, 2.);
    let save = |w: &WindowHandle<ArmadaApp>| ask(w, |app, cx| app.save_state(cx).unwrap());
    let saved = save(&window);
    window.close();

    // The headings alone fit. A second upgrade here must keep the two
    // points scrolled into Studio even though nothing can scroll yet.
    let window = open(Some(saved));
    let _held = [&a, &b].map(|host| host.listings.recv_timeout(WAIT).expect("the second watch"));
    assert!(comes_to_show(&window, "Projects (0)"));
    let saved = save(&window);
    window.close();
    for offset in [None, Some(9.)] {
        let window = open(Some(saved.clone()));
        let _studio = list(&b, 12);
        assert!(comes_to_show(&window, "Projects (12)"));
        if let Some(by) = offset {
            scroll(&window, by);
        }
        let _office = list(&a, 2);
        assert!(comes_to_show(&window, "Projects (14)"));
        let restored = heading(&window, "Studio");
        assert_eq!((restored.y, restored.height), (first.y, first.height - offset.unwrap_or(2.)), "reload lost the top host and its offset");
        window.close();
    }
}

#[test]
fn helm_replaces_only_the_interrupted_hosts_rows_and_jumps_once() {
    use helm::{Key, Link, Message};
    let _lint = olo_kit::lint::Lint::new();
    let dir = crate::test_dir::TestDir::new("helm");
    let a = HostFixture::new("Office", "a", &dir.join("a.sock"));
    let b = HostFixture::new("Studio", "c", &dir.join("b.sock"));
    let window = window_of(vec![a.entry.clone(), b.entry.clone()]);
    let _first = a.listing("office", "a", "Testing");
    let mut second = b.listing("studio", "a", "Packing");
    assert!(comes_saying(&window, "a", "Office", || ()));
    ask(&window, |app, cx| app.command("helm", cx));
    assert!(comes_to_show(&window, "Packing"));
    assert!(comes_to_show(&window, "Needs You (2)"));
    let click = |link| {
        ask(&window, move |app, cx| {
            app.message(Msg::Helm(Message::Open(Key { host: "Studio".into(), tree: "t".into(), link })), cx);
        })
    };
    let wait = |check: fn(&ArmadaApp) -> bool| {
        let guard = std::time::Instant::now() + WAIT;
        while !ask(&window, move |app, _| check(app)) {
            assert!(std::time::Instant::now() < guard, "Helm visit did not finish");
        }
    };
    click(Link::Request(Target::Pin { name: "release".into(), created: 1 }));
    wait(|app| !app.navigation.waiting_for_test());
    assert!(ask(&window, |app, _| app.helm.active), "a deleted pin opened Project");
    click(Link::Project(Some("a".into())));
    wait(|app| !app.navigation.waiting_for_test());
    assert!(ask(&window, |app, _| app.helm.active), "the old lead inherited a click");
    for (epoch, cursor, note) in [("studio", 2, "Signing"), ("restart", 1, "Checking")] {
        send(&mut second, Frame { epoch: epoch.into(), cursor, host: None, projects: Vec::new(), removed: vec!["t".into()] });
        second = b.listing(epoch, "c", note);
        assert!(comes_to_show(&window, note));
        assert!(comes_to_show(&window, "Testing"));
    }
    drop(second);
    let recovery = b.listings.recv_timeout(WAIT).expect("a fresh listing after socket loss");
    drop(recovery);
    assert!(comes_to_show(&window, "Reconnect"));
    assert!(ask(&window, |app, _| {
        let (book, _) = app.connections.helm("Studio").unwrap();
        book.projects.iter().all(|p| p.name == "Site" && p.lead.is_none() && p.requests.is_empty() && p.working == 0)
    }));
    click(Link::Reconnect);
    let mut reconnected = b.listing("new", "c", "Restored");
    assert!(comes_to_show(&window, "Restored"));
    for _ in 0..3 {
        ask(&window, |app, cx| {
            assert!(app.countdown_timer.is_none() && app.elevation_timer.is_none());
            cx.invalidate();
        });
    }
    assert!(a.listings.try_recv().is_err() && b.listings.try_recv().is_err());
    ask(&window, |app, cx| {
        app.message(Msg::Helm(Message::Host(Some("Studio".into()))), cx);
        app.message(Msg::Helm(Message::Active(true)), cx);
        app.message(Msg::Helm(Message::Fold), cx);
    });
    assert!(comes_to_show(&window, "Needs You (1)"));
    let stopped = Project {
        tree: "older".into(),
        name: "Archive".into(),
        stopped: 2,
        requests: vec![Need { at: 2, by: None, text: "Keep this copy?".into(), target: Target::Decision { id: "save".into() } }],
        ..Default::default()
    };
    send(&mut reconnected, Frame { epoch: "new".into(), cursor: 1, host: None, projects: vec![stopped], removed: vec![] });
    assert!(comes_to_show(&window, "Needs You (2)"));
    assert!(comes_to_show(&window, "Archive"), "Active Only hid a stopped project with an open decision");
    assert!(!olo_kit::lint::nodes(&window).iter().any(|n| n.name.as_ref().is_some_and(|s| s.contains("Keep this copy?"))), "a new request unfolded the list");
    let saved = ask(&window, |app, cx| app.helm.saved(cx));
    click(Link::Project(Some("c".into())));
    let at_studio = |app: &ArmadaApp| !app.helm.active && app.connected_host_id.as_deref() == Some("Studio") && app.selected_agent.as_deref() == Some("c") && app.tab == MainTab::Agent;
    wait(at_studio);
    ask(&window, |app, cx| app.command("back", cx));
    assert!(comes_to_show(&window, "Needs You (2)"));
    assert_eq!(ask(&window, |app, cx| app.helm.saved(cx)), saved);
    let state = ask(&window, |app, cx| app.save_state(cx).unwrap());
    assert!(!state.contains("Keep this copy?") && !state.contains("Restored"), "Helm wrote host previews to the reload file");
    ask(&window, |app, cx| app.command("forward", cx));
    wait(at_studio);
    window.close();

    assert!(a.marks.try_recv().is_err() && b.marks.try_recv().is_err());
    // Separate sockets put a boundary between the old window's last RPC
    // and the new one. Each host sends Helm its listing after the dial.
    let a = HostFixture::new("Office", "a", &dir.join("office.sock"));
    let b = HostFixture::new("Studio", "c", &dir.join("studio.sock"));
    let mut config = ClientConfig { active_host_id: Some("Studio".into()), hosts: vec![a.entry.clone(), b.entry.clone()], ..Default::default() };
    config.user.handle = "dana".into();
    let window = olo_kit::open_window(WindowOptions::new("Olo Agent Armada", 1060.0, 680.0), move |cx| ArmadaApp::with_config(Some(serde_json::from_str(&state).unwrap()), config, cx));
    let _office = a.listing("office", "a", "Office draft");
    let _studio = b.listing("new", "c", "After reload");
    assert!(comes_to_show(&window, "After reload"));
    assert!(comes_to_show(&window, "Needs You (1)"), "reload lost the host filter");
    assert!(!olo_kit::lint::nodes(&window).iter().any(|n| n.name.as_ref().is_some_and(|s| s.contains("Keep the old build?"))), "reload unfolded the requests");
    assert!(a.marks.try_recv().is_err() && b.marks.try_recv().is_err());
    assert_eq!(a.private.try_iter().chain(b.private.try_iter()).collect::<Vec<_>>(), Vec::<&str>::new(), "restoring Helm loaded a foreground project");
    ask(&window, |app, cx| {
        let key = Key { host: "Studio".into(), tree: "t".into(), link: Link::Project(Some("c".into())) };
        app.message(Msg::Helm(Message::Open(key)), cx);
    });
    assert!(comes_saying(&window, "c", "Studio", || ()));
    assert!(ask(&window, move |app, _| at_studio(app)));
    let opened: Vec<_> = b.private.try_iter().collect();
    assert!(opened.contains(&"VaultList") && opened.contains(&"ProviderList"), "Project did not load its own details");
    assert!(a.private.try_recv().is_err(), "a visit to Studio opened Office");
    window.close();
}

fn open_tiles(host: &HostFixture) -> (WindowHandle<ArmadaApp>, UnixStream) {
    let window = window_of(vec![host.entry.clone()]);
    let listing = host.listing("office", "a", "Testing");
    assert!(comes_saying(&window, "a", "Office", || ()));
    ask(&window, |app, cx| app.command("helm", cx));
    assert!(comes_to_show(&window, "Testing"));
    ask(&window, |app, cx| app.message(Msg::Helm(helm::Message::Tiles(true)), cx));
    assert!(comes_to_show(&window, "Site · Office · a"));
    (window, listing)
}

#[test]
fn helm_tiles_share_a_preview_only_while_a_window_shows_it() {
    use olo_armada_proto::helm_preview::{Frame, Reply, Request, Row};
    let _lint = olo_kit::lint::Lint::new();
    let dir = crate::test_dir::TestDir::new("helm");
    let host = HostFixture::serving("Office", "a", &dir.join("office.sock"), olo_armada_proto::helm_preview::VERSION);
    let (first, _a) = open_tiles(&host);
    let (mut lines, mut out) = host.previews.recv_timeout(WAIT).expect("a preview stream");
    let mut read = || serde_json::from_str::<Request>(&lines.next().expect("still connected").unwrap()).unwrap();
    let Request::Watch { watch, tiles } = read() else { panic!("missing watch") };
    assert_eq!(tiles.len(), 1);
    assert_eq!(tiles[0].run, 7);
    assert!(tiles[0].whole());
    let (second, _b) = open_tiles(&host);
    let table = |window: &WindowHandle<ArmadaApp>| ask(window, |app, cx| app.message(Msg::Helm(helm::Message::Tiles(false)), cx));
    table(&first);
    assert!(comes_to_show(&first, "Testing"));
    out.write_all(&Reply::Watching { watch }.encode().unwrap()).unwrap();
    let frame =
        Frame { watch, tile: 0, revision: 1, seq: 8, frame_base: None, source_cols: 1, source_rows: 1, top: 0, cols: 1, rows: 1, omitted_right: false, changed: vec![Row { y: 0, runs: vec![] }] };
    out.write_all(&Reply::Frame(frame.clone()).encode().unwrap()).unwrap();
    assert!(matches!(read(), Request::Consumed { watch: w, revision: 1, applied: true, .. } if w == watch));
    // A patch against the wrong base must leave revision 1 intact. The
    // next patch can still update that screen without a blank in between.
    for (revision, base, expected) in [(2, 99, false), (3, 1, true)] {
        let patch = Frame { revision, frame_base: Some(base), seq: 8 + revision, ..frame.clone() };
        out.write_all(&Reply::Frame(patch).encode().unwrap()).unwrap();
        assert!(matches!(read(), Request::Consumed { watch: w, revision: r, applied, .. } if w == watch && r == revision && applied == expected));
    }
    out.write_all(&Reply::TooDense { watch, tile: 0 }.encode().unwrap()).unwrap();
    for (revision, base, expected) in [(4, Some(3), false), (5, None, true)] {
        let next = Frame { revision, frame_base: base, seq: 8 + revision, ..frame.clone() };
        out.write_all(&Reply::Frame(next).encode().unwrap()).unwrap();
        assert!(matches!(read(), Request::Consumed { watch: w, revision: r, applied, .. } if w == watch && r == revision && applied == expected));
    }
    ask(&second, |_, cx| cx.headless_suspended(true));
    assert!(matches!(read(), Request::Watch { watch: w, tiles } if w > watch && tiles.is_empty()));
    assert!(lines.next().is_none());
    assert!(host.previews.try_recv().is_err());
    ask(&second, |_, cx| cx.headless_suspended(false));
    let (mut resumed, _out) = host.previews.recv_timeout(WAIT).expect("preview after restore");
    let mut next = || serde_json::from_str::<Request>(&resumed.next().unwrap().unwrap()).unwrap();
    assert!(matches!(next(), Request::Watch { tiles, .. } if tiles.len() == 1));
    table(&second);
    assert!(matches!(next(), Request::Watch { tiles, .. } if tiles.is_empty()));
    first.close();
    second.close();
}

#[test]
fn helm_v1_keeps_a_partial_preview_live_on_one_connection() {
    use olo_armada_proto::helm_preview::{Frame, LEGACY, Reply, Request, Row};
    let _lint = olo_kit::lint::Lint::new();
    let dir = crate::test_dir::TestDir::new("helm");
    let host = HostFixture::serving("Office", "a", &dir.join("office.sock"), 1);
    let (window, _listing) = open_tiles(&host);
    let (mut lines, mut out) = host.previews.recv_timeout(WAIT).unwrap();
    let mut read = || serde_json::from_str::<Request>(&lines.next().unwrap().unwrap()).unwrap();
    let Request::Watch { watch, tiles } = read() else { panic!("missing watch") };
    assert_eq!((tiles[0].max_cols, tiles[0].max_rows), LEGACY);
    out.write_all(&Reply::Watching { watch }.encode().unwrap()).unwrap();
    for revision in 1..=2 {
        let frame = Frame {
            watch,
            tile: 0,
            revision,
            seq: revision,
            frame_base: None,
            source_cols: 100,
            source_rows: 30,
            top: 29,
            cols: 80,
            rows: 1,
            omitted_right: true,
            changed: vec![Row { y: 0, runs: vec![] }],
        };
        out.write_all(&Reply::Frame(frame).encode().unwrap()).unwrap();
        assert!(matches!(read(), Request::Consumed { revision: r, applied: true, .. } if r == revision));
    }
    assert!(olo_kit::lint::nodes(&window).iter().any(|n| n.value.as_deref().is_some_and(|v| v.contains("Cropped to 80 × 1") && v.contains("Update required"))));
    assert!(host.previews.try_recv().is_err());
    window.close();
}

#[test]
fn helm_tiles_on_a_summary_only_host_still_open_the_lead_and_restore_focus() {
    let _lint = olo_kit::lint::Lint::new();
    let dir = crate::test_dir::TestDir::new("helm");
    let host = HostFixture::new("Office", "a", &dir.join("office.sock"));
    let (window, mut watch) = open_tiles(&host);
    let other = Project { tree: "z".into(), name: "Tools".into(), ..Default::default() };
    send(&mut watch, Frame { epoch: "office".into(), cursor: 1, host: None, projects: vec![other], removed: vec![] });
    assert!(comes_to_show(&window, "Tools · Office"));
    let tile = |name: &str| olo_kit::lint::nodes(&window).into_iter().find(|n| n.name.as_deref().is_some_and(|s| s.starts_with(name))).unwrap();
    let press = |key: &'static str| {
        ask(&window, move |_, cx| cx.headless_key(key)).recv_timeout(WAIT).unwrap();
        ask(&window, |_, _| ());
    };
    let site = "Site · Office · a";
    for _ in 0..32 {
        if tile(site).focused {
            break;
        }
        press("tab");
    }
    assert!(tile(site).focused);
    press("right");
    assert_eq!(tile("Tools · Office").selected, Some(true));
    press("left");
    assert_eq!(tile(site).selected, Some(true));
    let button = tile(site);
    let at = point(px(button.x + button.width / 2.), px(button.y + button.height / 2.));
    ask(&window, move |_, cx| cx.headless_click(at));
    assert!(comes_saying(&window, "a", "Office", || ()));
    ask(&window, |_, cx| cx.resize_window(olo_kit::size(px(640.), px(400.))));
    ask(&window, |app, cx| app.message(Msg::Go(-1), cx));
    assert!(comes_to_show(&window, "Site · Office · a"));
    assert_eq!(tile(site).selected, Some(true));
    assert!(host.previews.try_recv().is_err());
    window.close();
}
