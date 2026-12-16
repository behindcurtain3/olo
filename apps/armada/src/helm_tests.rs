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
        Self::with_jobs(id, lead, path, version, false)
    }

    fn with_jobs(id: &'static str, lead: &'static str, path: &std::path::Path, version: u8, jobs: bool) -> Self {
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
                            Request::JobList { .. } if jobs => ResponseData::Jobs(vec![build(292)]),
                            Request::JobHistory { before, .. } if jobs => {
                                use olo_armada_proto::helm::{HistoryPage, Run};
                                let last = before.map_or(291, |(at, _)| at - 1);
                                let runs = (1..=last).rev().take(96).map(|n| Run::from(build(n))).collect::<Vec<_>>();
                                let next = runs.last().filter(|r| r.at > 1).map(|r| (r.at, 1));
                                ResponseData::JobHistory(HistoryPage { runs, before: next })
                            }
                            Request::JobShow { job_id } if jobs && job_id == "run-001" => {
                                record.send("opened oldest").unwrap();
                                ResponseData::Job(build(1))
                            }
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

fn build(n: i64) -> JobRecord {
    serde_json::from_value(serde_json::json!({
        "job_id":format!("run-{n:03}"), "tree_id":"t", "name":"Build", "command":["private command"],"cwd":"/demo",
        "requested_by":"a", "status":"failed", "created_at":n, "exit_code":if n==291 {2} else {1}
    }))
    .unwrap()
}

#[test]
fn helm_opens_the_oldest_of_290_failures_without_merging_another_exit_or_host() {
    let _lint = olo_kit::lint::Lint::new();
    let dir = crate::test_dir::TestDir::new("helm");
    let a = HostFixture::with_jobs("Office", "a", &dir.join("a.sock"), 0, true);
    let b = HostFixture::with_jobs("Studio", "a", &dir.join("b.sock"), 0, true);
    let window = window_of(vec![a.entry.clone(), b.entry.clone()]);
    let mut stream = a.listings.recv_timeout(WAIT).unwrap();
    let project = Project { tree: "t".into(), name: "Site".into(), history: Some(1), ..Default::default() };
    send(&mut stream, Frame { epoch: "office".into(), cursor: 0, host: Some(Host::default()), projects: vec![project], removed: vec![] });
    let _legacy = b.listing("studio", "a", "Testing");
    assert!(comes_saying(&window, "a", "Office", || ()));
    ask(&window, |app, cx| {
        app.command("helm", cx);
        app.message(Msg::Helm(helm::Message::Page(helm::Page::History)), cx);
    });
    assert!(comes_to_show(&window, "289 runs loaded"));
    assert!(comes_to_show(&window, "Older hosts"));
    let node = |words: &str| olo_kit::lint::nodes(&window).into_iter().find(|n| (n.role == "Row" || n.role == "Button") && n.name.as_deref().is_some_and(|s| s.contains(words))).unwrap();
    let click = |words: &str| {
        let row = node(words);
        let at = point(px(row.x + 10.), px(row.y + row.height / 2.));
        ask(&window, move |_, cx| cx.headless_click(at));
    };
    click("run-290");
    assert!(comes_to_show(&window, "Show available runs"));
    click("run-289");
    ask(&window, |_, _| ());
    let y = node("run-289").y;
    // The selected run keeps its ID when only the project or host name changes.
    let renamed = Project { tree: "t".into(), name: "Archive".into(), history: Some(1), ..Default::default() };
    send(&mut stream, Frame { epoch: "office".into(), cursor: 1, host: None, projects: vec![renamed], removed: vec![] });
    assert!(comes_to_show(&window, "Archive on Office"));
    ask(&window, |app, cx| {
        app.config.hosts.iter_mut().find(|h| h.id == "Office").unwrap().label = "Workshop".into();
        cx.invalidate();
    });
    assert!(comes_to_show(&window, "Archive on Workshop"));
    assert_eq!(node("run-289").selected, Some(true));
    click("Load earlier runs");
    assert!(comes_to_show(&window, "292 recent runs"));
    let chosen = node("run-289");
    assert_eq!((chosen.selected, chosen.y), (Some(true), y));
    assert!(comes_to_show(&window, "Show all 290 runs"));
    click("Show all 290 runs");
    assert!(comes_to_show(&window, "run-287"));
    let press = |key: &'static str| {
        ask(&window, move |_, cx| cx.headless_key(key)).recv_timeout(WAIT).unwrap();
    };
    press("end");
    assert!(comes_to_show(&window, "Run run-001"));
    assert!(a.marks.try_recv().is_err() && b.marks.try_recv().is_err());
    press("enter");
    let guard = std::time::Instant::now() + WAIT;
    while a.private.recv_timeout(guard.saturating_duration_since(std::time::Instant::now())).expect("Open Job did not ask the original host for the selected ID") != "opened oldest" {}
    window.close();
}

fn send(stream: &mut UnixStream, frame: Frame) {
    writeln!(stream, "{}", serde_json::to_string(&frame).unwrap()).unwrap();
}

#[test]
fn helm_keeps_a_disconnected_host_but_releases_a_removed_host() {
    let _lint = olo_kit::lint::Lint::new();
    let dir = crate::test_dir::TestDir::new("helm");
    let studio = HostFixture::new("Studio", "a", &dir.join("a.sock"));
    let workshop = HostFixture::new("Workshop", "c", &dir.join("b.sock"));
    let window = window_of(vec![studio.entry.clone(), workshop.entry.clone()]);
    let _first = studio.listing("studio", "a", "Testing");
    let _second = workshop.listing("workshop", "c", "Packing");
    assert!(comes_saying(&window, "a", "Studio", || ()));
    let click = |name: &str| {
        let n = olo_kit::lint::nodes(&window).into_iter().find(|n| matches!(n.role.as_str(), "Segment" | "Tab" | "Button") && n.name.as_deref() == Some(name)).unwrap_or_else(|| panic!("missing {name}"));
        let at = point(px(n.x + 10.), px(n.y + n.height / 2.));
        ask(&window, move |_, cx| cx.headless_click(at));
    };
    assert!(!olo_kit::lint::nodes(&window).iter().any(|n| n.role == "Tab" && n.name.as_deref() == Some("Needs You")));
    click("Helm");
    assert!(comes_to_show(&window, "Overview"));
    assert!(!olo_kit::lint::nodes(&window).iter().any(|n| n.name.as_deref() == Some("Switch project")));
    click("Needs You");
    assert!(comes_to_show(&window, "Keep the old build?"));
    ask(&window, |app, cx| app.message(Msg::Go(-1), cx));
    assert!(comes_saying(&window, "a", "Studio", || ()));
    click("Helm");
    assert!(comes_to_show(&window, "Keep the old build?"));
    click("Overview");
    assert!(comes_to_show(&window, "Packing"));
    ask(&window, |app, cx| {
        app.helm.search.update(cx, |s, cx| s.set_text("Site", cx));
        app.message(Msg::Helm(helm::Message::Host(Some("Workshop".into()))), cx);
    });
    assert!(comes_to_show(&window, "Workshop · 1 project"));
    ask(&window, |app, cx| app.message(Msg::HostsUpdated(vec![], Some("Studio".into()), app.config.user.clone(), host_dialog::Change::Disconnect("Workshop".into())), cx));
    assert!(comes_to_show(&window, "Unavailable"));
    let rows = olo_kit::lint::nodes(&window);
    assert!(rows.iter().any(|n| n.role == "ListItem" && n.name.as_deref() == Some("Workshop") && n.selected == Some(true)));
    assert!(rows.iter().any(|n| n.role == "ListItem" && n.name.as_deref() == Some("All Hosts") && n.value.as_deref() == Some("2 projects")));
    let remaining = studio.entry.clone();
    ask(&window, move |app, cx| app.message(Msg::HostsUpdated(vec![remaining], Some("Studio".into()), app.config.user.clone(), host_dialog::Change::Save), cx));
    assert!(comes_to_show(&window, "All Hosts · 1 project"));
    assert!(comes_to_show(&window, "Testing"));
    assert_eq!(ask(&window, |app, cx| app.helm.search.read(cx).text(cx).to_owned()), "Site");
    click("Open Project");
    assert!(comes_saying(&window, "a", "Studio", || ()));
    window.close();
}

#[test]
fn helm_filters_old_failures_and_switches_by_host_without_reading_activity() {
    let _lint = olo_kit::lint::Lint::new();
    let dir = crate::test_dir::TestDir::new("helm");
    let home = HostFixture::new("Office", "a", &dir.join("home.sock"));
    let other = HostFixture::new("Studio", "c", &dir.join("other.sock"));
    let window = window_of(vec![home.entry.clone(), other.entry.clone()]);
    let _home = home.listing("office", "a", "First");
    let mut second = other.listing("studio", "c", "Second");
    assert!(comes_saying(&window, "a", "Office", || ()));
    ask(&window, |app, cx| app.command("helm", cx));
    assert!(comes_to_show(&window, "Second"));
    let mut requests: Vec<_> = (0..24).map(|i| Need { at: i, by: None, text: "Finished".into(), target: Target::Job { id: i.to_string(), failed: true } }).collect();
    let mut project = Project { tree: "old".into(), name: "Stopped".into(), stopped: 1, requests: requests.clone(), ..Default::default() };
    send(&mut second, Frame { epoch: "studio".into(), cursor: 1, host: None, projects: vec![project.clone()], removed: vec![] });
    assert!(comes_to_show(&window, "Projects (3)"));
    ask(&window, |app, cx| app.message(Msg::Helm(helm::Message::Needs(true)), cx));
    assert!(comes_to_show(&window, "Projects (2)"));
    assert!(comes_to_show(&window, "Needs You (2)"));
    requests.push(Need { at: 30, by: None, text: "Build".into(), target: Target::Job { id: "live".into(), failed: false } });
    project.requests = requests;
    send(&mut second, Frame { epoch: "studio".into(), cursor: 2, host: None, projects: vec![project], removed: vec![] });
    assert!(comes_to_show(&window, "Needs You (3)"));
    assert!(comes_to_show(&window, "Job input"));

    // Host scope changes the rows while the current page stays selected.
    let press = |key: &'static str| ask(&window, move |_, cx| cx.headless_key(key)).recv_timeout(WAIT).unwrap();
    let host = olo_kit::lint::nodes(&window).into_iter().find(|n| n.role == "ListItem" && n.name.as_deref() == Some("Studio")).unwrap();
    let at = point(px(host.x + 10.), px(host.y + host.height / 2.));
    ask(&window, move |_, cx| cx.headless_click(at));
    assert!(comes_to_show(&window, "Needs You (2)"));

    // The last host stays visible when the list shrinks to two rows.
    ask(&window, |app, cx| app.message(Msg::Helm(helm::Message::Page(helm::Page::Needs)), cx));
    let short = olo_kit::size(px(1060.), px(386.));
    ask(&window, move |_, cx| cx.resize_window(short));
    let guard = std::time::Instant::now() + WAIT;
    while !ask(&window, move |_, cx| cx.viewport_size() == short && !cx.resize_pending()) {
        assert!(std::time::Instant::now() < guard, "Helm never reached its short layout");
        std::thread::sleep(Duration::from_millis(3));
    }
    ask(&window, |app, cx| app.message(Msg::Helm(helm::Message::Page(helm::Page::Overview)), cx));
    let nodes = olo_kit::lint::nodes(&window);
    for name in ["Office", "Studio"] {
        assert!(nodes.iter().any(|n| n.role == "ListItem" && n.name.as_deref() == Some(name) && !n.offscreen && n.height == host.height), "{name}");
    }
    press("up");
    assert!(comes_to_show(&window, "Needs You (1)"));
    let nodes = olo_kit::lint::nodes(&window);
    for (role, name) in [("Tab", "Overview"), ("ListItem", "Office")] {
        assert!(nodes.iter().any(|n| n.role == role && n.name.as_deref() == Some(name) && n.selected == Some(true)), "{name}");
    }
    press("up");
    assert!(comes_to_show(&window, "Needs You (3)"));

    ask(&window, |app, cx| app.command("project", cx));
    assert!(comes_saying(&window, "a", "Office", || ()));
    let open = || {
        let button = olo_kit::lint::nodes(&window).into_iter().find(|n| n.role == "Button" && n.name.as_deref() == Some("Switch project")).unwrap();
        let at = point(px(button.x + 10.), px(button.y + 10.));
        ask(&window, move |_, cx| cx.headless_click(at));
        assert!(comes_to_show(&window, "Find a project or host…"));
        ask(&window, |app, cx| {
            app.picker.search.update(cx, |s, cx| s.set_text("Studio", cx));
            cx.invalidate();
        });
    };
    open();
    press("escape");
    assert!(ask(&window, |app, _| !app.picker.open && !app.helm.active));
    open();
    press("enter");
    assert!(comes_saying(&window, "c", "Studio", || ()));
    ask(&window, |app, cx| app.command("back", cx));
    assert!(comes_saying(&window, "a", "Office", || ()));
    ask(&window, |app, cx| app.command("helm", cx));
    assert!(comes_to_show(&window, "Needs You (3)"));
    assert!(home.marks.try_recv().is_err() && other.marks.try_recv().is_err());
    window.close();
}

#[test]
fn helm_keeps_the_selected_pin_action_in_the_footer_when_tiled_to_a_half() {
    let _lint = olo_kit::lint::Lint::new();
    let dir = crate::test_dir::TestDir::new("helm");
    let host = HostFixture::new("Office", "a", &dir.join("office.sock"));
    let window = window_of(vec![host.entry.clone()]);
    let _watch = host.listing("office", "a", "Testing");
    assert!(comes_saying(&window, "a", "Office", || ()));
    ask(&window, |app, cx| app.command("helm", cx));
    assert!(comes_to_show(&window, "Keep the old build?"));
    let request = olo_kit::lint::nodes(&window).into_iter().find(|n| n.role == "Row" && n.name.as_deref().is_some_and(|s| s.contains("Pin review"))).unwrap();
    let point = point(px(request.x + 20.), px(request.y + 8.));
    ask(&window, move |_, cx| cx.headless_click(point));
    assert!(comes_to_show(&window, "Open Pin"));
    assert!(ask(&window, |app, _| app.helm.active && !app.navigation.waiting_for_test()));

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

    let pin = nodes.iter().find(|n| n.role == "Button" && n.name.as_deref() == Some("Open Pin")).expect("Open Pin button");
    assert!(pin.width > 0. && pin.x + pin.width <= 618. && pin.y > 690. && pin.y + pin.height <= 753., "Open Pin left the footer at {pin:?}");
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
        let projects = (0..count).map(|i| Project { tree: i.to_string(), name: format!("{} Project {i}", host.entry.id), ..Default::default() }).collect();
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

    // v16 saved host headings in the list and could keep their keys in a visit.
    // A heading that no longer exists must not discard the rest of the window.
    let mut old: serde_json::Value = serde_json::from_str(&saved).unwrap();
    let group = serde_json::json!({"host":"Studio","tree":"","link":"Group"});
    let nav = &mut old["navigation"];
    nav.as_object_mut().unwrap().remove("other_mode");
    let index = nav["at"].as_u64().unwrap() as usize;
    let visit = &mut nav["places"][index];
    visit["source"] = group.clone();
    let helm = visit["helm"].as_object_mut().unwrap();
    helm.remove("history");
    helm.remove("page");
    helm.insert("query".into(), "Studio".into());
    helm.get_mut("projects").unwrap()["first"] = group.clone();
    helm.get_mut("projects").unwrap()["selected"] = group;
    old["message_drafts"] = serde_json::json!({"a":"keep this draft"});
    let upgraded: SavedWindowState = serde_json::from_str(&old.to_string()).unwrap();
    assert_eq!(upgraded.message_drafts["a"], "keep this draft");
    let upgraded = serde_json::to_value(upgraded).unwrap();
    let visit = &upgraded["navigation"]["places"][index];
    assert_eq!(visit["helm"]["query"], "Studio");
    assert_eq!(visit["source"]["link"], "Unavailable");
    assert_eq!(visit["helm"]["projects"]["first"]["link"], "Unavailable");

    // The empty list fits. A second upgrade here must keep the two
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
    assert!(comes_to_show(&window, "Archive"));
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
    // A fresh listener records only the new window's calls. Keep the
    // same paths because a saved visit checks the host's address.
    drop((a, b));
    std::fs::remove_file(dir.join("a.sock")).unwrap();
    std::fs::remove_file(dir.join("b.sock")).unwrap();
    let a = HostFixture::new("Office", "a", &dir.join("a.sock"));
    let b = HostFixture::new("Studio", "c", &dir.join("b.sock"));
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
    // Back put Studio ahead of Helm in history. Project must resume
    // Studio after the reload, even though Office came before Helm.
    ask(&window, |app, cx| app.command("project", cx));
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
fn active_projects_only_hides_stopped_tiles_but_keeps_their_requests_in_needs_you() {
    use helm::{Message, Page};
    let _lint = olo_kit::lint::Lint::new();
    let dir = crate::test_dir::TestDir::new("helm");
    let host = HostFixture::new("Office", "a", &dir.join("office.sock"));
    let (window, mut watch) = open_tiles(&host);
    // Show both columns before using the filter, so scrolling cannot
    // account for a missing project.
    ask(&window, |_, cx| cx.resize_window(olo_kit::size(px(1280.), px(800.))));
    let stopped = Project {
        tree: "archive".into(),
        name: "Archive".into(),
        stopped: 2,
        lead: Some(Lead { id: "archived".into(), handle: "archived".into(), state: State::Stopped, spawn: None, run: None, note: String::new() }),
        requests: vec![Need { at: 2, by: None, text: "Keep this copy?".into(), target: Target::Decision { id: "save".into() } }],
        ..Default::default()
    };
    send(&mut watch, Frame { epoch: "office".into(), cursor: 1, host: None, projects: vec![stopped], removed: vec![] });
    assert!(comes_to_show(&window, "Archive · Office"));
    let toggle = || {
        let checkbox = olo_kit::lint::nodes(&window).into_iter().find(|n| n.role == "CheckBox" && n.name.as_deref() == Some("Active projects only")).unwrap();
        let at = point(px(checkbox.x + 6.), px(checkbox.y + checkbox.height / 2.));
        ask(&window, move |_, cx| cx.headless_click(at));
    };
    toggle();
    assert!(comes_to_show(&window, "All Hosts · 1 project"));
    assert!(comes_to_show(&window, "Site · Office · a"));
    assert!(!olo_kit::lint::nodes(&window).iter().any(|n| n.name.as_deref().is_some_and(|s| s.contains("Archive"))));
    ask(&window, |app, cx| app.message(Msg::Helm(Message::Page(Page::Needs)), cx));
    assert!(comes_to_show(&window, "Keep this copy?"));
    ask(&window, |app, cx| {
        app.message(Msg::Helm(Message::Page(Page::Overview)), cx);
        app.message(Msg::Helm(Message::Tiles(false)), cx);
    });
    assert!(comes_to_show(&window, "Projects (1)"));
    toggle();
    assert!(comes_to_show(&window, "Projects (2)"));
    assert!(comes_to_show(&window, "Archive"));
    window.close();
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
    let frame = Frame {
        watch,
        tile: 0,
        revision: 1,
        seq: 8,
        frame_base: None,
        source_cols: 1,
        source_rows: 1,
        top: 0,
        cols: 1,
        rows: 1,
        omitted_right: false,
        layout: None,
        changed: vec![Row { y: 0, runs: vec![] }],
    };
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
            layout: None,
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
    let other = Project {
        tree: "z".into(),
        name: "Tools".into(),
        stopped: 1,
        lead: Some(Lead { id: "tools".into(), handle: "tools".into(), state: State::Stopped, spawn: None, run: None, note: String::new() }),
        ..Default::default()
    };
    send(&mut watch, Frame { epoch: "office".into(), cursor: 1, host: None, projects: vec![other], removed: vec![] });
    assert!(comes_to_show(&window, "Leads: All (2)"));
    let tile = |name: &str| olo_kit::lint::nodes(&window).into_iter().find(|n| n.name.as_deref().is_some_and(|s| s.starts_with(name))).unwrap();
    let press = |key: &'static str| {
        ask(&window, move |_, cx| cx.headless_key(key)).recv_timeout(WAIT).unwrap();
        ask(&window, |_, _| ());
    };
    let selected = |name: &str| {
        let until = std::time::Instant::now() + WAIT;
        loop {
            ask(&window, |_, _| ());
            if olo_kit::lint::nodes(&window).iter().any(|n| n.name.as_deref().is_some_and(|s| s.starts_with(name)) && n.selected == Some(true) && n.focused) {
                break;
            }
            assert!(std::time::Instant::now() < until, "no keyboard focus on {name}");
            std::thread::sleep(Duration::from_millis(20));
        }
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
    selected("Tools · Office");
    press("left");
    selected(site);
    let button = tile(site);
    let at = point(px(button.x + button.width / 2.), px(button.y + button.height / 2.));
    ask(&window, move |_, cx| cx.headless_click(at));
    assert!(comes_to_show(&window, site));
    press("enter");
    assert!(comes_saying(&window, "a", "Office", || ()));
    ask(&window, |_, cx| cx.resize_window(olo_kit::size(px(640.), px(400.))));
    ask(&window, |app, cx| app.message(Msg::Go(-1), cx));
    assert!(comes_to_show(&window, "Site · Office · a"));
    selected(site);
    let filter = |query: &'static str| {
        ask(&window, move |app, cx| {
            app.helm.search.update(cx, |field, cx| field.set_text(query.to_owned(), cx));
            app.message(Msg::Helm(helm::Message::Search), cx);
        });
        ask(&window, |_, _| ());
    };
    filter("no matching project");
    assert!(comes_to_show(&window, "Clear Filters"));
    assert!(!olo_kit::lint::nodes(&window).iter().any(|n| n.name.as_deref() == Some("Open")), "empty results still offered the previous project");
    filter("Tools");
    assert!(tile("Open Project").enabled);
    assert!(comes_to_show(&window, "Tools · Office"));
    assert!(host.previews.try_recv().is_err());
    window.close();
}

#[test]
fn leads_all_tracks_arrivals_until_a_project_is_unchecked() {
    let _lint = olo_kit::lint::Lint::new();
    let dir = crate::test_dir::TestDir::new("helm");
    let host = HostFixture::new("Office", "a", &dir.join("office.sock"));
    let (window, mut listing) = open_tiles(&host);
    let key = |key: &str| {
        // Space without its character signals an unfinished IME composition.
        let keystroke = olo_kit::Keystroke::parse(key).unwrap().with_simulated_ime();
        ask(&window, move |_, cx| cx.headless_key_event(olo_kit::KeyDownEvent { keystroke, is_held: false })).recv_timeout(WAIT).unwrap();
        ask(&window, |_, _| ());
    };
    let open = || {
        let field = olo_kit::lint::nodes(&window).into_iter().find(|n| n.role == "Button" && n.name.as_deref().is_some_and(|s| s.starts_with("Leads"))).unwrap();
        let at = point(px(field.x + 10.), px(field.y + field.height / 2.));
        ask(&window, move |_, cx| cx.headless_click(at));
        assert!(comes_to_show(&window, "Space toggles"));
    };
    let arrival = |cursor, tree: &str, id: &str| Project {
        tree: tree.into(),
        name: tree.into(),
        working: 1,
        lead: Some(Lead { id: id.into(), handle: id.into(), state: State::Working, run: Some("pty-1".into()), spawn: Some(cursor), note: String::new() }),
        ..Default::default()
    };
    open();
    key("space");
    assert!(comes_to_show(&window, "0 of 1 selected"));
    key("escape");
    assert!(comes_to_show(&window, "No leads selected"));
    send(&mut listing, Frame { epoch: "office".into(), cursor: 1, host: None, projects: vec![arrival(1, "Tools", "b")], removed: vec![] });
    assert!(comes_to_show(&window, "Leads: 0 of 2"));
    open();
    let mark = olo_kit::lint::nodes(&window).into_iter().find(|n| n.role == "CheckBox" && n.name.as_deref().is_some_and(|s| s.starts_with("Tools · Office"))).unwrap();
    let at = point(px(mark.x + mark.width / 2.), px(mark.y + mark.height / 2.));
    ask(&window, move |_, cx| cx.headless_click(at));
    assert!(comes_to_show(&window, "1 of 2 selected"));
    key("enter");
    assert!(comes_to_show(&window, "Tools · Office · b"));
    send(&mut listing, Frame { epoch: "office".into(), cursor: 2, host: None, projects: vec![arrival(2, "Tools", "new"), arrival(3, "Web", "c")], removed: vec![] });
    assert!(comes_to_show(&window, "Leads: 1 of 3"));
    assert!(comes_to_show(&window, "Tools · Office · new"));
    open();
    key("home");
    key("space");
    key("escape");
    send(&mut listing, Frame { epoch: "office".into(), cursor: 3, host: None, projects: vec![arrival(4, "Notes", "d")], removed: vec![] });
    assert!(comes_to_show(&window, "Leads: All (4)"));
    window.close();
}
