//! The host's projects as the window shows them (ARMADA-HOST-12; Ben, 2026-12-08: "change
//! this so that it is projects list instead, and require a project being created/selected
//! before i can start lead or open terminal so everything should be in a project"). A
//! project is what the daemon and `oa` call a tree: its name is the person's, its id the
//! daemon's (`olo_armada_proto::project`).

use std::{borrow::Cow, path::Path};

use olo_armada_proto::TreeSummary;
use olo_armada_proto::project::{OLD_TERMINALS, OLD_TERMINALS_NAME};
use olo_kit::menu::{DetailText, DetailTone};

/// What the status line says where a terminal or a lead is asked for with no project.
pub(crate) fn no_project() -> String {
    olo_kit::words::tr("Create a project first: Project ▸ New Project…").to_owned()
}

/// What Project Folder… says at its right, disabled with Rename Project…, on a host whose
/// daemon is older than projects (it can't change one: Armada ▸ Set Up This Host Again…
/// updates it).
pub(crate) fn update_first() -> &'static str {
    olo_kit::words::tr("update the host first")
}

/// The projects shown, in the host's order. Where the host's daemon makes projects
/// (`makes_projects`), every one it lists: it has taken the empty tree of terminals away
/// already, and the "Terminals" it keeps with no agents holds what a person keeps there (a
/// Vault item, a pin, a job), to be reached here. On a daemon from before, all but that
/// tree of terminals an older app made, where it holds no agent.
pub(crate) fn shown(trees: &[TreeSummary], makes_projects: bool) -> impl Iterator<Item = &TreeSummary> {
    trees.iter().filter(move |t| makes_projects || !(t.tree_id == OLD_TERMINALS && t.total_agents == 0))
}

/// Whether `tree_id` is a project shown (as [`shown`] says, by the same daemon).
pub(crate) fn is_shown(trees: &[TreeSummary], tree_id: &str, makes_projects: bool) -> bool {
    shown(trees, makes_projects).any(|t| t.tree_id == tree_id)
}

/// A project's name as the window says it: that tree of terminals, on a daemon from before,
/// "Terminals" (as one that knows projects names it).
pub(crate) fn name(tree: &TreeSummary) -> &str {
    if tree.tree_id == OLD_TERMINALS && tree.name == OLD_TERMINALS { OLD_TERMINALS_NAME } else { &tree.name }
}

/// How many of a project's agents run, as its row in the picker's menu says it at its right
/// ("2 of 3 running"), and how many need the person (its agents, and its pins that ask or
/// wait on them), in the warning's tone.
pub(crate) fn running(tree: &TreeSummary) -> DetailText {
    let prefix = running_words(tree);
    let status = match tree.attention_count + tree.pins_wanting {
        0 => None,
        1 => Some((olo_kit::words::tr("1 needs you").into(), DetailTone::Warning)),
        n => Some((olo_kit::tr!("{} need you", n).into(), DetailTone::Warning)),
    };
    let prefix = if status.is_some() { format!("{prefix} · ") } else { prefix };
    DetailText { prefix: prefix.into(), status }
}

/// What the closed picker's amber mark says of the projects other than the one shown (`shown`,
/// none with no project): how many of their agents and pins want the person, all told, and
/// its tip: how many projects that is ("2 other projects need you"), or the one by name.
/// None where none of them want the person.
pub(crate) fn others_need<'a>(trees: impl IntoIterator<Item = &'a TreeSummary>, shown: Option<&str>) -> Option<(String, String)> {
    let needing: Vec<&TreeSummary> = trees.into_iter().filter(|t| Some(t.tree_id.as_str()) != shown && t.attention_count + t.pins_wanting > 0).collect();
    let count: usize = needing.iter().map(|t| t.attention_count + t.pins_wanting).sum();
    let tip = match needing.as_slice() {
        [] => return None,
        [one] => olo_kit::tr!("“{}” needs you", name(one)),
        many => olo_kit::words::count(many.len() as u64, "1 other project needs you", "{n} other projects need you"),
    };
    Some((count.to_string(), tip))
}

fn running_words(tree: &TreeSummary) -> String {
    match (tree.live_agents, tree.total_agents) {
        (_, 0) => olo_kit::words::tr("no agents").to_owned(),
        (0, _) => olo_kit::words::tr("none running").to_owned(),
        (live, total) if live >= total => olo_kit::tr!("{} running", live),
        (live, total) => olo_kit::tr!("{} of {} running", live, total),
    }
}

/// Display a path under the connected host's home as `~` or `~/…`.
pub(crate) fn shown_path<'a>(path: &'a str, home: &str) -> Cow<'a, str> {
    if home.is_empty() {
        return Cow::Borrowed(path);
    }
    match Path::new(path).strip_prefix(home) {
        Ok(rest) if rest.as_os_str().is_empty() => Cow::Borrowed("~"),
        Ok(rest) => Cow::Owned(format!("~/{}", rest.display())),
        Err(_) => Cow::Borrowed(path),
    }
}

/// The picker's tip: the project's agents and its folder, in more words than its row has.
pub(crate) fn tip(tree: &TreeSummary, home: &str) -> String {
    let agents = match (tree.live_agents, tree.total_agents) {
        (_, 0) => olo_kit::words::tr("No agents").to_owned(),
        (_, 1) => olo_kit::tr!("{} of 1 agent running", tree.live_agents.min(1)),
        (live, total) => olo_kit::tr!("{} of {} agents running", live.min(total), total),
    };
    olo_kit::tr!("{}, in {}. Its id, for oa: {}", agents, shown_path(&tree.root_cwd, home), tree.tree_id)
}

/// A host's daemon for the window's tests of projects, on a socket of its own.
#[cfg(test)]
pub(crate) mod test_host {
    use std::io::{BufRead, Write};
    use std::path::Path;
    use std::sync::{Arc, mpsc};
    use std::time::Duration;

    use olo_armada_proto::{DaemonStatus, Request, ResponseData, RpcEnvelope, RpcReply, TreeSummary};
    use olo_kit::{Cx, View, WindowHandle};

    pub(crate) const WAIT: Duration = Duration::from_secs(10);

    /// What the daemon answers a request with: its data, or its refusal's code and words.
    pub(crate) type Answer = Result<ResponseData, (String, String)>;

    /// The daemon on `sock`: each request answered by `answer`, and told, as asked, to what
    /// it gives back. Its line of news is kept open, with nothing on it.
    pub(crate) fn serve(sock: &Path, answer: impl Fn(&Request) -> Answer + Send + Sync + 'static) -> mpsc::Receiver<Request> {
        serve_on(std::os::unix::net::UnixListener::bind(sock).unwrap(), answer)
    }

    pub(crate) fn serve_on(listener: std::os::unix::net::UnixListener, answer: impl Fn(&Request) -> Answer + Send + Sync + 'static) -> mpsc::Receiver<Request> {
        let (tx, asked) = mpsc::channel();
        let answer = Arc::new(answer);
        std::thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let (tx, answer) = (tx.clone(), answer.clone());
                std::thread::spawn(move || {
                    let mut out = stream.try_clone().unwrap();
                    for line in std::io::BufReader::new(stream).lines() {
                        let Ok(line) = line else { return };
                        let Ok(env) = serde_json::from_str::<RpcEnvelope>(&line) else { continue };
                        let reply = match answer(&env.request) {
                            Ok(data) => RpcReply::ok(env.id, data),
                            Err((code, words)) => RpcReply::err(env.id, code, words),
                        };
                        let _ = tx.send(env.request);
                        if out.write_all(format!("{}\n", serde_json::to_string(&reply).unwrap()).as_bytes()).is_err() {
                            return;
                        }
                    }
                });
            }
        });
        asked
    }

    /// The daemon's status, as one that makes projects says it (`projects`) or one from before.
    pub(crate) fn status(projects: bool) -> DaemonStatus {
        serde_json::from_value(serde_json::json!({
            "version": "test", "protocol_version": olo_armada_proto::PROTOCOL_VERSION, "pid": 1, "user": "zoe", "home": "/home/zoe",
            "uptime_secs": 1, "trees": 1, "live_agents": 0, "connected_users": 1, "ordered_views": true, "projects": projects
        }))
        .unwrap()
    }

    pub(crate) fn project(id: &str, name: &str, total: usize) -> TreeSummary {
        TreeSummary { tree_id: id.into(), name: name.into(), root_cwd: format!("/home/zoe/src/{id}"), owner_role_handle: None, lead: None, total_agents: total, live_agents: 0, attention_count: 0, pins_wanting: 0 }
    }

    /// `f` run on `window`'s looper, once what it changed is drawn. Never for what may close
    /// the window (a dialog's Create, whose host answers by closing it): its answer to a
    /// thread can be taken before the window draws (the looper draws when its queue is dry,
    /// or 4 ms into a busy spell), and a closed window never draws again, so this panics
    /// with `Disconnected`. Send that with `WindowHandle::update`, and wait for what the
    /// window reports.
    pub(crate) fn ask<V: View, R: Send + 'static>(window: &WindowHandle<V>, f: impl FnOnce(&mut V, &mut Cx<V>) -> R + Send + 'static) -> R {
        let (tx, rx) = mpsc::channel();
        window.update(move |view, cx| {
            let answer = f(view, cx);
            cx.after_flush(move |_| {
                let _ = tx.send(answer);
            });
        });
        rx.recv_timeout(WAIT).expect("the window's looper answers")
    }

    /// Whether `window` comes to show something named `words` (as agents read it), in time.
    pub(crate) fn comes_to_show<V: View>(window: &WindowHandle<V>, words: &str) -> bool {
        let until = std::time::Instant::now() + WAIT;
        while std::time::Instant::now() < until {
            ask(window, |_, _| ());
            if shows(window, words) {
                return true;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        false
    }

    /// Whether `window` shows something named `words`, or holding them as its value.
    pub(crate) fn shows<V: View>(window: &WindowHandle<V>, words: &str) -> bool {
        olo_kit::lint::nodes(window).into_iter().any(|n| n.name.as_deref() == Some(words) || n.value.as_deref() == Some(words))
    }

    /// Armada's window made `width` wide and 680 high, the agents' list put away, once it
    /// is drawn so and `found` holds of what it draws: those nodes, and whether its tabs are
    /// folded into their pop-up there.
    pub(crate) fn drawn_at(window: &WindowHandle<crate::ArmadaApp>, width: f32, found: impl Fn(&[olo_kit_base::commands::UiNode]) -> bool) -> (Vec<olo_kit_base::commands::UiNode>, bool) {
        drawn_sized(window, width, 680.0, found)
    }

    /// [`drawn_at`], `height` high.
    pub(crate) fn drawn_sized(
        window: &WindowHandle<crate::ArmadaApp>,
        width: f32,
        height: f32,
        found: impl Fn(&[olo_kit_base::commands::UiNode]) -> bool,
    ) -> (Vec<olo_kit_base::commands::UiNode>, bool) {
        ask(window, move |app, cx| {
            app.side_pane.show_rest();
            let now = cx.viewport_size();
            if (f32::from(now.width) - width).abs() >= 0.5 || (f32::from(now.height) - height).abs() >= 0.5 {
                cx.resize_window(olo_kit::size(olo_kit::px(width), olo_kit::px(height)));
            }
            cx.invalidate();
        });
        let until = std::time::Instant::now() + WAIT;
        let mut last = Vec::new();
        loop {
            // (The size comes from the display's thread, and a tree is the last frame's: till
            // both have come, what is read is the last size's. So a tree read twice alike once
            // the size has come, its tabs' form (the pop-up named Section in the person's
            // language, folded) the one the window has now, and `found` in it.)
            if !ask(window, |_, cx| cx.resize_pending()) {
                let nodes = olo_kit::lint::nodes(window);
                let folded = nodes.iter().any(|n| n.role == "ComboBox" && n.name.as_deref() == Some(olo_kit::words::tr("Section")));
                if nodes == last && folded == ask(window, |app, _| app.tabs_folded) && found(&nodes) {
                    return (nodes, folded);
                }
                assert!(std::time::Instant::now() < until, "drawn {width} × {height}, never as asked: {:?}", nodes.iter().filter_map(|n| n.name.clone()).collect::<Vec<_>>());
                last = nodes;
            }
            assert!(std::time::Instant::now() < until, "never given {width} × {height}");
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    /// Compare the same page width just below the point where the short tab names
    /// fit and again with room for the tab panel's sides.
    pub(crate) fn folded_and_not(window: &WindowHandle<crate::ArmadaApp>, found: impl Fn(&[olo_kit_base::commands::UiNode]) -> bool + Copy) -> (Vec<olo_kit_base::commands::UiNode>, Vec<olo_kit_base::commands::UiNode>) {
        let width = ask(window, |app, _| {
            app.side_pane.set_collapsed(true);
            let tabs = olo_kit::widgets::TabView::new("armada-tabs", crate::SHORT_TABS.map(olo_kit::SharedString::from).to_vec(), app.tab.index()).badges(app.tab_badges().0);
            tabs.whole_width() + 2.0 * olo_kit::metrics::SPACING - 1.0
        });
        let (folded, is) = drawn_at(window, width, found);
        let (unfolded, isnt) = drawn_at(window, width + 2.0 * olo_kit::metrics::WINDOW_INSET, found);
        assert!(is && !isnt, "the tabs folded at {width} ({is}) and not {} wider ({isnt})", 2.0 * olo_kit::metrics::WINDOW_INSET);
        (folded, unfolded)
    }

    /// A page's width, what shows there, and whether it does: one of [`folded_shows`]'s probes.
    pub(crate) type Probe<'a> = (f32, &'a str, &'a dyn Fn(&[olo_kit_base::commands::UiNode]) -> bool);

    /// A page's parts by its own width where the tabs fold wide: each `(page width, what
    /// shows there, its words)` of `probes`, the window that page's width with its tabs folded
    /// into their pop-up and the agents' list put away, `height` high, is drawn and `shows`
    /// holds of it. Each width is a few points past where a part comes: by the width the page
    /// is told, folded, it came 16 points later (found-6). Panics, naming it, where the tabs
    /// aren't folded there.
    pub(crate) fn folded_shows(window: &WindowHandle<crate::ArmadaApp>, height: f32, probes: &[Probe]) {
        // (In a language of its own, read once a window is open: the headless program
        // takes `$OLO_LANGUAGE` as it starts. The tabs' pop-up is named in it.)
        if let Ok(language) = std::env::var("OLO_LANGUAGE") {
            assert_ne!(olo_kit::words::tr("Section"), "Section", "not in {language}: no catalog for it in Olo's data?");
        }
        // (The agents' list put away, as the person can: in a window this wide it stands
        // beside the page, shown or not, and the page is the window's less the list.)
        ask(window, |app, _| app.side_pane.set_collapsed(true));
        for (page, what, shows) in probes {
            // (Folded, a page is told its tab view's width, the window's less its sides,
            // with the panel's insets it hasn't given back: as `body` tells it.)
            let width = page + 2.0 * olo_kit::metrics::WINDOW_INSET + 8.0 - crate::PAGE_INSETS;
            let (nodes, folded) = drawn_sized(window, width, height, |_| true);
            assert!(folded, "the tabs aren't folded with the page {page} wide: the language's names, and the counts, fold them no wider");
            let alone = ask(window, move |app, _| !matches!(app.side_pane.panes(width, crate::REST_MIN), olo_kit::widgets::Panes::Both(_)));
            assert!(alone, "the agents' list is beside a page {page} wide: it isn't the window's width less its sides");
            if !shows(&nodes) {
                let (size, insets) = ask(window, |app, cx| (cx.viewport_size(), app.page_insets()));
                let said: Vec<String> = nodes.iter().map(|n| format!("{} {:?} {:.0},{:.0} {:.0}×{:.0}", n.role, n.name.as_deref().unwrap_or(""), n.x, n.y, n.width, n.height)).collect();
                panic!("folded, a page {page} wide doesn't show {what} (the window {size:?}, insets {insets}):\n{}", said.join("\n"));
            }
        }
    }

    /// Whether this is `test` (its path, as `--exact` takes it) run again alone, in a
    /// process of its own in `language` (`$OLO_LANGUAGE`, as the headless program starts):
    /// where it isn't, it is run so, and this asserts it passed there. (The language is the
    /// whole process's, and the other tests read English.)
    pub(crate) fn alone_in(language: &str, test: &str) -> bool {
        const CASE: &str = "OLO_ARMADA_TEST_ALONE";
        if std::env::var(CASE).as_deref() == Ok(test) {
            return true;
        }
        let out =
            std::process::Command::new(std::env::current_exe().unwrap()).args(["--exact", test, "--nocapture", "--test-threads", "1"]).env(CASE, test).env("OLO_LANGUAGE", language).output().unwrap();
        let said = format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
        assert!(out.status.success() && said.contains("1 passed"), "in {language}: {said}");
        false
    }

    /// Each column's title and width in what is drawn, left to right, in whole points.
    pub(crate) fn columns(nodes: &[olo_kit_base::commands::UiNode]) -> Vec<(String, i32)> {
        nodes.iter().filter(|n| n.role == "ColumnHeader").map(|n| (n.name.clone().unwrap_or_default(), n.width.round() as i32)).collect()
    }

    /// `key` pressed in `window` ("enter", "escape"), as a person presses it, and what it
    /// did drawn.
    pub(crate) fn press_key<V: View>(window: &WindowHandle<V>, key: &'static str) {
        ask(window, move |_, cx| cx.headless_key(key)).recv_timeout(WAIT).expect("the display thread takes the key");
        ask(window, |_, _| ());
    }

    /// The buttons in `window`'s alert titled `title` (as agents read it), left to right, as
    /// drawn: each's name and where it is.
    pub(crate) fn alert_buttons<V: View>(window: &WindowHandle<V>, title: &str) -> Vec<olo_kit_base::commands::UiNode> {
        ask(window, |_, _| ());
        let nodes = olo_kit::lint::nodes(window);
        let Some(alert) = nodes.iter().find(|n| n.role == "Alert" && n.name.as_deref() == Some(title)) else {
            panic!("no alert “{title}”: {:?}", nodes.iter().filter(|n| n.role == "Alert").map(|n| n.name.clone()).collect::<Vec<_>>())
        };
        let inside = |n: &&olo_kit_base::commands::UiNode| n.x >= alert.x && n.x + n.width <= alert.x + alert.width + 0.5 && n.y >= alert.y && n.y + n.height <= alert.y + alert.height + 0.5;
        let mut buttons: Vec<_> = nodes.iter().filter(|n| n.role == "Button").filter(inside).cloned().collect();
        buttons.sort_by(|a, b| a.x.total_cmp(&b.x));
        buttons
    }

    /// The names of `window`'s alert `title`'s buttons, left to right.
    pub(crate) fn alert_says<V: View>(window: &WindowHandle<V>, title: &str) -> Vec<String> {
        alert_buttons(window, title).into_iter().filter_map(|n| n.name).collect()
    }

    /// The requests asked by now, past those `asked` held.
    pub(crate) fn drained(asked: &mpsc::Receiver<Request>) -> Vec<Request> {
        std::thread::sleep(Duration::from_millis(100));
        asked.try_iter().collect()
    }
}
