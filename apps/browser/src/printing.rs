//! Browser asks for the current document once. The preview, Viewer and
//! the printer all get pages from the same PDF, including form edits.

use crate::{Browser, Msg, Panel, next_id, ui::button};
use hayro::{PixmapSettings, RenderCache, RenderSettings, hayro_interpret::InterpreterSettings, hayro_syntax::Pdf, vello_cpu::color::palette::css::WHITE};
use olo_browser_engine::Action;
use olo_kit::{
    Cx, Element, LocalWindow, Messenger, ParentElement as _, RenderImage, Styled as _, WindowHandle, agent, div,
    file_panel::{self, FilePanel, PanelResult, PanelView},
    metrics as m, px, style, theme,
    widgets::{ArrowButton, StringView, heading},
    words::tr,
};
use olo_print::{
    Paper, ipp,
    panel::{
        Choice,
        kit::{self, PrintView},
    },
};
use std::{
    cell::Cell,
    io::{self, Read, Write},
    net::Shutdown,
    os::unix::net::UnixStream,
    path::{Path, PathBuf},
    sync::{Arc, mpsc},
    time::Duration,
};

const LIMIT: usize = 128 * 1024 * 1024;

#[derive(Clone, Copy, Eq, PartialEq)]
pub struct Raster {
    page: u32,
    width: u32,
    height: u32,
}

pub enum Update {
    Document(Arc<Vec<u8>>, u32),
    Raster(Raster, Arc<RenderImage>, u32, u32),
    Choose(Option<Choice>),
    Path(bool, Option<PathBuf>),
    Save(bool, FilePanel),
    Failed,
    Finished(Result<String, String>),
}

fn message(id: u64, update: Update) -> Msg {
    Msg::Print(id, Box::new(update))
}

pub struct Preview {
    id: u64,
    paper: Paper,
    stream: UnixStream,
    bytes: Option<Arc<Vec<u8>>>,
    count: u32,
    page: u32,
    render: mpsc::Sender<Raster>,
    requested: Cell<Option<Raster>>,
    raster: Option<(Raster, Arc<RenderImage>, u32, u32)>,
    choice: Option<Choice>,
    printers: Option<WindowHandle<PrintView>>,
    save: Option<LocalWindow<PanelView>>,
    busy: bool,
    error: Option<String>,
}

impl Drop for Preview {
    fn drop(&mut self) {
        let _ = self.stream.shutdown(Shutdown::Both);
        if let Some(window) = self.printers.take() {
            window.close();
        }
    }
}

fn receive(stream: UnixStream, request: mpsc::Receiver<Raster>, id: u64, target: &Messenger<Msg>) -> Option<()> {
    stream.set_read_timeout(Some(Duration::from_secs(35))).ok()?;
    let mut bytes = Vec::new();
    stream.take((LIMIT + 1) as u64).read_to_end(&mut bytes).ok()?;
    if bytes.len() > LIMIT || !bytes.starts_with(b"%PDF-") || !bytes.trim_ascii_end().ends_with(b"%%EOF") {
        return None;
    }
    let bytes: Arc<Vec<u8>> = bytes.into();
    let pdf = Pdf::new(bytes.clone()).ok()?;
    let pages = pdf.pages();
    if !(1..=500).contains(&pages.len()) {
        return None;
    }
    target.send(message(id, Update::Document(bytes, pages.len() as u32)));
    let cache = RenderCache::new();
    let settings = InterpreterSettings::default();
    while let Ok(mut raster) = request.recv() {
        for newer in request.try_iter() {
            raster = newer;
        }
        let page = pages.get(raster.page as usize)?;
        let (width, height) = page.render_dimensions();
        if !(144.0..=1441.0).contains(&width) || !(144.0..=1441.0).contains(&height) {
            return None;
        }
        let scale = (raster.width as f32 / width).min(raster.height as f32 / height);
        let pix = hayro::render(page, &cache, &settings, &RenderSettings::default(), &PixmapSettings { x_scale: scale, y_scale: scale, bg_color: WHITE });
        let mut pixels = pix.data_as_u8_slice().to_vec();
        for pixel in pixels.as_chunks_mut::<4>().0 {
            pixel.swap(0, 2);
        }
        let image = image::RgbaImage::from_raw(u32::from(pix.width()), u32::from(pix.height()), pixels)?;
        let picture = Arc::new(RenderImage::new([image::Frame::new(image)]));
        target.send(message(id, Update::Raster(raster, picture, u32::from(pix.width()), u32::from(pix.height()))));
    }
    Some(())
}

fn write_document(bytes: &[u8], path: &Path, pages: Option<(u32, u32)>) -> io::Result<()> {
    let mut output = tempfile::NamedTempFile::new_in(path.parent().ok_or(io::ErrorKind::InvalidInput)?)?;
    if let Some((start, end)) = pages {
        let mut doc = lopdf::Document::load_mem(bytes).map_err(io::Error::other)?;
        let count = doc.get_pages().len() as u32;
        if start == 0 || end < start || end > count {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        doc.delete_pages(&(1..=count).filter(|p| !(start..=end).contains(p)).collect::<Vec<_>>());
        doc.prune_objects();
        doc.save_to(&mut output)?;
    } else {
        output.write_all(bytes)?;
    }
    output.as_file().sync_all()?;
    output.persist(path)?;
    Ok(())
}

fn open_printer(printed: Choice, bytes: &[u8], name: String) -> Result<String, String> {
    let printer = printed.printer.ok_or_else(|| tr("Select a printer.").to_owned())?;
    let job = ipp::Job { name, copies: printed.copies, media: Some(printed.paper.pwg.to_owned()), pages: printed.pages, two_sided: false };
    ipp::print(&printer, bytes, &job).map(|id| olo_kit::tr!("Sent job {} to {}.", id, printer)).map_err(|error| olo_kit::tr!("Couldn’t print on {}. {}", printer, error))
}

impl Browser {
    pub fn can_print(&self) -> bool {
        self.tab().requested && !self.tab().committed.is_empty() && (self.showing_page() || self.panel == Some(Panel::Print))
    }

    pub fn open_print(&mut self, cx: &mut Cx<Self>) {
        if !self.can_print() || self.file_panel_open(cx) || self.upload.is_some() {
            return;
        }
        if self.panel == Some(Panel::Print) {
            return self.print_command("print-now", cx);
        }
        self.editing = false;
        self.sync_address(cx);
        if self.prepare_print(olo_print::local_paper(), None, cx).is_err() {
            self.status = tr("Couldn’t start printing this page.").into();
            cx.invalidate();
        }
    }

    pub fn cancel_print(&mut self, cx: &mut Cx<Self>) {
        if let Some(mut preview) = self.preview.take()
            && let Some(save) = preview.save.take()
        {
            save.close(cx);
        }
    }

    fn prepare_print(&mut self, paper: Paper, choice: Option<Choice>, cx: &mut Cx<Self>) -> io::Result<()> {
        if self.tab().committed.len() > olo_browser_engine::MAX_ADDRESS {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        let (stream, output) = UnixStream::pair()?;
        let reader = stream.try_clone()?;
        let (render, worker) = mpsc::channel();
        let id = next_id();
        let target = cx.messenger();
        std::thread::Builder::new().name("Print preview".into()).spawn(move || {
            if receive(reader, worker, id, &target).is_none() {
                target.send(message(id, Update::Failed));
            }
        })?;
        let action = Action::Print { url: self.tab().committed.clone(), width: (paper.width * 1000.).round() as i32, height: (paper.height * 1000.).round() as i32, output: output.into() };
        self.tab().post(&self.profile, id, action)?;
        self.preview =
            Some(Preview { id, paper, stream, bytes: None, count: 0, page: 0, render, requested: Cell::new(None), raster: None, choice, printers: None, save: None, busy: false, error: None });
        self.status.clear();
        self.show_panel(Some(Panel::Print), cx);
        Ok(())
    }

    pub fn print_command(&mut self, command: &str, cx: &mut Cx<Self>) {
        let Some(preview) = &mut self.preview else { return };
        if preview.busy || preview.count == 0 || preview.printers.is_some() || preview.save.is_some() {
            return;
        }
        let id = preview.id;
        match command {
            "print-next" => preview.page = (preview.page + 1).min(preview.count - 1),
            "print-previous" => preview.page = preview.page.saturating_sub(1),
            "print-now" => {
                preview.choice = None;
                let target = cx.messenger();
                let options = kit::window_options(tr("Print"));
                let window = kit::show(options, Some(preview.count), move |choice| {
                    target.send(message(id, Update::Choose(choice)));
                });
                window.with(|window| agent::protect(window, true));
                preview.printers = Some(window);
            }
            "pdf-save" | "pdf-view" => {
                preview.choice = None;
                self.save_pdf(command == "pdf-view", cx);
            }
            _ => return,
        }
        cx.invalidate();
    }

    fn save_pdf(&mut self, open: bool, cx: &mut Cx<Self>) {
        let title: String = self.tab().label().chars().filter(|ch| !ch.is_control() && !matches!(ch, '/' | '\\')).take(55).collect();
        let name = title.trim().trim_matches('.');
        let name = if name.is_empty() || self.profile.private { tr("Page") } else { name };
        let name = format!("{name}.pdf");
        let Some(preview) = &mut self.preview else { return };
        let id = preview.id;
        preview.busy = true;
        cx.work(
            move || {
                let dir = olo_xdg::user_dir("DOCUMENTS").filter(|path| path.is_dir()).or_else(std::env::home_dir).unwrap_or_default();
                FilePanel::save(dir, name).types(&["pdf"])
            },
            move |panel| message(id, Update::Save(open, panel)),
        );
    }

    fn output_choice(&mut self, choice: Choice, cx: &mut Cx<Self>) {
        let name = if self.profile.private { tr("Page").to_owned() } else { self.tab().label() };
        let Some(preview) = &mut self.preview else { return };
        let Some(pdf) = preview.bytes.clone() else { return };
        let id = preview.id;
        if choice.pages.is_some_and(|(start, end)| start == 0 || start > end || end > preview.count) {
            preview.error = Some(olo_kit::tr!("Choose pages from 1 to {}.", preview.count));
        } else if choice.printer.is_some() {
            preview.busy = true;
            cx.work(move || open_printer(choice, &pdf, name), move |result| message(id, Update::Finished(result)));
        } else {
            preview.choice = Some(choice);
            self.save_pdf(false, cx);
        }
    }

    pub fn print_update(&mut self, id: u64, update: Update, cx: &mut Cx<Self>) {
        let Some(preview) = self.preview.as_mut().filter(|preview| preview.id == id) else { return };
        match update {
            Update::Document(pdf, count) => {
                preview.bytes = Some(pdf);
                preview.count = count;
                if let Some(choice) = preview.choice.take() {
                    self.output_choice(choice, cx);
                }
            }
            Update::Raster(key, picture, width, height) => {
                if preview.requested.get() != Some(key) {
                    return;
                }
                preview.raster = Some((key, picture, width, height));
            }
            Update::Failed => {
                preview.busy = false;
                preview.error = Some(tr("Browser couldn’t prepare a PDF of this page.").into());
            }
            Update::Choose(choice) => {
                preview.printers.take();
                if let Some(choice) = choice {
                    if choice.paper == preview.paper {
                        self.output_choice(choice, cx);
                    } else if self.prepare_print(choice.paper, Some(choice), cx).is_err() {
                        self.status = tr("Couldn’t change the paper size.").into();
                    }
                }
            }
            Update::Save(open, panel) => {
                preview.busy = false;
                let target = cx.messenger();
                let title = if open { tr("Save and Open in Viewer") } else { tr("Save as PDF") };
                let handle = file_panel::show_here(cx, title, panel, move |answer| {
                    let path = match answer.result {
                        PanelResult::Chosen(path) => Some(path),
                        _ => None,
                    };
                    target.send(message(id, Update::Path(open, path)));
                });
                if let Some(panel) = handle {
                    panel.with(cx, |window| agent::protect(window, true));
                    preview.save = Some(panel);
                } else {
                    preview.error = Some(tr("Couldn’t open the Save panel.").into());
                }
            }
            Update::Path(open, path) => {
                preview.save = None;
                if let (Some(path), Some(bytes)) = (path, preview.bytes.clone()) {
                    let pages = preview.choice.take().and_then(|choice| choice.pages);
                    preview.busy = true;
                    cx.work(
                        move || {
                            write_document(&bytes, &path, pages).map_err(|error| olo_kit::tr!("Couldn’t save the PDF. {}", error))?;
                            if open {
                                olo_xdg::open::open_with(&olo_xdg::open::Handler::Ours("olo-viewer"), &[path]).map_err(|error| olo_kit::tr!("Saved the PDF. Viewer couldn’t open it. {}", error))?;
                            }
                            Ok(tr("Saved the PDF.").into())
                        },
                        move |result| message(id, Update::Finished(result)),
                    );
                }
            }
            Update::Finished(result) => {
                preview.busy = false;
                match result {
                    Ok(status) => {
                        self.status = status;
                        self.show_panel(None, cx);
                    }
                    Err(reason) => preview.error = Some(reason),
                }
            }
        }
        cx.invalidate();
    }

    pub fn print_body(&self, cx: &Cx<Self>, width: f32, height: f32) -> Element {
        let Some(preview) = &self.preview else { return div() };
        let narrow = width < 550.;
        let short = height < 300.;
        let inset = if short { m::TIGHT } else { m::WINDOW_INSET };
        let available = !preview.busy && preview.count != 0 && preview.printers.is_none() && preview.save.is_none();
        let mut controls = div().flex().items_center().gap(px(m::TIGHT)).flex_shrink_0();
        if !narrow {
            controls = controls.child(heading(tr("Print Preview"))).child(StringView::new(preview.paper.label).dim(true));
        }
        controls = controls.child(div().flex_1());
        if preview.count > 0 {
            let n = if narrow { format!("{} / {}", preview.page + 1, preview.count) } else { olo_kit::tr!("Page {} of {}", preview.page + 1, preview.count) };
            controls = controls
                .child(ArrowButton::back("Previous Page").enabled(available && preview.page != 0).on_click(cx.msg_with(|_| Msg::Command("print-previous".into()))))
                .child(StringView::new(n))
                .child(ArrowButton::on("Next Page").enabled(available && preview.page + 1 < preview.count).on_click(cx.msg_with(|_| Msg::Command("print-next".into()))));
        }
        if narrow {
            controls = controls.child(div().flex_1()).child(button(cx, "Cancel", "dismiss").small());
        }
        let sheet = cx.canvas(|v, g, area| {
            let Some(preview) = &v.preview else { return };
            let palette = theme::palette();
            style::fill_rect(g, area, style::c(palette.panel_background));
            style::frame_rect(g, area, style::c(palette.control_border));
            if preview.count == 0 {
                return;
            }
            let scale = g.scale_factor();
            let size = |size: olo_kit::Pixels| ((f32::from(size) - 2. * m::TIGHT) * scale).floor().clamp(1., 3072.) as u32;
            let key = Raster { page: preview.page, width: size(area.size.width), height: size(area.size.height) };
            if preview.requested.replace(Some(key)) != Some(key) {
                let _ = preview.render.send(key);
            }
            if let Some((ready, image, w, h)) = &preview.raster
                && *ready == key
            {
                let rect = style::snap_centred(g, area.center(), *w as f32 / scale, *h as f32 / scale);
                let _ = g.paint_image(rect, Default::default(), image.clone(), 0, false);
            }
        });
        let mut body = div().flex().flex_col().size_full().p(px(inset)).gap(px(m::TIGHT)).child(controls);
        if let Some(error) = &preview.error {
            body = body.child(StringView::new(error.clone()).cut(true).color(style::c(theme::palette().failure)));
        } else if preview.count == 0 || preview.busy {
            body = body.child(StringView::new(if preview.count == 0 { tr("Preparing pages…") } else { tr("Sending the document…") }).centred(true));
        }
        body = body.child(div().flex_1().min_h_0().child(sheet.size_full()));
        let mut actions = div().flex().flex_shrink_0().items_center().gap(px(m::TIGHT)).justify_end();
        if !narrow {
            actions = actions.child(button(cx, "Cancel", "dismiss")).child(div().flex_1());
        }
        let save = button(cx, "Save as PDF…", "pdf-save").enabled(available);
        let view = button(cx, if narrow { "Viewer…" } else { "Open in Viewer…" }, "pdf-view").enabled(available);
        let print = button(cx, "Print…", "print-now").enabled(available).default(true);
        if narrow {
            actions = actions.child(view.small()).child(save.small()).child(print.small());
        } else {
            actions = actions.child(view).child(save).child(print);
        }
        body.child(actions)
    }
}
