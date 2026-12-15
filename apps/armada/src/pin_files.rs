//! A pin's files (ARMADA-HOST-3 F): what its agent put on it for the person, each a row of
//! its name, its size and when, and its note, with Save, or once saved Open and Show in
//! Folder. Nothing is fetched before Save; Save is Activity's (`saving`): fetched from the
//! host's own copy, checked against the size and SHA-256 the pin says, put in Downloads ▸
//! Olo Agent Armada ▸ HOST under its name, never over a file there and never runnable, and
//! what was saved remembered where Activity remembers its own. A program is never opened.
//! A file shows where its pin's view places it (a `file` block), else under its blocks; a
//! name is text, cut, its whole in its tip; a note is a pin's words. No picture of one is
//! made: an agent that wants one seen pins it as a picture.

use std::sync::atomic::{AtomicBool, Ordering};

use olo_armada_proto::PinFile;
use olo_armada_proto::files::{Delivery, DeliveryKind, DeliveryOwner, NOTE_MAX, size_said};
use olo_kit::widgets::{SMALL_BUTTON_HEIGHT, button_width};

use super::*;
use crate::saving::{self, Progress};

/// The least a file's name keeps beside its buttons: less, and they go on the line under it.
const NAME_LEAST: f32 = 140.0;

/// What the tab keeps of its pins' files.
#[derive(Default)]
pub(crate) struct PinFiles {
    /// Where each was saved on this computer (by its item), as Activity's record has it for
    /// the host and project shown: read again each time the tab is drawn.
    pub(crate) saved: HashMap<String, std::path::PathBuf>,
    /// The save under way: one at a time in the tab.
    pub(crate) saving: Option<PinSaving>,
    /// The files a block of the pin being drawn has placed, by key: the rest go under its
    /// blocks.
    placed: Vec<String>,
}

/// Files of a pin being saved: whose, where they are filed, how far, and the way to stop.
pub(crate) struct PinSaving {
    pin: String,
    host: String,
    tree: String,
    stop: Arc<AtomicBool>,
    progress: Progress,
}

#[derive(Clone)]
pub(crate) enum FilesMsg {
    /// These files of a pin (their items) saved: one, or those not saved yet.
    Save(String, Vec<String>),
    /// A saved file (its item) opened, or shown in its folder.
    Open(String),
    Show(String),
    Stop,
    Progress(Progress),
    /// One saved (its item, where), as the rest go on.
    Saved(String, std::path::PathBuf),
    /// Saving ended: why it stopped short, if it did, and whether the person stopped it.
    Ended(Option<String>, bool),
}

impl PinsPane {
    /// A pin's drawing begins: no file of it placed yet.
    pub(super) fn files_begin(&mut self) {
        self.files.placed.clear();
    }

    /// A `file` block: the pin's file of its `file` key, its `note` in place of the file's
    /// own where it gives one; a key the pin hasn't, said.
    pub(super) fn pin_file_block<H: PinHost>(&mut self, cx: &mut Cx<H>, pin: &PinInfo, block: &Value, width: f32) -> Element {
        let data = self.binding(pin);
        let key = prop_text(block, data, "file");
        let Some(file) = pin.files.iter().find(|f| f.key == key) else {
            return StringView::new(olo_kit::tr!("(No file “{}” on this pin.)", clean(&key, MOST_LABEL))).small(true).dim(true).wrap(true).into_element();
        };
        let note = block.get("note").is_some().then(|| prop_text(block, data, "note"));
        self.files.placed.push(key);
        let beside = Self::buttons_beside(width);
        self.file_row(cx, pin, file, note, beside)
    }

    /// The pin's files no block placed, in the order put, and under them Save All, or the
    /// save under way: what goes between its blocks and its foot (nothing, where none).
    pub(super) fn pin_files_foot<H: PinHost>(&mut self, cx: &mut Cx<H>, pin: &PinInfo, width: f32) -> Option<Element> {
        let rest: Vec<&PinFile> = pin.files.iter().filter(|f| !self.files.placed.contains(&f.key)).collect();
        let unsaved: Vec<String> = pin.files.iter().filter(|f| !self.files.saved.contains_key(&f.item_id)).map(|f| f.item_id.clone()).collect();
        let saving = self.files.saving.as_ref().filter(|s| s.pin == pin.name);
        if rest.is_empty() && unsaved.len() < 2 && saving.is_none() {
            return None;
        }
        let beside = Self::buttons_beside(width);
        let mut col = div().flex().flex_col().gap(px(m::STACK)).w_full();
        for file in rest {
            col = col.child(self.file_row(cx, pin, file, None, beside));
        }
        if let Some(saving) = self.files.saving.as_ref().filter(|s| s.pin == pin.name) {
            let pr = &saving.progress;
            let label = if pr.count > 1 { olo_kit::tr!("Saving {} of {}: {}…", pr.index, pr.count, pr.name) } else { olo_kit::tr!("Saving {}…", pr.name) };
            let fraction = if pr.total > 0 { pr.done as f32 / pr.total as f32 } else { 0.0 };
            let p = theme::palette();
            let bar = olo_kit::widgets::StatusBar::new(fraction).label(label).trailing(olo_kit::tr!("{} of {}", size_said(pr.done), size_said(pr.total))).color(style::neutral_bar(&p)).bar_height(8.0);
            let stop = Button::new("Stop").id(format!("pin {} files stop", pin.name)).small().tip("Stop saving: what was saved is kept, the file being saved isn’t.").on_click(cx.msg(H::pin_msg(PinsMsg::Files(FilesMsg::Stop))));
            col = col.child(div().flex().flex_row().items_end().gap(px(m::SPACING)).w_full().child(div().flex_1().min_w_0().child(bar)).child(div().flex_shrink_0().child(stop)));
        } else if unsaved.len() >= 2 {
            let n = unsaved.len() as u64;
            let all = Button::new("Save All")
                .id(format!("pin {} files save all", pin.name))
                .small()
                .enabled(self.conn.is_some() && self.files.saving.is_none())
                .tip(olo_kit::words::count(n, "Save the 1 file of this pin not saved yet.", "Save the {n} files of this pin not saved yet."))
                .on_click(cx.msg(H::pin_msg(PinsMsg::Files(FilesMsg::Save(pin.name.clone(), unsaved)))));
            col = col.child(div().flex().flex_row().w_full().child(div().flex_1()).child(div().flex_shrink_0().child(all)));
        }
        Some(col.into_element())
    }

    /// Whether a file's buttons stand beside its name in a pin `width` across (its name
    /// keeping [`NAME_LEAST`] beside the widest of them), or on the line under it: the same
    /// for every file of a pin, so its rows are alike.
    fn buttons_beside(width: f32) -> bool {
        width - button_width("Open", true) - button_width("Show in Folder", true) - 2.0 * m::TIGHT >= NAME_LEAST
    }

    /// One file: its name, its size and when it was put, and its note (`note`, a block's,
    /// in place of its own); Save, or once saved Open and Show in Folder, beside its name or
    /// on the line under it.
    fn file_row<H: PinHost>(&mut self, cx: &mut Cx<H>, pin: &PinInfo, file: &PinFile, note: Option<String>, beside: bool) -> Element {
        let id = format!("pin {} file {}", pin.name, file.key);
        let idle = self.conn.is_some() && self.files.saving.is_none();
        let size = if beside { style::PLAIN_SIZE } else { style::SMALL_SIZE };
        let mut buttons = div().flex().flex_row().gap(px(m::TIGHT)).flex_shrink_0();
        if self.files.saved.contains_key(&file.item_id) {
            buttons = buttons
                .child(Button::new("Open").id(format!("{id} open")).small().beside(size).tip("Opens with this computer’s app for its kind; a program is never opened.").on_click(cx.msg(H::pin_msg(PinsMsg::Files(FilesMsg::Open(file.item_id.clone()))))))
                .child(Button::new("Show in Folder").id(format!("{id} show")).small().beside(size).on_click(cx.msg(H::pin_msg(PinsMsg::Files(FilesMsg::Show(file.item_id.clone()))))));
        } else {
            buttons = buttons.child(
                Button::new("Save")
                    .id(format!("{id} save"))
                    .small()
                    .beside(size)
                    .enabled(idle)
                    .tip("Save to Downloads ▸ Olo Agent Armada, checked against what the agent sent.")
                    .on_click(cx.msg(H::pin_msg(PinsMsg::Files(FilesMsg::Save(pin.name.clone(), vec![file.item_id.clone()]))))),
            );
        }
        // (Its name as text, never a link: cut, its whole in its tip and to agents.)
        let name = div().flex_1().min_w_0().child(StringView::new(clean(&file.name, 255)).name(true).height(SMALL_BUTTON_HEIGHT));
        let facts = div().flex_1().min_w_0().child(StringView::new(format!("{} · {}", size_said(file.size), crate::board::said_when(file.at_ms))).small(true).dim(true).cut_words(true).height(if beside { m::LABEL_ROW } else { SMALL_BUTTON_HEIGHT }));
        let (mut name_line, mut facts_line) = (div().flex().flex_row().items_center().gap(px(m::TIGHT)).w_full().child(name), div().flex().flex_row().items_center().gap(px(m::TIGHT)).w_full().child(facts));
        if beside {
            name_line = name_line.child(buttons);
        } else {
            facts_line = facts_line.child(buttons);
        }
        let mut row = div().flex().flex_col().w_full().child(name_line).child(facts_line);
        let note = note.unwrap_or_else(|| file.note.clone());
        let note = shown(&note, NOTE_MAX, true).0;
        if !note.trim().is_empty() {
            // (Under the buttons where they are on the line under its name, a control's room
            // from them; else 2 points under that line's words. At 2 under Save, in Russian,
            // whose buttons go under a pin's name at wider pins, found-6 d.)
            let gap = if beside { 2.0 } else { m::TIGHT };
            row = row.child(div().pt(px(gap)).w_full().child(StringView::new(note).small(true).dim(true).wrap(true)));
        }
        row.into_element()
    }
}

/// A pin's file as the item `saving` fetches.
fn item_of(tree: &str, pin: &str, file: &PinFile) -> Delivery {
    Delivery {
        item_id: file.item_id.clone(),
        tree_id: tree.to_owned(),
        kind: DeliveryKind::File,
        from_handle: file.by.clone(),
        from_agent_id: None,
        at_ms: file.at_ms,
        name: file.name.clone(),
        size: file.size,
        sha256: file.sha256.clone(),
        note: String::new(),
        owner: DeliveryOwner::Pin { name: pin.to_owned(), file: Some(file.key.clone()) },
        pixels: None,
    }
}

impl ArmadaApp {
    /// What of the pins' files is saved on this computer, as Activity's record says for the
    /// host and project shown (a file since moved or deleted isn't).
    pub(crate) fn pin_files_known(&mut self) {
        let host = self.host_key();
        let saved = &self.activity.saved;
        self.pins_pane.files.saved = self.pins.iter().flat_map(|pin| pin.files.iter().map(move |f| (pin, f))).filter_map(|(pin, f)| saved.get(&host, &pin.tree_id, &f.item_id).filter(|p| p.is_file()).map(|p| (f.item_id.clone(), p.clone()))).collect();
    }

    pub(crate) fn pin_files_message(&mut self, msg: FilesMsg, cx: &mut Cx<Self>) {
        let named = |this: &Self, item: &str| this.pins.iter().flat_map(|p| &p.files).find(|f| f.item_id == item).map(|f| f.name.clone());
        match msg {
            FilesMsg::Save(pin, items) => {
                let Some(conn) = self.conn.clone() else { return };
                if self.pins_pane.files.saving.is_some() {
                    return;
                }
                self.pin_files_known();
                let saved = &self.pins_pane.files.saved;
                let Some(info) = self.pins.iter().find(|p| p.name == pin) else { return };
                let tree = info.tree_id.clone();
                let files: Vec<Delivery> = info.files.iter().filter(|f| items.contains(&f.item_id) && !saved.contains_key(&f.item_id)).map(|f| item_of(&tree, &pin, f)).collect();
                let Some(first) = files.first() else { return };
                let stop = Arc::new(AtomicBool::new(false));
                let progress = Progress { name: first.name.clone(), index: 1, count: files.len(), done: 0, total: files.iter().map(|f| f.size).sum() };
                self.pins_pane.files.saving = Some(PinSaving { pin, host: self.host_key(), tree, stop: stop.clone(), progress });
                let folder = saving::save_folder(&self.saves_under());
                let to = cx.messenger();
                let _ = std::thread::Builder::new().name("armada-pin-save".into()).spawn(move || {
                    let (told, saved_to) = (to.clone(), to.clone());
                    let failed = saving::save_items(
                        &conn,
                        &files,
                        &folder,
                        &stop,
                        &mut |file, path| {
                            saved_to.send(Msg::Pins(PinsMsg::Files(FilesMsg::Saved(file.item_id.clone(), path))));
                        },
                        &mut |p| {
                            told.send(Msg::Pins(PinsMsg::Files(FilesMsg::Progress(p))));
                        },
                    );
                    to.send(Msg::Pins(PinsMsg::Files(FilesMsg::Ended(failed, stop.load(Ordering::Relaxed)))));
                });
                cx.invalidate();
            }
            FilesMsg::Open(item) => {
                let (Some(path), Some(name)) = (self.pins_pane.files.saved.get(&item).cloned(), named(self, &item)) else { return };
                if let Err(why) = saving::open_saved(&path, &name) {
                    self.say(why, true, cx);
                }
            }
            FilesMsg::Show(item) => {
                let Some(path) = self.pins_pane.files.saved.get(&item).cloned() else { return };
                if let Err(why) = saving::show_in_folder(&path) {
                    self.say(why, true, cx);
                }
            }
            FilesMsg::Stop => {
                if let Some(saving) = &self.pins_pane.files.saving {
                    saving.stop.store(true, Ordering::Relaxed);
                }
            }
            FilesMsg::Progress(progress) => {
                if let Some(saving) = &mut self.pins_pane.files.saving {
                    saving.progress = progress;
                    cx.invalidate();
                }
            }
            FilesMsg::Saved(item, path) => {
                if let Some(saving) = &self.pins_pane.files.saving {
                    self.activity.saved.put(&saving.host, &saving.tree, &item, path);
                }
                self.pin_files_known();
                cx.invalidate();
            }
            FilesMsg::Ended(failed, stopped) => {
                self.pins_pane.files.saving = None;
                if let Some(why) = failed {
                    self.say(why, true, cx);
                } else if stopped {
                    self.say(olo_kit::tr!("Saving stopped: what was saved before is kept.").to_owned(), false, cx);
                } else {
                    let folder = saving::save_folder(&self.saves_under());
                    self.say(olo_kit::tr!("Saved in {}.", folder.display()), false, cx);
                }
                cx.invalidate();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::{WAIT, ask, conn_to, inside, named, on_pins, pin, pins_host, until_nodes};
    use super::*;
    use olo_kit_base::commands::UiNode;
    use sha2::Digest as _;

    /// Where the test run again in a process of its own has its home.
    const CHILD_HOME: &str = "OLO_ARMADA_TEST_PIN_FILES_HOME";

    /// A file of pin docs's.
    fn file(key: &str, name: &str, bytes: &[u8], note: &str) -> PinFile {
        let sha256 = sha2::Sha256::digest(bytes).iter().map(|b| format!("{b:02x}")).collect();
        PinFile { key: key.into(), item_id: format!("i-{key}"), name: name.into(), size: bytes.len() as u64, sha256, note: note.into(), at_ms: olo_armada_proto::now_ms() - 120_000, by: "b-x".into() }
    }

    /// Test `name` run again in a process of its own, whose home (its Downloads, the app's
    /// state) is a folder of the test's: that home, there, where the test goes on; none
    /// here, once that run has passed.
    fn in_a_home_of_its_own(name: &str) -> Option<std::path::PathBuf> {
        if let Some(home) = std::env::var_os(CHILD_HOME) {
            return Some(home.into());
        }
        let home = crate::test_dir::TestDir::new("pin-files-home");
        let mut run = std::process::Command::new(std::env::current_exe().unwrap());
        run.args([name, "--exact", "--nocapture", "--test-threads", "1"]).env(CHILD_HOME, &*home).env("HOME", &*home);
        for (variable, folder) in [("XDG_CONFIG_HOME", "config"), ("XDG_STATE_HOME", "state"), ("XDG_DATA_HOME", "data"), ("XDG_CACHE_HOME", "cache")] {
            run.env(variable, home.join(folder));
        }
        let out = run.output().unwrap();
        let said = format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
        assert!(out.status.success() && said.contains("1 passed"), "{name}, in a home of its own:\n{said}");
        None
    }

    /// The middle of `node`, clicked as the person clicks it.
    fn click(window: &olo_kit::WindowHandle<ArmadaApp>, node: &UiNode) {
        let at = olo_kit::point(px(node.x + node.width / 2.0), px(node.y + node.height / 2.0));
        ask(window, move |_, cx| cx.click_at(at));
    }

    /// A file's Save, pressed, fetches it from the host the pin is on and puts its bytes,
    /// checked, in Downloads ▸ Olo Agent Armada ▸ HOST under its name, never runnable; its
    /// row then offers Open and Show in Folder, still in a window opened after (what was
    /// saved remembered where Activity remembers its own). Nothing else is fetched, and
    /// nothing else is left in the folder. (In a home of its own: a Save writes in the
    /// home's Downloads.)
    #[test]
    fn a_pins_file_saved_is_in_downloads_checked_and_then_opened_from_there() {
        let Some(home) = in_a_home_of_its_own("pins::pin_files::tests::a_pins_file_saved_is_in_downloads_checked_and_then_opened_from_there") else { return };
        let _lint = olo_kit::lint::Lint::new();
        const REPORT: &[u8] = b"#!/bin/sh\necho the week's report\n";
        let sock = home.join("d.sock");
        let (_, fetched) = pins_host(&sock, vec![("i-report.md".into(), REPORT.to_vec()), ("i-notes.md".into(), b"notes".to_vec())], 0);
        let mut docs = pin("docs", "Docs Handoff", false, serde_json::json!({ "type": "text", "text": "The pages, for you." }), Value::Null, 1);
        docs.files = vec![file("report.md", "report.md", REPORT, "The week's report."), file("notes.md", "notes.md", b"notes", "")];
        let open = |docs: PinInfo| {
            let conn = conn_to(&sock);
            olo_kit::open_window(WindowOptions::new("Olo Agent Armada", 1060.0, 760.0), move |cx| on_pins(vec![docs], Some(conn), cx))
        };
        let window = open(docs.clone());
        let nodes = until_nodes(&window, "each file's Save", |nodes| named(nodes, "Button", "Save").len() == 2);
        assert_eq!(named(&nodes, "Button", "Save All").len(), 1, "Save All, with two files not saved");
        let name = named(&nodes, "Label", "report.md")[0];
        let save = *named(&nodes, "Button", "Save").iter().find(|b| b.y < name.y + name.height && name.y < b.y + b.height).expect("report.md's Save beside its name");
        click(&window, save);
        assert_eq!(fetched.recv_timeout(WAIT).ok().as_deref(), Some("i-report.md"));
        until_nodes(&window, "its Open and Show in Folder", |nodes| named(nodes, "Button", "Open").len() == 1 && named(nodes, "Button", "Show in Folder").len() == 1 && named(nodes, "Button", "Save").len() == 1);
        let folder = home.join("Downloads").join("Olo Agent Armada").join("olo-armadad");
        let saved = folder.join("report.md");
        assert_eq!(std::fs::read(&saved).unwrap(), REPORT);
        let mode = std::os::unix::fs::PermissionsExt::mode(&std::fs::metadata(&saved).unwrap().permissions());
        assert_eq!(mode & 0o111, 0, "a saved file can be run: {mode:o}");
        let names: Vec<String> = std::fs::read_dir(&folder).unwrap().flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect();
        assert_eq!(names, ["report.md"]);
        window.close();
        let again = open(docs);
        until_nodes(&again, "Open, in a window opened after", |nodes| named(nodes, "Button", "Open").len() == 1);
        again.close();
        assert!(fetched.try_recv().is_err(), "something else was fetched");
    }

    /// A pin with files draws clean in every look and scale in the tab's narrowest column
    /// (about 290 points, two across) and in one and three: a name of 140 characters cut
    /// on its line, inside its pin, as are its buttons; a note of three lines; a file a
    /// block places, one under the blocks, one saved (Open and Show in Folder), and Save
    /// All for the two that aren't; its note a control's room under its buttons where they
    /// go under its name. In English, and in Russian, whose buttons are wider and go under
    /// a name in wider pins, run alone in a process of its own. (Faults: a name run out of
    /// its box, buttons pushed past the pin's edge; a note 2 points under Save, in Russian,
    /// found-6 d.)
    #[test]
    fn ui_lint_a_pins_files_fit_its_narrowest_column() {
        crate::projects::test_host::alone_in("ru", "pins::pin_files::tests::ui_lint_a_pins_files_fit_its_narrowest_column");
        let mut lint = olo_kit::lint::Lint::new();
        let dir = crate::test_dir::TestDir::new("pin-files-lint");
        std::fs::write(dir.join("summary.md"), "saved").unwrap();
        let long = format!("{}.md", "the-release-notes-for-every-host-and-every-agent-in-this-project-with-each-change-said-in-full-for-the-person-to-read-before-the-upgrade-goes".chars().take(137).collect::<String>());
        let view = serde_json::json!({ "type": "column", "children": [{ "type": "text", "text": "What I made for you this week." }, { "type": "file", "file": "summary.md", "note": "Read this first." }] });
        let mut docs = pin("docs", "Docs Handoff", false, view, Value::Null, 1);
        docs.files = vec![
            file("summary.md", "summary.md", b"saved", ""),
            file("notes", &long, &[b'n'; 48_000], "The notes for the release, each host's changes in turn.\nRead them before Thursday.\nAsk me for anything left out."),
            file("plan.md", "plan.md", &[b'p'; 3_000], ""),
        ];
        let others = ["Alpha", "Beta"].map(|t| pin(&t.to_lowercase(), t, false, serde_json::json!({ "type": "text", "text": t }), Value::Null, 1));
        let pins: Vec<PinInfo> = std::iter::once(docs).chain(others).collect();
        let saved: crate::activity_tab::Saved = serde_json::from_value(serde_json::json!({ "hosts": { "": { "t": { "i-summary.md": dir.join("summary.md") } } } })).unwrap();
        let (mut widths, mut under) = (Vec::new(), false);
        for width in [760.0, 923.0, 955.0, 1500.0] {
            let options = WindowOptions::new("Olo Agent Armada", width, 760.0);
            let build = {
                let (pins, saved) = (pins.clone(), saved.clone());
                move |cx: &mut Cx<ArmadaApp>| {
                    let mut app = on_pins(pins.clone(), None, cx);
                    app.activity.saved = saved.clone();
                    app
                }
            };
            let found: Vec<_> = lint.window(&options, build.clone()).into_iter().filter(|f| f.kind != "fit" || !(f.text.contains("above its bottom") || f.text.contains("empty at the bottom"))).collect();
            olo_kit::lint::assert_clean(&format!("a pin's files, {width} wide"), &found);
            let trees = lint.trees(&options, build);
            let nodes = trees.iter().map(|(_, nodes)| nodes).find(|nodes| !named(nodes, "Group", "Docs Handoff").is_empty()).expect("the pin is drawn");
            let boxed = named(nodes, "Group", "Docs Handoff")[0];
            widths.push(boxed.width.round());
            let name = named(nodes, "Label", &long);
            assert!(name.len() == 1 && inside(name[0], boxed), "{width}: the long name inside its pin: {name:?}");
            for label in ["Save", "Save All", "Open", "Show in Folder"].map(olo_kit::words::tr) {
                let buttons = named(nodes, "Button", label);
                assert!(!buttons.is_empty() && buttons.iter().all(|b| inside(b, boxed)), "{width}: {label} inside the pin: {buttons:?}");
            }
            assert_eq!(named(nodes, "Button", olo_kit::words::tr("Save")).len(), 2, "{width}: Save for the two not saved");
            // (The long file's note, and the nearest button over it: its Save, beside its
            // name or under it.)
            let note = nodes.iter().find(|n| n.role == "Label" && n.name.as_deref().is_some_and(|s| s.starts_with("The notes for the release"))).expect("the note is drawn");
            let over = nodes
                .iter()
                .filter(|n| n.role == "Button" && n.y + n.height <= note.y + 0.5 && n.x < note.x + note.width && note.x < n.x + n.width)
                .max_by(|a, b| (a.y + a.height).total_cmp(&(b.y + b.height)))
                .expect("its Save");
            let gap = note.y - (over.y + over.height);
            assert!(gap >= m::TIGHT - 0.5, "{width}: the note {gap:.1} under {:?}", over.name);
            under |= named(nodes, "Label", &long).first().is_some_and(|name| over.y >= name.y + name.height - 0.5);
        }
        assert!(widths.iter().any(|w| *w <= 300.0), "the narrowest column wasn't tried: {widths:?}");
        assert!(under, "a file's buttons never went under its name: {widths:?}");
    }
}
