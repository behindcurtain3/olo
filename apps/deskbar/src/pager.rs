use olo_kit::{Bounds, FontWeight, Painter, Pixels, Point, agent, metrics, style, theme};
use olo_protocol::{Client, OutputInfo, Reply, Request, WorkspaceMapWindow};

use crate::rect;

#[derive(Clone)]
pub struct Press {
    pub widget: u32,
    pub output: String,
    pub revision: u64,
    pub count: u32,
    pub captured: bool,
    pub at: Point<Pixels>,
    pub position: Point<Pixels>,
    pub workspace: u32,
    pub window: Option<u64>,
}

#[derive(Clone)]
pub struct Cell {
    pub workspace: u32,
    pub bounds: Bounds<Pixels>,
    pub windows: Vec<(u64, Bounds<Pixels>, bool)>,
}

pub fn contains(bounds: Bounds<Pixels>, point: Point<Pixels>) -> bool {
    point.x >= bounds.left() && point.x < bounds.right() && point.y >= bounds.top() && point.y < bounds.bottom()
}

pub fn cells(bounds: Bounds<Pixels>, current: u32, count: u32, output: Option<&OutputInfo>, windows: &[WorkspaceMapWindow]) -> Vec<Cell> {
    let count = count.max(1);
    let first = current.min(count - 1).saturating_sub(9);
    let count = (count - first).min(10);
    let columns = if count == 4 { 2 } else { count.min(3) };
    let rows = count.div_ceil(columns);
    let gap = metrics::TIGHT;
    let width = ((f32::from(bounds.size.width) - gap * (columns + 1) as f32) / columns as f32).max(0.0);
    let height = ((f32::from(bounds.size.height) - gap * (rows + 1) as f32) / rows as f32).max(0.0);
    let (inner_width, inner_height) = ((width - 4.0).max(0.0), (height - 4.0).max(0.0));
    let dimensions = output.and_then(|o| {
        let mode = o.current_mode.as_ref()?;
        if o.scale <= 0.0 {
            return None;
        }
        let (w, h) = if o.rotation == 90 || o.rotation == 270 { (mode.height, mode.width) } else { (mode.width, mode.height) };
        Some((o.position, w as f32 / o.scale as f32, h as f32 / o.scale as f32))
    });
    let mut cells: Vec<_> = (0..count)
        .map(|workspace| {
            let x = f32::from(bounds.left()) + gap + (workspace % columns) as f32 * (width + gap);
            let y = f32::from(bounds.top()) + gap + (workspace / columns) as f32 * (height + gap);
            let cell = rect(x, y, width, height);
            Cell { workspace: first + workspace, bounds: cell, windows: Vec::new() }
        })
        .collect();
    let Some((origin, display_width, display_height)) = dimensions else { return cells };
    if display_width <= 0. || display_height <= 0. {
        return cells;
    }
    for window in windows {
        let targets = if window.all_workspaces {
            &mut cells[..]
        } else if let Some(index) = window.workspace.checked_sub(first).filter(|i| *i < count) {
            std::slice::from_mut(&mut cells[index as usize])
        } else {
            continue;
        };
        for cell in targets {
            let x = f32::from(cell.bounds.left());
            let y = f32::from(cell.bounds.top());
            let frame = window.frame;
            let left = (frame.x.saturating_sub(origin.0) as f32 / display_width).clamp(0.0, 1.0);
            let top = (frame.y.saturating_sub(origin.1) as f32 / display_height).clamp(0.0, 1.0);
            let right = (frame.x.saturating_add(frame.width).saturating_sub(origin.0) as f32 / display_width).clamp(0.0, 1.0);
            let bottom = (frame.y.saturating_add(frame.height).saturating_sub(origin.1) as f32 / display_height).clamp(0.0, 1.0);
            if right > left && bottom > top && inner_width > 0.0 && inner_height > 0.0 {
                cell.windows.push((window.id, rect(x + 2.0 + left * inner_width, y + 2.0 + top * inner_height, (right - left) * inner_width, (bottom - top) * inner_height), !window.all_workspaces));
            }
        }
    }
    cells
}

/// Reuse the projected outlines while the clock, pointer or other
/// widgets repaint. A new event replaces the entire display's cache.
pub struct Map {
    pub revision: u64,
    pub windows: Vec<WorkspaceMapWindow>,
    pub cache: std::cell::RefCell<std::collections::HashMap<u32, Projection>>,
}

pub struct Projection {
    bounds: Bounds<Pixels>,
    current: u32,
    count: u32,
    cells: std::sync::Arc<Vec<Cell>>,
}

impl Map {
    pub fn projected(&self, widget: u32, bounds: Bounds<Pixels>, current: u32, count: u32, info: &OutputInfo) -> std::sync::Arc<Vec<Cell>> {
        let mut cache = self.cache.borrow_mut();
        if let Some(p) = cache.get(&widget)
            && (p.bounds, p.current, p.count) == (bounds, current, count)
        {
            return p.cells.clone();
        }
        let cells = std::sync::Arc::new(cells(bounds, current, count, Some(info), &self.windows));
        cache.insert(widget, Projection { bounds, current, count, cells: cells.clone() });
        cells
    }
}

pub fn paint(g: &mut Painter, cells: &[Cell], current: u32, id: u32, output: &str, display: Option<i32>, press: Option<&Press>) {
    let palette = theme::palette();
    for cell in cells {
        let selected = cell.workspace == current;
        let target = press.is_some_and(|p| p.window.is_some() && contains(cell.bounds, p.position) && moved(p));
        let ground = if selected { palette.list_selected_background } else { palette.document_background };
        style::fill_rect(g, cell.bounds, style::c(ground));
        style::bevel(g, cell.bounds, style::c(palette.control_border), style::c(palette.shine));
        for (_, bounds, _) in &cell.windows {
            style::fill_rect(g, *bounds, style::c(palette.panel_background));
            style::bevel(g, *bounds, style::c(palette.control_border), style::c(palette.shine));
        }
        let name = olo_kit::tr!("Workspace {}", cell.workspace + 1);
        let name = display.map_or_else(|| name.clone(), |d| format!("{} {name}", olo_protocol::display_label(d)));
        agent::record(
            g,
            agent::Node {
                role: "Button",
                name: Some(name.into()),
                value: Some(format!("pager:{id}:{output}:{}", cell.workspace).into()),
                bounds: cell.bounds,
                enabled: true,
                clickable: true,
                selected: Some(selected),
                ..Default::default()
            },
        );
        let size = style::SMALL_SIZE.min(f32::from(cell.bounds.size.height) - 8.);
        if size >= 8. {
            let number = (cell.workspace + 1).to_string();
            let font = style::ui_font(FontWeight::NORMAL);
            let width = f32::from(style::text_width(number.clone(), size, font.clone())) + 10.;
            if width <= f32::from(cell.bounds.size.width) - 2. {
                let center = cell.bounds.center();
                if !cell.windows.is_empty() {
                    style::fill_rect(g, rect(f32::from(center.x) - width / 2., f32::from(center.y) - size / 2. - 3., width, size + 6.), style::c(ground));
                }
                style::label(g, center.x, center.y, style::Align::Center, number, size, font, style::c(if selected { palette.list_selected_item_text } else { palette.panel_text }));
            }
        }
        if target {
            style::frame_rect(g, cell.bounds, style::c(palette.keyboard_navigation));
            style::frame_rect(g, crate::expand(cell.bounds, -1.), style::c(palette.keyboard_navigation));
        }
    }
}

pub fn moved(press: &Press) -> bool {
    let distance = press.position - press.at;
    f32::from(distance.x).hypot(f32::from(distance.y)) >= crate::DRAG_START
}

pub fn cell_at(cells: &[Cell], position: Point<Pixels>) -> Option<&Cell> {
    cells.iter().find(|cell| contains(cell.bounds, position))
}

pub fn window_at(cell: &Cell, position: Point<Pixels>) -> Option<u64> {
    let mut hits = cell.windows.iter().filter(|(_, bounds, _)| contains(*bounds, position));
    let (id, _, movable) = hits.next()?;
    (*movable && hits.next().is_none()).then_some(*id)
}

pub fn request(request: Request) {
    use std::sync::{OnceLock, mpsc};
    static QUEUE: OnceLock<mpsc::SyncSender<Request>> = OnceLock::new();
    let queue = QUEUE.get_or_init(|| {
        let (tx, rx) = mpsc::sync_channel(8);
        std::thread::Builder::new()
            .name("pager-actions".into())
            .spawn(move || {
                for request in rx {
                    match Client::connect().and_then(|client| client.answers_within(std::time::Duration::from_secs(2)).request(&request)) {
                        Ok(Reply::Ok) => {}
                        Ok(_) => tracing::debug!("Deskbar ignored an expired workspace action"),
                        Err(error) => tracing::warn!(%error, "workspace pager request failed"),
                    }
                }
            })
            .expect("pager worker");
        tx
    });
    if queue.try_send(request).is_err() {
        tracing::warn!("Deskbar could not queue a workspace action");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use olo_kit::{point, px};

    #[test]
    fn pager_keeps_the_active_workspace_reachable() {
        let bounds = rect(0., 0., 172., 86.);
        let four = cells(bounds, 0, 4, None, &[]);
        assert_eq!(four[0].bounds.left(), four[2].bounds.left());
        assert!(four[0].bounds.bottom() < four[2].bounds.top());
        let many = cells(bounds, u32::MAX - 1, u32::MAX, None, &[]);
        assert_eq!(many.len(), 10);
        assert_eq!(many.last().unwrap().workspace, u32::MAX - 1);
        let ten = cells(bounds, 0, 10, None, &[]);
        assert_eq!(cell_at(&ten, ten.last().unwrap().bounds.center()).unwrap().workspace, 9);
    }

    #[test]
    fn pager_refuses_an_ambiguous_window() {
        let bounds = rect(0., 0., 80., 32.);
        let cell = Cell { workspace: 0, bounds, windows: vec![(7, bounds, true), (8, rect(20., 0., 30., 20.), true)] };
        assert_eq!(window_at(&cell, point(px(10.), px(7.))), Some(7));
        assert_eq!(window_at(&cell, point(px(25.), px(7.))), None);
    }
}
