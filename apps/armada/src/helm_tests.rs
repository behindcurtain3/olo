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

struct HostFixture {
    entry: HostEntry,
    listings: mpsc::Receiver<UnixStream>,
    marks: mpsc::Receiver<()>,
    private: mpsc::Receiver<&'static str>,
}

impl HostFixture {
    // Keep the answers to Project independent of Helm. A row may be out
    // of date by the time the person chooses it.
    fn new(id: &'static str, lead: &'static str, path: &std::path::Path) -> Self {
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
        Self { entry: local(id, path), listings, marks, private }
    }

    fn listing(&self, epoch: &str, lead: &str, note: &str) -> UnixStream {
        let mut stream = self.listings.recv_timeout(WAIT).expect("a passive listing");
        let project = Project {
            tree: "t".into(),
            name: "Site".into(),
            working: 1,
            handles: vec![lead.into()],
            lead: Some(Lead { id: lead.into(), handle: lead.into(), run: None, state: State::Working, note: note.into() }),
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
