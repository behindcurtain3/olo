use crate::{
    AppEvent, Browser, Msg, Open, Panel, app, next_id,
    prompt::Question,
    session::{self, Edit, Record, SavedUrl},
    tabs::{Life, Tab},
};
use olo_browser_engine::Action;
use olo_kit::{
    Cx, KeyDownEvent, Menu,
    file_panel::{self, FilePanel, PanelResult},
    menu, point, px, style,
    widgets::StripAction,
    words::tr,
};
use std::{path::PathBuf, time::Instant};

pub struct Suggestion {
    pub kind: &'static str,
    pub history: Option<SavedUrl>,
    pub label: String,
    pub url: String,
    pub command: String,
}

impl Browser {
    pub fn suggestions(&self, cx: &Cx<Self>) -> Vec<Suggestion> {
        let input = self.address.read(cx).text().trim();
        let query = input.to_lowercase();
        let mut choices = Vec::new();
        if let Some(url) = session::address(input) {
            choices.push(Suggestion { history: None, kind: tr("Go to"), label: url.to_string(), url: String::new(), command: "go".into() });
        }
        if !crate::preferences::options().local_suggestions {
            return choices;
        }
        let matches = |name: &str, url: &str| name.to_lowercase().contains(&query) || url.to_lowercase().contains(&query);
        for tab in &self.tabs {
            if tab.id != self.tab().id && !tab.start_page() && matches(&tab.label(), tab.url()) {
                choices.push(Suggestion { history: None, kind: tr("Open tab"), label: tab.label(), url: tab.url().to_owned(), command: format!("tab:{}", tab.id.tab) });
                if choices.len() >= 4 {
                    break;
                }
            }
        }
        for w in &self.library.previous {
            for tab in &w.tabs {
                if choices.len() >= 6 {
                    break;
                }
                if let Some(url) = tab.address()
                    && matches(&tab.title, url)
                {
                    choices.push(Suggestion { history: None, kind: tr("Last session"), label: tab.title.clone(), url: url.into(), command: format!("page:{url}") });
                }
            }
        }
        for (kind, list, recent) in [(tr("Bookmark"), &self.library.bookmarks, false), (tr("History"), &self.library.recent, true)] {
            for place in list {
                if choices.len() >= 9 {
                    break;
                }
                let url = place.url.as_str();
                if matches(&place.title, url) && !choices.iter().any(|c| c.url == url) {
                    choices.push(Suggestion { history: recent.then(|| place.url.clone()), kind, label: place.title.clone(), url: url.into(), command: format!("page:{url}") });
                }
            }
        }
        choices
    }

    pub fn enter(&mut self, cx: &mut Cx<Self>) {
        let input = self.address.read(cx).text().trim();
        if input.is_empty() {
            self.show_panel(None, cx);
        } else if let Some(choice) = self.suggestions(cx).get(self.suggestion) {
            self.perform(&choice.command, cx);
        } else if let Some(url) = session::address(input) {
            self.navigate(url.into(), cx);
        } else {
            self.status = tr("Choose Search to send these words to the search provider.").into();
            self.show_panel(Some(Panel::Suggestions), cx);
        }
    }

    pub fn find(&mut self, cx: &mut Cx<Self>) {
        let query = self.search.read(cx).text().to_owned();
        self.matches = None;
        self.action(if query.is_empty() { Action::EndFind } else { Action::Find { query } }, cx);
        cx.invalidate();
    }

    pub fn keyboard(&mut self, e: &KeyDownEvent, cx: &mut Cx<Self>) {
        if self.suggestion_key(e, cx) {
            cx.stop_propagation();
            return;
        }
        let k = &e.keystroke;
        // One press can close the selected tab. A repeat would act on a
        // different tab, possibly before its title reaches the screen.
        if e.is_held
            && (k.modifiers.control || k.modifiers.platform || k.modifiers.alt)
            && matches!(menu::shortcut_command(cx, k).as_deref(), Some("close" | "close-window" | "quit" | "window" | "private" | "new-tab" | "reopen"))
        {
            cx.stop_propagation();
            return;
        }
        if k.key == "escape" && self.exit_fullscreen(None, cx) {
            cx.stop_propagation();
            return;
        }
        if self.page.composing() {
            return;
        }
        let step = olo_kit::tab_step(k);
        if k.key == "escape" {
            if self.prompt.is_some() {
                self.dismiss_prompt(cx);
            } else if self.panel.is_some() || self.editing {
                self.show_panel(None, cx);
                self.focus_page(cx);
            } else if self.finding {
                self.perform("end-find", cx);
            } else if self.tab().state.loading {
                self.perform("stop", cx);
            } else {
                return;
            }
        } else if let Some(prompt) = &self.prompt {
            let Question::Chrome(_, scroll) = &prompt.question else { return };
            let row = px(style::PLAIN_SIZE * style::LINE_HEIGHT);
            let page = (scroll.bounds().size.height - row).max(row);
            let at = scroll.offset().y;
            let y = match k.key.as_str() {
                "up" => at + row,
                "down" => at - row,
                "pageup" => at + page,
                "pagedown" => at - page,
                "home" => px(0.),
                "end" => -scroll.max_offset().height,
                _ => return,
            };
            scroll.set_offset(cx, point(px(0.), y));
        } else if k.key == "f12" && self.can_inspect() {
            self.open_inspector(cx);
        } else if step != 0 {
            let i = (self.selected as i32 + step).rem_euclid(self.tabs.len() as i32);
            self.select(i as usize, cx);
        } else if self.address.is_focused(cx) && self.panel == Some(Panel::Suggestions) && k.key == "delete" && k.modifiers.shift {
            let choices = self.suggestions(cx);
            if let Some(url) = choices.get(self.suggestion).and_then(|c| c.history.clone())
                && let Some(store) = self.library_writer(cx)
            {
                store.edit(Edit::Remove(url));
                self.suggestion = self.suggestion.min(choices.len().saturating_sub(2));
            }
        } else if self.address.is_focused(cx) && matches!(k.key.as_str(), "down" | "up") {
            let n = self.suggestions(cx).len().max(1);
            self.suggestion = (self.suggestion + if k.key == "down" { 1 } else { n - 1 }) % n;
            self.show_panel(Some(Panel::Suggestions), cx);
        } else {
            return;
        }
        cx.stop_propagation();
    }

    pub fn end_address_edit(&mut self, cx: &mut Cx<Self>) {
        if self.editing {
            self.editing = false;
            self.sync_address(cx);
            if self.panel == Some(Panel::Suggestions) {
                self.show_panel(None, cx);
            }
            if self.address.is_focused(cx) {
                self.page.focus.focus(cx);
            }
            cx.invalidate();
        }
    }

    fn focus_page(&mut self, cx: &mut Cx<Self>) {
        self.suggestion = 0;
        self.editing = self.tab().start_page();
        self.sync_address(cx);
        if self.editing {
            self.address.focus(cx);
        } else {
            self.page.focus.focus(cx);
            if self.showing_page() {
                self.action(Action::Focus { focused: cx.is_window_active() }, cx);
            }
        }
        cx.invalidate();
    }

    pub fn sync_address(&self, cx: &mut Cx<Self>) {
        let url = self.tab().url();
        self.address.update(cx, |field, cx| field.set_text(url, cx));
    }

    pub fn navigate(&mut self, url: String, cx: &mut Cx<Self>) {
        self.dismiss_prompt(cx);
        self.show_panel(None, cx);
        self.status.clear();
        if self.tab().error.is_some() || self.tab().hung {
            self.clear_surface(cx);
            self.tabs[self.selected].retire(&self.profile);
        }
        self.tabs[self.selected].forget_related(&self.profile);
        let tab = self.tab_mut();
        tab.pending_url = Some(url.clone());
        tab.error = None;
        tab.state.loading = true;
        tab.hidden = None;
        tab.life = Life::Active;
        if tab.requested {
            self.action(Action::Navigate { url }, cx);
        } else {
            if tab.record.address() != Some(url.as_str()) {
                tab.record.entries.clear();
                tab.record.at = 0;
            }
            self.page.reset();
        }
        self.focus_page(cx);
        self.update_title(cx);
        self.reschedule(cx);
    }

    pub fn open_tab(&mut self, record: Record, url: Option<String>, active: bool, cx: &mut Cx<Self>) {
        let mut tab = Tab::new(self.profile.number, self.id, record);
        tab.pending_url = url;
        self.insert_tab(tab, active, cx);
    }

    pub fn insert_tab(&mut self, mut tab: Tab, active: bool, cx: &mut Cx<Self>) {
        self.cancel_close(cx);
        tab.hidden = Some(Instant::now());
        tab.return_to = Some(self.tab().id.tab);
        let pins = self.tabs.iter().take_while(|t| t.record.pinned).count();
        let pos = if tab.record.pinned { pins } else { (self.selected + 1).max(pins) };
        self.tabs.insert(pos, tab);
        if pos <= self.selected {
            self.selected += 1;
        }
        if active {
            self.select(pos, cx);
        } else {
            self.checkpoint();
            cx.invalidate();
        }
    }

    fn leave_page(&mut self, cx: &mut Cx<Self>) {
        self.exit_fullscreen(None, cx);
        self.cancel_print(cx);
        self.cancel_upload(cx);
        self.end_passwords(cx);
        self.dismiss_prompt(cx);
        self.cancel_input(cx);
        self.clear_surface(cx);
        self.tabs[self.selected].visibility(&self.profile, false);
        if self.finding {
            self.action(Action::EndFind, cx);
            self.finding = false;
        }
        self.engine_check = None;
        self.panel = None;
        self.status.clear();
    }

    pub fn select(&mut self, index: usize, cx: &mut Cx<Self>) {
        if self.selected == index || index >= self.tabs.len() {
            return;
        }
        // In a regular tab switch the document slot stays put. Start the
        // selected page now. The next paint still reports its actual bounds.
        let viewport = if self.tabs[index].life == Life::Discarded
            && !self.tabs[index].requested
            && self.tab().requested
            && self.showing_page()
            && !self.finding
            && !self.expanded()
            && !self.saving_login()
            && self.preparing_files().is_none()
            && self.profile.store.as_ref().is_none_or(|store| store.failure().is_none())
        {
            self.page.current_viewport(self.tab().id.tab, cx)
        } else {
            None
        };
        self.cancel_close(cx);
        self.leave_page(cx);
        self.selected = index;
        self.arrived(cx);
        if let Some(viewport) = viewport
            && self.showing_page()
        {
            self.geometry(self.tab().id.tab, viewport, olo_kit::theme::palette().is_dark(), cx);
        }
    }

    fn arrived(&mut self, cx: &mut Cx<Self>) {
        self.page.reset();
        self.tabs[self.selected].visibility(&self.profile, self.shown);
        self.focus_page(cx);
        self.update_title(cx);
        self.watch_input(cx);
        self.reschedule(cx);
        self.checkpoint();
    }

    pub fn remove(&mut self, i: usize, detach: bool, cx: &mut Cx<Self>) {
        self.cancel_close(cx);
        if self.tabs.len() == 1 {
            self.finish_exit(crate::closing::Exit::default(), cx);
            return;
        }
        let selected = i == self.selected;
        if selected {
            self.leave_page(cx);
        }
        let mut tab = self.tabs.remove(i);
        let return_to = tab.return_to.take();
        for child in &mut self.tabs {
            if child.return_to == Some(tab.id.tab) {
                child.return_to = return_to;
            }
        }
        if detach {
            tab.inspector.take();
            app(AppEvent::Open(self.profile.clone(), Open::Moved(Box::new(tab))));
        } else {
            tab.retire(&self.profile);
            if tab.record.address().is_some() {
                self.closed.push_front(tab.record);
                self.closed.truncate(25);
            }
        }
        if i < self.selected || self.selected == self.tabs.len() {
            self.selected -= 1;
        }
        if selected {
            if let Some(target) = return_to.and_then(|id| self.tabs.iter().position(|t| t.id.tab == id)) {
                self.selected = target;
            }
            self.arrived(cx);
        } else {
            self.checkpoint();
            self.reschedule(cx);
            cx.invalidate();
        }
    }

    fn reorder(&mut self, from: usize, to: usize, cx: &mut Cx<Self>) {
        if from >= self.tabs.len() {
            return;
        }
        let active = self.tab().id.tab;
        let tab = self.tabs.remove(from);
        let pins = self.tabs.iter().take_while(|t| t.record.pinned).count();
        let to = if tab.record.pinned { to.min(pins) } else { to.max(pins).min(self.tabs.len()) };
        self.tabs.insert(to, tab);
        self.selected = self.tabs.iter().position(|t| t.id.tab == active).unwrap();
        self.checkpoint();
        cx.invalidate();
    }

    pub fn strip(&mut self, action: &StripAction, shown: &[u64], cx: &mut Cx<Self>) {
        let first = self.first_visible_tab;
        if !self.tabs.iter().skip(first).take(shown.len()).map(|t| t.id.tab).eq(shown.iter().copied()) {
            return;
        }
        match *action {
            StripAction::Select(i) if i < shown.len() => self.select(first + i, cx),
            StripAction::Close(i) if i < shown.len() => self.close_tab(first + i, cx),
            StripAction::New => self.open_tab(Record::blank(next_id()), None, true, cx),
            StripAction::Move { from, to, .. } if from < shown.len() && to < shown.len() => self.reorder(first + from, first + to, cx),
            StripAction::TearOff { tab, .. } if self.tabs.len() > 1 && tab < shown.len() => self.remove(first + tab, true, cx),
            StripAction::Menu(index, at) if index < shown.len() => {
                let index = first + index;
                let tab = &self.tabs[index];
                let id = tab.id.tab;
                let menu = self.tab_menu(index, true);
                let choose = cx.listener(move |v, command: &str, cx| {
                    if let Some(i) = v.tabs.iter().position(|t| t.id.tab == id) {
                        v.tab_command(command, i, cx);
                    }
                });
                menu::context_menu(cx, menu, at, choose);
            }
            _ => {}
        }
    }

    pub fn tab_menu(&self, index: usize, context: bool) -> Menu {
        let tab = &self.tabs[index];
        let mut menu = Menu::new("Tabs")
            .item("New Tab", "new-tab")
            .key("t")
            .item("Duplicate Tab", "duplicate")
            .item("Move to New Window", "detach")
            .enabled(self.tabs.len() > 1)
            .item("Pin Tab", "pin")
            .checked(tab.record.pinned)
            .item("Sleep Tab", "sleep-tab")
            .enabled(tab.requested && tab.protect().is_none() && tab.transition.is_none() && tab.life != Life::Sleeping)
            .item("Keep Awake", "keep")
            .checked(tab.record.keep_awake)
            .item("Mute Tab", "mute")
            .checked(tab.state.muted)
            .enabled(tab.requested)
            .separator();
        if context {
            menu = menu.item("Close Tab", "close").key("w");
        }
        menu = menu.item("Close Other Tabs", "others").enabled(self.tabs.len() > 1).item("Reopen Closed Tab", "reopen").shift_key("t").enabled(!self.closed.is_empty());
        if let Some(reason) = tab.protect() {
            menu = menu.separator().note(format!("{} · {reason}", tab.life.label()));
        }
        menu
    }

    pub fn task(&mut self, id: olo_browser_engine::Identity, document: u64, task: crate::tasks::Task, cx: &mut Cx<Self>) {
        let Some(i) = self.tabs.iter().position(|tab| tab.id == id && tab.generation == document) else { return };
        match task {
            crate::tasks::Task::Show => {
                self.select(i, cx);
                self.show_panel(None, cx);
                cx.activate_window();
            }
            crate::tasks::Task::Sleep => {
                let tab = &mut self.tabs[i];
                if tab.requested && tab.life != Life::Sleeping {
                    tab.change_life(&self.profile, false);
                    self.reschedule(cx);
                    cx.invalidate();
                }
            }
            crate::tasks::Task::End => self.close_tab(i, cx),
        }
    }

    fn tab_command(&mut self, command: &str, i: usize, cx: &mut Cx<Self>) -> bool {
        match command {
            "new-tab" => self.open_tab(Record::blank(next_id()), None, true, cx),
            "duplicate" => {
                let mut record = self.tabs[i].record.clone();
                record.tab = next_id();
                let address = record.address().is_none().then(|| self.tabs[i].pending_url.clone()).flatten();
                self.open_tab(record, address, true, cx);
            }
            "detach" if self.tabs.len() > 1 => self.remove(i, true, cx),
            "pin" => {
                self.tabs[i].record.pinned = !self.tabs[i].record.pinned;
                self.reorder(i, self.tabs.iter().filter(|t| t.record.pinned).count().saturating_sub(usize::from(self.tabs[i].record.pinned)), cx);
            }
            "sleep-tab" => self.task(self.tabs[i].id, self.tabs[i].generation, crate::tasks::Task::Sleep, cx),
            "keep" => {
                let tab = &mut self.tabs[i];
                tab.record.keep_awake = !tab.record.keep_awake;
                if tab.record.keep_awake && tab.life == Life::Sleeping {
                    self.select(i, cx);
                }
                self.checkpoint();
                self.reschedule(cx);
                cx.invalidate();
            }
            "mute" => {
                let _ = self.tabs[i].post(&self.profile, next_id(), Action::Mute);
            }
            "close" => self.close_tab(i, cx),
            "others" => {
                self.select(i, cx);
                self.close_others(cx);
            }
            "reopen" => {
                if let Some(record) = self.closed.pop_front() {
                    self.open_tab(record, None, true, cx);
                }
            }
            _ => return false,
        }
        true
    }

    pub fn page_clipboard(&self) -> bool {
        self.showing_page() && !crate::preferences::options().blocks.clipboard && !crate::capture::locked()
    }

    fn edit(&mut self, command: &str, cx: &mut Cx<Self>) {
        let field = [&self.address, &self.search, &self.response].into_iter().find(|f| f.is_focused(cx));
        if let Some(field) = field {
            field.update(cx, |f, cx| match command {
                "undo" => f.undo_step(cx),
                "redo" => f.redo_step(cx),
                "cut" => {
                    f.copy_to_clipboard();
                    f.insert("", cx);
                }
                "copy" => f.copy_to_clipboard(),
                "paste" => f.paste_from_clipboard(cx),
                _ => f.select_all_text(cx),
            });
        } else {
            if matches!(command, "cut" | "copy" | "paste") && (!self.page_clipboard() || !cx.is_window_active() || (command != "paste" && self.tab().state.sensitive)) {
                return;
            }
            if matches!(command, "undo" | "redo" | "cut" | "paste") {
                self.interrupt_sign_in(cx);
            }
            self.action(
                match command {
                    "undo" => Action::Undo,
                    "redo" => Action::Redo,
                    "cut" => Action::Cut,
                    "copy" => Action::Copy,
                    "paste" => Action::Paste,
                    _ => Action::SelectAll,
                },
                cx,
            );
        }
    }

    pub fn page_menu(&mut self, editable: bool, selected: bool, link: Option<String>, media: Option<olo_browser_engine::MediaMenu>, guesses: Vec<String>, cx: &mut Cx<Self>) {
        self.close_suggestions(cx);
        let tab = self.tab();
        let mut menu = Menu::new("Page");
        let clipboard = self.page_clipboard();
        let guesses: Vec<_> = guesses.into_iter().filter(|s| !s.is_empty() && s.len() <= olo_browser_engine::MAX_SPELLING_GUESS).take(8).collect();
        if editable && !tab.state.sensitive && !guesses.is_empty() {
            for (index, guess) in guesses.iter().enumerate() {
                menu = menu.item(format!("“{guess}”"), format!("spelling:{index}"));
            }
            menu = menu.separator();
        }
        let link = link.and_then(|s| session::address(&s)).filter(|u| matches!(u.scheme(), "https" | "http"));
        if link.is_some() {
            menu = menu.item("Open Link in New Tab", "open-link").item("Copy Link", "copy-link").separator();
        }
        if let Some(media) = media {
            menu = menu
                .item(if media.playing { "Pause" } else { "Play" }, "media-play")
                .item(if media.muted { "Unmute" } else { "Mute" }, "media-mute")
                .item(if media.looped { "Stop Looping" } else { "Loop" }, "media-loop")
                .item("Show or Hide Controls", "media-controls")
                .submenu(
                    Menu::new("Playback Speed")
                        .item("0.5×", "speed:50")
                        .item("0.75×", "speed:75")
                        .item("Normal", "speed:100")
                        .item("1.25×", "speed:125")
                        .item("1.5×", "speed:150")
                        .item("2×", "speed:200"),
                );
            if !media.subtitles.is_empty() {
                let mut tracks = Menu::new("Subtitles").item("Off", "subtitle:0").checked(media.showing_subtitles == 0);
                for (index, label) in media.subtitles.iter().take(32).enumerate() {
                    let choice = index + 1;
                    let label = session::clean_title(label);
                    let mut chars = label.trim().chars();
                    let mut short: String = chars.by_ref().take(32).collect();
                    if chars.next().is_some() {
                        short.push('…');
                    }
                    let title = if short.is_empty() { format!("{} {choice}", tr("Subtitles")) } else { format!("{choice}. {short}") };
                    tracks = tracks.item(title, format!("subtitle:{choice}")).checked(media.showing_subtitles & (1 << index) != 0);
                }
                menu = menu.submenu(tracks);
            }
            if media.video && !self.profile.agent && !media.in_window {
                menu = if self.expanded() { menu.item("Exit Full Screen", "exit-fullscreen") } else { menu.item("Enter Full Screen", "media-fullscreen") };
            }
            if (media.in_window || media.can_pop_out) && !self.profile.agent {
                menu = menu.item(if media.in_window { "Back to Tab" } else { "Picture in Picture" }, "media-pop");
            }
            menu = menu.separator();
        }
        let (mut menu, fields) = if editable { self.field_menu(menu) } else { (menu, None) };
        let field_menu = fields.is_some();
        if editable {
            menu = menu.item("Cut", "cut").enabled(clipboard && selected && !tab.state.sensitive);
        }
        if editable || selected {
            menu = menu.item("Copy", "copy").enabled(clipboard && selected && !tab.state.sensitive);
        }
        if editable {
            menu = menu.item("Paste", "paste").enabled(clipboard);
        }
        if editable || selected {
            menu = menu.item("Select All", "select-all");
        } else {
            menu = menu.item("Back", "back").enabled(tab.state.back).item("Forward", "forward").enabled(tab.state.forward).item("Reload", "reload");
        }
        let at = cx.mouse_position();
        let expected = (tab.id, tab.generation);
        let choose = cx.listener(move |v, command: &str, cx| {
            if (v.tab().id, v.tab().generation) != expected || !v.showing_page() {
                return;
            }
            if let Some(index) = command.strip_prefix("fill:") {
                if let Some(ref actions) = fields {
                    actions.dispatch(v, index, cx);
                }
                return;
            }
            let control = match command {
                id if id.starts_with("spelling:") => {
                    if let Some(guess) = id[9..].parse::<usize>().ok().and_then(|i| guesses.get(i))
                        && !v.tab().state.sensitive
                    {
                        v.action(Action::ReplaceSpelling { guess: guess.clone() }, cx);
                    }
                    return;
                }
                "media-play" => 0,
                "media-mute" => 1,
                "media-controls" => 2,
                "media-loop" => 3,
                "media-pop" => 5,
                "media-fullscreen" => {
                    v.focus_page(cx);
                    v.expand_video(cx);
                    return;
                }
                id if id.starts_with("subtitle:") => {
                    if let Ok(choice) = id[9..].parse::<u32>() {
                        v.action(Action::Subtitle { choice }, cx);
                    }
                    return;
                }
                rate if rate.starts_with("speed:") => {
                    if let Ok(rate) = rate[6..].parse::<u16>() {
                        v.action(Action::PlaybackRate { rate: f64::from(rate) / 100. }, cx);
                    }
                    return;
                }
                "open-link" | "copy-link" => {
                    if let Some(link) = &link {
                        if command == "open-link" {
                            v.open_tab(Record::blank(next_id()), Some(link.to_string()), true, cx);
                        } else {
                            olo_kit::clipboard::write(olo_kit::ClipboardItem::new_string(link.to_string()));
                        }
                    }
                    return;
                }
                _ => {
                    v.perform(command, cx);
                    return;
                }
            };
            v.action(Action::MediaControl { control }, cx);
        });
        if field_menu {
            let id = self.tab_mut().login.menu_opened();
            let owner = cx.messenger();
            if menu::context_menu_then(cx, menu, at, choose, move |_| {
                owner.send(Msg::FieldMenuClosed(id));
            })
            .is_none()
            {
                self.field_menu_closed(id, cx);
            }
        } else {
            menu::context_menu(cx, menu, at, choose);
        }
    }

    pub fn perform(&mut self, command: &str, cx: &mut Cx<Self>) -> bool {
        if self.prompt.is_some() {
            match command {
                "decline" => self.dismiss_prompt(cx),
                "accept" => self.accept(cx),
                "undo" | "redo" | "cut" | "copy" | "paste" | "select-all" if self.response.is_focused(cx) => self.edit(command, cx),
                "close" => self.close_tab(self.selected, cx),
                "close-window" => cx.send(Msg::CloseWindow),
                "quit" => self.quit(cx),
                _ => return false,
            }
            return true;
        }
        if self.tab_command(command, self.selected, cx) {
            return true;
        }
        let number = |p: &str| command.strip_prefix(p)?.parse::<u64>().ok();
        match command {
            "exit-fullscreen" => return self.exit_fullscreen(None, cx),
            "print" => self.open_print(cx),
            "print-now" | "pdf-save" | "pdf-view" | "print-next" | "print-previous" => self.print_command(command, cx),
            "window" => app(AppEvent::Open(self.profile.clone(), Open::New(vec![], None))),
            "private" => app(AppEvent::Private),
            "quit" => self.quit(cx),
            "close-window" => cx.send(Msg::CloseWindow),
            "open" if !self.file_panel_open(cx) && self.upload.is_none() && self.preview.is_none() && !crate::capture::locked() => {
                let target = cx.messenger();
                let panel = FilePanel::open(olo_xdg::user_dir("DOCUMENTS").unwrap_or_default()).types(&["html", "htm", "xhtml"]);
                self.files = file_panel::show_here(cx, "Open Page", panel, move |answer| {
                    if let PanelResult::Chosen(path) = answer.result
                        && let Ok(url) = url::Url::from_file_path(path)
                        && url.as_str().len() <= olo_browser_engine::MAX_ADDRESS
                    {
                        target.send(Msg::OpenFile(url));
                    }
                });
                if (self.profile.private || !self.profile.agent)
                    && let Some(panel) = self.files
                {
                    panel.with(cx, |window| olo_kit::agent::protect(window, true));
                }
            }
            "go" => {
                if let Some(url) = session::address(self.address.read(cx).text()) {
                    self.navigate(url.to_string(), cx);
                }
            }
            "address" => {
                self.suggestion = 0;
                self.editing = true;
                self.sync_address(cx);
                self.address.focus(cx);
                self.address.update(cx, |field, cx| field.select_all_text(cx));
                cx.invalidate();
            }
            "search" => {
                let text = self.address.read(cx).text().trim();
                if !text.is_empty() {
                    self.navigate(crate::preferences::search_url(text), cx);
                }
            }
            "back" => self.action(Action::Back, cx),
            "forward" => self.action(Action::Forward, cx),
            "reload" | "hard-reload" if self.tab().error.is_some() || !self.tab().requested => {
                if let Some(url) = session::address(self.tab().url()) {
                    self.navigate(url.into(), cx);
                }
            }
            "reload" => self.action(Action::Reload { bypass: false }, cx),
            "hard-reload" => self.action(Action::Reload { bypass: true }, cx),
            "stop" if self.preparing_files().is_some() => self.cancel_upload(cx),
            "stop" if !self.tab().committed.is_empty() || !self.tab().state.loading => self.action(Action::Stop, cx),
            "wait" => {
                let tab = self.tab_mut();
                tab.hung = false;
                if tab.awaiting.is_empty() {
                    // A close request or a full queue can stall before
                    // we send a key. Wait for the next input reply.
                    tab.awaiting.push_back((0, Instant::now()));
                } else {
                    tab.restart_input_deadline();
                }
                self.watch_input(cx);
                self.resume_document(cx);
            }
            // There is no document to keep on a first visit. Retire the
            // view even if the engine has yet to take the Open request.
            "stop" | "stop-page" => {
                self.clear_surface(cx);
                let url = self.tab().url().to_owned();
                self.tabs[self.selected].retire(&self.profile);
                self.tab_mut().pending_url = Some(url);
                self.tab_mut().error = Some(crate::tabs::PageError::Stopped);
                self.page.reset();
                self.status.clear();
                self.reschedule(cx);
                cx.invalidate();
            }
            "chrome" if !self.profile.private && !self.profile.agent && self.tab().state.certificate_error.is_none() => {
                if let Some(url) = session::address(self.tab().url()) {
                    self.ask(Question::Chrome(url, Default::default()), cx);
                }
            }
            "undo" | "redo" | "cut" | "copy" | "paste" | "select-all" => self.edit(command, cx),
            "find" if self.tab().state.certificate_error.is_none() => {
                self.end_address_edit(cx);
                if !self.finding {
                    self.finding = true;
                    self.find(cx);
                }
                self.search.focus(cx);
                self.search.update(cx, |f, cx| f.select_all_text(cx));
                cx.invalidate();
            }
            "end-find" => {
                self.finding = false;
                self.action(Action::EndFind, cx);
                self.focus_page(cx);
            }
            "find-again" => self.action(Action::Next, cx),
            "find-previous" => self.action(Action::Previous, cx),
            "zoom-in" => self.action(Action::ZoomIn, cx),
            "zoom-out" => self.action(Action::ZoomOut, cx),
            "reset-zoom" => self.action(Action::ResetZoom, cx),
            _ if command.starts_with("reading-") && self.tab().requested => {
                let mut reading = self.tab().record.reading;
                match command {
                    "reading-page" => reading.font = session::Typeface::Page,
                    "reading-serif" => reading.font = session::Typeface::Serif,
                    "reading-sans" => reading.font = session::Typeface::Sans,
                    "reading-larger" => reading.larger = !reading.larger,
                    "reading-spacing" => reading.spacing = !reading.spacing,
                    "reading-reset" => reading = session::Reading::default(),
                    _ => return false,
                }
                if reading != self.tab().record.reading {
                    let action = Action::Reading { reading: reading.flags() };
                    if self.tab().post(&self.profile, next_id(), action).is_ok() {
                        self.tab_mut().record.reading = reading;
                        self.checkpoint();
                    } else {
                        self.status = tr("The page is not responding.").into();
                    }
                    cx.invalidate();
                }
            }
            "dismiss" => {
                self.show_panel(None, cx);
                self.focus_page(cx);
            }
            "bookmarks" => self.show_panel(Some(Panel::Bookmarks), cx),
            "history" => self.show_panel(Some(Panel::History), cx),
            "passwords" => self.open_logins(cx),
            "downloads" => self.show_panel(Some(Panel::Downloads), cx),
            "stop-capture" => self.stop_capture(Some(self.tab().id.tab), cx),
            "clear-site-data" if !self.profile.agent && self.tab().requested && !self.tab().origin().is_empty() => {
                self.show_panel(None, cx);
                self.ask(Question::ClearSite(self.tab().origin()), cx);
            }
            "shield" if !self.profile.agent => {
                let tab = self.tab();
                if let Some(enabled) = tab.state.shield
                    && tab.requested
                    && !tab.origin().is_empty()
                {
                    self.action(Action::SetShield { origin: tab.origin(), enabled: !enabled }, cx);
                }
            }
            "reset-permissions" if !self.tab().origin().is_empty() => {
                self.tabs[self.selected].stop_display(&self.profile);
                self.action(Action::ResetPermissions { origin: self.tab().origin() }, cx);
            }
            "site" if !self.tab().origin().is_empty() => self.show_panel(Some(Panel::Site), cx),
            "bookmark" => {
                let Some(store) = self.library_writer(cx) else { return false };
                let Some(url) = SavedUrl::new(&self.tab().committed) else { return false };
                if self.library.bookmarks.iter().any(|p| p.url == url) {
                    store.edit(Edit::Bookmark { url, title: String::new(), folder: None });
                } else {
                    self.ask(Question::Bookmark(url, self.tab().label()), cx);
                }
            }
            "forget" => {
                if self.library_writer(cx).is_none() {
                    return false;
                }
                self.ask(Question::forget(&self.library), cx);
            }
            "restore" => self.show_panel(Some(Panel::Recovery), cx),
            "restore-all" => {
                if self.profile.store.is_some() {
                    for w in &self.library.previous {
                        app(AppEvent::Open(self.profile.clone(), Open::Restore(w.clone())));
                    }
                    self.show_panel(None, cx);
                }
            }
            "forget-session" => {
                let Some(store) = self.library_writer(cx) else { return false };
                store.edit(Edit::Dismiss);
                self.show_panel(None, cx);
            }
            "list" | "more" => {
                let menu = if command == "list" { self.list_menu() } else { self.more_menu() };
                let at = cx.mouse_position();
                let choose = cx.listener(|v, command: &str, cx| {
                    v.perform(command, cx);
                });
                menu::context_menu(cx, menu, at, choose);
            }
            "inspector" if !olo_kit::agent::invoking() && self.can_inspect() => self.open_inspector(cx),
            "tasks" => app(AppEvent::Tasks(self.profile.clone())),
            "about-engine" => self.about_engine(cx),
            "about-desktop" => olo_kit::app_menu::open_settings("about"),
            _ if command.starts_with("page:") => {
                if let Some(url) = session::address(&command[5..]) {
                    self.navigate(url.into(), cx);
                }
            }
            _ if let Some(id) = number("tab:") => {
                if let Some(i) = self.tabs.iter().position(|t| t.id.tab == id) {
                    self.select(i, cx);
                    self.show_panel(None, cx);
                }
            }
            _ if let Some(download) = number("pause:") => {
                let _ = self.profile.send(None, 0, next_id(), Action::Pause { download });
            }
            _ if let Some(download) = number("resume:") => {
                let _ = self.profile.send(None, 0, next_id(), Action::Resume { download });
            }
            _ if let Some(download) = number("cancel:") => {
                let _ = self.profile.send(None, 0, next_id(), Action::Cancel { download });
            }
            _ if let Some(id) = number("reveal:") => {
                if let Some(item) = self.downloads.get(&id) {
                    let file = PathBuf::from(&item.path);
                    if file.is_absolute() && item.status == 2 {
                        cx.work(
                            move || olo_kit::tracker::open(&file),
                            |result| match result {
                                Ok(()) => Msg::Command("downloads".into()),
                                Err(error) => Msg::StoreError(error.to_string()),
                            },
                        );
                    }
                }
            }
            _ if let Some(url) = command.strip_prefix("forget:") => {
                let Some(store) = self.library_writer(cx) else { return false };
                let Some(place) = self.library.recent.iter().find(|p| p.url.as_str() == url) else { return false };
                store.edit(Edit::Remove(place.url.clone()));
            }
            _ => return false,
        }
        true
    }
}
