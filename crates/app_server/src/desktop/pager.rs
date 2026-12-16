//! Deskbar subscribes to geometry separately from titles and focus.
//! Compare each window in stacking order during the normal windows pass.
use super::*;
use olo_protocol::{EventKind, Frame, WorkspaceMapWindow};

pub(crate) struct Map {
    output: Output,
    area: Rectangle<i32, Logical>,
    revision: u64,
    windows: Vec<WorkspaceMapWindow>,
    seen: usize,
    changed: bool,
}

impl Map {
    pub(crate) fn event(&self) -> Event {
        Event::WorkspaceMapChanged { output: self.output.name(), revision: self.revision, windows: self.windows.clone() }
    }

    fn push(&mut self, window: WorkspaceMapWindow) {
        if let Some(old) = self.windows.get_mut(self.seen) {
            if *old != window {
                *old = window;
                self.changed = true;
            }
        } else {
            self.windows.push(window);
            self.changed = true;
        }
        self.seen += 1;
    }
}

fn visible(w: &WindowElement) -> bool {
    w.alive() && !w.meta().minimized.get() && !w.meta().pip.get() && !(w.decorated() && w.decoration().behind)
}

impl<B: Backend + 'static> AnvilState<B> {
    fn shows_pagers(&self) -> bool {
        let bar = &self.settings.deskbar;
        !bar.pagers_omitted.0 && !bar.spot().is_row() && !bar.is_folded() && bar.widgets.iter().any(|w| w.is_pager()) && self.screen_hidden().is_none()
    }

    fn pager_area(&self, output: &Output) -> Option<Rectangle<i32, Logical>> {
        if self.displays_off.contains(output) || self.dark_anyway(output) {
            return None;
        }
        self.space.output_geometry(output)
    }

    pub(super) fn begin_maps(&mut self) -> Vec<Map> {
        let mut maps = std::mem::take(&mut self.ipc.maps);
        let wanted = self.shows_pagers() && self.ipc.wanted(EventKind::WorkspaceMap);
        maps.retain_mut(|map| {
            if wanted && let Some(area) = self.pager_area(&map.output) {
                map.changed = map.area != area;
                map.area = area;
                map.seen = 0;
                return true;
            }
            self.ipc.broadcast(Event::WorkspaceMapChanged { output: map.output.name(), revision: 0, windows: Vec::new() });
            false
        });
        if wanted {
            for output in self.space.outputs() {
                if !maps.iter().any(|m| &m.output == output)
                    && let Some(area) = self.pager_area(output)
                {
                    maps.push(Map { output: output.clone(), area, revision: 0, windows: Vec::new(), seen: 0, changed: true });
                }
            }
        }
        maps
    }

    pub(super) fn finish_maps(&mut self, mut maps: Vec<Map>) {
        for m in &mut maps {
            if m.changed || m.seen != m.windows.len() {
                m.windows.truncate(m.seen);
                // Old presses must also expire across an in-place restart.
                self.ipc.map_revision = self.ipc.map_revision.wrapping_add(1).max(1);
                m.revision = self.ipc.map_revision;
                self.ipc.broadcast(m.event());
            }
        }
        self.ipc.maps = maps;
    }

    fn outline(&self, w: &WindowElement, workspace: u32, at: Option<Point<i32, Logical>>, map: &Map) -> WorkspaceMapWindow {
        let frame = if w.meta().fullscreen.get() && crate::shell::shown_fullscreen(&self.space, &map.output).as_ref() == Some(w) {
            map.area
        } else {
            Rectangle::new(at.unwrap_or_else(|| w.meta().saved_location.get()), w.geometry().size)
        };
        WorkspaceMapWindow { id: w.id(), workspace, all_workspaces: w.meta().all_workspaces.get(), frame: Frame { x: frame.loc.x, y: frame.loc.y, width: frame.size.w, height: frame.size.h } }
    }

    pub(super) fn map_window(&self, maps: &mut [Map], w: &WindowElement, display: Option<&Output>, workspace: u32, at: Option<Point<i32, Logical>>) {
        if let Some(map) = maps.iter_mut().find(|m| Some(&m.output) == display)
            && visible(w)
        {
            map.push(self.outline(w, workspace, at, map));
        }
    }

    /// A stale drop must never clamp to a different workspace, move to a
    /// different screen or turn off Show on All Workspaces.
    pub(crate) fn pager_action(&mut self, widget: u32, output: &str, revision: u64, index: u32, window: Option<u64>) -> bool {
        if !self.shows_pagers() || index >= self.settings.workspace_count || !self.settings.deskbar.get(widget).is_some_and(|w| w.is_pager()) {
            return false;
        }
        let Some(map) = self.ipc.maps.iter().find(|m| m.revision == revision && m.output.name() == output) else { return false };
        let display = map.output.clone();
        if self.pager_area(&display) != Some(map.area) {
            return false;
        }
        let Some(id) = window else {
            self.switch_workspace_on(&display, index);
            return true;
        };
        let Some(w) = self.window_by_id(id) else { return false };
        if !visible(&w) || w.meta().all_workspaces.get() || self.display_of(&w).as_ref() != Some(&display) {
            return false;
        }
        let source = self.workspace_of(&w);
        if source == index || !map.windows.contains(&self.outline(&w, source, self.space.element_location(&w), map)) {
            return false;
        }
        // Parked tabs have left the live group table. Match their group
        // key only on this workspace and move the visible tab last.
        let mut moving = Vec::new();
        if self.groupable(&w)
            && let Some(key) = self.group_key(&w)
        {
            for other in self.all_windows() {
                if other != w
                    && self.groupable(&other)
                    && !other.meta().minimized.get()
                    && self.group_key(&other).as_ref() == Some(&key)
                    && self.display_of(&other).as_ref() == Some(&display)
                    && self.workspace_of(&other) == source
                {
                    if other.meta().all_workspaces.get() || other.meta().pip.get() {
                        return false;
                    }
                    moving.push(other);
                }
            }
        }
        moving.push(w);
        self.remember_moves(&moving, &format!("Move to Workspace {}", index + 1));
        for tab in moving {
            tab.meta().moved_by_hand();
            self.move_to_workspace(&tab, index);
        }
        true
    }
}
