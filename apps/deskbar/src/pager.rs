use olo_kit::{Bounds, FontWeight, Painter, Pixels, Point, agent, metrics, style, theme};
use olo_protocol::{Client, OutputInfo, Reply, Request, WorkspaceMapWindow};

use crate::rect;

#[derive(Clone)]
pub struct Press {
    pub widget: u32,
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

pub fn cells(bounds: Bounds<Pixels>, horizontal: bool, count: u32, output: Option<&OutputInfo>, windows: &[WorkspaceMapWindow]) -> Vec<Cell> {
    let count = count.clamp(1, 9);
    let columns = if horizontal { count } else { count.min(3) };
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
    (0..count)
        .map(|workspace| {
            let x = f32::from(bounds.left()) + gap + (workspace % columns) as f32 * (width + gap);
            let y = f32::from(bounds.top()) + gap + (workspace / columns) as f32 * (height + gap);
            let cell = rect(x, y, width, height);
            let mut shown = Vec::new();
            if let (Some(output), Some((origin, display_width, display_height))) = (output, dimensions)
                && display_width > 0.0
                && display_height > 0.0
            {
                for window in windows.iter().filter(|w| w.output.as_deref() == Some(output.name.as_str()) && !w.minimized && !w.behind && (w.workspace == workspace || w.all_workspaces)) {
                    let frame = window.frame;
                    let left = (frame.x.saturating_sub(origin.0) as f32 / display_width).clamp(0.0, 1.0);
                    let top = (frame.y.saturating_sub(origin.1) as f32 / display_height).clamp(0.0, 1.0);
                    let right = (frame.x.saturating_add(frame.width).saturating_sub(origin.0) as f32 / display_width).clamp(0.0, 1.0);
                    let bottom = (frame.y.saturating_add(frame.height).saturating_sub(origin.1) as f32 / display_height).clamp(0.0, 1.0);
                    if right > left && bottom > top && inner_width > 0.0 && inner_height > 0.0 {
                        shown.push((window.id, rect(x + 2.0 + left * inner_width, y + 2.0 + top * inner_height, (right - left) * inner_width, (bottom - top) * inner_height), !window.all_workspaces));
                    }
                }
            }
            Cell { workspace, bounds: cell, windows: shown }
        })
        .collect()
}

pub fn paint(g: &mut Painter, cells: &[Cell], current: u32, horizontal: bool, press: Option<&Press>) {
    let palette = theme::palette();
    for cell in cells {
        let selected = cell.workspace == current;
        let target = press.is_some_and(|p| p.window.is_some() && contains(cell.bounds, p.position) && moved(p));
        let ground = if selected || target { palette.list_selected_background } else { palette.document_background };
        style::fill_rect(g, cell.bounds, style::c(ground));
        style::bevel(g, cell.bounds, style::c(palette.control_border), style::c(palette.shine));
        for (_, bounds, _) in &cell.windows {
            style::fill_rect(g, *bounds, style::c(palette.panel_background));
            style::bevel(g, *bounds, style::c(palette.control_border), style::c(palette.shine));
        }
        agent::record(
            g,
            agent::Node {
                role: "Button",
                name: Some(olo_kit::tr!("Workspace {}", cell.workspace + 1).into()),
                bounds: cell.bounds,
                enabled: true,
                clickable: true,
                selected: Some(selected),
                ..Default::default()
            },
        );
        if cell.windows.is_empty() {
            style::label(
                g,
                cell.bounds.center().x,
                cell.bounds.center().y,
                style::Align::Center,
                format!("{}", cell.workspace + 1),
                if horizontal { style::PLAIN_SIZE } else { style::SMALL_SIZE },
                style::ui_font(FontWeight::NORMAL),
                style::c(palette.panel_text),
            );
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
    cell.windows.iter().rev().find(|(_, bounds, _)| contains(*bounds, position)).and_then(|(id, _, movable)| movable.then_some(*id))
}

pub fn request(request: Request) {
    std::thread::spawn(move || match Client::connect().and_then(|mut client| client.request(&request)) {
        Ok(Reply::Ok) => {}
        Ok(reply) => tracing::warn!(?reply, "workspace pager: unexpected response"),
        Err(error) => tracing::warn!(%error, "workspace pager: request failed"),
    });
}
