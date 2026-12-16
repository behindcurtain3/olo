//! Switch projects without leaving Project mode. A row keeps the host
//! and project it showed even if a listing changes during the click.
use super::*;
use crate::helm::{Key, Link};
use olo_kit::{
    search::{SearchEvent, SearchField},
    words::tr,
};

#[derive(Clone, PartialEq, Eq)]
enum Choice {
    Host(String),
    Local(String, String),
    Project(Key),
}

struct Entry {
    pick: Choice,
    name: String,
    detail: String,
}

pub(super) struct Picker {
    pub search: Child<SearchField>,
    pub open: bool,
    anchor: f32,
    list: ListModel,
    keys: Vec<Choice>,
    query: String,
}

impl Picker {
    pub fn new(cx: &mut Cx<ArmadaApp>) -> Self {
        let search = olo_kit::search::search_field(cx, "Find a project or host…");
        cx.subscribe(&search, |app, ev: &SearchEvent, cx| {
            if !app.picker.open {
                return;
            }
            match ev {
                SearchEvent::Changed => cx.invalidate(),
                SearchEvent::Entered => app.pick_current(cx),
            }
        });
        Self { search, open: false, anchor: 0., list: ListModel::new(false), keys: vec![], query: String::new() }
    }
}

impl ArmadaApp {
    fn choices(&self, query: &str) -> Vec<Entry> {
        let hit = |s: &str| s.to_lowercase().contains(query);
        let mut rows = Vec::new();
        for host in &self.config.hosts {
            let name = host.shown_label();
            let all = hit(&name);
            let here = self.connected_host_id.as_ref() == Some(&host.id);
            let mut members = Vec::new();
            let book = self.connections.helm(&host.id).map(|(book, _)| book).filter(|book| book.live);
            if here {
                for tree in self.shown_projects() {
                    let title = projects::name(tree);
                    if all || hit(title) {
                        let running = projects::running(tree, book.and_then(|b| b.projects.iter().find(|p| p.tree == tree.tree_id)).map(|p| p.requests.len()));
                        let detail = if Some(&tree.tree_id) == self.active_tree.as_ref() {
                            tr("Current").to_owned()
                        } else {
                            running.status.map(|(s, _)| s.to_string()).unwrap_or_else(|| running.prefix.to_string())
                        };
                        members.push(Entry { pick: Choice::Local(host.id.clone(), tree.tree_id.clone()), name: title.to_owned(), detail });
                    }
                }
            } else if let Some(book) = book {
                for project in &book.projects {
                    if all || hit(&project.name) {
                        let key = Key { host: host.id.clone(), tree: project.tree.clone(), link: Link::Project(project.lead.as_ref().map(|l| l.id.clone())) };
                        members.push(Entry { pick: Choice::Project(key), name: project.name.clone(), detail: projects::requests(project.requests.len()).unwrap_or_default() });
                    }
                }
            }
            if all || !members.is_empty() {
                rows.push(Entry { pick: Choice::Host(host.id.clone()), name, detail: if self.connections.route(&host.id).is_some() { String::new() } else { tr("Disconnected").to_owned() } });
                rows.extend(members);
            }
        }
        rows
    }

    // Return can follow the last character before the window draws the new results.
    fn sync_picker(&mut self, cx: &mut Cx<Self>) -> Vec<Entry> {
        let query = self.picker.search.read(cx).text(cx).to_lowercase();
        if self.picker.query != query {
            self.picker.keys.clear();
            self.picker.query = query;
        }
        let entries = self.choices(&self.picker.query);
        let model = &self.picker.list;
        if !entries.iter().map(|e| &e.pick).eq(&self.picker.keys) {
            let old = model.state().single().and_then(|i| self.picker.keys.get(i));
            let next = old.and_then(|k| entries.iter().position(|e| &e.pick == k)).or_else(|| entries.iter().position(|e| !matches!(e.pick, Choice::Host(_)))).unwrap_or(0);
            self.picker.keys = entries.iter().map(|e| e.pick.clone()).collect();
            if !entries.is_empty() {
                model.state_mut().select(next);
                model.reveal(cx, next);
            }
        }
        entries
    }

    fn pick_current(&mut self, cx: &mut Cx<Self>) {
        self.sync_picker(cx);
        let pick = self.picker.list.state().single().and_then(|i| self.picker.keys.get(i)).cloned();
        if let Some(pick) = pick {
            self.pick_project(pick, cx);
        }
    }

    fn pick_project(&mut self, pick: Choice, cx: &mut Cx<Self>) {
        if !self.picker.open || !self.picker.keys.contains(&pick) {
            return;
        }
        self.close_picker(cx);
        match pick {
            Choice::Project(key) => self.jump_from_helm(key, cx),
            Choice::Host(id) => self.show_host(id, false, cx),
            Choice::Local(host, id) => {
                if self.connected_host_id.as_ref() != Some(&host) {
                    return;
                }
                if self.settings_unread.is_none()
                    && let Some((book, _)) = self.connections.helm(&host)
                    && let Some(p) = book.projects.iter().find(|p| book.live && p.tree == id)
                {
                    let key = Key { host, tree: id, link: Link::Project(p.lead.as_ref().map(|l| l.id.clone())) };
                    return self.jump_from_helm(key, cx);
                }
                let i = self.shown_projects().position(|p| p.tree_id == id);
                if let Some(i) = i {
                    self.message(Msg::SelectTree(i), cx);
                    self.side_pane.show_rest();
                }
            }
        }
    }

    fn show_host(&mut self, id: String, new: bool, cx: &mut Cx<Self>) {
        if !self.config.hosts.iter().any(|h| h.id == id) {
            return;
        }
        self.navigation.cancel_visit();
        self.note_place(cx, true);
        if self.helm.active {
            self.navigation.leaving_mode(true);
            self.helm.deck.hide(cx);
            self.helm.active = false;
        }
        if let Some(i) = self.config.hosts.iter().position(|h| h.id == id) {
            self.message(Msg::SelectHost(i), cx);
        }
        self.side_pane.show_rest();
        if new {
            if self.conn.is_some() && self.connected_host_id.as_ref() == Some(&id) {
                self.message(Msg::OpenNewProject, cx);
            } else {
                self.new_project_host = Some(id);
            }
        }
        cx.invalidate();
    }

    pub(super) fn new_project_here(&mut self, cx: &mut Cx<Self>) {
        self.close_picker(cx);
        if let Some(host) = self.helm.scoped_host().or(self.config.active_host_id.as_ref()).cloned() {
            self.show_host(host, true, cx);
        } else {
            self.message(Msg::OpenManageHosts, cx);
        }
    }

    pub(super) fn close_picker(&mut self, cx: &mut Cx<Self>) {
        if std::mem::take(&mut self.picker.open) {
            self.picker.keys.clear();
            self.navigation.fallback.focus(cx);
            cx.invalidate();
        }
    }

    pub(super) fn picker_key(&mut self, k: &olo_kit::Keystroke, cx: &mut Cx<Self>) -> bool {
        if !self.picker.open || k.is_ime_in_progress() {
            return false;
        }
        match k.key.as_str() {
            "escape" => self.close_picker(cx),
            "up" | "down" => {
                self.sync_picker(cx);
                let list = &self.picker.list;
                if !self.picker.keys.is_empty() {
                    let was = list.state().single().unwrap_or_default();
                    let i = if k.key == "up" { was.saturating_sub(1) } else { (was + 1).min(self.picker.keys.len() - 1) };
                    list.state_mut().select(i);
                    list.reveal(cx, i);
                    cx.invalidate();
                }
            }
            "enter" if self.picker.search.read(cx).is_focused(cx) || self.picker.list.is_focused(cx) => self.pick_current(cx),
            _ => return false,
        }
        cx.stop_propagation();
        true
    }

    pub(super) fn project_bar(&self, w: f32, cx: &Cx<Self>) -> Element {
        let id = self.config.active_host_id.as_deref();
        let name = self.config.hosts.iter().find(|h| Some(h.id.as_str()) == id).map(|h| h.shown_label()).unwrap_or_default();
        let project = self.shown_project().map(projects::name).map(str::to_owned).or_else(|| self.last_project_label()).unwrap_or_else(|| tr("No Project").to_owned());
        let value = if name.is_empty() { project.clone() } else { olo_kit::tr!("{} on {}", project, name) };
        let mut tip = self.shown_project().map(|p| format!("{value}\n{}", projects::tip(p, self.host_home_ref()))).unwrap_or_else(|| value.clone());
        // Needs You already shows all requests when a live summary is available.
        let counted = id.and_then(|id| self.connections.helm(id)).is_some_and(|(b, _)| b.live);
        let pending = if counted { None } else { projects::others_need(self.shown_projects(), self.active_tree.as_deref()) }.map(|(count, words)| {
            tip.push('\n');
            tip.push_str(&words);
            (count, words)
        });
        let online = id.is_some_and(|id| self.connections.route(id).is_some());
        let paired = w < 140.;
        let caption = if paired && !name.is_empty() { format!("{project} · {name}") } else { value.clone() };
        let picker = olo_kit::widgets::control("project-picker", w, m::CONTROL_HEIGHT, move |g, b, s| {
            let p = theme::palette();
            if s.focused || s.hovered || s.pressed {
                style::fill_rect(g, b, style::c(style::selection_ground(&p, p.panel_background, false)));
            }
            let y = b.center().y;
            let x = b.left() + px(m::TIGHT);
            g.paint_quad(fill(style::snap_centred(g, point(x, y), 7., 7.), if online { style::c(p.success) } else { style::secondary_text(&p) }).corner_radii(px(4.)));
            let ink = style::c(p.panel_text);
            let mut right = b.right() - px(16.);
            if let Some((n, words)) = &pending {
                right -= px(style::count_width(n, 15., 10.));
                let caps = style::baseline_at(g, y, style::PLAIN_SIZE) - px(style::PLAIN_SIZE * style::CAP_HEIGHT / 2.);
                let bounds = style::count(g, right, caps, n, 15., 10., style::c(WARNING_AMBER), style::ink_on(WARNING_AMBER), (b.top(), b.bottom()));
                g.agent(olo_kit::agent::Node { role: "Status", name: Some(words.clone().into()), value: Some(n.clone().into()), bounds, enabled: true, ..Default::default() });
                right -= px(m::TIGHT);
            }
            let left = b.left() + px(if paired { 14. } else { shell::LABEL_X - m::SPACING });
            let size = if paired { style::SMALL_SIZE } else { style::PLAIN_SIZE };
            let r = style::label_fit_middle(g, left, y, style::Align::Left, caption.clone(), size, style::ui_font(FontWeight::BOLD), ink, (right - left).max(px(0.)));
            g.agent(olo_kit::agent::Node { role: "Label", name: Some(project.clone().into()), bounds: r, enabled: true, ..Default::default() });
            style::latch(g, style::snap_centred(g, point(b.right() - px(7.), y), 9., 9.), true, ink);
        })
        .agent_value("Button", "Switch project", value.clone())
        .tip(tip)
        .focusable()
        .on_click(cx.listener(|app: &mut Self, _, cx| {
            app.picker.anchor = f32::from(cx.listener_bounds().bottom());
            app.picker.open = true;
            // An empty search emits no change on reopen.
            app.picker.list.scroll().set_offset_once_laid_out(cx, point(px(0.), px(0.)));
            app.picker.search.update(cx, |s, cx| {
                s.set_text(String::new(), cx);
                s.focus(cx)
            });
            cx.invalidate();
        }));
        picker.into_element()
    }
    pub(super) fn project_popup(&mut self, cx: &mut Cx<Self>) -> Option<Element> {
        if !self.picker.open {
            return None;
        }
        let entries = Rc::new(self.sync_picker(cx));
        let bar = olo_kit::menu::BAR_HEIGHT + if self.standalone_csd { CSD_BAR_HEIGHT } else { 0. };
        let high = f32::from(cx.viewport_size().height) - bar;

        let width = (f32::from(cx.viewport_size().width) - 2. * m::SPACING).min(328.);
        let room = width - 2. * m::SPACING - 2.;
        let chrome = 2. * m::CONTROL_HEIGHT + 4. * m::TIGHT + 3. * m::SPACING;
        let list_h = olo_kit::widgets::list_height(entries.len().clamp(1, 9), 27., false);
        let title = high >= 265. && self.picker.anchor + list_h + chrome > bar + high;
        let chrome = chrome + if title { m::LABEL_ROW + m::TIGHT } else { 0. };
        let fallback = bar + if high < 320. { m::TIGHT } else { 38. };
        let top = self.picker.anchor.min(bar + high - chrome - list_h).max(fallback);
        let h = list_h.min(high - (top - bar) - chrome);
        let rows = entries.clone();
        let choices = entries.clone();
        let list = ColumnListView::new(cx, "switch-project", &self.picker.list, vec![Column::new("Project", room - olo_kit::widgets::SCROLL_BAR - 4.).no_sort()], entries.len(), move |_, cell, g| {
            let entry = &rows[cell.row];
            let b = cell.bounds;
            let host = matches!(entry.pick, Choice::Host(_));
            let value = style::text_width(entry.detail.clone(), style::PLAIN_SIZE, style::ui_font(FontWeight::NORMAL));
            let indent = if host { 0. } else { 16. };
            cell.bounds.origin.x += px(indent);
            cell.bounds.size.width -= px(indent + m::SPACING) + value;
            let ink = if cell.selected { cell.text_color } else { style::secondary_text(&theme::palette()) };
            cell.text_with(g, entry.name.clone(), style::ui_font(if host { FontWeight::BOLD } else { FontWeight::NORMAL }), cell.text_color);
            if !entry.detail.is_empty() {
                style::label(g, b.right() - px(m::CELL_INSET), b.center().y, style::Align::Right, entry.detail.clone(), style::PLAIN_SIZE, style::ui_font(FontWeight::NORMAL), ink);
                cell.say(entry.detail.clone());
            }
            cell.bounds = b;
        })
        .no_header()
        .row_height(27.)
        .empty_text(tr("No matching projects"))
        .on_press(cx.asks(move |app: &mut Self, &(i, _): &(usize, olo_kit::Point<Pixels>), cx| {
            if let Some(e) = choices.get(i) {
                app.pick_project(e.pick.clone(), cx);
            }
            true
        }))
        .on_open(cx.listener(move |app: &mut Self, i: &usize, cx| {
            if let Some(e) = entries.get(*i) {
                app.pick_project(e.pick.clone(), cx)
            }
        }));
        let p = theme::palette();
        let contents = div()
            .absolute()
            .top(px(top))
            .left(px(m::SPACING))
            .w(px(width))
            .occlude()
            .bg(style::c(p.panel_background))
            .border_1()
            .border_color(style::c(p.panel_text))
            .flex()
            .flex_col()
            .gap(px(m::TIGHT))
            .p(px(m::SPACING))
            .children(title.then(|| StringView::new("Switch project").height(m::LABEL_ROW).bold(true)))
            .child(&self.picker.search)
            .child(div().h(px(h.max(32.))).w_full().child(list))
            .child(div().flex().items_center().justify_between().w_full().child(Button::new("New Project…").small().on_click(cx.listener(|app: &mut Self, _, cx| app.new_project_here(cx)))).child(
                Button::new("Manage Hosts…").small().on_click(cx.listener(|app: &mut Self, _, cx| {
                    app.close_picker(cx);
                    app.message(Msg::OpenManageHosts, cx);
                })),
            ));
        Some(
            div()
                .absolute()
                .inset_0()
                .raised()
                .child(div().absolute().inset_0().occlude().on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|app: &mut Self, _, cx| {
                        app.close_picker(cx);
                        cx.stop_propagation();
                    }),
                ))
                .child(contents)
                .into_element(),
        )
    }
}
