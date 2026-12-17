//! A change, reviewed before it's made: what it comes to once resolved
//! (every package it upgrades, installs as something else needs it,
//! removes or downgrades, from where, how big, and why), the download
//! and the change in disk space, and what's wrong if it can't be done.
//! Then, when told, it runs: now, or (the system's own packages being
//! safest so) downloaded now and installed as the computer restarts.
//! While it runs: each download and each package as it goes, Stop while
//! it downloads (the daemon can't stop RPM once it starts), a
//! repository's key asked about when one is, and at the end what it did
//! and whether the computer should restart.
//!
//! Its own window (a dialog over the main one) with a session of its
//! own: the main window keeps reading while it's open, and is told to
//! read again when it's done (even if this window was closed meanwhile).
//!
//! On Arch (`Plan::arch`) libalpm works it out and does it, as root
//! through the helper, in one transaction held from the review to the
//! commit: what the person reviews is what Install Now carries out.
//! Cancel drops it; once Install Now is pressed it runs to its end, and
//! Stop disappears. Each question libalpm asks (a package to replace or to
//! remove for a conflict, a key to trust) is put to the person while it
//! waits, as the review is worked out or as it runs. Where this session
//! can't change the system, the review is a preview (`arch::preview`),
//! which asks the same questions. It
//! installs now only (Arch has no updates at the next start). Updates
//! held back are said to be a partial upgrade, and Arch's news since the
//! last update is shown above the list, to read first.

use std::{
    rc::Rc,
    sync::{Arc, mpsc},
    time::{Duration, Instant},
};

use olo_kit::{
    Cx, Element, IntoElement as _, Messenger, ParentElement as _, ScrollHandle, Styled as _, View, WindowOptions, div, metrics as m, px, style, theme,
    widgets::{Banner, Button, Column, ColumnListView, ListModel, ScrollView, StatusBar, StringView, Tone, button_row},
};
use olo_pacman::alpm::{self, Heard, Question, Step};
use olo_system::{
    dnf::{self, Event, KeyRequest, Open, Resolved, Session},
    packages::kit,
};

use crate::{Msg as AppMsg, arch, helper, words};

/// What a plan marks.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Op {
    Upgrade,
    Install,
    Remove,
    Downgrade,
    Reinstall,
    SystemUpgrade,
}

/// A change to review.
#[derive(Clone, Debug)]
pub struct Plan {
    pub title: String,
    pub ops: Vec<(Op, Vec<String>)>,
    /// Another release's repositories (the system upgrade).
    pub release: Option<String>,
    /// Only at the next start (the system upgrade).
    pub offline_only: bool,
    /// What the history says of it.
    pub comment: String,
    /// On Arch: pacman's part.
    pub arch: Option<ArchPlan>,
}

/// What a plan holds on Arch.
#[derive(Clone, Debug, Default)]
pub struct ArchPlan {
    /// Updates held back (`--ignore`).
    pub held: Vec<String>,
    /// Arch's news since the last update: each title and its address.
    pub news: Vec<(String, String)>,
    /// Files of pacman's cache to install instead (`pacman -U`): older
    /// versions put back (Undo), what's installed again (Reinstall).
    pub files: Vec<std::path::PathBuf>,
    /// What else to say of it (what Undo leaves as it is).
    pub note: String,
}

const REVIEW_WIDTH: f32 = 780.0;

fn list_room(width: f32) -> f32 {
    width - 2.0 * m::WINDOW_INSET - olo_kit::widgets::SCROLL_BAR - 4.0
}

pub fn open(plan: Plan, to_main: Messenger<AppMsg>) {
    let title = plan.title.clone();
    olo_kit::open_window(WindowOptions::new(title, REVIEW_WIDTH, 560.0).min_size(640.0, 440.0).dialog(), move |cx| Review::new(plan, to_main, cx));
}

/// Packages that need the computer started again to take effect.
fn needs_restart(name: &str) -> bool {
    name.starts_with("kernel")
        || name.starts_with("linux-firmware")
        || name.starts_with("kmod-")
        || name.starts_with("akmod-")
        || matches!(name, "glibc" | "systemd" | "systemd-libs" | "dbus" | "dbus-broker" | "dbus-daemon" | "microcode_ctl" | "zlib-ng-compat" | "openssl-libs")
}

enum Stage {
    Resolving,
    Resolved(Resolved),
    Failed(String),
    Running(Box<Run>),
    Done(Result<String, String>),
}

/// How a run goes.
#[derive(Default)]
struct Run {
    offline: bool,
    /// Each download: id, what, total, done.
    downloads: Vec<(String, String, i64, i64)>,
    /// What's being done now.
    now: String,
    fraction: f32,
    /// Whether Stop can stop it (not on Arch: a commit runs to its end).
    stoppable: bool,
    /// Past the downloads: RPM has it, and it can't be stopped.
    installing: bool,
    stopping: bool,
    /// The key being asked about.
    key: Option<KeyRequest>,
    /// On Arch: bytes downloaded, of how many (what isn't in pacman's
    /// cache already).
    bytes: (u64, u64),
    /// What went by, newest last.
    log: Vec<String>,
    packages: (u64, u64),
    /// On Arch: each package changed, as libalpm said it did, by the
    /// review's verb ("Update") and name: what Done counts.
    did: Vec<(String, String)>,
}

/// The answer to a provider question is a row number. Other questions
/// take yes or no. In both cases pacman chooses the default.
#[derive(Clone, Debug)]
pub struct Asked {
    title: String,
    detail: String,
    choices: Vec<(String, i32)>,
    providers: bool,
    default: usize,
}

impl Asked {
    fn of(q: Question) -> Asked {
        use olo_kit::{tr, words::tr as word};
        use olo_pacman::alpm::{NO, YES};
        let two = |title: String, detail: String, no: &'static str, yes: &'static str, default_yes: bool| Asked {
            title,
            detail,
            choices: vec![(word(no).to_owned(), NO), (word(yes).to_owned(), YES)],
            providers: false,
            default: usize::from(default_yes),
        };
        match q {
            Question::Key { fingerprint, owner } => two(
                word("Trust this packager’s key?").into(),
                tr!(
                    "A package is signed with a key pacman doesn’t have yet:\n{}\nFingerprint: {}\nTrust it only if it belongs to a packager of your distribution.",
                    if owner.is_empty() { "(no name given)" } else { owner.as_str() },
                    fingerprint
                ),
                "Don’t Trust",
                "Trust",
                true,
            ),
            Question::Ignored { name } => two(
                tr!("Install {}, which is held back?", name),
                tr!("The update needs {}, which pacman.conf (IgnorePkg or IgnoreGroup) or this review holds back. Without it, the update can’t be done.", name),
                "Don’t Install",
                "Install",
                true,
            ),
            Question::Replace { old, new, repo } => two(
                tr!("Replace {} with {}?", old, new),
                tr!("{} from {} replaces {}, which is removed.", new, repo, old),
                "Don’t Replace",
                "Replace",
                true,
            ),
            Question::Conflict { installed, coming } => two(
                tr!("Remove {}?", installed),
                tr!("{} conflicts with {}, which is installed. If {} stays, the update can’t be done.", coming, installed, installed),
                "Don’t Remove",
                "Remove",
                false,
            ),
            Question::Corrupted { file, why } => two(
                word("Delete a damaged download?").into(),
                tr!("{} is damaged ({}), so the update stopped before changing anything. If it’s deleted, the next update downloads it again.", file, why),
                "Keep It",
                "Delete",
                true,
            ),
            Question::Skip { names } => two(
                word("Update without these packages?").into(),
                tr!("These packages need something that can’t be found: {}. The rest can be updated without them, which Arch calls a partial upgrade.", names.join(", ")),
                "Don’t Update",
                "Update the Rest",
                false,
            ),
            Question::Provider { needed, choices } => Asked {
                title: tr!("Which package should provide {}?", needed),
                detail: tr!("The update needs {}, and several packages provide it. Choose the one to install.", needed),
                providers: true,
                choices: choices.into_iter().zip(0..).collect(),
                default: 0,
            },
        }
    }
}

type Resolution = (Arc<Session>, Arc<Resolved>, Vec<(String, String)>);

#[derive(Clone)]
pub enum Msg {
    /// The session, what it comes to, and what dnf wouldn't take (each
    /// argument and why), left out.
    Resolved(Result<Resolution, String>),
    Event(Box<Event>),
    Ran(Result<(), String>),
    /// On Arch: what libalpm works out, and each step as it runs.
    ArchResolved(Result<Arc<Resolved>, String>),
    Step(Step),
    /// On Arch: it ran (the services still running a library it
    /// replaced), or why not; or the review ended without it.
    ArchRan(Result<(Vec<String>, bool), String>),
    /// On Arch: a question libalpm asks, put to the person; their answer;
    /// bytes downloaded, of how many.
    Asked(Asked),
    Answer(i32),
    Downloaded(u64, u64),
    /// On Debian: what PackageKit's simulation comes to, and the change
    /// (with its ids) to make.
    KitResolved(Result<(Arc<Resolved>, kit::Change, Vec<String>), String>),
    Go(bool),
    Stop,
    Trust(bool),
    Close,
    Restart,
}

pub struct Review {
    plan: Plan,
    to_main: Messenger<AppMsg>,
    session: Option<Arc<Session>>,
    stage: Stage,
    list: ListModel,
    /// The items shown: (action, name, version, from, size, why).
    rows: Rc<Vec<[String; 6]>>,
    columns: Rc<[Column]>,
    log_scroll: ScrollHandle,
    restart: bool,
    /// What dnf wouldn't take, left out: each argument and why.
    left_out: Vec<(String, String)>,
    /// On Arch, once it's run: services still running a library it
    /// replaced.
    services: Vec<String>,
    /// On Arch: the helper's session, held from the review to the commit
    /// (Go, true, to it), or the preview's; where the answers to
    /// libalpm's questions go, and the question waiting for one.
    arch: Option<ArchSession>,
    asked: Option<Asked>,
    providers: ListModel,
    /// On Debian, once reviewed: the change PackageKit makes, to which
    /// packages (its ids).
    kit: Option<(kit::Change, Vec<String>)>,
}

struct ArchSession {
    /// None for a preview, which is never carried out.
    go: Option<mpsc::Sender<bool>>,
    answers: mpsc::Sender<i32>,
}

impl Review {
    fn new(plan: Plan, to_main: Messenger<AppMsg>, cx: &mut Cx<Self>) -> Review {
        let p = plan.clone();
        let mut session = None;
        if let Some(a) = plan.arch.clone() {
            let removing: Vec<String> = plan.ops.iter().filter(|(op, _)| *op == Op::Remove).flat_map(|(_, n)| n.clone()).collect();
            if arch::may_change() {
                session = Some(Self::start_arch(a, removing, &to_main, cx));
            } else {
                // (Its questions put to the person as the helper's are.)
                let (answers, answered) = mpsc::channel::<i32>();
                let said = cx.messenger();
                cx.work(
                    move || {
                        arch::preview(&a.held, &removing, &a.files, &mut |q| {
                            said.send(Msg::Asked(Asked::of(q)));
                            answered.recv().unwrap_or(-1)
                        })
                        .map(Arc::new)
                    },
                    Msg::ArchResolved,
                );
                session = Some(ArchSession { go: None, answers });
            }
        } else if crate::debian::active() {
            cx.work(move || crate::debian::review(&p).map(|(r, c, ids)| (Arc::new(r), c, ids)), Msg::KitResolved);
        } else {
            cx.work(move || resolve(&p), |r| Msg::Resolved(r.map(|(s, r, left)| (s, Arc::new(r), left))));
        }
        Review::waiting(plan, to_main, session)
    }

    fn waiting(plan: Plan, to_main: Messenger<AppMsg>, session: Option<ArchSession>) -> Review {
        Review {
            plan,
            to_main,
            session: None,
            stage: Stage::Resolving,
            list: ListModel::new(true),
            rows: Rc::default(),
            columns: Rc::default(),
            log_scroll: ScrollHandle::new(),
            restart: false,
            left_out: Vec::new(),
            services: Vec::new(),
            arch: session,
            asked: None,
            providers: ListModel::new(false),
            kit: None,
        }
    }

    /// On Arch, the helper started: it takes pacman's lock, works the
    /// change out and sends its plan (the review), then waits for Install
    /// Now to carry out that plan, or for the window to close to drop it.
    fn start_arch(a: ArchPlan, removing: Vec<String>, to_main: &Messenger<AppMsg>, cx: &mut Cx<Self>) -> ArchSession {
        let (go, gone) = mpsc::channel::<bool>();
        let (answers, answered) = mpsc::channel::<i32>();
        let what = if !a.files.is_empty() {
            helper::Pacman::Install { files: a.files.iter().map(|f| f.to_string_lossy().into_owned()).collect() }
        } else if removing.is_empty() {
            helper::Pacman::Upgrade { held: a.held }
        } else {
            helper::Pacman::Remove { names: removing }
        };
        let said = cx.messenger();
        let to_main = to_main.clone();
        cx.work(
            move || {
                let root = arch::root();
                // A direct install can open the review before the first refresh.
                let _ = arch::kernel_replaced();
                let mut went = false;
                // (Progress at most twenty times a second.)
                let mut last = Instant::now() - Duration::from_secs(1);
                let r = helper::pacman(
                    what,
                    &mut |s| match s {
                        helper::Said::Plan(p) => {
                            let can = p.ok && !p.changes.is_empty();
                            said.send(Msg::ArchResolved(Ok(Arc::new(arch::reviewed(&root, &p)))));
                            went = can && gone.recv().unwrap_or(false);
                            if went { alpm::YES } else { alpm::NO }
                        }
                        helper::Said::Heard(Heard::Step(step)) => {
                            said.send(Msg::Step(step));
                            alpm::NO
                        }
                        helper::Said::Heard(Heard::Downloaded { done, total }) => {
                            if last.elapsed() >= Duration::from_millis(50) || done >= total {
                                last = Instant::now();
                                said.send(Msg::Downloaded(done, total));
                            }
                            alpm::NO
                        }
                        // Put to the person, and waited for (none once the
                        // window's gone).
                        helper::Said::Heard(Heard::Asked(q)) => {
                            said.send(Msg::Asked(Asked::of(q)));
                            answered.recv().unwrap_or(-1)
                        }
                    },
                    // (The window closed before Go: its channel gone, the
                    // plan's answer is no, which stops it and drops the
                    // change.)
                    &helper::Stop::default(),
                );
                if went {
                    if let Ok(e) = &r {
                        to_main.send(AppMsg::Services(e.services.clone()));
                    }
                    // The main window reads again, open or not.
                    to_main.send(AppMsg::Changed(r.is_ok()));
                }
                r.map(|e| (e.services, arch::kernel_replaced()))
            },
            Msg::ArchRan,
        );
        ArchSession { go: Some(go), answers }
    }

    /// Whether this may change packages here.
    fn may(&self) -> bool {
        if self.plan.arch.is_some() { arch::may_change() } else { dnf::may_change() }
    }

    fn rows_of(r: &Resolved) -> Vec<[String; 6]> {
        let order = |a: &str| match a {
            "Upgrade" => 0,
            "Install" => 1,
            "Downgrade" => 2,
            "Reinstall" => 3,
            "Remove" => 4,
            _ => 5,
        };
        let mut items: Vec<&dnf::Item> = r.items.iter().filter(|i| i.action != "Replaced").collect();
        items.sort_by(|a, b| order(&a.action).cmp(&order(&b.action)).then(a.package.name.cmp(&b.package.name)).then(a.package.evr.cmp(&b.package.evr)));
        // Each replaced version goes with one new one: of several (kernels,
        // installed side by side), the one of the same version first.
        let mut used = vec![false; r.items.len()];
        items
            .into_iter()
            .map(|i| {
                let p = &i.package;
                // (Its own architecture's first; then one it moves from or to,
                // noarch and an architecture: python3-wcwidth.)
                let same = |k: usize| r.items[k].package.arch == p.arch;
                let candidates: Vec<usize> = (0..r.items.len())
                    .filter(|&k| {
                        let q = &r.items[k].package;
                        !used[k] && r.items[k].action == "Replaced" && q.name == p.name && (q.arch == p.arch || q.arch == "noarch" || p.arch == "noarch")
                    })
                    .collect();
                let pick =
                    candidates.iter().copied().find(|&k| same(k) && r.items[k].package.version == p.version).or_else(|| candidates.iter().copied().find(|&k| same(k))).or(candidates.first().copied());
                let old = pick.map(|k| {
                    used[k] = true;
                    r.items[k].package.evr.clone()
                });
                let version = match old {
                    // (A reinstall's is the same version again.)
                    Some(o) if o != p.evr => format!("{o} → {}", p.evr),
                    _ => p.evr.clone(),
                };
                let action = match i.action.as_str() {
                    "Upgrade" => olo_kit::tr!("Update"),
                    "Install" => olo_kit::tr!("Install"),
                    "Downgrade" => olo_kit::tr!("Downgrade"),
                    "Reinstall" => olo_kit::tr!("Reinstall"),
                    "Remove" => olo_kit::tr!("Remove"),
                    other => other,
                };
                let why = match i.reason.as_str() {
                    "User" => olo_kit::tr!("Chosen"),
                    "Dependency" => olo_kit::tr!("Needed"),
                    "Weak Dependency" => olo_kit::tr!("Recommended"),
                    "Clean" => olo_kit::tr!("No longer needed"),
                    "Obsoleted" => olo_kit::tr!("Replaced by another"),
                    "Group" => olo_kit::tr!("In a group"),
                    other => other,
                };
                // (Nothing to download, from pacman's cache: said as nothing.)
                let size = if i.action == "Remove" {
                    dnf::size_words(p.install_size)
                } else if p.download_size == 0 {
                    "—".to_owned()
                } else {
                    dnf::size_words(p.download_size)
                };
                let name = if p.arch.is_empty() || arch::active() || crate::debian::active() { p.name.clone() } else { format!("{}.{}", p.name, p.arch) };
                [action.to_owned(), name, version, if p.repo_id == "@System" { p.from_repo_id.clone() } else { p.repo_id.clone() }, size, why.to_owned()]
            })
            .collect()
    }

    fn summary(r: &Resolved) -> String {
        let n = |a: &str| r.items.iter().filter(|i| i.action == a).count();
        // (Each said whole, counted: "update 3 packages", for "This will
        // {}." in any language.)
        let mut parts = Vec::new();
        let mut add = |c: usize, said: fn(u64) -> String| {
            if c > 0 {
                parts.push(said(c as u64));
            }
        };
        add(n("Upgrade"), |c| olo_kit::words::count(c, "update 1 package", "update {n} packages"));
        add(n("Install"), |c| olo_kit::words::count(c, "install 1 package", "install {n} packages"));
        add(n("Downgrade"), |c| olo_kit::words::count(c, "downgrade 1 package", "downgrade {n} packages"));
        add(n("Reinstall"), |c| olo_kit::words::count(c, "reinstall 1 package", "reinstall {n} packages"));
        add(n("Remove"), |c| olo_kit::words::count(c, "remove 1 package", "remove {n} packages"));
        let (download, disk) = r.sizes();
        let mut s = match parts.as_slice() {
            [] => olo_kit::words::tr("Nothing to do.").to_owned(),
            [one] => olo_kit::tr!("This will {}.", one),
            more => {
                let (last, rest) = more.split_last().expect("two");
                olo_kit::tr!("This will {} and {}.", rest.join(", "), last)
            }
        };
        if download > 0 {
            s.push_str(&format!(" {}", olo_kit::tr!("It downloads {}", dnf::size_words(download))));
            s.push_str(&match disk {
                0 => format!(" {}", olo_kit::words::tr("and needs no more disk space.")).to_owned(),
                1.. => format!(" {}", olo_kit::tr!("and takes {} more disk space.", dnf::size_words(disk as u64))),
                _ => format!(" {}", olo_kit::tr!("and frees {}.", dnf::size_words((-disk) as u64))),
            });
        }
        s
    }

    fn go(&mut self, offline: bool, cx: &mut Cx<Self>) {
        if self.plan.arch.is_some() {
            self.go_arch();
            return;
        }
        if self.kit.is_some() {
            self.go_kit(cx);
            return;
        }
        let Some(session) = self.session.clone() else { return };
        if !dnf::may_change() {
            return;
        }
        let Stage::Resolved(r) = &self.stage else { return };
        self.restart = r.items.iter().any(|i| i.action != "Replaced" && needs_restart(&i.package.name));
        let total = r.items.iter().filter(|i| i.action != "Replaced").count() as u64;
        self.stage = Stage::Running(Box::new(Run { offline, now: "Starting…".into(), packages: (0, total), stoppable: true, ..Default::default() }));
        let events = cx.messenger();
        let to_main = self.to_main.clone();
        let comment = self.plan.comment.clone();
        cx.work(
            move || {
                // (Progress at most twenty times a second; the rest as it comes.)
                let mut last = Instant::now() - Duration::from_secs(1);
                let r = session.hearing(
                    &mut |e| {
                        let flood = matches!(e, Event::Download { .. } | Event::ActionProgress { .. } | Event::Verify { .. } | Event::Prepare { .. });
                        if flood && last.elapsed() < Duration::from_millis(50) {
                            return;
                        }
                        last = Instant::now();
                        events.send(Msg::Event(Box::new(e)));
                    },
                    |s| s.run(offline, &comment),
                );
                // The main window reads again, open or not.
                to_main.send(AppMsg::Changed(r.is_ok()));
                r.map_err(|e| dnf::error_text(&e))
            },
            Msg::Ran,
        );
    }

    /// Run it on Arch: the plan reviewed, carried out by the helper.
    fn go_arch(&mut self) {
        let Some(session) = &self.arch else { return };
        if !arch::may_change() || !matches!(self.stage, Stage::Resolved(_)) {
            return;
        }
        let Stage::Resolved(r) = &self.stage else { return };
        self.restart = r.items.iter().any(|i| i.action != "Replaced" && i.action != "Remove" && arch::needs_restart(&i.package.name));
        let total = r.items.iter().filter(|i| i.action != "Replaced").count() as u64;
        if !session.go.as_ref().is_some_and(|go| go.send(true).is_ok()) {
            return;
        }
        self.stage = Stage::Running(Box::new(Run { now: olo_kit::words::tr("Starting…").into(), packages: (0, total), stoppable: false, ..Default::default() }));
    }

    /// Run it on Debian: PackageKit makes the change reviewed (polkit
    /// asking for an administrator's password as it starts), each step
    /// told as libalpm's are.
    fn go_kit(&mut self, cx: &mut Cx<Self>) {
        let Some((change, ids)) = self.kit.clone() else { return };
        let Stage::Resolved(r) = &self.stage else { return };
        if !crate::debian::may_change() {
            return;
        }
        self.restart = r.items.iter().any(|i| i.action != "Replaced" && i.action != "Remove" && crate::debian::needs_restart(&i.package.name));
        let total = r.items.iter().filter(|i| i.action != "Replaced").count() as u64;
        // (PackageKit says how far in hundredths: as bytes of the download.)
        let bytes: u64 = r.items.iter().filter(|i| i.action != "Replaced" && i.action != "Remove").map(|i| i.package.download_size).sum();
        self.stage = Stage::Running(Box::new(Run { now: olo_kit::words::tr("Starting…").into(), packages: (0, total), stoppable: false, ..Default::default() }));
        let said = cx.messenger();
        let to_main = self.to_main.clone();
        cx.work(
            move || {
                let mut last = Instant::now() - Duration::from_secs(1);
                let r = crate::debian::apply(
                    change,
                    &ids,
                    &mut |s| {
                        said.send(Msg::Step(s));
                    },
                    &mut |p, of| {
                        if bytes > 0 && (last.elapsed() >= Duration::from_millis(50) || p >= of) {
                            last = Instant::now();
                            said.send(Msg::Downloaded(bytes * p / of.max(1), bytes));
                        }
                    },
                );
                to_main.send(AppMsg::Changed(r.is_ok()));
                r.map(|()| (Vec::new(), false))
            },
            Msg::ArchRan,
        );
    }

    /// A step libalpm took, into how it's going.
    fn take_step(&mut self, step: Step) {
        let Stage::Running(run) = &mut self.stage else { return };
        match step {
            Step::Syncing(_) => run.now = olo_kit::words::tr("Fetching the repositories’ lists…").into(),
            Step::Downloading(what) => {
                run.downloads.push((what.clone(), what.clone(), 1, 1));
                run.log.push(olo_kit::tr!("Downloading {}", what));
                if run.bytes.1 == 0 {
                    run.now = olo_kit::tr!("Downloading {}", what);
                }
            }
            Step::Checking => run.now = olo_kit::words::tr("Checking the packages…").into(),
            Step::Committing => {
                run.installing = true;
                run.now = olo_kit::words::tr("Changing the packages…").into();
            }
            Step::Package { action, name } => {
                use olo_pacman::alpm::Action;
                run.installing = true;
                run.packages.0 += 1;
                let (verb, did) = match action {
                    Action::Install => ("Installing", "Install"),
                    Action::Upgrade => ("Updating", "Update"),
                    Action::Reinstall => ("Reinstalling", "Reinstall"),
                    Action::Downgrade => ("Downgrading", "Downgrade"),
                    Action::Remove => ("Removing", "Remove"),
                };
                run.did.push((did.to_owned(), name.clone()));
                run.now = format!("{} {name}", olo_kit::words::tr(verb));
                run.log.push(run.now.clone());
            }
            Step::Hook { what, .. } => {
                run.now = what.clone();
                run.log.push(what);
            }
            Step::Said(line) => run.log.push(line),
            Step::Pacnew(file) => run.log.push(olo_kit::tr!("{} was kept as you changed it; the package’s new version is beside it, as {}.pacnew.", file, file)),
            Step::Warning(w) => run.log.push(olo_kit::tr!("Warning: {}", w)),
        }
        Self::arch_fraction(run);
        let keep = 200;
        if run.log.len() > keep {
            run.log.drain(..run.log.len() - keep);
        }
    }

    /// How far it's got: the downloads the first half (by their bytes,
    /// where libalpm says how many), the packages the second.
    fn arch_fraction(run: &mut Run) {
        let total = run.packages.1.max(1) as f32;
        let downloads = if run.bytes.1 > 0 { run.bytes.0 as f32 / run.bytes.1 as f32 } else { run.downloads.len() as f32 / total };
        run.fraction = if run.installing { 0.5 + 0.5 * (run.packages.0 as f32 / total).min(1.0) } else { 0.5 * downloads.min(1.0) };
    }

    fn take(&mut self, e: Event) {
        let Stage::Running(run) = &mut self.stage else { return };
        match e {
            Event::DownloadStart { id, what, total } => {
                run.now = format!("Downloading {what}");
                run.log.push(if total > 0 { format!("Downloading {what} ({})", dnf::size_words(total as u64)) } else { format!("Downloading {what}") });
                run.downloads.push((id, what, total.max(0), 0));
            }
            Event::Download { id, done, total } => {
                if let Some(d) = run.downloads.iter_mut().find(|d| d.0 == id) {
                    d.2 = total.max(d.2);
                    d.3 = done;
                }
            }
            Event::DownloadEnd { id, ok, message } => {
                if let Some(d) = run.downloads.iter_mut().find(|d| d.0 == id) {
                    d.3 = d.2;
                    if !ok {
                        run.log.push(olo_kit::tr!("{} didn’t download: {}", d.1, message));
                    }
                }
            }
            Event::MirrorFailure { message, url, .. } => run.log.push(olo_kit::tr!("A mirror failed ({}): {}", url, message)),
            Event::Key(k) => {
                run.now = olo_kit::words::tr("A repository’s key needs to be trusted").into();
                run.key = Some(k);
            }
            Event::KeyImported { key_id } => run.log.push(olo_kit::tr!("Key {} trusted.", key_id)),
            Event::Begin { .. } | Event::Verify { .. } => {
                run.installing = true;
                run.now = olo_kit::words::tr("Checking the packages…").into();
            }
            Event::Prepare { .. } => {
                run.installing = true;
                run.now = "Preparing…".into();
            }
            Event::Action { nevra, action, .. } => {
                run.installing = true;
                run.now = format!("{} {nevra}", dnf::action_words(action));
                run.log.push(run.now.clone());
            }
            Event::Element { done, total, .. } => {
                run.packages = (done, total.max(run.packages.1));
            }
            Event::ScriptError { nevra, code, .. } => run.log.push(olo_kit::tr!("A script of {} failed (code {}).", nevra, code)),
            Event::UnpackError { nevra } => run.log.push(olo_kit::tr!("{} couldn’t be unpacked.", nevra)),
            Event::ActionProgress { .. } | Event::ActionDone { .. } | Event::Finished { .. } => {}
        }
        // How far: the downloads are the first half (all of it offline),
        // the packages the second.
        let (done, total) = run.downloads.iter().fold((0i64, 0i64), |(a, b), d| (a + d.3, b + d.2));
        let dl = if total > 0 { done as f32 / total as f32 } else { 0.0 };
        run.fraction = if run.offline {
            dl
        } else if run.installing {
            0.5 + 0.5 * (run.packages.0 as f32 / run.packages.1.max(1) as f32)
        } else {
            0.5 * dl
        };
        if !run.installing && total > 0 {
            run.now = format!("Downloading: {} of {}", dnf::size_words(done as u64), dnf::size_words(total as u64));
        }
        let keep = 200;
        if run.log.len() > keep {
            run.log.drain(..run.log.len() - keep);
        }
    }

    fn pacman_question(&self, cx: &mut Cx<Self>, a: &Asked) -> Element {
        if !a.providers {
            let buttons = a.choices.iter().map(|(label, answer)| (label.clone(), Msg::Answer(*answer))).collect();
            return Self::question(cx, a.title.clone(), a.detail.clone(), buttons, a.default);
        }
        // Keep pacman's order. Show the full selection below the list
        // so even names with the same long prefix are distinguishable.
        let list = ColumnListView::new(cx, "providers", &self.providers, vec![Column::new("Package", 160.0)], a.choices.len(), |v: &Review, cell, g| {
            if let Some((name, _)) = v.asked.as_ref().and_then(|q| q.choices.get(cell.row)) {
                cell.text(g, name.clone());
            }
        })
        .no_header()
        .type_select(|v, i| v.asked.as_ref().and_then(|q| q.choices.get(i)).map(|(s, _)| s.clone().into()).unwrap_or_default())
        .on_select(cx.listener(|_: &mut Review, _: &(), cx| cx.invalidate()));
        let selected = self.providers.selected_row().and_then(|i| a.choices.get(i));
        let mut choose = Button::new("Choose").default(true).enabled(selected.is_some());
        if let Some((_, answer)) = selected {
            choose = choose.on_click(cx.msg(Msg::Answer(*answer)));
        }
        let mut actions = button_row();
        if matches!(self.stage, Stage::Resolving) {
            actions = actions.child(Button::new("Cancel").on_click(cx.msg(Msg::Close)));
        }
        div()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .gap(px(m::TIGHT))
            .child(StringView::new(a.title.clone()).bold(true).wrap(true))
            .child(StringView::new(a.detail.clone()).wrap(true))
            .child(div().flex_1().min_h_0().child(list))
            .child(StringView::new(selected.map(|(name, _)| name.clone()).unwrap_or_default()).wrap(true))
            .child(actions.child(choose))
            .into_element()
    }

    fn question(cx: &mut Cx<Self>, title: String, detail: String, choices: Vec<(String, Msg)>, default: usize) -> Element {
        let p = theme::palette();
        let mut buttons = button_row();
        for (i, (label, msg)) in choices.into_iter().enumerate() {
            buttons = buttons.child(Button::new(label).default(i == default).on_click(cx.msg(msg)));
        }
        div()
            .flex()
            .flex_col()
            .gap(px(m::TIGHT))
            .p(px(m::SPACING))
            .bg(style::c(p.list_background))
            .child(StringView::new(title).bold(true).wrap(true))
            .child(StringView::new(detail).wrap(true))
            .child(buttons)
            .into_element()
    }

    fn set_items(&mut self, resolved: &Resolved) {
        let rows = Self::rows_of(resolved);
        let font = style::ui_font(olo_kit::FontWeight::NORMAL);
        // Include removals and sizes beyond the first screenful. Count the
        // glyph advances once, without shaping a line per package.
        let widest = rows.iter().map(|row| style::text_width_app(&row[4], style::PLAIN_SIZE, &font)).fold(0.0, f32::max);
        let mut columns = [
            Column::new("Action", 100.0),
            Column::new("Package", 168.0),
            Column::new("Version", 200.0),
            Column::new("From", 92.0),
            Column::new("Size", widest.ceil() + 2.0 * m::CELL_INSET + 1.0).right().no_sort().fits_title(),
            Column::new("Why", 104.0),
        ];
        if self.plan.arch.is_some() || crate::debian::active() {
            // A short version can leave room for the whole repository
            // name. Measure once, with a limit on work for large updates.
            for (i, usual, limit) in [(0, 100.0, 100.0), (1, 168.0, 200.0), (2, 144.0, 200.0), (3, 144.0, 176.0), (5, 150.0, 200.0)] {
                let mut width = if rows.len() > 32 { usual } else { 0.0_f32 };
                for row in rows.iter().take(32) {
                    let text = style::text_width(row[i].clone(), style::PLAIN_SIZE, font.clone());
                    width = width.max(f32::from(text).ceil() + 2.0 * m::CELL_INSET + 1.0);
                }
                columns[i].width = width.min(limit);
            }
            columns = columns.map(|column| column.no_sort().fits_title());
        }
        // Share any excess between Package and Version so the last column
        // stays in view when the review opens.
        let excess = columns.iter().map(|c| c.width).sum::<f32>() - list_room(REVIEW_WIDTH);
        if excess > 0.0 {
            let shared = columns[1].width + columns[2].width;
            let package = (excess * columns[1].width / shared).floor();
            columns[1].width -= package;
            columns[2].width -= excess - package;
        }
        self.columns = Rc::from(columns);
        self.rows = Rc::new(rows);
    }

    fn items_list(&self, cx: &mut Cx<Self>) -> Element {
        // Keep the replacement visible at the minimum width. The summary
        // still gives the total download and disk space.
        let room = list_room(f32::from(cx.viewport_size().width));
        let total: f32 = self.columns.iter().map(|c| c.width).sum();
        let compact = (self.plan.arch.is_some() || crate::debian::active()) && self.columns.len() == 6 && total > room && total - self.columns[4].width <= room;
        let columns = if compact {
            let mut columns = self.columns.to_vec();
            columns.remove(4);
            Rc::from(columns)
        } else {
            self.columns.clone()
        };
        let rows = self.rows.clone();
        let names = rows.clone();
        ColumnListView::new(cx, "review-items", &self.list, columns, rows.len(), move |_: &Review, cell, g| {
            if let Some(r) = rows.get(cell.row) {
                let index = if compact && cell.column == 4 { 5 } else { cell.column };
                cell.text(g, r[index].clone());
            }
        })
        .type_select(move |_: &Review, i| names.get(i).map(|r| r[1].clone().into()).unwrap_or_default())
        .into_element()
    }
}

/// libalpm's failure `e` in the person's language, where it's one of the
/// plain ones.
pub(crate) fn plainly(e: String) -> String {
    use olo_pacman::alpm;
    [alpm::PLAN_CHANGED, alpm::LOCKED, alpm::NOT_DOWNLOADED, alpm::UNTRUSTED, alpm::NO_SPACE, alpm::STOPPED, "Nothing to change."]
        .into_iter()
        .find(|w| *w == e)
        .map_or(e, |w| olo_kit::words::tr(w).to_owned())
}

/// The privileged helper has no access to the session's language choice.
pub(crate) fn failure_words(failure: alpm::Failure) -> String {
    use olo_kit::{tr, words};
    let mut lines = if failure.conflicts.is_empty() { vec![plainly(failure.message)] } else { vec![words::tr("File conflicts stopped the update. Nothing changed.").to_owned()] };
    for pair in failure.conflicts {
        let files = words::count(pair.files, "1 file", "{n} files");
        lines.push(if pair.both_incoming {
            tr!("{} and {} both supply {}.", pair.package, pair.other, files)
        } else if pair.other.is_empty() {
            tr!("{} would overwrite {} on disk.", pair.package, files)
        } else {
            tr!("{} would overwrite {} from {}.", pair.package, files, pair.other)
        });
    }
    if failure.more {
        lines.push(words::tr("Only the first few details are shown.").to_owned());
    }
    match failure.logged {
        Some(false) => lines.push(words::tr("pacman couldn’t write the full log.").to_owned()),
        Some(true) if failure.more || lines.len() > 1 => lines.push(words::tr("See pacman’s log for details.").to_owned()),
        _ => {}
    }
    lines.join("\n")
}

/// What a run changed, said when it's done: each package by the
/// review's verb ("Update") and its name (`name.arch` on Fedora).
fn done_words(changed: &[(String, String)]) -> String {
    if let [(verb, name)] = changed {
        let done = match verb.as_str() {
            "Update" => "updated",
            "Install" => "installed",
            "Downgrade" => "downgraded",
            "Reinstall" => "reinstalled",
            _ => "removed",
        };
        let name = if arch::active() || crate::debian::active() { name.as_str() } else { name.rsplit_once('.').map(|(n, _)| n).unwrap_or(name) };
        return format!("{name} was {done}.");
    }
    let did = |verb: &str| changed.iter().filter(|(v, _)| v == verb).count();
    let parts: Vec<String> = [("Update", "updated"), ("Install", "installed"), ("Downgrade", "downgraded"), ("Reinstall", "reinstalled"), ("Remove", "removed")]
        .iter()
        .filter(|(v, _)| did(v) > 0)
        .map(|(v, w)| format!("{} {w}", did(v)))
        .collect();
    format!("{}: {}.", words::count(changed.len(), "package changed", "packages changed"), parts.join(", "))
}

/// Mark the plan in a new session and resolve it. An argument dnf won't
/// take (one refused empties the whole transaction: "Update 517
/// packages", nothing to do) is left out and it's resolved again without
/// it, a few times at most: what it comes to, and what was left out and
/// why.
#[allow(clippy::type_complexity)]
fn resolve(plan: &Plan) -> Result<(Arc<Session>, Resolved, Vec<(String, String)>), String> {
    resolve_leaving_out(plan, resolve_once)
}

/// [`resolve`], each try by `once`.
#[allow(clippy::type_complexity)]
fn resolve_leaving_out<S>(plan: &Plan, once: impl Fn(&Plan) -> Result<(S, Resolved), String>) -> Result<(S, Resolved, Vec<(String, String)>), String> {
    let resolve_once = once;
    let mut plan = plan.clone();
    let mut left_out: Vec<(String, String)> = Vec::new();
    for _ in 0..3 {
        let (s, r) = resolve_once(&plan)?;
        let refused: Vec<(String, String)> = if r.ok() { Vec::new() } else { dnf::refused_arguments(&r.problems) };
        // Only what was asked for (a problem naming another isn't ours to drop).
        let ours: Vec<(String, String)> = refused.into_iter().filter(|(a, _)| plan.ops.iter().any(|(_, specs)| specs.contains(a))).collect();
        let rest: usize = plan.ops.iter().map(|(_, specs)| specs.iter().filter(|x| !ours.iter().any(|(a, _)| a == *x)).count()).sum();
        if ours.is_empty() || rest == 0 {
            return Ok((s, r, left_out));
        }
        for (_, specs) in &mut plan.ops {
            specs.retain(|x| !ours.iter().any(|(a, _)| a == x));
        }
        left_out.extend(ours);
    }
    let (s, r) = resolve_once(&plan)?;
    Ok((s, r, left_out))
}

fn resolve_once(plan: &Plan) -> Result<(Arc<Session>, Resolved), String> {
    let text = |e: olo_system::Error| dnf::error_text(&e);
    let s = Session::open(&Open { release: plan.release.clone(), changelogs: false, ..Default::default() }).map_err(text)?;
    if plan.release.is_some() {
        s.read_repos().map_err(text)?;
    }
    for (op, specs) in &plan.ops {
        match op {
            Op::Upgrade => s.upgrade(specs),
            Op::Install => s.install(specs),
            Op::Remove => s.remove(specs),
            Op::Downgrade => s.downgrade(specs),
            Op::Reinstall => s.reinstall(specs),
            Op::SystemUpgrade => s.system_upgrade(),
        }
        .map_err(text)?;
    }
    let r = s.resolve(plan.ops.iter().any(|(op, _)| matches!(op, Op::Remove | Op::SystemUpgrade | Op::Downgrade))).map_err(text)?;
    Ok((Arc::new(s), r))
}

impl View for Review {
    type Message = Msg;

    fn message(&mut self, message: Msg, cx: &mut Cx<Self>) {
        match message {
            Msg::Resolved(Ok((session, r, left_out))) => {
                self.left_out = left_out;
                self.session = Some(session);
                self.set_items(&r);
                self.stage = Stage::Resolved(Arc::try_unwrap(r).unwrap_or_else(|r| (*r).clone()));
            }
            Msg::Resolved(Err(e)) => {
                tracing::warn!("os updates: {} couldn't be worked out: {e}", self.plan.title);
                self.stage = Stage::Failed(e);
            }
            Msg::ArchResolved(Ok(r)) => {
                self.set_items(&r);
                self.stage = Stage::Resolved(Arc::try_unwrap(r).unwrap_or_else(|r| (*r).clone()));
            }
            Msg::KitResolved(Ok((r, change, ids))) => {
                self.set_items(&r);
                self.kit = Some((change, ids));
                self.stage = Stage::Resolved(Arc::try_unwrap(r).unwrap_or_else(|r| (*r).clone()));
            }
            Msg::KitResolved(Err(e)) => {
                tracing::warn!("os updates: {} couldn't be worked out: {e}", self.plan.title);
                self.stage = Stage::Failed(e);
            }
            Msg::ArchResolved(Err(e)) => {
                tracing::warn!("os updates: {} couldn't be worked out: {e}", self.plan.title);
                self.stage = Stage::Failed(e);
            }
            Msg::Step(step) => {
                self.take_step(step);
                self.log_scroll.scroll_to_bottom(cx);
            }
            // A question as the review is worked out, or as it runs.
            Msg::Asked(a) => {
                if let Stage::Running(run) = &mut self.stage {
                    run.now = olo_kit::words::tr("Waiting for your answer").into();
                }
                if a.providers {
                    self.providers = ListModel::new(false);
                    self.providers.select_row(a.default);
                }
                self.asked = Some(a);
            }
            Msg::Answer(answer) => {
                if self.asked.take().is_some()
                    && let Some(session) = &self.arch
                {
                    let _ = session.answers.send(answer);
                }
            }
            Msg::Downloaded(n, total) => {
                if let Stage::Running(run) = &mut self.stage
                    && !run.installing
                {
                    run.bytes = (n, total.max(run.bytes.1));
                    if run.bytes.1 > 0 {
                        run.now = olo_kit::tr!("Downloading: {} of {}", dnf::size_words(n), dnf::size_words(run.bytes.1));
                    }
                    Self::arch_fraction(run);
                }
            }
            // (The review ended without carrying it out: the window closed, a
            // plan that can't be done, or nothing to do.)
            Msg::ArchRan(r) if !matches!(self.stage, Stage::Running(_)) => {
                if let (Stage::Resolving, Err(e)) = (&self.stage, r) {
                    tracing::warn!("os updates: {} couldn't be worked out: {e}", self.plan.title);
                    self.stage = Stage::Failed(plainly(e));
                }
            }
            Msg::ArchRan(r) => {
                let r = r.map_err(plainly).map(|(services, replaced)| {
                    self.services = services;
                    self.restart |= replaced;
                });
                cx.send(Msg::Ran(r));
            }
            Msg::Event(e) => {
                self.take(*e);
                self.log_scroll.scroll_to_bottom(cx);
            }
            Msg::Ran(r) => {
                // (In the journal too, where olo-logs and agents find it.)
                if let Err(e) = &r {
                    tracing::warn!("os updates: {} didn't finish: {e}", self.plan.title);
                }
                let (offline, did) = match &mut self.stage {
                    Stage::Running(run) => (run.offline, std::mem::take(&mut run.did)),
                    _ => (false, Vec::new()),
                };
                // On Arch, count what pacman said it changed, which is what
                // its log has. The review can miss a package, such as one a
                // conflict answered during the run takes away. Elsewhere,
                // count the review's rows.
                let changed: Vec<(String, String)> = if did.is_empty() { self.rows.iter().map(|r| (r[0].clone(), r[1].clone())).collect() } else { did };
                self.stage = Stage::Done(r.map(|()| {
                    if offline {
                        format!("{} downloaded: they’re installed as the computer next starts.", words::count(self.rows.len(), "package", "packages"))
                    } else {
                        done_words(&changed)
                    }
                }));
                if offline {
                    self.restart = true;
                }
            }
            Msg::Go(offline) => self.go(offline, cx),
            Msg::Stop => {
                if let (Some(s), Stage::Running(run)) = (self.session.clone(), &mut self.stage)
                    && run.stoppable
                    && !run.installing
                {
                    run.stopping = true;
                    run.now = "Stopping…".into();
                    cx.work(
                        move || s.cancel().map_err(|e| dnf::error_text(&e)),
                        |r| Msg::Event(Box::new(Event::MirrorFailure { id: String::new(), message: r.err().unwrap_or_default(), url: String::new() })),
                    );
                }
            }
            Msg::Trust(yes) => {
                if let (Some(s), Stage::Running(run)) = (self.session.clone(), &mut self.stage)
                    && let Some(k) = run.key.take()
                {
                    run.now = if yes { olo_kit::words::tr("Trusting the key…").into() } else { olo_kit::words::tr("Not trusted: stopping…").into() };
                    cx.work(move || s.confirm_key(&k.key_id, yes).map_err(|e| dnf::error_text(&e)), |_| Msg::Event(Box::new(Event::ActionDone { nevra: String::new() })));
                }
            }
            Msg::Close => cx.close_window(),
            Msg::Restart => {
                self.to_main.send(AppMsg::Note("Restarting…".into(), false));
                if dnf::real() && arch::real() && olo_system::env::at_the_computer() {
                    cx.work(|| olo_system::power::reboot().map_err(|e| e.to_string()), |_| Msg::Close);
                } else {
                    self.to_main.send(AppMsg::Note(olo_kit::words::tr("This isn't the session at the computer, so the computer isn't restarted.").into(), true));
                    cx.close_window();
                }
            }
        }
        cx.invalidate();
    }

    fn command(&mut self, command: &str, cx: &mut Cx<Self>) -> bool {
        match command {
            "close" => {
                if !matches!(self.stage, Stage::Running(_)) {
                    cx.close_window();
                }
            }
            "install-now" => self.go(false, cx),
            "install-at-restart" => self.go(true, cx),
            "stop" => cx.send(Msg::Stop),
            _ => return false,
        }
        true
    }

    fn body(&mut self, cx: &mut Cx<Self>) -> Element {
        let p = theme::palette();
        let may = self.may();
        let mut col = div().size_full().flex().flex_col().gap(px(m::SPACING)).p(px(m::WINDOW_INSET)).bg(style::c(p.panel_background));
        let title = |s: String| StringView::new(s).bold(true).size(style::LEAD_SIZE).height(style::line_row(style::LEAD_SIZE));
        match &self.stage {
            Stage::Resolving => {
                col = col
                    .child(title(self.plan.title.clone()))
                    .child(StringView::new("Working out what it comes to: every package it needs, and what it replaces…").dim(true).wrap(true))
                    .child(div().w(px(240.0)).child(StatusBar::new(0.0).bar_height(10.0)));
                if let Some(a) = &self.asked {
                    col = col.child(self.pacman_question(cx, a));
                }
                if !self.asked.as_ref().is_some_and(|a| a.providers) {
                    col = col.child(div().flex_1()).child(button_row().child(Button::new("Cancel").on_click(cx.msg(Msg::Close))));
                }
            }
            Stage::Failed(e) => {
                col = col
                    .child(Banner::inline(Tone::Failure, olo_kit::tr!("It can’t be worked out"), e.clone()))
                    .child(div().flex_1())
                    .child(button_row().child(Button::new("Close").default(true).on_click(cx.msg(Msg::Close))));
            }
            Stage::Resolved(r) => {
                col = col.child(title(self.plan.title.clone())).child(StringView::new(Self::summary(r)).wrap(true));
                // What dnf wouldn't take, left out so the rest goes ahead.
                if !self.left_out.is_empty() {
                    let names: Vec<&str> = self.left_out.iter().map(|(a, _)| a.as_str()).collect();
                    let why: Vec<&str> = self.left_out.iter().map(|(_, w)| w.as_str()).collect();
                    let said = if names.len() == 1 {
                        olo_kit::tr!("Left out, as dnf wouldn’t take it: {}. ({})", names.join(", "), why.join(" "))
                    } else {
                        olo_kit::tr!("Left out, as dnf wouldn’t take them: {}. ({})", names.join(", "), why.join(" "))
                    };
                    col = col.child(StringView::new(said).dim(true).wrap(true));
                }
                if let Some(a) = &self.plan.arch {
                    if !a.held.is_empty() && self.plan.ops.iter().all(|(op, _)| *op == Op::Upgrade) {
                        col = col.child(
                            StringView::new(olo_kit::words::count(
                                a.held.len() as u64,
                                "1 update is held back. Arch supports updating everything together: a package held back can stop working when what it needs is updated without it.",
                                "{n} updates are held back. Arch supports updating everything together: a package held back can stop working when what it needs is updated without it.",
                            ))
                            .wrap(true),
                        );
                    }
                    if !a.note.is_empty() {
                        col = col.child(StringView::new(a.note.clone()).wrap(true));
                    }
                    if !a.news.is_empty() {
                        let mut news =
                            div().flex().flex_col().gap(px(m::TIGHT)).child(StringView::new("Read Arch’s news first: it says when an update needs something done by hand.").bold(true).wrap(true));
                        for (title, url) in &a.news {
                            news = news.child(crate::updates::link(title.clone(), url.clone()));
                        }
                        col = col.child(news);
                    }
                }
                if !r.problems.is_empty() {
                    let color = if r.ok() { p.panel_text } else { p.failure };
                    col = col.child(StringView::new(r.problems.join("\n")).wrap(true).color(style::c(color)));
                }
                let items = self.items_list(cx);
                col = col.child(div().flex_1().min_h_0().child(items));
                if !may {
                    col = col.child(StringView::new(dnf::why_not()).dim(true).wrap(true));
                }
                let can = may && r.ok() && !self.rows.is_empty();
                let mut buttons = button_row().child(Button::new("Cancel").on_click(cx.msg(Msg::Close)));
                if self.plan.arch.is_some() || crate::debian::active() {
                    let label = if self.plan.ops.iter().any(|(op, _)| *op == Op::Remove) { "Remove Now" } else { "Install Now" };
                    buttons = buttons.child(Button::new(label).id("install-now").default(can).enabled(can).on_click(cx.msg(Msg::Go(false))));
                } else if self.plan.offline_only {
                    buttons = buttons.child(Button::new("Download, Then Restart to Install").id("install-at-restart").default(can).enabled(can).on_click(cx.msg(Msg::Go(true))));
                } else {
                    buttons = buttons
                        .child(Button::new("Install When Restarting").id("install-at-restart").enabled(can).on_click(cx.msg(Msg::Go(true))))
                        .child(Button::new("Install Now").id("install-now").default(can).enabled(can).on_click(cx.msg(Msg::Go(false))));
                }
                col = col.child(buttons);
            }
            Stage::Running(run) => {
                col = col.child(title(self.plan.title.clone())).child(StringView::new(run.now.clone()).cut(true)).child(StatusBar::new(run.fraction).bar_height(12.0));
                // A question asked as it runs: a repository's key (dnf), or
                // pacman's.
                if let Some(k) = &run.key {
                    let who = if k.user_ids.is_empty() { k.key_id.clone() } else { k.user_ids.join(", ") };
                    let detail =
                        format!("To install its packages, the key that signs them has to be trusted:\n{who}\nFingerprint: {}\nFrom: {}\nMade on {}", k.fingerprint, k.url, words::date(k.created));
                    let choices = vec![("Don’t Trust".to_owned(), Msg::Trust(false)), ("Trust".to_owned(), Msg::Trust(true))];
                    col = col.child(Self::question(cx, "Trust this repository’s key?".into(), detail, choices, 1));
                } else if let Some(a) = &self.asked {
                    col = col.child(self.pacman_question(cx, a));
                }
                if !self.asked.as_ref().is_some_and(|a| a.providers) {
                    let mut log = div().w_full().flex().flex_col().p(px(m::TIGHT));
                    for l in &run.log {
                        log = log.child(StringView::new(l.clone()).small(true).cut(true));
                    }
                    col = col.child(div().flex_1().min_h_0().child(crate::well(cx, p.document_background, ScrollView::new(&self.log_scroll).border(false).background(p.document_background).child(log))));
                }
                if run.stoppable {
                    let stop = Button::new(if run.stopping { "Stopping…" } else { "Stop" }).id("stop").enabled(!run.installing && !run.stopping).on_click(cx.msg(Msg::Stop));
                    let note = if run.installing { "Installing: this can’t be stopped now." } else { "" };
                    col = col.child(div().flex().items_center().gap(px(m::SPACING)).child(div().flex_1().child(StringView::new(note).dim(true).small(true))).child(stop));
                } else {
                    col = col.child(StringView::new("Once begun, an update on Arch can’t be stopped.").wrap(true).dim(true).small(true));
                }
            }
            Stage::Done(r) => {
                col = col.child(match r {
                    Ok(said) => Banner::new(Tone::Success, if said.contains("downloaded") { "Ready for the restart" } else { "Done" }, said.clone()),
                    Err(e) => Banner::inline(Tone::Failure, olo_kit::tr!("It didn’t finish"), e.clone()),
                });
                if r.is_ok() && self.restart {
                    col = col.child(StringView::new("Some of what changed takes effect only once the computer starts again.").wrap(true));
                }
                if r.is_ok() && !self.services.is_empty() {
                    col = col.child(
                        StringView::new(olo_kit::tr!("These services still run libraries the update replaced: {}. Restart them from Maintenance, or restart the computer.", self.services.join(", ")))
                            .wrap(true),
                    );
                }
                // What it was, still there to read.
                let items = self.items_list(cx);
                col = col.child(div().flex_1().min_h_0().child(items));
                let mut buttons = button_row().child(Button::new("Close").default(!(self.restart && r.is_ok())).on_click(cx.msg(Msg::Close)));
                if self.restart && r.is_ok() {
                    buttons = buttons.child(Button::new("Restart Now").id("restart").default(true).on_click(cx.msg(Msg::Restart)));
                }
                col = col.child(buttons);
            }
        }
        col.into_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[ignore = "live: rendering, headless windows"]
    #[test]
    fn review_shows_the_whole_size_and_the_reason() {
        let mut lint = olo_kit::lint::Lint::new();
        for arch in [false, true] {
            let window = WindowOptions::new("OS Updates", REVIEW_WIDTH, 560.0);
            let trees = lint.trees(&window, move |cx: &mut Cx<Review>| {
                let plan = Plan {
                    title: "Update garden".into(),
                    ops: vec![(Op::Upgrade, vec!["garden".into()])],
                    release: None,
                    offline_only: false,
                    comment: String::new(),
                    arch: arch.then(ArchPlan::default),
                };
                let mut review = Review::waiting(plan, cx.messenger().map(|_| Msg::Close), None);
                let mut items = vec![dnf::Item { action: "Upgrade".into(), reason: "User".into(), ..Default::default() }; 33];
                items[0].package.download_size = 121_200_000;
                // A removal beyond the first 32 rows can need more digits than any download.
                items[32].action = "Remove".into();
                items[32].package.install_size = 1_234_500_000_000;
                let resolved = Resolved { items, ..Default::default() };
                review.set_items(&resolved);
                review.stage = Stage::Resolved(resolved);
                review
            });
            let check = |title: &str, text: String| {
                let header = trees[0].1.iter().find(|n| n.role == "ColumnHeader" && n.name.as_deref() == Some(title)).expect("missing column");
                let room = px(header.width - 2.0 * m::CELL_INSET);
                let font = style::ui_font(olo_kit::FontWeight::NORMAL);
                let shown = style::fit_with(&olo_kit::thread_text_system(), text.clone().into(), style::PLAIN_SIZE, &font, room);
                assert_eq!(shown.as_ref(), text, "{title} has {room:?} for text");
            };
            check(olo_kit::tr!("Size"), dnf::size_words(121_200_000));
            check(olo_kit::tr!("Size"), dnf::size_words(1_234_500_000_000));
            check(olo_kit::tr!("Why"), olo_kit::tr!("Chosen").to_owned());
        }
    }

    #[ignore = "live: rendering, headless windows"]
    #[test]
    fn ui_lint_choosing_a_provider() {
        let mut lint = olo_kit::lint::Lint::new();
        for width in [780.0, 407.0] {
            let window = WindowOptions::new("OS Updates", width, 440.0);
            let found = lint.window(&window, |cx: &mut Cx<Review>| {
                let plan = Plan {
                    title: "Update garden".into(),
                    ops: vec![(Op::Upgrade, vec!["garden".into()])],
                    release: None,
                    offline_only: false,
                    comment: String::new(),
                    arch: Some(ArchPlan::default()),
                };
                let mut review = Review::waiting(plan, cx.messenger().map(|_| Msg::Close), None);
                let choices = (1..=40).map(|i| format!("garden-colour-library-provider-{i:02}-with-the-full-set-of-colours")).collect();
                review.message(Msg::Asked(Asked::of(Question::Provider { needed: "colour-library".into(), choices })), cx);
                review
            });
            olo_kit::lint::assert_clean("Choose a package", &found);
        }
    }

    /// dnf refusing one argument (a whole transaction empty, as \"Update
    /// 517 packages\" was): resolved again without it, and it's said.
    #[test]
    fn what_dnf_refuses_is_left_out_and_the_rest_goes_ahead() {
        let plan = Plan {
            title: "Update 3 packages".into(),
            ops: vec![(Op::Upgrade, vec!["a".into(), "b.x86_64".into(), "c".into()])],
            release: None,
            offline_only: false,
            comment: String::new(),
            arch: None,
        };
        let once = |p: &Plan| -> Result<((), Resolved), String> {
            let specs = &p.ops[0].1;
            Ok((
                (),
                if specs.iter().any(|s| s == "b.x86_64") {
                    Resolved { items: Vec::new(), result: 2, problems: vec!["Packages for argument 'b.x86_64' available, but installed for a different architecture.".into()] }
                } else {
                    Resolved { items: Vec::new(), result: 0, problems: Vec::new() }
                },
            ))
        };
        let ((), r, left) = resolve_leaving_out(&plan, once).unwrap();
        assert!(r.ok());
        assert_eq!(left.iter().map(|(a, _)| a.as_str()).collect::<Vec<_>>(), ["b.x86_64"]);
        // Everything refused: nothing left to leave out from, said as dnf said it.
        let all = Plan { ops: vec![(Op::Upgrade, vec!["b.x86_64".into()])], ..plan.clone() };
        let ((), r, left) = resolve_leaving_out(&all, once).unwrap();
        assert!(!r.ok() && left.is_empty());
    }
}
