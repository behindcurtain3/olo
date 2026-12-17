//! Olo draws the window, tabs and controls. Only the document belongs to
//! the engine. The menu model is also the command palette's model.

use super::{Browser, Msg, Panel, tabs::Life};
use olo_kit::{
    Bounds, Cx, Element, FontWeight, InteractiveElement as _, IntoElement as _, KeyDownEvent, Menu, MenuBar, Painter, ParentElement as _, PathBuilder, Pixels, Styled as _, div, files, icons,
    metrics as m, point, px, style, theme,
    widgets::{Button, EmptyState, ScrollView, StatusBar, StringView, StripTab, TabStrip, TextControl, control, heading},
    words::tr,
};
use std::rc::Rc;

pub(super) const STATUS_LINE_THRESHOLD: f32 = 282.;

// A local file keeps the path from the home folder down. The editable
// field and the commands socket always carry the complete URL.
fn address_label(address: &str) -> String {
    if address.starts_with("file:///") {
        static HOME: std::sync::OnceLock<Option<url::Url>> = std::sync::OnceLock::new();
        let home = HOME.get_or_init(|| url::Url::from_directory_path(std::env::var_os("HOME")?).ok());
        if let Some(home) = home
            && let Some(path) = address.strip_prefix(home.as_str())
        {
            return format!("~/{}", path.replace("%20", " "));
        }
    }
    address.to_owned()
}

pub(crate) fn mark(g: &mut Painter, r: Bounds<Pixels>, kind: &str, on: bool) {
    let p = theme::palette();
    let ink = style::c(if on { p.keyboard_navigation } else { p.control_text });
    let s = g.scale_factor();
    let weight = (1.55 * s).round().max(1.);
    let centre = r.center();
    let to = |value: f32| px(((value * s - weight / 2.).round() + weight / 2.) / s);
    let at = |x, y| point(to(f32::from(centre.x) + x), to(f32::from(centre.y) + y));
    let mut path = PathBuilder::stroke(px(weight / s));
    let line = |path: &mut PathBuilder, coords: &[(f32, f32)]| {
        path.move_to(at(coords[0].0, coords[0].1));
        for &(x, y) in &coords[1..] {
            path.line_to(at(x, y));
        }
    };
    match kind {
        "back" | "forward" => {
            let d = if kind == "back" { -1. } else { 1. };
            line(&mut path, &[(-6. * d, 0.), (6. * d, 0.)]);
            line(&mut path, &[(0., -6.), (6. * d, 0.), (0., 6.)]);
        }
        "reload" => {
            path.move_to(at(5., -3.));
            path.arc_to(point(px(5.6), px(5.6)), px(0.), true, false, at(5., 2.));
            line(&mut path, &[(0., -3.), (5., -3.), (5., -8.)]);
        }
        "sleep" => {
            path.move_to(at(0., -6.));
            path.arc_to(point(px(6.), px(6.)), px(0.), true, false, at(6., 1.));
            path.arc_to(point(px(5.), px(5.)), px(0.), false, true, at(0., -6.));
            path.close();
        }
        "stop" | "end-find" | "dismiss" => {
            style::close_mark(g, centre, 12., ink);
            return;
        }
        "passwords" => {
            path.move_to(at(-1., -3.));
            path.arc_to(point(px(4.), px(4.)), px(0.), true, true, at(2., 0.));
            line(&mut path, &[(-1., -3.), (-7., 3.), (-7., 6.), (-4., 6.), (-4., 4.), (-2., 4.), (-2., 2.), (0., 2.), (2., 0.)]);
        }
        "downloads" => {
            line(&mut path, &[(0., -7.), (0., 3.)]);
            line(&mut path, &[(-4., -1.), (0., 3.), (4., -1.)]);
            line(&mut path, &[(-7., 3.), (-7., 6.), (7., 6.), (7., 3.)]);
        }
        "bookmark" => {
            if on {
                path = PathBuilder::fill();
            }
            for i in 0..10 {
                let a = (i as f32 * 36. - 90.).to_radians();
                let radius = if i % 2 == 0 { 7. } else { 3.25 };
                let pt = at(a.cos() * radius, a.sin() * radius);
                if i == 0 {
                    path.move_to(pt);
                } else {
                    path.line_to(pt);
                }
            }
            path.close();
        }
        "location" => {
            path.move_to(at(0., 7.));
            path.curve_to(at(-5., -2.), at(-5., 1.));
            path.arc_to(point(px(5.), px(5.)), px(0.), false, true, at(5., -2.));
            path.curve_to(at(0., 7.), at(5., 1.));
            path.close();
            style::dot(g, at(0., -2.), 3., ink);
        }
        "site" => {
            line(&mut path, &[(0., -7.), (-6., -5.), (-5., 2.), (-3., 5.), (0., 7.), (3., 5.), (5., 2.), (6., -5.)]);
            path.close();
            if on {
                line(&mut path, &[(-3., 0.), (-1., 2.), (3., -2.)]);
            }
        }
        "list" => line(&mut path, &[(-5., -2.), (0., 3.), (5., -2.)]),
        "more" => {
            for dy in [-5., 0., 5.] {
                style::dot(g, at(0., dy), 3., ink);
            }
            return;
        }
        "sound" | "mute" => {
            line(&mut path, &[(-6., -2.), (-3., -2.), (1., -5.), (1., 5.), (-3., 2.), (-6., 2.)]);
            path.close();
            if kind == "mute" {
                line(&mut path, &[(2., 3.), (7., -3.)]);
            } else {
                path.move_to(at(4., -4.));
                path.curve_to(at(4., 4.), at(8., 0.));
            }
        }
        _ => {
            icons::paint(g, r, kind);
            return;
        }
    }
    if let Ok(path) = path.build() {
        g.paint_path(path, ink);
    }
}

fn tool(cx: &Cx<Browser>, cmd: &'static str, label: &'static str, enabled: bool, on: bool) -> Element {
    let side = m::CONTROL_HEIGHT + 4.;
    control(cmd, side, side, move |g, r, s| {
        let p = theme::palette();
        if s.pressed {
            style::sunken(g, r, &p, false);
        } else if s.hovered {
            style::raised(g, r, &p);
        }
        if s.focused {
            style::frame_rect(g, r, style::c(p.keyboard_navigation));
        }
        let n = if s.pressed { style::hairline(g) } else { px(0.) };
        mark(g, style::snap_centred(g, r.center() + point(n, n), 16., 16.), cmd, on);
    })
    .look((cmd, on))
    .focusable()
    .enabled(enabled)
    .agent("Button", tr(label), None)
    .tip(label)
    .on_click(cx.msg_with(move |_| Msg::Command(cmd.into())))
    .into_element()
}

pub(crate) fn button(cx: &Cx<Browser>, label: impl Into<olo_kit::SharedString>, command: impl Into<String>) -> Button {
    let command = command.into();
    Button::new(label).on_click(cx.msg_with(move |_| Msg::Command(command.clone())))
}

impl Browser {
    pub fn list_menu(&self) -> Menu {
        let mut menu = Menu::new("All Tabs");
        for (i, tab) in self.tabs.iter().enumerate() {
            menu = menu.item(format!("{} · {}", tab.label(), tab.life.label()), format!("tab:{}", tab.id.tab)).checked(self.selected == i);
        }
        menu
    }

    fn has_match(&self) -> bool {
        self.matches.is_some_and(|(_, total)| total != 0)
    }

    fn reading_menu(&self) -> Menu {
        use crate::session::Typeface;

        let live = self.tab().requested;
        let reading = self.tab().record.reading;
        Menu::new("Reading Style")
            .item("Page Font", "reading-page")
            .checked(reading.font == Typeface::Page)
            .enabled(live)
            .item("Serif", "reading-serif")
            .checked(reading.font == Typeface::Serif)
            .enabled(live)
            .item("Sans Serif", "reading-sans")
            .checked(reading.font == Typeface::Sans)
            .enabled(live)
            .separator()
            .item("Large Text", "reading-larger")
            .checked(reading.larger)
            .enabled(live)
            .item("Extra Line Spacing", "reading-spacing")
            .checked(reading.spacing)
            .enabled(live)
            .separator()
            .item("Reset Reading Style", "reading-reset")
            .enabled(live && reading != crate::session::Reading::default())
    }

    pub fn more_menu(&self) -> Menu {
        Menu::new("More")
            .item("Site Permissions", "site")
            .enabled(!self.tab().origin().is_empty())
            .item("Passwords…", "passwords")
            .enabled(self.can_fill(false))
            .item("Add Bookmark", "bookmark")
            .enabled(self.can_write_library() && self.tab().record.address().is_some())
            .item("Bookmarks", "bookmarks")
            .enabled(!self.profile.private)
            .item("History", "history")
            .enabled(!self.profile.private)
            .item("Downloads", "downloads")
            .separator()
            .item("Find…", "find")
            .key("f")
            .enabled(self.tab().requested && self.tab().state.certificate_error.is_none())
            .item("Zoom In", "zoom-in")
            .key("=")
            .enabled(self.tab().requested)
            .item("Zoom Out", "zoom-out")
            .key("-")
            .enabled(self.tab().requested)
            .item("Actual Size", "reset-zoom")
            .key("0")
            .enabled(self.tab().requested)
            .submenu(self.reading_menu())
            .item("Web Inspector", "inspector")
            .enabled(self.can_inspect())
            .item("Task Manager", "tasks")
            .item("Open in Chrome…", "chrome")
            .enabled(!self.profile.private && !self.profile.agent && !self.tab().origin().is_empty())
    }

    fn menus(&self, cx: &Cx<Self>) -> Vec<Menu> {
        let tab = self.tab();
        let s = &tab.state;
        let live = tab.requested;
        let clipboard = live && self.page_clipboard();
        let edit = self.address.is_focused(cx) || self.search.is_focused(cx) || self.response.is_focused(cx);
        let normal = !self.profile.private;
        let file = Menu::new("File")
            .app_items(Some("browser"))
            .item("New Window", "window")
            .key("n")
            .item("New Private Window", "private")
            .shift_key("n")
            .item("Open Page…", "open")
            .key("o")
            .item("Print…", "print")
            .key("p")
            .enabled(self.can_print())
            .item("Open in Chrome…", "chrome")
            .enabled(normal && !self.profile.agent && !tab.origin().is_empty())
            .item("Downloads", "downloads")
            .separator()
            .item("Close Tab", "close")
            .key("w")
            .item("Close Window", "close-window")
            .shift_key("w")
            .item("Quit", "quit")
            .key("q");
        let edit = Menu::new("Edit")
            .item("Undo", "undo")
            .key("z")
            .enabled(edit || live)
            .item("Redo", "redo")
            .shift_key("z")
            .enabled(edit || live)
            .separator()
            .item("Cut", "cut")
            .key("x")
            .enabled(edit || (clipboard && s.editing && !s.sensitive))
            .item("Copy", "copy")
            .key("c")
            .enabled(edit || (clipboard && !s.sensitive))
            .item("Paste", "paste")
            .key("v")
            .enabled(edit || clipboard)
            .item("Select All", "select-all")
            .key("a")
            .separator()
            .item("Passwords…", "passwords")
            .enabled(self.can_fill(false))
            .separator()
            .find_items(self.finding && self.has_match());
        let view = Menu::new("View")
            .item("Reload", "reload")
            .key("r")
            .enabled(!tab.start_page())
            .item("Reload Without Cache", "hard-reload")
            .shift_key("r")
            .enabled(live)
            .item("Stop", "stop")
            .enabled(s.loading || self.preparing_files().is_some())
            .separator()
            .item("Zoom In", "zoom-in")
            .key("=")
            .enabled(live)
            .item("Zoom Out", "zoom-out")
            .key("-")
            .enabled(live)
            .item("Actual Size", "reset-zoom")
            .key("0")
            .enabled(live)
            .submenu(self.reading_menu())
            .separator()
            .item("Site Permissions", "site")
            .enabled(!tab.origin().is_empty())
            .item("Clear Site Data…", "clear-site-data")
            .enabled(!self.profile.agent && live && !tab.origin().is_empty())
            .item("Use Privacy Shield", "shield")
            .checked(s.shield == Some(true))
            .enabled(!self.profile.agent && live && s.shield.is_some())
            .item("Stop Capture", "stop-capture")
            .enabled(s.camera || s.microphone || s.location || tab.capture.display.is_some());
        let go = Menu::new("Go")
            .item("Back", "back")
            .key("[")
            .enabled(s.back)
            .item("Forward", "forward")
            .key("]")
            .enabled(s.forward)
            .item("Address", "address")
            .key("l")
            .item("Search", "search")
            .separator()
            .item("History", "history")
            .enabled(normal)
            .item("Clear History…", "forget")
            .enabled(self.can_write_library() && !self.library.recent.is_empty())
            .item("Restore Session…", "restore")
            .enabled(!self.library.previous.is_empty());
        let mut bookmarks = Menu::new("Bookmarks")
            .item(if self.starred() { "Remove Bookmark" } else { "Add Bookmark…" }, "bookmark")
            .key("d")
            .enabled(self.can_write_library() && tab.record.address().is_some())
            .item("Show Bookmarks", "bookmarks")
            .enabled(normal);
        if !self.library.bookmarks.is_empty() {
            bookmarks = bookmarks.separator();
            let recent = &self.library.bookmarks[..self.library.bookmarks.len().min(25)];
            for group in recent.chunk_by(|a, b| a.folder == b.folder) {
                let folder = &group[0].folder;
                let add = |menu: Menu| group.iter().fold(menu, |m, place| m.item(place.title.clone(), format!("page:{}", place.url.as_str())));
                bookmarks = if folder.is_empty() { add(bookmarks) } else { bookmarks.submenu(add(Menu::new(folder.clone()))) };
            }
        }
        let tabs = self.tab_menu(self.selected, false).separator().submenu(self.list_menu());
        let window = Menu::new("Window").item("Web Inspector", "inspector").enabled(self.can_inspect()).item("Task Manager", "tasks");
        vec![file, edit, view, go, bookmarks, tabs, window]
    }

    fn starred(&self) -> bool {
        self.library.bookmarks.iter().any(|p| p.url.as_str() == self.tab().committed)
    }

    fn navigation(&self, cx: &Cx<Self>, width: f32) -> Element {
        let tab = self.tab();
        let s = &tab.state;
        let show_extras = width >= 546. && !self.expanded();
        let mut row = div()
            .flex()
            .items_center()
            .h(px(if self.expanded() { m::TOOLBAR_HEIGHT + 2. * m::SPACING } else { m::TOOLBAR_HEIGHT }))
            .px(px(m::WINDOW_INSET))
            .flex_shrink_0()
            .child(tool(cx, "back", "Back", s.back, false))
            .child(tool(cx, "forward", "Forward", s.forward, false))
            .child(if s.loading || self.preparing_files().is_some() { tool(cx, "stop", "Stop", true, false) } else { tool(cx, "reload", "Reload", !tab.start_page(), false) });
        if self.profile.private {
            row = row.child(StringView::new("Private").bold(true).small(true));
        }
        let origin = tab.origin();
        if !self.editing && !origin.is_empty() {
            row = row.child(tool(cx, "site", "Site Permissions", true, s.blocked > 0 || s.camera || s.microphone || s.location || tab.capture.display.is_some()));
        }
        let field = if self.editing || tab.start_page() || self.address.is_focused(cx) {
            TextControl::new(cx, &self.address).into_element()
        } else {
            let address = tab.url().to_owned();
            // Only a committed document supplies the site for a prompt.
            let site = if self.prompt.is_some() || !origin.is_empty() {
                origin
            } else {
                url::Url::parse(&address).ok().filter(|url| matches!(url.scheme(), "https" | "http")).map(|url| url.origin().ascii_serialization()).unwrap_or_default()
            };
            let display = if site.is_empty()
                || width >= 750. && !self.expanded() && self.prompt.is_none() && address.strip_prefix(&site).is_some_and(|path| path.is_empty() || path.starts_with(['/', '?', '#']))
            {
                address_label(&address)
            } else {
                site.clone()
            };
            let label = display.clone();
            let look = (&display, site.clone());
            control("current-address", 0., m::CONTROL_HEIGHT, move |g, r, state| {
                let p = theme::palette();
                style::sunken(g, r, &p, state.focused);
                let well = style::inset(g, r, 2.);
                style::fill_rect(g, well, style::c(p.document_background));
                let x = r.left() + px(m::TEXT_INSET);
                let font = style::ui_font(FontWeight::NORMAL);
                let ink = style::c(p.document_text);
                let room = r.size.width - px(2. * m::TEXT_INSET);
                // Shorten a long host in the middle. Including the end of
                // a path here could make it look like the site's name.
                if !site.is_empty() && (site == label || style::text_width(site.clone(), style::PLAIN_SIZE, font.clone()) > room) {
                    style::label_fit_middle(g, x, r.center().y, style::Align::Left, site.clone(), style::PLAIN_SIZE, font, ink, room);
                } else {
                    style::label_fit(g, x, r.center().y, style::Align::Left, label.clone(), style::PLAIN_SIZE, font, ink, room);
                }
            })
            .look(look)
            .fills()
            .focusable()
            .agent_value("Button", tr("Address"), address)
            .on_click(cx.msg_with(|_| Msg::Command("address".into())))
            .into_element()
        };
        row = row.child(div().relative().h(px(m::CONTROL_HEIGHT)).min_w_0().flex_1().child(field));
        if self.expanded() {
            return row.child(div().pl(px(m::SPACING)).child(button(cx, "Exit Full Screen", "exit-fullscreen").small().beside(style::PLAIN_SIZE)));
        }
        if show_extras && !self.editing && s.zoom > 0. && (s.zoom - 1.).abs() > 0.001 {
            row = row.child(button(cx, format!("{:.0}%", s.zoom * 100.), "reset-zoom").small().min_width(44.));
        }
        if show_extras && self.can_fill(true) {
            row = row.child(tool(cx, "passwords", "Passwords…", true, true));
        }
        if show_extras && !self.profile.private && !self.editing {
            row = row.child(tool(cx, "bookmark", if self.starred() { "Remove Bookmark" } else { "Add Bookmark" }, self.can_write_library() && tab.record.address().is_some(), self.starred()));
        }
        if show_extras {
            row = row.child(tool(cx, "downloads", "Downloads", true, self.downloads.values().any(|d| d.status == 0)));
        }
        row.child(tool(cx, "more", "More", true, false))
    }

    fn tab_strip(&mut self, cx: &mut Cx<Self>, width: f32) -> Element {
        // Keep titles and the close target usable even with hundreds of
        // tabs. All Tabs and keyboard cycling still cover the entire window.
        let count = (((width - 76.) / 154.).floor() as usize).clamp(1, self.tabs.len());
        let first = self.first_visible_tab.clamp((self.selected + 1).saturating_sub(count), self.selected.min(self.tabs.len() - count));
        self.first_visible_tab = first;
        let shown = &self.tabs[first..first + count];
        let identities: Vec<_> = shown.iter().map(|tab| tab.id.tab).collect();
        let tabs = shown
            .iter()
            .map(|tab| {
                let glyph = if tab.capture.display.is_some() {
                    "display"
                } else if tab.state.camera {
                    "camera"
                } else if tab.state.microphone {
                    "microphone"
                } else if tab.state.location {
                    "location"
                } else if tab.state.playing {
                    "sound"
                } else if tab.state.muted {
                    "mute"
                } else {
                    match tab.life {
                        Life::Sleeping => "sleep",
                        Life::Discarded => "reload",
                        _ => "browser",
                    }
                };
                let icon = tab.icon.clone().filter(|_| glyph == "browser");
                let label = tab.label();
                let status = tab.protect().map_or_else(|| tab.life.label().to_owned(), |reason| format!("{} · {reason}", tab.life.label()));
                StripTab {
                    label: label.into(),
                    icon: Some(Rc::new(move |g, r| {
                        if !icon.as_ref().is_some_and(|icon| icon.paint(g, r)) {
                            mark(g, r, glyph, false);
                        }
                    })),
                    status: Some(status.into()),
                    badge: tab.record.pinned.then(|| {
                        Rc::new(|g: &mut Painter, r: Bounds<Pixels>| {
                            style::dot(g, r.center(), 6., style::c(theme::palette().keyboard_navigation));
                        }) as olo_kit::widgets::strip::PaintFn
                    }),
                    ..Default::default()
                }
            })
            .collect();
        let strip = TabStrip::new("page-tabs", tabs, self.selected - first).in_window(cx.surface_id()).max_tab_width(192.).on_action(cx.listener(move |v, a, cx| v.strip(a, &identities, cx)));
        div().flex().items_center().flex_shrink_0().h(px(olo_kit::widgets::STRIP_HEIGHT)).child(div().min_w_0().h_full().flex_1().child(strip)).child(tool(cx, "list", "All Tabs", true, false))
    }

    pub fn window(&mut self, cx: &mut Cx<Self>) -> Element {
        let width = f32::from(cx.viewport_size().width);
        let height = f32::from(cx.viewport_size().height);
        // Clicks on the tab strip or empty toolbar would otherwise focus
        // the outer kit frame. Keep Browser on the path for Ctrl+Tab and
        // held shortcuts after a context menu closes.
        let mut window = div().size_full().flex().flex_col().overflow_hidden().focusable().capture_key_down(cx.listener(|v, e: &KeyDownEvent, cx| v.keyboard(e, cx)));
        if self.expanded() {
            olo_kit::menu::offer(self, cx, |v, cx| v.menus(cx));
        } else {
            window = window.child(MenuBar::of(self, cx, |v, cx| v.menus(cx)));
            if height < 360.
                && let Some(prompt) = &self.prompt
            {
                return window.child(div().flex_1().min_h_0().child(self.prompt_body(prompt, cx)));
            }
            window = window.child(self.tab_strip(cx, width));
        }
        window = window.child(self.navigation(cx, width));
        if let Some(bar) = self.save_bar(cx, width) {
            window = window.child(bar);
        }
        if self.finding {
            let mut find = div()
                .flex()
                .items_center()
                .px(px(m::WINDOW_INSET))
                .gap(px(m::TIGHT))
                .h(px(m::TOOLBAR_HEIGHT))
                .flex_shrink_0()
                .child(div().flex_1().min_w_0().child(TextControl::new(cx, &self.search)));
            if let Some((index, total)) = self.matches
                && width > 500.
            {
                let count = if total == 0 { tr("No matches").to_string() } else { format!("{index} / {total}") };
                find = find.child(StringView::new(count).dim(true));
            }
            window = window.child(
                find.child(button(cx, "Previous", "find-previous").small().min_width(m::BUTTON_MIN_WIDTH).beside(style::PLAIN_SIZE).enabled(self.has_match()))
                    .child(button(cx, "Next", "find-again").small().min_width(m::BUTTON_MIN_WIDTH).beside(style::PLAIN_SIZE).enabled(self.has_match()))
                    .child(tool(cx, "end-find", "Close Find", true, false)),
            );
        }
        // Return from the address field focuses this element before the
        // suggestions disappear. Keep the same keyboard target as the
        // page replaces them, including when the Find row moves it.
        let body = div().id("browser-viewport").relative().flex_1().min_h_0().overflow_hidden().track_focus(&self.page.focus);
        window = window.child(if let Some(prompt) = &self.prompt {
            body.child(self.prompt_body(prompt, cx))
        } else if let Some(panel) = self.panel {
            body.child(self.panel_body(panel, cx, width, height))
        } else if self.tab().hung || self.tab().error.is_some() {
            body.child(self.failure(cx, height < 360.))
        } else if let Some(failure) = &self.tab().state.certificate_error {
            body.child(self.certificate(failure, cx, width, height))
        } else if self.tab().start_page() {
            body.child(self.start_page(cx, width, height))
        } else {
            self.page_body(body, cx)
        });
        let tab = self.tab();
        let diagnostic = tab.requested && tab.bitmap;
        let sharing = tab.state.camera || tab.state.microphone || tab.state.location || tab.capture.display.is_some();
        let preparing = self.preparing_files();
        // Link previews and uploads share this line. Bring back the warning
        // when they finish, even in a tile that normally hides the footer.
        let failure = self.profile.store.as_ref().and_then(|store| store.failure());
        let status_line = !self.expanded() && (failure.is_some() || (height > STATUS_LINE_THRESHOLD && (!self.status.is_empty() || tab.requested)));
        let library_warning = failure.filter(|_| status_line && self.status.is_empty() && preparing.is_none());
        if sharing || preparing.is_some() || status_line {
            let mut footer = div().flex().items_center().px(px(m::WINDOW_INSET)).gap(px(m::SPACING)).flex_shrink_0();
            // Keep the reason for a failed save readable even in a narrow
            // tile. Capture controls keep their own row height and Stop.
            let explain = library_warning.is_some() && !sharing;
            footer = if explain { footer.pt(px(m::SPACING)).pb(px(m::WINDOW_INSET)) } else { footer.h(px(m::TOOLBAR_HEIGHT)) };
            if sharing {
                // Keep the viewport the same size when capture starts. A
                // one-pixel rule separates the controls from the page.
                footer = footer.relative().child(
                    olo_kit::canvas(|g, b| {
                        let p = theme::palette();
                        style::fill_rect(g, b, style::c(p.panel_background));
                        style::hline(g, b.left(), b.right(), b.top(), style::shade(&p, p.panel_background, 1.3));
                    })
                    .paint_key(0)
                    .absolute()
                    .inset_0(),
                );
            }
            if !sharing || preparing.is_some() || library_warning.is_some() || !self.status.is_empty() {
                let status = if let Some(reason) = library_warning {
                    format!("{} {reason}", tr("Browser can’t save bookmarks, history or tabs."))
                } else if let Some(percent) = preparing {
                    format!("{} {percent}%", tr("Preparing Upload…"))
                } else if self.status.is_empty() && tab.state.loading {
                    match self.checking {
                        Some(percent) => format!("{} {percent}%", tr("Checking…")),
                        None => tr("Loading…").to_owned(),
                    }
                } else {
                    self.status.clone()
                };
                let label = StringView::new(status).small(true);
                let label = if library_warning.is_some() {
                    let label = label.color(style::c(theme::palette().failure));
                    if explain { label.lines(3) } else { label.cut_words(true) }
                } else {
                    label.cut(true)
                };
                footer = footer.child(div().flex_1().min_w_0().child(label));
            }
            if sharing {
                let device = match (tab.state.camera, tab.state.microphone) {
                    (true, true) => tr("Camera and microphone in use"),
                    (true, false) => tab.capture.camera.as_deref().unwrap_or_else(|| tr("Camera in use")),
                    (false, true) => tab.capture.microphone.as_deref().unwrap_or_else(|| tr("Microphone in use")),
                    (false, false) => "",
                };
                let label = [tab.capture.display.as_ref().map(crate::share::Share::label), tab.state.location.then(|| tr("Using location")), (!device.is_empty()).then_some(device)]
                    .into_iter()
                    .flatten()
                    .collect::<Vec<_>>()
                    .join(" · ");
                footer = footer
                    .child(div().flex_1().min_w_0().child(StringView::new(label).size(style::DETAIL_SIZE).height(m::SMALL_BUTTON_HEIGHT).beside(style::DETAIL_SIZE).cut(true).right(true)))
                    .child(button(cx, "Stop Capture", "stop-capture").small().beside(style::DETAIL_SIZE));
            } else if !explain && tab.requested && self.profile.high_resolution.load(std::sync::atomic::Ordering::Acquire) {
                footer = footer.child(StringView::new("High resolution · 256 MiB").small(true));
            } else if !explain && diagnostic {
                footer = footer.child(StringView::new("Shared bitmap").small(true).dim(true));
            }
            window = window.child(footer);
        }
        window
    }

    fn certificate(&self, failure: &olo_browser_engine::CertificateError, cx: &Cx<Self>, width: f32, height: f32) -> Element {
        let reason = match failure.reason.as_str() {
            "expired" => tr("The certificate has expired."),
            "early" => tr("The certificate is not valid yet."),
            "name" => tr("The certificate belongs to another site."),
            "issuer" => tr("Browser doesn’t trust the issuer of this certificate."),
            _ => tr("Browser couldn’t verify the site’s certificate."),
        };
        let action = if self.tab().state.back { button(cx, "Go Back", "back") } else { button(cx, "Close Tab", "close") };
        let limit = 540.;
        let available = (width - 2. * m::TIGHT).min(limit);
        let site = StringView::new(failure.origin.clone()).bold(true);
        let lines = site.lines_at(available);
        // Keep the action in view. If the entire origin won't fit beside
        // the explanation, retain the scheme and the end of the host.
        let pitch = style::PLAIN_SIZE * style::LINE_HEIGHT;
        let room = height - m::MENU_BAR_HEIGHT - olo_kit::widgets::STRIP_HEIGHT - 2. * m::TOOLBAR_HEIGHT;
        let fixed = m::LABEL_ROW + m::CONTROL_HEIGHT + 5. * m::TIGHT + 2. * pitch.ceil();
        let wrap = lines > 1 && fixed + lines as f32 * pitch.ceil() <= room;
        let site_height = if wrap { lines as f32 * pitch.ceil() } else { m::LABEL_ROW };
        let site = if wrap { site.lines(lines) } else { site.name(true).centred(true).height(m::LABEL_ROW) };
        let mut notice = div().flex().flex_col().items_center().gap(px(m::TIGHT)).w_full().max_w(px(limit));
        if fixed + site_height + 32. + m::TIGHT <= room {
            notice = notice.child(
                olo_kit::canvas(|g, b| {
                    icons::paint(g, b, "warning");
                })
                .size(px(32.)),
            );
        }
        let width = style::text_width(reason.to_owned(), style::PLAIN_SIZE, style::ui_font(FontWeight::NORMAL)).ceil() + px(2.);
        let notice = notice.child(heading("Certificate error")).child(site).child(div().w(width).max_w_full().child(StringView::new(reason).lines(2))).child(action.default(true));
        div().flex().size_full().justify_center().items_center().p(px(m::TIGHT)).child(notice)
    }

    fn failure(&self, cx: &Cx<Self>, compact: bool) -> Element {
        let tab = self.tab();
        let mut actions = div().flex().items_center().gap(px(m::SPACING));
        if tab.hung {
            actions = actions.child(button(cx, "Stop Page", "stop-page")).child(button(cx, "Wait", "wait").default(true));
        } else {
            if !self.profile.private && !self.profile.agent && crate::session::address(tab.url()).is_some() {
                actions = actions.child(button(cx, "Open in Chrome…", "chrome"));
            }
            actions = actions.child(button(cx, "Reload", "reload").default(true).enabled(crate::session::address(tab.url()).is_some()));
        }
        let body = div().flex().size_full().justify_center().items_center().p(px(m::TIGHT));
        let mut notice = div().flex().flex_col().items_center().gap(px(m::TIGHT)).w_full().max_w(px(540.));
        let (title, detail) = if tab.hung {
            (tr("The page is not responding."), tr("Stopping the page will lose any unsaved changes."))
        } else if let Some(crate::tabs::PageError::Failed(detail)) = &tab.error {
            (tr("Browser could not open the page."), detail.as_str())
        } else {
            return body.child(notice.child(heading(tr("You stopped this page."))).child(actions));
        };
        let width = style::text_width(detail.to_owned(), style::PLAIN_SIZE, style::ui_font(FontWeight::NORMAL)).ceil() + px(2.);
        let message = div().w(width).max_w_full().child(StringView::new(detail.to_owned()).lines(3));
        if !compact {
            notice = notice.child(
                olo_kit::canvas(|g, b| {
                    icons::paint(g, b, "warning");
                })
                .size(px(32.)),
            );
        }
        body.child(notice.child(heading(title)).child(message).child(actions))
    }

    fn start_page(&self, cx: &Cx<Self>, width: f32, height: f32) -> Element {
        let p = theme::palette();
        let mut page = div().size_full().flex().flex_col().bg(style::c(p.document_background));
        let previous = self.library.previous.iter().any(|w| w.tabs.iter().any(|tab| tab.address().is_some()));
        if previous {
            let title = if self.library.interrupted { tr("Browser closed unexpectedly") } else { tr("From your last session") };
            let count: usize = self.library.previous.iter().map(|w| w.tabs.len()).sum();
            let mut entries = div().flex().flex_col();
            for w in &self.library.previous {
                let selected = &w.tabs[w.selected];
                let Some(url) = selected.address().or_else(|| w.tabs.iter().find_map(|t| t.address())) else { continue };
                let mut line = self.link(cx, selected.title.clone(), url, format!("page:{url}"), false);
                if width > 560. {
                    line = line.child(StringView::new(olo_kit::words::count(w.tabs.len() as u64, "1 tab", "{n} tabs")).dim(true));
                }
                entries = entries.child(line);
            }
            let restored = div()
                .flex()
                .flex_col()
                .gap(px(m::TIGHT))
                .w_full()
                .min_h_0()
                .child(heading(title))
                .child(StringView::new(olo_kit::words::count(count as u64, "1 tab. Select it to load the page.", "{n} tabs. Select a tab to load its page.")).dim(true))
                .child(div().min_h_0().flex_1().child(ScrollView::new(&self.scroll).auto_hide(true).background(p.document_background).child(entries)))
                .child(div().flex().gap(px(m::TIGHT)).justify_end().child(button(cx, "Start Fresh", "forget-session").enabled(self.can_write_library())).child(button(cx, "Review Tabs…", "restore")));
            let pad = if width > 720. { 3. * m::WINDOW_INSET } else { m::SPACING };
            if height > 380. {
                page = page.p(px(pad)).child(div().flex_1()).child(restored.h(px((height * 0.45).min(258.))));
            } else {
                page = page.flex().justify_center().items_center().child(button(cx, title, "restore"));
            }
        } else {
            let (title, detail) = if self.profile.private {
                ("Private Window", "Browser will forget your visits when you close the last private window. Files you save will stay.")
            } else {
                ("Start Page", "Type an address above. Choose Search to send words to the web.")
            };
            let empty = EmptyState::new(title).icon("browser").detail(detail).compact(height < 340.);
            page = page.child(empty);
        }
        page
    }

    fn link(&self, cx: &Cx<Self>, title: String, url: &str, command: String, selected: bool) -> Element {
        let p = theme::palette();
        let show_url = !title.is_empty() && !url.is_empty() && title != url;
        let title = if title.is_empty() { url.to_owned() } else { title };
        let mut row = div()
            .w_full()
            .h(px(m::TOOLBAR_HEIGHT))
            .flex_shrink_0()
            .flex()
            .gap(px(m::SPACING))
            .items_center()
            .px(px(m::SPACING))
            .agent("Link", title.clone())
            .agent_value(url.to_owned())
            .agent_clickable(true)
            .on_click(cx.msg_with(move |_| Msg::Command(command.clone())))
            .child(div().flex_1().min_w_0().child(StringView::new(title).cut(true).bold(selected)));
        if selected {
            row = row.bg(style::c(style::selection_ground(&p, p.document_background, true)));
        }
        if f32::from(cx.viewport_size().width) > 640. && show_url {
            row = row.child(div().flex_1().min_w_0().child(StringView::new(url.to_owned()).dim(true).cut(true)));
        }
        row
    }

    fn engine_panel(&self, cx: &Cx<Self>, width: f32, height: f32) -> Element {
        use crate::about::Status;
        let status = self.engine_check.as_ref().map_or(Status::Checking(0), |check| check.status);
        let detail = match status {
            Status::Checking(_) => "Checking…",
            Status::Ready => "The installed engine matches this Browser build.",
            Status::Missing => "Reinstall Browser to restore the missing engine.",
            Status::Failed => "Browser couldn’t verify Ladybird. Reinstall Browser, then check again.",
        };
        let compact = height < 350.;
        let inset = if compact { m::TIGHT } else { m::SPACING };
        let mut panel = div().flex().flex_col().w_full().max_w(px(484.)).gap(px(inset));
        let versions = format!("{} {}  ·  Ladybird {}", tr("Version"), env!("CARGO_PKG_VERSION"), olo_browser_engine::VERSION);
        let mut header = div().flex().items_center().gap(px(m::SPACING));
        if width >= 420. && !compact {
            header = header.child(
                olo_kit::canvas(|g, bounds| {
                    icons::paint(g, bounds, "browser");
                })
                .size(px(48.))
                .flex_shrink_0(),
            );
        }
        panel = panel.child(
            header
                .child(div().flex_1().min_w_0().flex().flex_col().gap(px(m::TIGHT)).child(heading("About Browser")).child(StringView::new(versions).dim(true).wrap(true)))
                .child(tool(cx, "dismiss", "Close", true, false)),
        );
        let mut body = div().flex().flex_col().gap(px(m::TIGHT));
        if !compact {
            body = body.child(StringView::new("Browser and Ladybird update together.").wrap(true));
        }
        let mut result = StringView::new(detail).wrap(true);
        if matches!(status, Status::Missing | Status::Failed) {
            result = result.color(style::c(theme::palette().failure));
        }
        body = body.child(result);
        if let Status::Checking(percent) = status {
            body = body.child(StatusBar::new(f32::from(percent) / 100.).color(style::neutral_bar(&theme::palette())));
        }
        let ordinary = !self.profile.private && !self.profile.agent;
        let fallback = ordinary && matches!(status, Status::Missing | Status::Failed) && self.tab().state.certificate_error.is_none() && crate::session::address(self.tab().url()).is_some();
        let mut footer = div().flex().flex_wrap().gap(px(m::TIGHT)).items_center().justify_end();
        if fallback {
            footer = footer.child(button(cx, "Open in Chrome…", "chrome"));
        } else if ordinary && !self.library.previous.is_empty() {
            footer = footer.child(button(cx, "Restore Session…", "restore"));
        }
        footer = footer.child(button(cx, "About Olo Desktop…", "about-desktop")).child(button(cx, "Check Again", "about-engine").enabled(!matches!(status, Status::Checking(_))));
        div().size_full().flex().justify_center().items_center().p(px(inset)).child(panel.child(body).child(footer))
    }

    fn panel_body(&self, panel: Panel, cx: &Cx<Self>, width: f32, height: f32) -> Element {
        let p = theme::palette();
        let title = match panel {
            Panel::Engine => return self.engine_panel(cx, width, height),
            Panel::Print => return self.print_body(cx, width, height),
            Panel::Suggestions => tr("On this computer"),
            Panel::History => tr("History"),
            Panel::Bookmarks => tr("Bookmarks"),
            Panel::Site => tr("Site Permissions"),
            Panel::Downloads => tr("Downloads"),
            Panel::Recovery => tr("From your last session"),
        };
        let narrow = width < 560.;
        let compact = height < 326.;
        let mut rows = div().flex().flex_col();
        let mut footer = div().flex().gap(px(m::TIGHT)).items_center().justify_end();
        let mut has_footer = false;
        match panel {
            Panel::Engine | Panel::Print => unreachable!(),
            Panel::Suggestions => {
                let choices = self.suggestions(cx);
                for (i, choice) in choices.into_iter().enumerate() {
                    let line = self.link(cx, choice.label, &choice.url, choice.command, self.suggestion == i).child(StringView::new(choice.kind).dim(true));
                    if let Some(url) = choice.history {
                        rows = rows.child(
                            div()
                                .flex()
                                .items_center()
                                .pr(px(m::TIGHT))
                                .child(div().flex_1().min_w_0().child(line))
                                .child(button(cx, "Remove", format!("forget:{}", url.as_str())).enabled(self.can_write_library()).small().beside(style::PLAIN_SIZE)),
                        );
                    } else {
                        rows = rows.child(line);
                    }
                }
                let words = self.address.read(cx).text().trim();
                if !words.is_empty() {
                    let text = if narrow { tr("Search").to_owned() } else { olo_kit::tr!("Search {} for “{}”", crate::preferences::options().search.name(), words) };
                    footer = footer.child(button(cx, text, "search").max_width((width - 2. * m::WINDOW_INSET).max(80.)));
                    has_footer = true;
                }
            }
            Panel::History | Panel::Bookmarks => {
                let history = panel == Panel::History;
                let places = if history { &self.library.recent } else { &self.library.bookmarks };
                let mut last = None;
                for place in places {
                    let group = if history { day(place.visited) } else { place.folder.clone() };
                    if !group.is_empty() && last.as_deref() != Some(group.as_str()) {
                        rows = rows.child(div().px(px(m::SPACING)).pt(px(m::SPACING)).child(heading(group.clone())));
                        last = Some(group);
                    }
                    let url = place.url.as_str();
                    let mut row = div().flex().items_center().pr(px(m::TIGHT)).child(div().flex_1().min_w_0().child(self.link(cx, place.title.clone(), url, format!("page:{url}"), false)));
                    if history {
                        row = row.child(button(cx, "Remove", format!("forget:{url}")).enabled(self.can_write_library()).small().beside(style::PLAIN_SIZE));
                    }
                    rows = rows.child(row);
                }
                if places.is_empty() {
                    rows = rows.child(div().p(px(m::SPACING)).child(StringView::new(if history { "No recent pages." } else { "No bookmarks yet." }).dim(true)));
                } else if history {
                    has_footer = true;
                    footer = footer.child(button(cx, "Clear History…", "forget").enabled(self.can_write_library()));
                }
            }
            Panel::Recovery => {
                for window in &self.library.previous {
                    for tab in &window.tabs {
                        if let Some(url) = tab.address() {
                            rows = rows.child(self.link(cx, tab.title.clone(), url, format!("page:{url}"), false));
                        }
                    }
                }
                has_footer = true;
                footer = footer.child(button(cx, "Start Fresh", "forget-session").enabled(self.can_write_library())).child(button(cx, "Restore Windows", "restore-all"));
            }
            Panel::Site => {
                let tab = self.tab();
                rows = rows.p(px(m::SPACING)).gap(px(m::SPACING)).child(heading(tab.origin()).wrap(true)).child(StringView::new(if tab.committed.starts_with("https:") {
                    "HTTPS connection"
                } else {
                    "This connection is not encrypted."
                }));
                for permission in &tab.state.permissions {
                    let name = match permission.name.as_str() {
                        "camera" => tr("Camera"),
                        "microphone" => tr("Microphone"),
                        "geolocation" => tr("Location"),
                        "notifications" => tr("Notifications"),
                        _ => continue,
                    };
                    let label = if permission.live {
                        tr("Allowed once")
                    } else {
                        match permission.decision {
                            Some(0) => tr("Allowed"),
                            Some(2) => tr("Blocked"),
                            _ => tr("Ask"),
                        }
                    };
                    rows = rows.child(div().flex().items_center().gap(px(m::TIGHT)).child(StringView::new(name)).child(div().flex_1()).child(StringView::new(label).dim(true)));
                }
                for device in [tab.capture.camera.as_ref().filter(|_| tab.state.camera), tab.capture.microphone.as_ref().filter(|_| tab.state.microphone)].into_iter().flatten() {
                    rows = rows.child(StringView::new(device.clone()).bold(true).cut(true));
                }
                if tab.state.location {
                    rows = rows.child(StringView::new("Using location").bold(true));
                }
                if let Some(share) = &tab.capture.display {
                    rows = rows.child(StringView::new(share.label()).bold(true));
                }
                if tab.state.camera || tab.state.microphone || tab.state.location || tab.capture.display.is_some() {
                    rows = rows.child(button(cx, "Stop Capture", "stop-capture"));
                }
                rows = rows.child(heading("Privacy Shield").cut(true));
                if let (Some(enabled), Some(site)) = (tab.state.shield, tab.state.shield_site.as_ref()) {
                    let detail = if enabled { olo_kit::tr!("On for {}", site) } else { olo_kit::tr!("Off for {}", site) };
                    let count = olo_kit::words::count(u64::from(tab.state.blocked), "1 request blocked", "{n} requests blocked");
                    rows = rows.child(StringView::new(detail).cut(true)).child(StringView::new(count).dim(true).cut(true));
                    if !self.profile.agent {
                        rows = rows.child(button(cx, if enabled { "Turn Off for This Site" } else { "Turn On for This Site" }, "shield"));
                    }
                } else {
                    rows = rows.child(StringView::new("Privacy Shield is unavailable for this page.").cut(true));
                }
                if !self.profile.agent && tab.requested && !tab.origin().is_empty() {
                    rows = rows.child(button(cx, "Clear Site Data…", "clear-site-data"));
                }
                footer = footer.child(button(cx, "Reset Permissions", "reset-permissions"));
                has_footer = true;
            }
            Panel::Downloads => {
                if self.downloads.is_empty() {
                    rows = rows.child(div().p(px(m::SPACING)).child(StringView::new("No downloads yet.").dim(true)));
                }
                for (id, download) in self.downloads.iter().rev() {
                    let name = crate::downloads::file_name(&download.path);
                    let state = match download.status {
                        0 => tr("Downloading…"),
                        1 => tr("Paused"),
                        2 => tr("Complete"),
                        3 => tr("Cancelled"),
                        _ => tr("Failed"),
                    };
                    let total = download.total.filter(|t| *t > 0 && download.status <= 1);
                    let size = match total {
                        Some(n) => files::format_progress(download.received.min(n), n),
                        None => files::format_size(download.received),
                    };
                    let mut text = format!("{state} · {size}");
                    if download.status == 0
                        && let Some(rate) = download.rate.filter(|n| *n > 0)
                    {
                        text.push_str(&format!(" · {}/s", files::format_size(rate)));
                    }
                    let mut line = div().flex().gap(px(m::TIGHT)).items_center();
                    match download.status {
                        0 if download.resumable => line = line.child(button(cx, "Pause", format!("pause:{id}")).small()),
                        1 => line = line.child(button(cx, "Resume", format!("resume:{id}")).small().enabled(download.resumable)),
                        2 => line = line.child(button(cx, "Show in Tracker", format!("reveal:{id}")).small()),
                        _ => {}
                    }
                    if download.status <= 1 {
                        line = line.child(button(cx, "Cancel", format!("cancel:{id}")).small());
                    }
                    let mut row = div()
                        .p(px(m::SPACING))
                        .flex()
                        .flex_col()
                        .gap(px(m::TIGHT))
                        .child(heading(name).name(true))
                        .child(StringView::new(download.url.clone()).name(true).dim(true))
                        .child(StringView::new(download.error.clone().unwrap_or(text)).cut(true));
                    if let Some(n) = total {
                        row = row.child(StatusBar::new(download.received.min(n) as f32 / n as f32).color(style::neutral_bar(&p)));
                    }
                    if download.status <= 2 {
                        row = row.child(line);
                    }
                    rows = rows.child(row);
                }
            }
        }
        let pad = if narrow || compact { m::TIGHT } else { m::WINDOW_INSET };
        let mut header = div().h(px(m::CONTROL_HEIGHT)).flex_shrink_0().flex().items_center().child(div().min_w_0().flex_1().child(heading(title)));
        if panel == Panel::Suggestions && !narrow {
            header = header.child(StringView::new("Local matches").dim(true));
        }
        header = header.child(tool(cx, "dismiss", "Close", true, false));
        let mut body = div()
            .flex()
            .flex_col()
            .p(px(pad))
            .gap(px(m::TIGHT))
            .size_full()
            .child(header)
            .child(div().min_h_0().flex_1().child(ScrollView::new(&self.scroll).auto_hide(true).background(p.document_background).child(rows)));
        if has_footer {
            body = body.child(footer);
        }
        body
    }
}

fn day(unix: i64) -> String {
    olo_kit::clock::local(unix).date()
}
