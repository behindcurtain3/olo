//! Picks belong to projects on this device. Back and Forward restore the
//! view and its filters without undoing changes made in Leads.
use super::*;
use olo_kit::{ScrollHandle, widgets::ScrollView, words::tr};
use tiles::Card;

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub(crate) struct Picks {
    #[serde(default)]
    future: Scope,
    #[serde(default)]
    hosts: BTreeMap<String, Scope>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
enum Scope {
    #[default]
    All,
    Only(BTreeSet<String>),
}

impl Picks {
    pub(super) fn includes(&self, key: &Key) -> bool {
        match self.hosts.get(&key.host).unwrap_or(&self.future) {
            Scope::All => true,
            Scope::Only(ids) => ids.contains(&key.tree),
        }
    }

    // Only a live, complete listing can tell a removal from a disconnect.
    pub(super) fn prune(&mut self, host: &str, projects: &[Arc<Project>]) -> bool {
        let Some(Scope::Only(ids)) = self.hosts.get_mut(host) else { return false };
        let old = ids.len();
        let present: HashSet<_> = projects.iter().map(|p| &p.tree).collect();
        ids.retain(|id| present.contains(id));
        old != ids.len()
    }

    fn set(&mut self, host: Option<&String>, all: bool) {
        let scope = if all { Scope::All } else { Scope::Only(BTreeSet::new()) };
        if let Some(host) = host {
            self.hosts.insert(host.clone(), scope);
        } else {
            self.hosts.clear();
            self.future = scope;
        }
    }

    fn toggle(&mut self, host: Option<&String>, cards: &[Card], key: Option<&Key>) {
        let all = cards.iter().all(|c| self.includes(&c.key));
        let Some(key) = key else {
            self.set(host, !all);
            return;
        };
        if !cards.iter().any(|c| c.key == *key) {
            return;
        }
        let keep: Vec<_> = cards.iter().filter(|c| self.includes(&c.key) != (key == &c.key)).collect();
        self.set(host, keep.len() == cards.len());
        if keep.len() != cards.len() {
            for card in keep {
                if let Scope::Only(ids) = self.hosts.entry(card.key.host.clone()).or_insert_with(|| Scope::Only(BTreeSet::new())) {
                    ids.insert(card.key.tree.clone());
                }
            }
        }
    }
}

#[derive(Clone)]
pub(crate) enum Choice {
    Open,
    Close,
    Toggle(Option<Key>),
}

#[derive(Default)]
pub(super) struct Picker {
    open: bool,
    cursor: Option<Key>,
    scroll: ScrollHandle,
    height: f32,
}

const ROW: f32 = 46.;

impl Picker {
    pub(super) fn close(&mut self) {
        self.open = false;
        self.cursor = None;
    }
}

impl ArmadaApp {
    pub(super) fn choose_leads(&mut self, choice: Choice, cx: &mut Cx<Self>) {
        if !self.active_tiles() {
            return;
        }
        match choice {
            Choice::Open if !self.helm.picker.open => {
                self.helm.picker.open = true;
                self.helm.picker.scroll.set_offset_once_laid_out(cx, point(px(0.), px(0.)));
            }
            Choice::Toggle(key) if self.helm.picker.open => {
                let rows = self.helm_rows(olo_armada_proto::now_ms());
                self.config.helm_leads.toggle(self.helm.view.host.as_ref(), &rows.cards, key.as_ref());
                self.helm.picker.cursor = key;
                self.keep_settings(cx);
            }
            _ => self.helm.picker.close(),
        }
        cx.invalidate();
    }

    pub(super) fn leads_key(&mut self, k: &olo_kit::Keystroke, cx: &mut Cx<Self>) -> bool {
        if !self.helm.picker.open || !self.active_tiles() || k.is_ime_in_progress() {
            return false;
        }
        match k.key.as_str() {
            "escape" | "enter" | "tab" => self.choose_leads(Choice::Close, cx),
            "space" => self.choose_leads(Choice::Toggle(self.helm.picker.cursor.clone()), cx),
            "up" | "down" | "home" | "end" => {
                let rows = self.helm_rows(olo_armada_proto::now_ms());
                let picker = &mut self.helm.picker;
                let here = rows.cards.iter().position(|c| Some(&c.key) == picker.cursor.as_ref()).map_or(0, |i| i + 1);
                let next = match k.key.as_str() {
                    "up" => here.saturating_sub(1),
                    "down" => (here + 1).min(rows.cards.len()),
                    "home" => 0,
                    _ => rows.cards.len(),
                };
                picker.cursor = next.checked_sub(1).map(|i| rows.cards[i].key.clone());
                let bottom = next as f32 * ROW;
                let y = (-f32::from(picker.scroll.offset().y)).min(bottom - ROW).max(bottom - picker.height).max(0.);
                picker.scroll.set_offset(cx, point(px(0.), px(-y)));
                cx.invalidate();
            }
            _ => return false,
        }
        cx.stop_propagation();
        true
    }

    pub(super) fn leads_field(&self, cards: &[Card], pane: f32, cx: &mut Cx<Self>) -> Element {
        let n = cards.iter().filter(|c| self.config.helm_leads.includes(&c.key)).count();
        let total = cards.len();
        let text = if n == total && total > 0 { olo_kit::tr!("Leads: All ({})", n) } else { olo_kit::tr!("Leads: {} of {}", n, total) };
        let label = if pane < 560. { tr("Leads").to_owned() } else { text.clone() };
        let w = (f32::from(style::text_width(label.clone(), style::PLAIN_SIZE, style::ui_font(FontWeight::NORMAL))) + 42.)
            .ceil()
            .clamp(if pane < 560. { 98. } else { 150. }, if pane < 560. { 115. } else { 205. });
        Button::new(label).id("helm-leads").menu().min_width(w).max_width(w).tip(text).pushed(self.helm.picker.open).on_click(cx.msg(Msg::Helm(Message::Leads(Choice::Open)))).into_element()
    }

    pub(super) fn leads_popup(&mut self, cards: &[Card], top: f32, cx: &mut Cx<Self>) -> Option<Element> {
        let picker = &mut self.helm.picker;
        if !picker.open {
            return None;
        }
        let width = (f32::from(cx.viewport_size().width) - 2. * m::SPACING).min(344.);
        let height = f32::from(cx.viewport_size().height) - top - m::SPACING;
        let footer = height >= 155.;
        picker.height = (height - 52. - if footer { 30. } else { 0. }).min(ROW * cards.len() as f32).max(0.);
        let picks = &self.config.helm_leads;
        let n = cards.iter().filter(|c| picks.includes(&c.key)).count();
        let total = cards.len();
        let hidden = cards.iter().filter(|c| c.filtered && picks.includes(&c.key)).count();
        let p = theme::palette();
        let row = |key: Option<Key>, title: String, checked, mixed, h, content: Element| {
            let on = picker.cursor == key;
            let msg = Msg::Helm(Message::Leads(Choice::Toggle(key.clone())));
            let mark = CheckBox::new(title, checked).mark_only().mixed(mixed).id(format!("lead-{}", style::key(&key))).enabled(total > 0).on_toggle(cx.msg(msg.clone()));
            let mut line = div()
                .flex()
                .items_center()
                .w_full()
                .flex_shrink_0()
                .h(px(h))
                .pl(px(m::SPACING))
                .child(mark)
                .child(div().flex_1().min_w_0().h_full().flex().items_center().px(px(m::SPACING)).on_click(cx.msg(msg)).child(content));
            if on {
                line = line.bg(style::c(style::selection_ground(&p, p.panel_background, true)));
            }
            line
        };
        let all = row(
            None,
            tr("All").to_owned(),
            n == total && n > 0,
            n != 0 && n < total,
            32.,
            div()
                .flex()
                .items_center()
                .w_full()
                .child(StringView::new("All").bold(true))
                .child(div().flex_1())
                .child(StringView::new(olo_kit::tr!("{} of {} selected", n, total)).dim(true).small(true))
                .into_element(),
        );
        let mut list = div().flex().flex_col().w_full().flex_shrink_0();
        for card in cards {
            let key = &card.key;
            let project = &card.project;
            let who = project.lead.as_ref().map_or_else(|| card.host.clone(), |l| format!("{} · {}", card.host, l.handle));
            let full = format!("{} · {who} · {}", project.name, card.status);
            let mark = match project.lead.as_ref().map(|l| l.state) {
                Some(olo_armada_proto::helm::State::Blocked) => StatusMark::Warning,
                Some(olo_armada_proto::helm::State::Working) => StatusMark::Doing,
                _ => StatusMark::Off,
            };
            let mut status = div().flex().items_center().gap(px(m::TIGHT)).child(status_mark_el(mark, p.panel_background)).child(StringView::new(card.status.clone()).small(true));
            if !project.requests.is_empty() {
                let count = project.requests.len().to_string();
                status = status.child(
                    canvas(move |g, r| {
                        style::count(g, r.left(), r.center().y, &count, 16., 10., style::c(WARNING_AMBER), style::ink_on(WARNING_AMBER), (r.top(), r.bottom()));
                    })
                    .w(px(24.))
                    .h(px(18.)),
                );
            }
            let detail = div().flex().flex_col().items_end().child(status).children(card.filtered.then(|| StringView::new("Filtered out").small(true).dim(true)));
            let text = div().flex().flex_col().flex_1().min_w_0().child(StringView::new(project.name.clone()).bold(true).cut(true)).child(StringView::new(who).small(true).dim(true).cut(true));
            let line = row(Some(key.clone()), full.clone(), picks.includes(key), false, ROW, div().flex().items_center().gap(px(m::TIGHT)).w_full().child(text).child(detail).into_element());
            list = list.child(olo_kit::tip::on(line.into_element(), format!("pick-{}", style::key(key)), full));
        }
        let mut panel = div()
            .absolute()
            .top(px(top))
            .right(px(m::WINDOW_INSET))
            .w(px(width))
            .occlude()
            .bg(style::c(p.panel_background))
            .border_1()
            .border_color(style::c(p.panel_text))
            .flex()
            .flex_col()
            .py(px(m::TIGHT))
            .child(all)
            .child(shell::rule());
        if total > 0 {
            panel = panel.child(div().h(px(picker.height)).w_full().child(ScrollView::new(&picker.scroll).border(false).auto_hide(true).child(list)));
        }
        if footer {
            let help = if hidden == 0 {
                tr("Space toggles a lead. Esc closes this menu.").to_owned()
            } else {
                olo_kit::words::count(hidden as u64, "1 selected lead is hidden by filters.", "{n} selected leads are hidden by filters.")
            };
            panel = panel.child(shell::rule()).child(div().px(px(m::SPACING)).pt(px(m::TIGHT)).child(StringView::new(help).dim(true).small(true).cut(true)));
        }
        Some(
            div()
                .absolute()
                .inset_0()
                .raised()
                .child(div().absolute().inset_0().occlude().on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|app: &mut Self, _, cx| {
                        app.choose_leads(Choice::Close, cx);
                        cx.stop_propagation();
                    }),
                ))
                .child(panel)
                .into_element(),
        )
    }
}
