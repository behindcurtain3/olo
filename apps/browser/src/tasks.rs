//! One inspector per profile. A selection follows a tab through refreshes.
//! Ending a tab asks the owning window to close that page, so a process
//! shared with another tab stays alive.

use crate::{
    AppEvent, Profile, app,
    memory::{MIB, Process, Usage},
    next_id,
    tabs::Life,
    watchdog::Entry,
};
use olo_browser_engine::Action;
use olo_kit::{
    Cx, Element, ParentElement as _, Styled as _, TimerId, View, WindowOptions, div, metrics as m, px, style, theme,
    widgets::{Button, Column, ColumnListView, ListModel, StringView, heading, open_alert},
    words::tr,
};
use std::{
    collections::BTreeSet,
    sync::{Arc, Weak},
    time::Duration,
};

#[derive(Clone, Copy)]
pub enum Task {
    Show,
    Sleep,
    End,
}

pub enum Message {
    Refresh,
    Measured(Usage, Vec<Entry>),
    Act(Task),
}

pub struct Manager {
    owner: Weak<Profile>,
    pages: ListModel,
    services: ListModel,
    tasks: Vec<Entry>,
    processes: Vec<u32>,
    usage: Option<Usage>,
    visible: bool,
    running: bool,
    timer: Option<TimerId>,
    details: bool,
}

fn amount(bytes: u64) -> String {
    if bytes > 0 && bytes < MIB {
        return tr("Under 1 MiB").to_owned();
    }
    format!("{} MiB", (bytes + MIB / 2) / MIB)
}

fn reason(entry: &Entry) -> String {
    if entry.waiting {
        return tr("Waiting for the page").into();
    }
    if entry.life == Life::Discarded {
        return tr("Reload on selection").into();
    }
    if !entry.resident {
        return tr("No renderer").into();
    }
    if let Some(reason) = entry.blocked {
        return reason.into();
    }
    let Some(since) = entry.hidden else { return tr("Visible").into() };
    let seconds = since.elapsed().as_secs();
    if seconds < 60 { olo_kit::tr!("Hidden for {} s", seconds) } else { olo_kit::tr!("Hidden for {} min", seconds / 60) }
}

fn service(p: &Process) -> &str {
    match p.name.as_str() {
        "olo-browser" => tr("Browser"),
        "olo-browser-eng" => tr("Engine adapter"),
        "ladybird-render" => "WebContent",
        "ladybird-hub" => "Hub",
        "ladybird-gpu" => tr("Compositor"),
        "ladybird-net" => "RequestServer",
        "ladybird-video" => tr("Video decoder"),
        "ladybird-image" => tr("Image decoder"),
        "ladybird-audio" => tr("Audio"),
        "ladybird-media" => tr("Media"),
        "ladybird-camera" => tr("Camera"),
        "ladybird-webrtc" => "WebRTC",
        _ => &p.name,
    }
}

fn summary(name: &'static str, value: String) -> Element {
    div().flex().flex_col().flex_1().min_w_0().child(StringView::new(name).dim(true).cut(true)).child(StringView::new(value).bold(true).size(16.).cut(true))
}

impl Manager {
    pub fn options() -> WindowOptions {
        WindowOptions::new(tr("Browser Task Manager"), 980., 672.).min_size(318., 176.).keep_size("browser-tasks")
    }

    pub fn new(owner: &Arc<Profile>, cx: &mut Cx<Self>) -> Self {
        olo_kit::agent::protect(cx, owner.private);
        let inspector = Self {
            owner: Arc::downgrade(owner),
            pages: ListModel::new(false),
            services: ListModel::new(false),
            tasks: Vec::new(),
            processes: Vec::new(),
            usage: None,
            visible: cx.is_window_shown(),
            running: false,
            timer: None,
            details: false,
        };
        cx.send(Message::Refresh);
        inspector
    }

    fn refresh(&mut self, cx: &mut Cx<Self>) {
        if self.running || !self.visible {
            return;
        }
        let Some(owner) = self.owner.upgrade() else { return cx.close_window() };
        self.running = true;
        let _ = owner.send(None, 0, next_id(), Action::Processes);
        let number = owner.number;
        let watch = owner.watch.clone();
        cx.work(move || watch.inspect(number), |(usage, entries)| Message::Measured(usage, entries));
    }

    fn chosen(&self) -> Option<&Entry> {
        self.tasks.get(self.pages.selected_row()?)
    }

    fn act(&self, task: Task, cx: &mut Cx<Self>) {
        let Some(entry) = self.chosen() else { return };
        let id = entry.id;
        let document = entry.document;
        if matches!(task, Task::End) {
            let text = olo_kit::tr!("Close “{}”? Any work you haven’t saved may be lost. Other tabs that share its process will stay open.", entry.name);
            let alert = open_alert(cx, "End Tab", "warning", &text, &["Cancel", "End Tab"], move |choice, _| {
                if *choice == Some(1) {
                    app(AppEvent::Task(id, document, Task::End));
                }
            });
            if self.owner.upgrade().is_none_or(|owner| owner.private || !owner.agent)
                && let Some(alert) = alert
            {
                alert.with(cx, |window| olo_kit::agent::protect(window, true));
            }
        } else {
            app(AppEvent::Task(id, document, task));
        }
    }

    fn shared(&self, task: &Entry) -> bool {
        self.tasks.iter().any(|other| other.id != task.id && !other.pids.is_disjoint(&task.pids))
    }

    fn process_list(&self, width: f32, cx: &mut Cx<Self>) -> ColumnListView<Self> {
        let full = width >= 670.;
        let medium = width >= 430.;
        let mut columns =
            vec![Column::new("Service", (width - 198. - if medium { 87. } else { 0. } - if full { 215. } else { 0. }).max(110.)), Column::new("PID", 82.).right(), Column::new("RSS", 94.).right()];
        if medium {
            columns.push(Column::new("PSS", 87.).right());
        }
        if full {
            columns.push(Column::new("Parent", 74.).right());
            columns.push(Column::new("Handles", 70.).right());
            columns.push(Column::new("CPU (s)", 71.).right());
        }
        ColumnListView::new(cx, "browser-processes", &self.services, columns, self.processes.len(), |v: &Self, cell, g| {
            let Some(p) = v.processes.get(cell.row).and_then(|pid| v.usage.as_ref()?.processes.get(pid)) else { return };
            let text = match cell.column {
                0 => service(p).to_owned(),
                1 => p.pid.to_string(),
                2 => amount(p.rss),
                3 => p.pss.map_or_else(|| tr("Unknown").to_owned(), amount),
                4 => p.parent.to_string(),
                5 => p.handles.map_or_else(|| tr("Unknown").to_owned(), |n| n.to_string()),
                _ => format!("{:.2}", p.ticks as f64 / rustix::param::clock_ticks_per_second() as f64),
            };
            cell.text(g, text);
        })
    }

    fn page_list(&self, width: f32, cx: &mut Cx<Self>) -> ColumnListView<Self> {
        let full = width >= 740.;
        let medium = width >= 530.;
        let rss = width >= 365.;
        let mut columns = vec![Column::new("Tab", (width - 142. - if rss { 108. } else { 0. } - if medium { 170. } else { 0. } - if full { 160. } else { 0. }).max(96.)), Column::new("State", 120.)];
        if medium {
            columns.push(Column::new("Reason", 170.));
        }
        if full {
            columns.push(Column::new("Processes", 160.));
        }
        if rss {
            columns.push(Column::new("RSS", 108.).right());
        }
        ColumnListView::new(cx, "browser-pages", &self.pages, columns, self.tasks.len(), move |v: &Self, cell, g| {
            let Some(task) = v.tasks.get(cell.row) else { return };
            let text = match cell.column {
                0 => task.name.clone(),
                1 => task.life.label().to_owned(),
                2 if medium => reason(task),
                3 if full => task.pids.iter().map(u32::to_string).collect::<Vec<_>>().join(", "),
                _ if v.shared(task) => tr("Shared").to_owned(),
                _ if !task.resident => amount(0),
                _ => {
                    let rss: Option<u64> = task.pids.iter().map(|pid| Some(v.usage.as_ref()?.processes.get(pid)?.rss)).sum();
                    rss.filter(|_| !task.pids.is_empty()).map_or_else(|| tr("Unknown").into(), amount)
                }
            };
            cell.text(g, text);
        })
        .on_select(cx.listener(|_: &mut Self, _: &(), cx| cx.invalidate()))
        .on_open(cx.listener(|v: &mut Self, _: &usize, cx| v.act(Task::Show, cx)))
    }

    fn controls(&self, width: f32, cx: &mut Cx<Self>) -> Element {
        let chosen = self.chosen();
        let sleep = chosen.is_some_and(|e| e.resident && e.blocked.is_none() && !e.waiting && !matches!(e.life, Life::Sleeping | Life::Discarded));
        let status = chosen.map(|e| if sleep { tr("Selecting the tab will wake it.").into() } else { reason(e) }).unwrap_or_default();
        let mut row = div().flex().items_center().gap(px(m::TIGHT));
        if width >= 520. {
            row = row.child(div().flex_1().min_w_0().child(StringView::new(status).cut(true)));
        } else {
            row = row.child(div().flex_1());
        }
        row.child(Button::new("Sleep Tab").enabled(sleep).on_click(cx.msg_with(|_| Message::Act(Task::Sleep))))
            .child(Button::new("End Tab…").enabled(chosen.is_some()).on_click(cx.msg_with(|_| Message::Act(Task::End))))
    }
}

impl View for Manager {
    type Message = Message;

    fn message(&mut self, msg: Message, cx: &mut Cx<Self>) {
        match msg {
            Message::Refresh => self.refresh(cx),
            Message::Act(task) => self.act(task, cx),
            Message::Measured(usage, tasks) => {
                self.running = false;
                if !self.visible {
                    return;
                }
                if tasks.is_empty() {
                    cx.close_window();
                    return;
                }
                let selected = self.chosen().map(|t| t.id);
                let at = selected.and_then(|id| tasks.iter().position(|t| t.id == id)).unwrap_or_default();
                let old_pid = self.services.selected_row().and_then(|i| self.processes.get(i)).and_then(|pid| self.usage.as_ref()?.processes.get(pid)).map(|p| (p.pid, p.born));
                self.processes = usage.processes.keys().copied().collect();
                self.processes.sort_by_key(|pid| (service(&usage.processes[pid]), *pid));
                let process = old_pid.and_then(|pair| self.processes.iter().position(|pid| (*pid, usage.processes[pid].born) == pair));
                self.usage = Some(usage);
                self.tasks = tasks;
                for (list, index) in [(&self.pages, Some(at)), (&self.services, process)] {
                    let mut state = list.state_mut();
                    state.selected = index.into_iter().collect::<BTreeSet<_>>();
                    state.cursor = index;
                }
                self.timer = Some(cx.after_do(Duration::from_secs(2), |v, cx| {
                    v.timer = None;
                    v.refresh(cx);
                }));
                cx.invalidate();
            }
        }
    }

    fn command(&mut self, command: &str, cx: &mut Cx<Self>) -> bool {
        match command {
            "tasks-switch" => {
                self.details = !self.details;
                cx.invalidate();
            }
            "sleep-tab" => self.act(Task::Sleep, cx),
            "end-tab" => self.act(Task::End, cx),
            "close" => cx.close_window(),
            _ => return false,
        }
        true
    }

    fn window_shown(&mut self, shown: bool, cx: &mut Cx<Self>) {
        self.visible = shown;
        if let Some(timer) = self.timer.take() {
            cx.cancel(timer);
        }
        self.refresh(cx);
    }

    fn body(&mut self, cx: &mut Cx<Self>) -> Element {
        let title = tr("Browser Task Manager");
        if cx.window_title().as_str() != title {
            cx.set_window_title(title.to_owned());
        }
        let width = f32::from(cx.viewport_size().width) - 2. * m::WINDOW_INSET;
        let height = f32::from(cx.viewport_size().height);
        let tight = height < 430.;
        let both = !tight && height >= 500.;
        let pages = both || !self.details;
        let mut body = div().flex().flex_col().size_full().p(px(m::WINDOW_INSET)).gap(px(if tight { m::TIGHT } else { m::SPACING }));
        let mut header =
            div().flex().items_center().gap(px(m::SPACING)).child(div().flex_1().min_w_0().child(heading(if pages { tr("Tabs and memory") } else { tr("Browser and services") }).cut(true)));
        if !both {
            header = header.child(Button::new(if pages { tr("Processes") } else { tr("Pages") }).on_click(cx.listener(|v, _, cx| {
                v.details = !v.details;
                cx.invalidate();
            })));
        }
        if let Some(usage) = &self.usage {
            let value = usage.pss().map_or_else(|| tr("PSS unavailable").into(), |n| format!("{} PSS", amount(n)));
            if height < 285. {
                if width > 470. {
                    header = header.child(StringView::new(value).bold(true));
                }
                body = body.child(header);
            } else {
                let cost = usage.cost();
                let percent = cost.saturating_mul(100) / usage.limit.max(1);
                let pressure = if percent >= 85 {
                    tr("High")
                } else if percent >= 70 {
                    tr("Elevated")
                } else {
                    tr("Normal")
                };
                let mut metrics = div().flex().gap(px(m::SPACING)).child(summary(tr("Whole browser"), value)).child(summary(tr("Memory limit"), amount(usage.limit)));
                if width > 620. {
                    metrics = metrics.child(summary(tr("Memory pressure"), pressure.into()));
                }
                if width > 770. {
                    metrics = metrics.child(summary(tr("Content peak"), usage.peak.map_or_else(|| tr("No cgroup").to_owned(), amount)));
                    let label = match (usage.charged.is_some(), usage.psi) {
                        (true, true) => "cgroup v2 · PSI",
                        (false, true) => "PSS · PSI",
                        (true, false) => "cgroup v2",
                        (false, false) => "PSS",
                    };
                    header = header.child(StringView::new(label).dim(true));
                }
                body = body.child(header).child(metrics);
            }
        } else {
            return body.child(header).child(StringView::new("Reading memory use…"));
        }
        if pages {
            if !tight {
                let mut row = div().flex().items_center().child(heading("Pages"));
                if width > 550. {
                    row = row.gap(px(m::SPACING)).child(div().min_w_0().flex_1().child(StringView::new("RSS counts shared pages in every process.").dim(true).cut(true)));
                }
                body = body.child(row);
            }
            body = body.child(div().min_h_0().flex_1().child(self.page_list(width, cx))).child(self.controls(width, cx));
        }
        if both {
            body = body.child(div().h(px(1.)).bg(style::c(theme::palette().control_border)).child(div())).child(heading("Browser and services"));
        }
        if both || self.details {
            body = body.child(div().min_h_0().flex_1().child(self.process_list(width, cx)));
        }
        body
    }
}
