//! Each file manager browses the host's home in Tracker's folder view. Its row
//! stays with the project where it opened. All projects on that host share one
//! folders stream. The first request opens it and the last close starts the
//! [`FILES_LINGER`] delay. After a reconnect each view lists and follows its folder again.
//!
//! A path an agent's, a person's or a job's terminal names is asked of the host on the
//! same stream (`file_manager::look`, request 89), read against that terminal's folder,
//! and a click on one the host has shows it here ([`ArmadaApp::show_path`]).

use super::*;
use std::path::PathBuf;

use crate::{
    file_manager::FileManager,
    terminal_view::{FoundPath, PathAsk, PathLook},
};
use olo_folder_view::{FolderAsk, SavedFolder, ViewMode, folder::FolderMsg};

/// Whose terminal asked of a path: the agent's (a person's terminal too), or the Jobs
/// view's.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PathsOf {
    Agent,
    Job,
}

/// `path`, as a terminal's text names it, as the host's file managers ask it: a full path
/// or one from home as it is, any other read against `folder` (the terminal's: none where
/// it has none, and the path can't be read).
fn path_from(path: &str, folder: Option<&str>) -> Option<String> {
    if path.starts_with('/') || path == "~" || path.starts_with("~/") {
        return Some(path.to_owned());
    }
    let folder = folder.filter(|f| !f.is_empty())?.trim_end_matches('/');
    let mut rest = path;
    while let Some(after) = rest.strip_prefix("./") {
        rest = after;
    }
    Some(format!("{folder}/{rest}"))
}

impl ArmadaApp {
    /// The file manager shown, if one is.
    pub(crate) fn shown_file_manager(&self) -> Option<&FileManager> {
        let id = self.selected_files?;
        self.project_file_managers().find(|f| f.id == id)
    }

    pub(crate) fn project_file_managers(&self) -> impl DoubleEndedIterator<Item = &FileManager> {
        self.file_managers.iter().filter(|f| self.config.active_host_id.as_ref() == Some(&f.host) && f.tree_id == self.active_tree)
    }

    /// Older windows saved only the host. The first project the host shows owns these
    /// managers, including any opened before there was a project to choose.
    pub(crate) fn place_file_managers(&mut self) {
        if let (Some(host), Some(tree)) = (&self.connected_host_id, &self.active_tree) {
            for fm in &mut self.file_managers {
                if &fm.host == host && fm.tree_id.is_none() {
                    fm.tree_id = Some(tree.clone());
                }
            }
        }
        if self.selected_files.is_some() && self.shown_file_manager().is_none() {
            self.selected_files = None;
        }
    }

    /// A file manager of `host`'s at `path`, added to the side list (not yet shown).
    pub(crate) fn add_file_manager(&mut self, host: &str, tree_id: Option<String>, path: PathBuf, kept: Option<SavedFolder>, cx: &mut Cx<Self>) -> u64 {
        let label = self.config.hosts.iter().find(|h| h.id == host).map_or_else(|| host.to_owned(), crate::config::HostEntry::shown_label);
        // (Its home's full path once the host has said it: a full path typed is taken
        // from it.)
        let home = if self.connected_host_id.as_deref() == Some(host) { self.host_home() } else { String::new() };
        let view = kept.as_ref().map_or(ViewMode::List, |k| k.view);
        let to = cx.messenger().map(Msg::FileManager);
        let fm = FileManager::new(&to, host, tree_id, &label, &home, path, view, self.hidden_files, kept, cx);
        let id = fm.id;
        self.file_managers.push(fm);
        id
    }

    /// A path terminal `of`'s text names (`ask`), read against its folder (`folder`: its
    /// agent's or job's), asked of the host connected to on a worker: the answer to the
    /// terminal ([`Msg::PathLooked`]).
    pub(crate) fn look_path(&mut self, of: PathsOf, ask: PathAsk, folder: Option<String>, cx: &mut Cx<Self>) {
        let PathAsk { written, path, host: on } = ask;
        let Some(host) = self.connected_host_id.clone() else {
            let look = Err(olo_kit::tr!("This host isn’t connected.").to_owned());
            return self.path_looked(of, written, look, None, cx);
        };
        // (Its daemon older than file managers: asked nothing, and said so where it's clicked.)
        if !self.status.as_ref().is_some_and(|s| s.home_files) {
            let look = Err(olo_kit::tr!("This host’s Olo Agent Armada is older: update it to see its files.").to_owned());
            return self.path_looked(of, written, look, None, cx);
        }
        let Some(path) = path_from(&path, folder.as_deref()) else { return self.path_looked(of, written, Ok(None), None, cx) };
        let asked = host.clone();
        cx.work(move || crate::file_manager::look(&asked, &path, on.as_deref()), move |look| Msg::PathLooked(of, written, look, Some(host)));
    }

    /// What the host (`host`: none, none was asked) said of a path terminal `of` asked of,
    /// written `written`, told to the terminal. The host's stream is let go a while after,
    /// where no file manager of its holds it.
    pub(crate) fn path_looked(&mut self, of: PathsOf, written: String, look: PathLook, host: Option<String>, cx: &mut Cx<Self>) {
        if let Some(host) = host.filter(|h| !self.file_managers.iter().any(|f| f.host == *h)) {
            cx.after(FILES_LINGER, Msg::FileManagersGone(host));
        }
        let term = match of {
            PathsOf::Agent => &self.terminal,
            PathsOf::Job => &self.jobs_pane.output,
        };
        term.update(cx, move |t, cx| t.path_looked(&written, look, cx));
    }

    /// Show a terminal path in this project's file manager. Open a folder or
    /// select a file and scroll it into view. One
    /// already at that folder shows it (the one in front, else the last opened, which is
    /// the one a person most likely opened for it); else a new one, as New File Manager
    /// makes it.
    pub(crate) fn show_path(&mut self, found: FoundPath, cx: &mut Cx<Self>) {
        let Some(host) = self.connected_host_id.clone() else { return };
        let folder = match found.folder {
            true => found.path.clone(),
            false => found.path.rsplit_once('/').map_or_else(|| "~".to_owned(), |(folder, _)| folder.to_owned()),
        };
        let at = |f: &FileManager| f.host == host && f.place == folder;
        let open = self.shown_file_manager().filter(|f| at(f)).or_else(|| self.project_file_managers().rev().find(|f| at(f))).map(|f| f.id);
        let id = open.unwrap_or_else(|| self.add_file_manager(&host, self.active_tree.clone(), crate::file_manager::view_path(&host, &folder), None, cx));
        if !found.folder
            && let Some(fm) = self.file_managers.iter().find(|f| f.id == id)
        {
            fm.view.send(cx, FolderMsg::Select(vec![crate::file_manager::view_path(&host, &found.path)]));
        }
        self.show_file_manager(id, cx);
    }

    /// File manager `id` shown where the agent's terminal is, with the keyboard.
    pub(crate) fn show_file_manager(&mut self, id: u64, cx: &mut Cx<Self>) {
        if !self.project_file_managers().any(|f| f.id == id) {
            return;
        }
        self.reveal_side_selection |= self.selected_files != Some(id);
        self.selected_files = Some(id);
        if self.tab != MainTab::Agent {
            self.handle(Msg::SelectTab(MainTab::Agent.index()), cx);
        }
        self.side_pane.show_rest();
        self.give_agent_keyboard(cx);
        self.keep_agent_row();
        cx.invalidate();
    }

    /// Close the manager and show a neighbour in the same project. The folder stream
    /// stays open while any project on the host still needs it.
    pub(crate) fn close_file_manager(&mut self, id: u64, cx: &mut Cx<Self>) {
        let Some(at) = self.file_managers.iter().position(|f| f.id == id) else { return };
        self.stop_uploads_in(id, cx);
        let gone = self.file_managers.remove(at);
        crate::file_manager::forget_view(id);
        if self.selected_files == Some(id) {
            self.selected_files = None;
            let next = self.file_managers[..at].iter().rev().chain(&self.file_managers[at..]).find(|f| f.host == gone.host && f.tree_id == gone.tree_id).map(|f| f.id);
            match next {
                Some(next) => self.show_file_manager(next, cx),
                None => {
                    self.sync_terminal_for_selected(cx);
                    self.give_agent_keyboard(cx);
                }
            }
        }
        if self.file_managers.iter().any(|f| f.host == gone.host) {
            self.follow_host(&gone.host);
        } else {
            cx.after(FILES_LINGER, Msg::FileManagersGone(gone.host));
        }
        cx.invalidate();
    }

    /// What `host`'s file managers show, followed on its stream.
    fn follow_host(&self, host: &str) {
        let watched = self.file_managers.iter().filter(|f| f.host == host).flat_map(|f| olo_folder_view::info_of(f.id).map(|i| i.watched).unwrap_or_default());
        crate::file_manager::follow(host, crate::file_manager::followed(watched));
    }

    /// `host` is connected now: its file managers know its home and list again (the
    /// stream opened by the first, and what they show followed again).
    pub(crate) fn file_managers_reached(&mut self, host: &str, home: &str, cx: &mut Cx<Self>) {
        for fm in self.file_managers.iter().filter(|f| f.host == host) {
            let home = home.to_owned();
            fm.view.update(cx, move |v, _| {
                if let Some(pane) = &mut v.pane {
                    pane.within_full = home;
                }
            });
            fm.view.send(cx, FolderMsg::Reload(self.hidden_files));
        }
    }

    /// `host`'s connection ended and the app connects again: its file managers keep what
    /// they show and say it is connecting (listed again once it is: `file_managers_reached`).
    pub(crate) fn file_managers_reconnecting(&mut self, host: &str, cx: &mut Cx<Self>) {
        crate::file_manager::reconnecting(host);
        for fm in self.file_managers.iter().filter(|f| f.host == host) {
            fm.view.update(cx, |v, cx| {
                v.remote_state = Some(olo_folder_view::remote::HostState::Reconnecting);
                cx.invalidate();
            });
        }
    }

    /// The host connected to is no longer: its file managers say so.
    pub(crate) fn file_managers_disconnected(&mut self, host: &str, cx: &mut Cx<Self>) {
        crate::file_manager::disconnected(host);
        for fm in self.file_managers.iter().filter(|f| f.host == host) {
            fm.view.send(cx, FolderMsg::Reload(self.hidden_files));
        }
    }

    /// What a file manager's view asked of the app.
    pub(crate) fn file_manager_asked(&mut self, source: Option<u64>, ask: FolderAsk, cx: &mut Cx<Self>) {
        match ask {
            FolderAsk::Told(id) => {
                let Some(fm) = self.file_managers.iter_mut().find(|f| f.id == id) else { return };
                fm.told();
                let host = fm.host.clone();
                self.follow_host(&host);
                cx.invalidate();
            }
            FolderAsk::Closed(id) => self.close_file_manager(id, cx),
            FolderAsk::Incoming { win, from, dest, files } => self.upload_incoming(win, from, dest, files, cx),
            // (Several folders opened at once: a file manager each, the last shown.)
            FolderAsk::Open { path, .. } | FolderAsk::NewWindow(path, _) => {
                if let Some(host) = olo_kit_base::tracker::RexPath::from_remote_path(&path).filter(|r| r.scheme == olo_kit_base::tracker::RemoteScheme::Armada).map(|r| r.host) {
                    let tree = match source {
                        Some(id) => {
                            let Some(parent) = self.file_managers.iter().find(|f| f.id == id && f.host == host) else { return };
                            parent.tree_id.clone()
                        }
                        None => self.active_tree.clone(),
                    };
                    let id = self.add_file_manager(&host, tree, path, None, cx);
                    self.show_file_manager(id, cx);
                }
            }
            FolderAsk::GoIn { win, path } => {
                if let Some(fm) = self.file_managers.iter().find(|f| f.id == win) {
                    fm.view.send(cx, FolderMsg::GoTo(path));
                }
            }
            FolderAsk::Hidden => {
                self.hidden_files = !self.hidden_files;
                for fm in &self.file_managers {
                    fm.view.send(cx, FolderMsg::Reload(self.hidden_files));
                }
            }
            FolderAsk::ReloadAll => {
                for fm in &self.file_managers {
                    fm.view.send(cx, FolderMsg::Reload(self.hidden_files));
                }
            }
            // (Go to File or Folder: here, the shown one's location, edited.)
            FolderAsk::GoTo(_) => {
                if let Some(fm) = self.shown_file_manager() {
                    fm.view.update(cx, |v, cx| v.run("edit-location", cx));
                }
            }
            FolderAsk::Said(text) => self.say(text, true, cx),
            // Other file changes, Quick Look and Get Info have no action here.
            _ => {}
        }
    }

    /// Keep the last listing visible while this host reconnects. The folder
    /// view shows the interruption and reloads when its stream opens again.
    fn showing_folders_of(&self, host: &str) -> bool {
        self.connected_host_id.as_deref() == Some(host) && (self.conn.is_some() || self.reconnect_try > 0 && !self.leaving_host())
    }

    /// The file manager `id`, where an agent's terminal shows: or why it can't show its
    /// host's home (the host not connected, or its daemon older than file managers).
    pub(crate) fn build_file_manager_pane(&mut self, id: u64, cx: &mut Cx<Self>, avail_w: f32, avail_h: f32) -> Element {
        let compact = avail_w < 460.0 || avail_h < 280.0;
        let Some(fm) = self.file_managers.iter().find(|f| f.id == id) else { return div().into_element() };
        if !self.showing_folders_of(&fm.host) {
            return armada_empty_well("folder", "Not Connected", "Connect to this host to see its files.", compact);
        }
        if !self.status.as_ref().is_some_and(|s| s.home_files) {
            let update = Button::new("Update…")
                .default(self.page_default())
                .tip("Runs set-up again for this host: its daemon is updated in place and its agents keep running.")
                .on_click(cx.msg(Msg::UpdateHost));
            return armada_empty_well_with("folder", "This host’s Olo Agent Armada is older", "Update it to see its files.", compact, 340.0, vec![update.into_element()]);
        }
        let enabled = self.files_can_upload(&fm.host);
        if fm.view.read(cx).pane.as_ref().is_some_and(|pane| pane.incoming_files != enabled) {
            fm.view.update(cx, |view, _| {
                if let Some(pane) = &mut view.pane {
                    pane.incoming_files = enabled;
                }
            });
        }
        let Some(progress) = self.upload_progress(id, compact, cx) else {
            return div().size_full().child(&fm.view).into_element();
        };
        div()
            .size_full()
            .flex()
            .flex_col()
            .gap(px(m::TIGHT))
            .child(div().flex_1().min_h_0().w_full().child(&fm.view))
            .child(div().w_full().px(px(m::SPACING)).pb(px(m::TIGHT)).child(progress))
            .into_element()
    }

    /// A file manager's row in the side list: a folder where an agent's state mark is, in the
    /// row's secondary ink (the palette's, so each theme has it), its folder's name, and
    /// where it is in the host's home (or why it shows nothing).
    pub(crate) fn paint_file_manager_row(&self, fm: &FileManager, cell: &mut Cell, g: &mut Painter) {
        let p = theme::palette();
        let b = cell.bounds;
        let x0 = b.left() + px(m::CELL_INSET);
        let y1 = b.top() + px(13.0);
        let ink = if cell.selected { cell.text_color } else { style::secondary_text(&p) };
        paint_folder_mark(g, point(x0 + px(4.0), y1), ink);

        let text_x = x0 + px(14.0);
        let right = b.right() - px(m::CELL_INSET);
        let name = if fm.place == "~" { olo_kit::words::tr("Home").to_owned() } else { fm.place.rsplit('/').next().unwrap_or(&fm.place).to_owned() };
        // (A name cut in its middle, its end kept: "billing-api-…-v2" told from "-v1".)
        style::label_fit_name(g, text_x, y1, style::Align::Left, name.clone(), style::PLAIN_SIZE, style::ui_font(FontWeight::BOLD), cell.text_color, (right - text_x).max(px(20.0)));

        let sub = if self.showing_folders_of(&fm.host) { fm.place.clone() } else { olo_kit::words::tr("Not connected").to_owned() };
        let sub_color = if cell.selected { cell.text_color.opacity(0.85) } else { style::secondary_text(&p) };
        style::label_fit_words(g, text_x, b.top() + px(28.0), style::Align::Left, sub.clone(), style::SMALL_SIZE, style::ui_font(FontWeight::NORMAL), sub_color, (right - text_x).max(px(20.0)));
        cell.say(olo_kit::tr!("File manager: {}, {}", name, sub));
    }
}

/// A folder's silhouette, 9 by 7 points round `center` in `ink`: its tab on its back's
/// left, as the agents' state marks are drawn where this is.
fn paint_folder_mark(g: &mut Painter, center: olo_kit::Point<Pixels>, ink: Hsla) {
    let (l, t) = (center.x - px(4.5), center.y - px(3.5));
    let back = style::snap(g, Bounds::from_corners(point(l, t + px(1.0)), point(l + px(9.0), t + px(7.0))));
    let tab = style::snap(g, Bounds::from_corners(point(l, t), point(l + px(4.0), t + px(1.0))));
    style::fill_rect(g, tab, ink);
    style::fill_rect(g, back, ink);
}
