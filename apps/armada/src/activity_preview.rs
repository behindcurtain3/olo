//! The Activity tab's preview pane: sits under the list in the kit's [`olo_kit::widgets::Split`]
//! (the same pattern Status's reader uses, [`crate::board::split_under`]) and shows what is
//! selected whole instead of repeating the row.
//!
//! - **File sent**: a picture drawn pixel-for-pixel (click to open full size), UTF-8 text in a
//!   scrollable [`TextView`], or for anything else its icon, name, size, kind, saved status and
//!   full note (never cut at 240 characters).
//! - **Pin**: drawn as the Agent Pins tab draws it ([`crate::pins::PinsPane::pin_box`]), or a
//!   clear removed notice if the pin is gone.
//! - **Approval or question** (and decisions, pin asks, conversation choices): its words whole
//!   (from [`Request::ActivityDetail`], or live state while standing) and what was answered.
//! - **Job**: its status mark, how it ended, its last output lines (from the job log), and a
//!   `Show in Jobs` button to jump to its Jobs row.
//! - **Person's action / Agent event**: its words whole in a scrollable [`TextView`].
//! - **Nothing / several selected**: the app's sunken empty well (`No Item Selected`, or the
//!   selected count), matching Status's choice to keep the pane open unless collapsed or short.

use std::collections::{HashMap, VecDeque};
use std::io::{BufRead as _, BufReader, Cursor, Read as _};
use std::path::Path;
use std::sync::{Arc, Weak};
use std::time::Duration;

use olo_armada_proto::activity::{
    ActivityDetail, ActivityItem, ActivityKind, ActivityState, ActivityTarget, DetailAnswer, DetailAnsweredBy, DetailNote, DetailPinPress, DetailTool, DetailUnknownScreen,
};
use olo_armada_proto::files::{Delivery, FileAnswer, FileAsk, MAX_FILES_HEADER, hidden, size_said};
use olo_armada_proto::job_log::{JobLogAsk, Stripper};
use olo_armada_proto::{AgentState, BoardSection, JobRecord, JobStatus, Request, ResponseData};
use olo_kit::files::Kind as FileKind;
use olo_kit::widgets::{Button, ScrollView, StringView, TextView, text_view};
use olo_kit::{
    Child, Cx, Element, InteractiveElement as _, IntoElement as _, MouseButton, MouseDownEvent, ParentElement as _, RenderImage, ScrollHandle, SharedString, Styled as _, TextRun, canvas, div,
    metrics as m, px, style, theme,
};
use olo_theme::ThemeMode;
use sha2::Digest as _;

use crate::pin_pictures::{self, Decoded, Failure, PictureWindow, RESIZE_REST};
use crate::transport::ArmadaConn;
use crate::{ArmadaApp, Msg, armada_empty_well_for, status_mark_el};

/// Default and minimum height of Activity's preview pane, in logical points.
pub(crate) const PREVIEW_HEIGHT: f32 = 220.0;
pub(crate) const PREVIEW_LEAST: f32 = 84.0;

/// Maximum file sizes fetched automatically for inline preview.
const FILE_IMAGE_PREVIEW_MAX: u64 = 16 * 1024 * 1024;
const FILE_TEXT_PREVIEW_MAX: u64 = 256 * 1024;
const JOB_TAIL_LINES: u32 = 60;
const JOB_TAIL_MAX_BYTES: usize = 64 * 1024;
const DECODED_MOST: u64 = olo_armada_proto::PIN_PICTURE_MAX_PIXELS * 4;

const DETAILS_CACHE_MAX: usize = 64;
const TEXT_CACHE_MAX: usize = 16;
pub(crate) const JOBS_CACHE_MAX: usize = 64;
const JOB_LOG_CACHE_MAX: usize = 16;
const PICTURES_CACHE_MAX: usize = 4;

/// How a sent file is previewed in the Activity pane.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum FileMode {
    Picture,
    Text { mono: bool },
    Other(FileKind),
}

/// Classify a sent file by its name without touching disk.
pub(crate) fn classify_file(name: &str) -> FileMode {
    let kind = olo_kit::files::kind_for_name(name, false, 0);
    let ext = Path::new(name).extension().map(|e| e.to_string_lossy().to_ascii_lowercase()).unwrap_or_default();
    let base = Path::new(name).file_name().map(|n| n.to_string_lossy().to_ascii_lowercase()).unwrap_or_default();
    if matches!(ext.as_str(), "png" | "jpg" | "jpeg" | "gif" | "webp" | "bmp" | "tif" | "tiff" | "ico") {
        return FileMode::Picture;
    }
    if matches!(ext.as_str(), "txt" | "md" | "markdown" | "rst") || matches!(base.as_str(), "readme" | "license" | "copying" | "changelog" | "authors" | "notice") {
        return FileMode::Text { mono: false };
    }
    if kind == FileKind::Text
        || matches!(
            ext.as_str(),
            "jsonl"
                | "tsx"
                | "jsx"
                | "mjs"
                | "cjs"
                | "scss"
                | "less"
                | "bash"
                | "zsh"
                | "fish"
                | "cc"
                | "cxx"
                | "hh"
                | "hxx"
                | "kt"
                | "kts"
                | "swift"
                | "php"
                | "pl"
                | "pm"
                | "r"
                | "sql"
                | "cfg"
                | "diff"
                | "patch"
                | "env"
                | "gitignore"
                | "dockerignore"
                | "editorconfig"
                | "lock"
                | "svg"
                | "graphql"
                | "proto"
                | "tf"
                | "nix"
                | "zig"
                | "ex"
                | "exs"
                | "erl"
                | "hs"
                | "ml"
                | "mli"
                | "vim"
        )
        || matches!(base.as_str(), "makefile" | "dockerfile" | "justfile" | "cmakelists.txt" | "gemfile" | "rakefile" | "procfile" | ".gitignore" | ".env" | ".editorconfig")
    {
        return FileMode::Text { mono: true };
    }
    FileMode::Other(kind)
}

#[derive(Clone, Debug)]
enum Load<T> {
    Loading,
    Ready(T),
    Failed(String),
}

#[derive(Clone, Debug)]
pub(crate) struct TextPreview {
    pub text: String,
    pub truncated_from: Option<u64>,
    pub binary: bool,
}

#[derive(Clone, Debug)]
pub(crate) struct JobLogTail {
    pub text: String,
    pub earlier_omitted: bool,
}

/// Picture bytes + dimensions + device-pixel resampled images for one Activity file preview.
struct FilePicture {
    bytes: Option<Arc<Vec<u8>>>,
    pixels: Option<(u32, u32)>,
    failed: Option<Failure>,
    fetching: bool,
    sizes: HashMap<(u32, u32), PicSize>,
    drawing: u64,
}

struct PicSize {
    img: Option<Arc<RenderImage>>,
    making: PicMaking,
    drawn: u64,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum PicMaking {
    Resting,
    Working,
    Made,
}

/// Key for what the preview `TextView`s currently hold, to avoid resetting text on every frame.
#[derive(Clone, Debug, PartialEq, Eq)]
struct ReaderKey {
    mono: bool,
    dark: bool,
    scroll_end: bool,
    empty: String,
    text: String,
    runs_sig: Vec<(usize, bool)>,
}

fn state_key(s: ActivityState) -> u8 {
    match s {
        ActivityState::Open => 0,
        ActivityState::Answered => 1,
        ActivityState::Removed => 2,
        ActivityState::RunningAgain => 3,
        ActivityState::AsItStood => 4,
        ActivityState::Unknown => 5,
    }
}

fn job_status_key(s: JobStatus) -> u8 {
    match s {
        JobStatus::Queued => 0,
        JobStatus::Running => 1,
        JobStatus::Succeeded => 2,
        JobStatus::Failed => 3,
        JobStatus::Cancelled => 4,
    }
}

/// Raw fetched picture bytes and decoded pixel dimensions.
pub type FetchedPicture = (Arc<Vec<u8>>, (u32, u32));
type MakePictureTask = ((u32, u32), Arc<Vec<u8>>);

/// Async messages for Activity's preview pane.
#[derive(Clone)]
pub enum PreviewMsg {
    Detail(Weak<ArmadaConn>, String, (u64, u8), Result<Box<ActivityDetail>, String>),
    TextFile(Option<Weak<ArmadaConn>>, (String, String), Result<TextPreview, String>),
    PictureFetched(Option<Weak<ArmadaConn>>, (String, String), Result<FetchedPicture, Failure>),
    PictureRested((String, String), (u32, u32)),
    PictureMade((String, String), (u32, u32), Result<Arc<RenderImage>, String>),
    OpenPicture((String, String), String),
    PictureDecoded(String, Result<Arc<Decoded>, String>),
    JobFetched(Weak<ArmadaConn>, String, Result<Box<JobRecord>, String>),
    JobLog(Weak<ArmadaConn>, (String, u8, Option<i64>), Result<JobLogTail, String>),
}

impl std::fmt::Debug for PreviewMsg {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Detail(_, tree, key, _) => f.debug_tuple("Detail").field(tree).field(key).finish(),
            Self::TextFile(_, key, _) => f.debug_tuple("TextFile").field(key).finish(),
            Self::PictureFetched(_, key, _) => f.debug_tuple("PictureFetched").field(key).finish(),
            Self::PictureRested(key, sz) => f.debug_tuple("PictureRested").field(key).field(sz).finish(),
            Self::PictureMade(key, sz, _) => f.debug_tuple("PictureMade").field(key).field(sz).finish(),
            Self::OpenPicture(key, name) => f.debug_tuple("OpenPicture").field(key).field(name).finish(),
            Self::PictureDecoded(name, _) => f.debug_tuple("PictureDecoded").field(name).finish(),
            Self::JobFetched(_, id, _) => f.debug_tuple("JobFetched").field(id).finish(),
            Self::JobLog(_, key, _) => f.debug_tuple("JobLog").field(key).finish(),
        }
    }
}

/// State owned by [`crate::activity_tab::ActivityPane`] for its bottom preview pane.
pub struct ActivityPreview {
    pub reader: Child<TextView>,
    pub mono_reader: Child<TextView>,
    pub scroll: ScrollHandle,
    last_scroll_seq: Option<u64>,
    shown_reader: Option<ReaderKey>,
    /// Bounded caches cleared on tree/host switch.
    details: HashMap<(u64, u8), Load<ActivityDetail>>,
    detail_order: VecDeque<(u64, u8)>,
    texts: HashMap<(String, String), Load<TextPreview>>,
    text_order: VecDeque<(String, String)>,
    pictures: HashMap<(String, String), FilePicture>,
    picture_order: VecDeque<(String, String)>,
    jobs: HashMap<String, Load<JobRecord>>,
    job_order: VecDeque<String>,
    job_logs: HashMap<(String, u8, Option<i64>), Load<JobLogTail>>,
    job_log_order: VecDeque<(String, u8, Option<i64>)>,
    /// Resize debounce duration for picture previews (tests can shorten it).
    pub(crate) rest: Duration,
}

impl ActivityPreview {
    pub fn new(cx: &mut Cx<ArmadaApp>) -> Self {
        let reader = text_view(cx, |v| v.wrap(true).links(true));
        let mono_reader = text_view(cx, |v| v.mono(true).size(style::SMALL_SIZE).wrap(true));
        ActivityPreview {
            reader,
            mono_reader,
            scroll: ScrollHandle::new(),
            last_scroll_seq: None,
            shown_reader: None,
            details: HashMap::new(),
            detail_order: VecDeque::new(),
            texts: HashMap::new(),
            text_order: VecDeque::new(),
            pictures: HashMap::new(),
            picture_order: VecDeque::new(),
            jobs: HashMap::new(),
            job_order: VecDeque::new(),
            job_logs: HashMap::new(),
            job_log_order: VecDeque::new(),
            rest: RESIZE_REST,
        }
    }

    /// Clear all cached preview data when switching project or host.
    pub fn clear(&mut self) {
        self.last_scroll_seq = None;
        self.shown_reader = None;
        self.details.clear();
        self.detail_order.clear();
        self.texts.clear();
        self.text_order.clear();
        self.pictures.clear();
        self.picture_order.clear();
        self.jobs.clear();
        self.job_order.clear();
        self.job_logs.clear();
        self.job_log_order.clear();
    }

    /// Retry any link-related failures after reconnecting.
    pub fn retry_link_failures(&mut self) {
        self.details.retain(|_, v| !matches!(v, Load::Failed(_)));
        self.detail_order.retain(|k| self.details.contains_key(k));
        self.texts.retain(|_, v| !matches!(v, Load::Failed(_)));
        self.text_order.retain(|k| self.texts.contains_key(k));
        self.jobs.retain(|_, v| !matches!(v, Load::Failed(_)));
        self.job_order.retain(|k| self.jobs.contains_key(k));
        self.job_logs.retain(|_, v| !matches!(v, Load::Failed(_)));
        self.job_log_order.retain(|k| self.job_logs.contains_key(k));
        self.pictures.retain(|_, p| !p.failed.as_ref().is_some_and(|f| f.link));
        self.picture_order.retain(|k| self.pictures.contains_key(k));
    }

    fn remember_detail(&mut self, key: (u64, u8), val: Load<ActivityDetail>) {
        if !self.details.contains_key(&key) {
            self.detail_order.push_back(key);
            while self.detail_order.len() > DETAILS_CACHE_MAX {
                if let Some(old) = self.detail_order.pop_front() {
                    self.details.remove(&old);
                }
            }
        }
        self.details.insert(key, val);
    }

    fn remember_text(&mut self, key: (String, String), val: Load<TextPreview>) {
        if !self.texts.contains_key(&key) {
            self.text_order.push_back(key.clone());
            while self.text_order.len() > TEXT_CACHE_MAX {
                if let Some(old) = self.text_order.pop_front() {
                    self.texts.remove(&old);
                }
            }
        }
        self.texts.insert(key, val);
    }

    fn remember_job(&mut self, id: String, val: Load<JobRecord>) {
        if !self.jobs.contains_key(&id) {
            self.job_order.push_back(id.clone());
            while self.job_order.len() > JOBS_CACHE_MAX {
                if let Some(old) = self.job_order.pop_front() {
                    self.jobs.remove(&old);
                }
            }
        }
        self.jobs.insert(id, val);
    }

    #[cfg(test)]
    pub(crate) fn job_cache_keys(&self) -> Vec<String> {
        self.jobs.keys().cloned().collect()
    }

    fn remember_job_log(&mut self, key: (String, u8, Option<i64>), val: Load<JobLogTail>) {
        if !self.job_logs.contains_key(&key) {
            self.job_log_order.push_back(key.clone());
            while self.job_log_order.len() > JOB_LOG_CACHE_MAX {
                if let Some(old) = self.job_log_order.pop_front() {
                    self.job_logs.remove(&old);
                }
            }
        }
        self.job_logs.insert(key, val);
    }

    fn touch_picture(&mut self, key: &(String, String)) {
        if !self.pictures.contains_key(key) {
            self.picture_order.push_back(key.clone());
            while self.picture_order.len() > PICTURES_CACHE_MAX {
                if let Some(old) = self.picture_order.pop_front() {
                    self.pictures.remove(&old);
                }
            }
        }
    }
}

/// A styled segment for [`ArmadaApp::activity_set_reader`]: `dim` uses secondary ink.
struct Segment {
    text: String,
    dim: bool,
}

impl Segment {
    fn label(text: impl Into<String>) -> Self {
        Segment { text: text.into(), dim: true }
    }

    fn body(text: impl Into<String>) -> Self {
        Segment { text: text.into(), dim: false }
    }
}

impl ArmadaApp {
    /// Handle an async preview result or picture interaction.
    pub(crate) fn activity_preview_message(&mut self, msg: PreviewMsg, cx: &mut Cx<Self>) {
        let same_conn = |weak: &Weak<ArmadaConn>| self.conn.as_ref().is_some_and(|c| Weak::ptr_eq(&Arc::downgrade(c), weak));
        let same_source = |weak: &Option<Weak<ArmadaConn>>| match weak {
            Some(w) => same_conn(w),
            None => self.conn.is_none(),
        };
        match msg {
            PreviewMsg::Detail(weak, tree, key, got) => {
                if same_conn(&weak) && self.activity.tree_id.as_deref() == Some(tree.as_str()) {
                    let val = match got {
                        Ok(d) => Load::Ready(*d),
                        Err(e) => Load::Failed(e),
                    };
                    self.activity.preview.remember_detail(key, val);
                    cx.invalidate();
                }
            }
            PreviewMsg::TextFile(weak, key, got) => {
                if same_source(&weak) {
                    let val = match got {
                        Ok(t) => Load::Ready(t),
                        Err(e) => Load::Failed(e),
                    };
                    self.activity.preview.remember_text(key, val);
                    cx.invalidate();
                }
            }
            PreviewMsg::PictureFetched(weak, key, got) => {
                if same_source(&weak)
                    && let Some(pic) = self.activity.preview.pictures.get_mut(&key)
                {
                    pic.fetching = false;
                    match got {
                        Ok((bytes, pixels)) => {
                            pic.bytes = Some(bytes);
                            pic.pixels = Some(pixels);
                            pic.failed = None;
                        }
                        Err(err) => {
                            pic.failed = Some(err);
                        }
                    }
                    cx.invalidate();
                }
            }
            PreviewMsg::PictureRested(key, device) => {
                let to_make = self.activity.preview.pictures.get_mut(&key).and_then(|pic| {
                    let bytes = pic.bytes.clone()?;
                    let latest = pic.drawing;
                    let sz = pic.sizes.get_mut(&device)?;
                    if sz.making != PicMaking::Resting {
                        return None;
                    }
                    if sz.drawn == latest {
                        sz.making = PicMaking::Working;
                        Some(bytes)
                    } else {
                        pic.sizes.remove(&device);
                        None
                    }
                });
                if let Some(bytes) = to_make {
                    cx.work(move || make_picture(&bytes, device), move |res| Msg::Activity(crate::activity_tab::ActivityMsg::Preview(PreviewMsg::PictureMade(key, device, res))));
                }
            }
            PreviewMsg::PictureMade(key, device, res) => {
                if let Some(pic) = self.activity.preview.pictures.get_mut(&key) {
                    match res {
                        Ok(img) => {
                            let latest = pic.drawing;
                            if let Some(sz) = pic.sizes.get_mut(&device) {
                                sz.img = Some(img);
                                sz.making = PicMaking::Made;
                            }
                            pic.sizes.retain(|at, s| s.img.is_none() || s.drawn == latest || *at == device);
                        }
                        Err(why) => {
                            pic.failed = Some(Failure { why, link: false });
                            pic.sizes.clear();
                        }
                    }
                    cx.invalidate();
                }
            }
            PreviewMsg::OpenPicture(key, title) => {
                let Some(bytes) = self.activity.preview.pictures.get(&key).and_then(|p| p.bytes.clone()) else { return };
                cx.work(move || decode_picture(&bytes).map(Arc::new), move |res| Msg::Activity(crate::activity_tab::ActivityMsg::Preview(PreviewMsg::PictureDecoded(title, res))));
            }
            PreviewMsg::PictureDecoded(title, Ok(decoded)) => {
                PictureWindow::open(decoded, title);
            }
            PreviewMsg::PictureDecoded(_, Err(why)) => {
                self.toast = Some((why, true));
                cx.invalidate();
            }
            PreviewMsg::JobFetched(weak, id, got) => {
                if same_conn(&weak) {
                    let val = match got {
                        Ok(j) => Load::Ready(*j),
                        Err(e) => Load::Failed(e),
                    };
                    self.activity.preview.remember_job(id, val);
                    cx.invalidate();
                }
            }
            PreviewMsg::JobLog(weak, key, got) => {
                if same_conn(&weak) {
                    let val = match got {
                        Ok(tail) => Load::Ready(tail),
                        Err(e) => Load::Failed(e),
                    };
                    self.activity.preview.remember_job_log(key, val);
                    cx.invalidate();
                }
            }
        }
    }

    /// Build the Activity preview pane (`pane_h` tall, `inner_w` wide) for what is selected.
    pub(crate) fn build_activity_preview(&mut self, cx: &mut Cx<Self>, chosen: &[ActivityItem], inner_w: f32, pane_h: f32) -> Element {
        match chosen {
            [] => armada_empty_well_for(
                "notifications",
                olo_kit::words::tr("No Item Selected"),
                olo_kit::words::tr("Select an item above to preview its file, pin, question, job or words here."),
                pane_h,
            ),
            [item] => {
                if self.activity.preview.last_scroll_seq != Some(item.seq) {
                    self.activity.preview.last_scroll_seq = Some(item.seq);
                    self.activity.preview.scroll.set_offset(cx, olo_kit::point(px(0.0), px(0.0)));
                }
                self.build_single_preview(cx, item, inner_w, pane_h)
            }
            many => {
                self.activity.preview.last_scroll_seq = None;
                let n = many.len() as u64;
                let files = many.iter().filter(|i| i.file.is_some()).count() as u64;
                let base_title = olo_kit::words::count(n, "1 Item Selected", "{n} Items Selected");
                let title = if pane_h < 200.0 && files > 0 { olo_kit::tr!("{} · {}", base_title, olo_kit::words::count(files, "1 file", "{n} files")) } else { base_title };
                let detail = if files > 0 {
                    olo_kit::tr!("Includes {}. Choose one item alone to preview it.", olo_kit::words::count(files, "1 file", "{n} files"))
                } else {
                    olo_kit::words::tr("Choose one item alone to preview it.").to_owned()
                };
                armada_empty_well_for("notifications", title, detail, pane_h)
            }
        }
    }

    /// Preview one selected [`ActivityItem`] by its kind.
    fn build_single_preview(&mut self, cx: &mut Cx<Self>, item: &ActivityItem, inner_w: f32, pane_h: f32) -> Element {
        match item.kind {
            ActivityKind::File => self.preview_file(cx, item, inner_w, pane_h),
            ActivityKind::Pin => self.preview_pin(cx, item, inner_w, pane_h),
            ActivityKind::Job => self.preview_job(cx, item, inner_w, pane_h),
            ActivityKind::WantsYou => {
                if let ActivityTarget::Pin { .. } = &item.target {
                    self.preview_pin_ask(cx, item, inner_w, pane_h)
                } else {
                    self.preview_wants_you(cx, item, pane_h)
                }
            }
            ActivityKind::People => self.preview_people(cx, item, pane_h),
            ActivityKind::Agent | ActivityKind::Unknown => self.preview_agent_event(cx, item, pane_h),
        }
    }

    /// Build the standard preview container: a compact one-line header (with an optional jump
    /// button on the right) over `body` (`flex_1().min_h_0()`).
    fn preview_frame(&self, head_left: Element, action: Option<Element>, pane_h: f32, body: Element) -> Element {
        let mut head = div().flex().flex_row().items_center().gap(px(m::TIGHT)).w_full().flex_shrink_0().child(div().flex_1().min_w_0().child(head_left));
        if let Some(btn) = action {
            head = head.child(div().flex_shrink_0().child(btn));
        }
        div().flex().flex_col().gap(px(m::TIGHT)).w_full().h(px(pane_h)).child(head).child(div().flex_1().min_h_0().w_full().child(body)).into_element()
    }

    fn jump_button(&self, cx: &mut Cx<Self>, label: &'static str, item: &ActivityItem) -> Element {
        let item = item.clone();
        Button::new(label).small().on_click(cx.listener(move |this: &mut Self, _, cx| this.activity_show_item(item.clone(), cx))).into_element()
    }

    /// Update either `reader` (plain) or `mono_reader` only when its content or theme changed.
    fn activity_set_reader(&mut self, cx: &mut Cx<Self>, mono: bool, segments: Vec<Segment>, empty: String, scroll_end: bool) -> Element {
        let p = theme::palette();
        let dark = p.mode == ThemeMode::Dark;
        let mut text = String::new();
        let mut sig = Vec::with_capacity(segments.len());
        for seg in &segments {
            text.push_str(&seg.text);
            sig.push((seg.text.len(), seg.dim));
        }
        let key = ReaderKey { mono, dark, scroll_end, empty: empty.clone(), text: text.clone(), runs_sig: sig };
        let child = if mono { &self.activity.preview.mono_reader } else { &self.activity.preview.reader };
        if self.activity.preview.shown_reader.as_ref() != Some(&key) {
            self.activity.preview.shown_reader = Some(key);
            let font = child.read(cx).font();
            let quiet = style::secondary_text(&p);
            let ink = style::c(p.document_text);
            let runs = if segments.iter().any(|s| s.dim) && !text.is_empty() {
                Some(
                    segments
                        .into_iter()
                        .filter(|s| !s.text.is_empty())
                        .map(|s| TextRun { len: s.text.len(), font: font.clone(), color: if s.dim { quiet } else { ink }, background_color: None, underline: None, strikethrough: None, size: None })
                        .collect(),
                )
            } else {
                None
            };
            child.update(cx, move |v, cx| {
                v.set_empty_text(empty, cx);
                v.set_text(text, runs, cx);
                if scroll_end {
                    v.scroll_to_end(cx);
                }
            });
        }
        child.into_element()
    }

    /// Format an item's timestamp in the Deskbar clock's hours.
    fn activity_when(&self, ms: i64) -> String {
        let h24 = olo_kit::when::twenty_four_hour();
        let now = olo_kit::when::now();
        olo_kit::when::day_at(ms / 1000, now, h24)
    }

    /// Who made `item`, formatted for display.
    fn activity_who_label(&self, item: &ActivityItem) -> Option<String> {
        if let Some(handle) = item.by.as_deref().filter(|h| !h.is_empty()) {
            return Some(handle.to_owned());
        }
        item.person.as_deref().filter(|p| !p.is_empty()).map(|p| self.people.named(p, item.known_by).name.to_string())
    }

    /// Trigger [`Request::ActivityDetail`] on a worker if supported and not already cached.
    fn ensure_activity_detail(&mut self, item: &ActivityItem, cx: &mut Cx<Self>) -> Option<Load<ActivityDetail>> {
        let key = (item.seq, state_key(item.state));
        if let Some(found) = self.activity.preview.details.get(&key) {
            return Some(found.clone());
        }
        if !self.status.as_ref().is_some_and(|s| s.activity_detail) {
            return None;
        }
        let (Some(conn), Some(tree)) = (self.conn.clone(), self.activity.tree_id.clone()) else { return None };
        self.activity.preview.remember_detail(key, Load::Loading);
        let weak = Arc::downgrade(&conn);
        let seq = item.seq;
        let ask_tree = tree.clone();
        cx.work(
            move || match conn.call(Request::ActivityDetail { tree_id: ask_tree, seq }) {
                Ok(ResponseData::ActivityDetail(detail)) => Ok(Box::new(detail)),
                Ok(_) => Err(olo_kit::words::tr("The host’s answer wasn’t understood.").to_owned()),
                Err(e) => Err(olo_kit_base::words::of_said(&e).to_string()),
            },
            move |res| Msg::Activity(crate::activity_tab::ActivityMsg::Preview(PreviewMsg::Detail(weak, tree, key, res))),
        );
        Some(Load::Loading)
    }

    // ---- File preview ------------------------------------------------------

    fn preview_file(&mut self, cx: &mut Cx<Self>, item: &ActivityItem, inner_w: f32, pane_h: f32) -> Element {
        let when = self.activity_when(item.at_ms);
        let who = self.activity_who_label(item);
        let item_id = match &item.target {
            ActivityTarget::File { item_id } => item_id.clone(),
            _ => String::new(),
        };
        let saved_path = if item_id.is_empty() { None } else { self.activity_saved_path(&item_id) };
        let Some(file) = item.file.clone() else {
            // File removed from host: if saved locally we can still show where; else removed well.
            let mut parts = Vec::new();
            if let Some(w) = who {
                parts.push(w);
            }
            parts.push(when);
            parts.push(olo_kit::words::tr("removed").to_owned());
            if let Some(path) = &saved_path {
                parts.push(olo_kit::tr!("Saved as {}", path.display()));
            }
            let head = StringView::new(parts.join(" · ")).small(true).dim(true).cut(true).height(m::LABEL_ROW).into_element();
            let body_h = (pane_h - m::LABEL_ROW - m::TIGHT).max(0.0);
            let body = if let Some(path) = saved_path {
                let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| item_id.clone());
                let detail = olo_kit::tr!("Removed from the host. Saved as {}.", path.display());
                armada_empty_well_for(olo_kit::files::kind_for_name(&name, false, 0).icon(), name, detail, body_h)
            } else {
                armada_empty_well_for("document", olo_kit::words::tr("File Removed"), olo_kit::words::tr("This file was removed from the host and wasn’t saved on this computer."), body_h)
            };
            return self.preview_frame(head, None, pane_h, body);
        };

        let kind = olo_kit::files::kind_for_name(&file.name, false, 0);
        let mode = classify_file(&file.name);
        let mut full_parts = vec![file.name.clone(), size_said(file.size), olo_kit::words::tr(kind.name()).to_owned()];
        let mut card_parts = Vec::new();
        if let Some(w) = who {
            full_parts.push(w.clone());
            card_parts.push(w);
        }
        full_parts.push(when.clone());
        card_parts.push(when);
        if let Some(path) = &saved_path {
            full_parts.push(olo_kit::tr!("Saved as {}", path.display()));
        } else {
            full_parts.push(olo_kit::words::tr("Not saved on this computer").to_owned());
        }
        let make_head = |parts: Vec<String>| StringView::new(parts.join(" · ")).small(true).dim(true).cut(true).height(m::LABEL_ROW).into_element();
        let body_h = (pane_h - m::LABEL_ROW - m::TIGHT).max(0.0);

        match mode {
            FileMode::Picture if file.size <= FILE_IMAGE_PREVIEW_MAX || saved_path.is_some() => {
                let body = self.preview_file_picture(cx, &file, saved_path.as_deref(), inner_w, body_h);
                self.preview_frame(make_head(full_parts), None, pane_h, body)
            }
            FileMode::Picture => {
                let extra = Some(olo_kit::tr!("This picture is {} (too large to preview here). Save it to open it.", size_said(file.size)));
                let body = self.preview_file_card(&file, kind, saved_path.as_deref(), extra);
                self.preview_frame(make_head(card_parts), None, pane_h, body)
            }
            FileMode::Text { mono } => {
                let (is_card, body) = self.preview_file_text(cx, &file, kind, mono, saved_path.as_deref(), (inner_w, body_h));
                self.preview_frame(make_head(if is_card { card_parts } else { full_parts }), None, pane_h, body)
            }
            FileMode::Other(k) => {
                let body = self.preview_file_card(&file, k, saved_path.as_deref(), None);
                self.preview_frame(make_head(card_parts), None, pane_h, body)
            }
        }
    }

    /// Picture file preview: fetched on a worker, resampled to exact device pixels with
    /// [`RESIZE_REST`] debounce, drawn inside a sunken well fitted to the room the wrapped
    /// note leaves so the whole picture and its frame show without clipping at default height.
    fn preview_file_picture(&mut self, cx: &mut Cx<Self>, file: &Delivery, saved_path: Option<&Path>, inner_w: f32, body_h: f32) -> Element {
        let key = (file.item_id.clone(), file.sha256.clone());
        let scale = olo_kit::scale_factor();
        let frame_inset = style::line_pixels(scale) * 2.0 / scale;
        let has_note = !file.note.trim().is_empty();
        let well_inner_w = (inner_w - 2.0 * frame_inset - olo_kit::widgets::SCROLL_BAR - 2.0 * m::STACK).max(80.0);
        let viewport_h = (body_h - 2.0 * frame_inset - 2.0 * m::STACK).max(0.0);
        let note_view = has_note.then(|| StringView::new(file.note.trim().to_owned()).small(true).wrap(true));
        let line_h = (style::SMALL_SIZE * style::LINE_HEIGHT).ceil();
        let note_room = note_view.as_ref().map_or(0.0, |v| (v.lines_at(well_inner_w) as f32) * line_h + 2.0 + m::STACK);
        let room = viewport_h - note_room;
        // Put the note above when it leaves comfortable room for the picture whole; if a very
        // long note would squeeze the picture below 56 pt, put the picture first so it stays whole.
        let note_above = has_note && room >= 56.0;
        let max_pic_h = if note_above { room.min(pin_pictures::TALLEST) } else { viewport_h.clamp(48.0, pin_pictures::TALLEST) };

        self.activity.preview.touch_picture(&key);
        let need_fetch = !self.activity.preview.pictures.contains_key(&key);
        if need_fetch {
            self.activity.preview.pictures.insert(key.clone(), FilePicture { bytes: None, pixels: file.pixels, failed: None, fetching: true, sizes: HashMap::new(), drawing: 0 });
            if let Some(conn) = self.conn.clone() {
                let weak = Arc::downgrade(&conn);
                let (tree_id, item_id, sha256, size) = (file.tree_id.clone(), file.item_id.clone(), file.sha256.clone(), file.size);
                let local = saved_path.map(Path::to_path_buf);
                let to = cx.messenger();
                let fk = key.clone();
                let spawned = std::thread::Builder::new().name("armada-act-pic".into()).spawn(move || {
                    let got = fetch_picture_bytes(&conn, &tree_id, &item_id, &sha256, size, local.as_deref());
                    to.send(Msg::Activity(crate::activity_tab::ActivityMsg::Preview(PreviewMsg::PictureFetched(Some(weak), fk, got))));
                });
                if let Err(e) = spawned
                    && let Some(p) = self.activity.preview.pictures.get_mut(&key)
                {
                    p.fetching = false;
                    p.failed = Some(Failure { why: e.to_string(), link: true });
                }
            } else if let Some(local) = saved_path.map(Path::to_path_buf) {
                let (sha256, fk) = (file.sha256.clone(), key.clone());
                let to = cx.messenger();
                let _ = std::thread::Builder::new().name("armada-act-pic".into()).spawn(move || {
                    let got = read_local_picture(&local, &sha256);
                    to.send(Msg::Activity(crate::activity_tab::ActivityMsg::Preview(PreviewMsg::PictureFetched(None, fk, got))));
                });
            }
        }

        let rest = self.activity.preview.rest;
        let mut start_make: Option<MakePictureTask> = None;
        let mut start_rest: Option<(u32, u32)> = None;
        let (pic_el, _ready) = {
            let pic = self.activity.preview.pictures.get_mut(&key).unwrap();
            pic.drawing += 1;
            let drawing = pic.drawing;
            if let Some(fail) = &pic.failed {
                let said = olo_kit::tr!("This picture can’t be shown: {}.", fail.why);
                (StringView::new(said).small(true).dim(true).wrap(true).into_element(), false)
            } else if let (Some(bytes), Some(pixels)) = (pic.bytes.clone(), pic.pixels) {
                let ((w, h), device) = fitted_in(pixels, well_inner_w, max_pic_h, scale);
                let none_made = !pic.sizes.values().any(|s| s.img.is_some());
                match pic.sizes.entry(device) {
                    std::collections::hash_map::Entry::Occupied(mut at) => {
                        at.get_mut().drawn = drawing;
                    }
                    std::collections::hash_map::Entry::Vacant(at) if none_made => {
                        at.insert(PicSize { img: None, making: PicMaking::Working, drawn: drawing });
                        start_make = Some((device, bytes.clone()));
                    }
                    std::collections::hash_map::Entry::Vacant(at) => {
                        at.insert(PicSize { img: None, making: PicMaking::Resting, drawn: drawing });
                        start_rest = Some(device);
                    }
                }
                let shown = pic.sizes.get(&device).and_then(|s| s.img.clone()).map(|img| (img, device)).or_else(|| {
                    pic.sizes.iter().filter_map(|(at, s)| s.img.clone().map(|img| (*at, img))).min_by_key(|(at, _)| (at.0.abs_diff(device.0), at.1.abs_diff(device.1))).map(|(at, img)| (img, at))
                });
                let ready = shown.is_some();
                let name: SharedString = file.name.clone().into();
                let value = pin_pictures::said_of(&file.name, pixels.0, pixels.1, file.size, &file.sha256);
                let paint_key = style::key((&file.sha256, device, shown.as_ref().map(|(_, m)| *m)));
                let face = canvas(move |g, b| {
                    let p = theme::palette();
                    let r = style::snap_centred(g, b.center(), f32::from(b.size.width), f32::from(b.size.height));
                    match &shown {
                        Some((img, made)) if *made == device => {
                            let _ = g.paint_image(r, Default::default(), img.clone(), 0, false);
                        }
                        Some((img, made)) => {
                            let s = g.scale_factor();
                            let own = olo_kit::Bounds::from_corners(r.origin, olo_kit::point(r.origin.x + px(made.0 as f32 / s), r.origin.y + px(made.1 as f32 / s)));
                            style::fill_rect(g, r, style::shade(&p, p.panel_background, 1.06));
                            g.with_content_mask(Some(olo_kit::ContentMask { bounds: r }), |g| {
                                let _ = g.paint_image(own, Default::default(), img.clone(), 0, false);
                            });
                        }
                        None => {
                            style::fill_rect(g, r, style::shade(&p, p.panel_background, 1.06));
                            g.paint_unfinished();
                        }
                    }
                    let line = style::shade(&p, p.panel_background, 1.3);
                    style::hline(g, r.left(), r.right(), r.top(), line);
                    style::hline_above(g, r.left(), r.right(), r.bottom(), line);
                    style::vline(g, r.left(), r.top(), r.bottom(), line);
                    style::vline_left_of(g, r.right(), r.top(), r.bottom(), line);
                    g.agent(olo_kit::agent::Node { role: "Image", name: Some(name.clone()), value: Some(value.clone()), bounds: r, enabled: true, clickable: ready, ..Default::default() });
                })
                .paint_key(paint_key)
                .absolute()
                .inset_0();
                let mut box_el = div().relative().w(px(w)).h(px(h)).flex_shrink_0().child(face);
                if ready {
                    let (open_key, title) = (key.clone(), file.name.clone());
                    box_el = box_el.cursor(olo_kit::CursorStyle::PointingHand).on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this: &mut Self, _: &MouseDownEvent, cx| {
                            this.activity_preview_message(PreviewMsg::OpenPicture(open_key.clone(), title.clone()), cx);
                        }),
                    );
                }
                (box_el.into_element(), ready)
            } else {
                (StringView::new(olo_kit::words::tr("Loading picture…")).small(true).dim(true).height(m::LABEL_ROW).into_element(), false)
            }
        };

        if let Some((device, bytes)) = start_make {
            let fk = key.clone();
            cx.work(move || make_picture(&bytes, device), move |res| Msg::Activity(crate::activity_tab::ActivityMsg::Preview(PreviewMsg::PictureMade(fk, device, res))));
        }
        if let Some(device) = start_rest {
            cx.after(rest, Msg::Activity(crate::activity_tab::ActivityMsg::Preview(PreviewMsg::PictureRested(key, device))));
        }

        let mut col = div().flex().flex_col().gap(px(m::STACK)).w_full().px(px(m::STACK));
        if note_above
            && let Some(nv) = note_view
        {
            col = col.child(nv).child(pic_el);
        } else {
            col = col.child(pic_el);
            if let Some(nv) = note_view {
                col = col.child(nv);
            }
        }
        ScrollView::new(&self.activity.preview.scroll).margin(m::STACK, m::STACK).background(theme::palette().document_background).child(col).into_element()
    }

    /// Text file preview: fetched on a worker up to [`FILE_TEXT_PREVIEW_MAX`], shown whole in a
    /// scrollable [`TextView`] with any note rendered in the body face above the reader (never
    /// inside the monospace code reader). Returns `(is_card, element)` so binary/failed fallbacks
    /// use the deduplicated card header.
    fn preview_file_text(&mut self, cx: &mut Cx<Self>, file: &Delivery, kind: FileKind, mono: bool, saved_path: Option<&Path>, (inner_w, body_h): (f32, f32)) -> (bool, Element) {
        let key = (file.item_id.clone(), file.sha256.clone());
        let state = match self.activity.preview.texts.get(&key).cloned() {
            Some(found) => found,
            None => {
                self.activity.preview.remember_text(key.clone(), Load::Loading);
                if let Some(conn) = self.conn.clone() {
                    let weak = Arc::downgrade(&conn);
                    let (tree_id, item_id, sha256, size) = (file.tree_id.clone(), file.item_id.clone(), file.sha256.clone(), file.size);
                    let local = saved_path.map(Path::to_path_buf);
                    let fk = key.clone();
                    cx.work(
                        move || fetch_text_preview(&conn, &tree_id, &item_id, &sha256, size, local.as_deref()),
                        move |res| Msg::Activity(crate::activity_tab::ActivityMsg::Preview(PreviewMsg::TextFile(Some(weak), fk, res))),
                    );
                } else if let Some(local) = saved_path.map(Path::to_path_buf) {
                    let fk = key.clone();
                    let size = file.size;
                    cx.work(move || read_local_text(&local, size), move |res| Msg::Activity(crate::activity_tab::ActivityMsg::Preview(PreviewMsg::TextFile(None, fk, res))));
                }
                Load::Loading
            }
        };

        let reader = match state {
            Load::Loading => self.activity_set_reader(cx, mono, Vec::new(), olo_kit::words::tr("Reading file…").to_owned(), false),
            Load::Failed(why) => {
                let extra = Some(olo_kit::tr!("Couldn’t preview this file: {}.", why));
                return (true, self.preview_file_card(file, kind, saved_path, extra));
            }
            Load::Ready(preview) if preview.binary => return (true, self.preview_file_card(file, kind, saved_path, None)),
            Load::Ready(preview) => {
                let mut segs = Vec::new();
                if let Some(total) = preview.truncated_from {
                    segs.push(Segment::label(format!("{}\n\n", olo_kit::tr!("Showing the first {} of {}. Save the file to read the rest.", size_said(FILE_TEXT_PREVIEW_MAX), size_said(total)))));
                }
                if !preview.text.is_empty() {
                    segs.push(Segment::body(preview.text));
                }
                self.activity_set_reader(cx, mono, segs, olo_kit::words::tr("Empty file.").to_owned(), false)
            }
        };

        let note = file.note.trim();
        if note.is_empty() {
            return (false, reader);
        }
        let note_view = StringView::new(note.to_owned()).small(true).wrap(true);
        let line_h = (style::SMALL_SIZE * style::LINE_HEIGHT).ceil();
        let note_h = (note_view.lines_at(inner_w.max(80.0)) as f32) * line_h + 2.0;
        let max_note_h = (body_h * 0.45).max(52.0);
        let note_el: Element = if note_h > max_note_h && body_h > 100.0 {
            let cap = (body_h * 0.4).max(48.0);
            div()
                .flex_shrink_0()
                .w_full()
                .h(px(cap))
                .child(ScrollView::new(&self.activity.preview.scroll).margin(m::TIGHT, m::TIGHT).child(div().w_full().px(px(m::TIGHT)).child(note_view)))
                .into_element()
        } else {
            div().flex_shrink_0().w_full().child(note_view).into_element()
        };
        (false, div().flex().flex_col().gap(px(m::TIGHT)).size_full().child(note_el).child(div().flex_1().min_h_0().w_full().child(reader)).into_element())
    }

    /// Fallback preview for non-picture, non-text files: icon, full name, size, kind, saved
    /// path, and full note inside a scrollable BeOS sunken well.
    fn preview_file_card(&self, file: &Delivery, kind: FileKind, saved_path: Option<&Path>, extra: Option<String>) -> Element {
        let icon = kind.icon();
        let icon_el = canvas(move |g, b| {
            olo_kit::icons::paint(g, b, icon);
        })
        .paint_key(style::key(("act-file-icon", icon)))
        .w(px(32.0))
        .h(px(32.0))
        .flex_shrink_0();
        let meta = format!("{} · {}", size_said(file.size), olo_kit::words::tr(kind.name()));
        let saved = match saved_path {
            Some(path) => olo_kit::tr!("Saved as {}", path.display()),
            None => olo_kit::words::tr("Not saved on this computer").to_owned(),
        };
        let info = div()
            .flex()
            .flex_col()
            .gap(px(2.0))
            .flex_1()
            .min_w_0()
            .child(StringView::new(file.name.clone()).bold(true).wrap(true))
            .child(StringView::new(meta).small(true).dim(true).wrap(true))
            .child(StringView::new(saved).small(true).dim(true).wrap(true));
        let top = div().flex().flex_row().items_start().gap(px(m::SPACING)).w_full().child(icon_el).child(info);
        let mut col = div().flex().flex_col().gap(px(m::STACK)).w_full().px(px(m::STACK)).child(top);
        if let Some(extra) = extra {
            col = col.child(StringView::new(extra).small(true).dim(true).wrap(true));
        }
        if !file.note.trim().is_empty() {
            col = col.child(StringView::new(file.note.clone()).small(true).wrap(true));
        }
        ScrollView::new(&self.activity.preview.scroll).margin(m::STACK, m::STACK).background(theme::palette().document_background).child(col).into_element()
    }

    // ---- Pin preview -------------------------------------------------------

    fn preview_pin(&mut self, cx: &mut Cx<Self>, item: &ActivityItem, inner_w: f32, pane_h: f32) -> Element {
        let name = match &item.target {
            ActivityTarget::Pin { name } => name.clone(),
            _ => String::new(),
        };
        let when = self.activity_when(item.at_ms);
        let mut parts = Vec::new();
        if let Some(who) = self.activity_who_label(item) {
            parts.push(who);
        }
        parts.push(when);
        if item.count > 1 && item.since_ms != item.at_ms {
            let since = self.activity_when(item.since_ms);
            let changes = olo_kit::words::count(u64::from(item.count), "{n} change", "{n} changes");
            parts.push(olo_kit::tr!("{} since {}", changes, since));
        }
        let pin = if item.state == ActivityState::Removed { None } else { self.pins.iter().find(|p| p.name == name).cloned() };
        let detail = self.ensure_activity_detail(item, cx);

        if let Some(pin) = pin {
            let head = StringView::new(parts.join(" · ")).small(true).dim(true).cut(true).height(m::LABEL_ROW).into_element();
            let action = Some(self.jump_button(cx, "Show in Agent Pins", item));
            let body = self.render_live_pin_well(cx, &pin, inner_w, detail.as_ref());
            self.preview_frame(head, action, pane_h, body)
        } else {
            let mut removed_parts = Vec::new();
            if !name.is_empty() {
                removed_parts.push(olo_kit::tr!("“{}”", name));
            }
            removed_parts.extend(parts);
            removed_parts.push(olo_kit::words::tr("removed").to_owned());
            let head = StringView::new(removed_parts.join(" · ")).small(true).dim(true).cut(true).height(m::LABEL_ROW).into_element();
            let body_h = (pane_h - m::LABEL_ROW - m::TIGHT).max(0.0);
            let title = if body_h < 200.0 && !name.is_empty() { olo_kit::tr!("Pin “{}” Removed", name) } else { olo_kit::words::tr("Pin Removed").to_owned() };
            let msg =
                if name.is_empty() { olo_kit::words::tr("This pin is no longer pinned in this project.").to_owned() } else { olo_kit::tr!("“{}” is no longer pinned in this project.", name) };
            let body = armada_empty_well_for("page-view", title, msg, body_h);
            self.preview_frame(head, None, pane_h, body)
        }
    }

    fn preview_pin_ask(&mut self, cx: &mut Cx<Self>, item: &ActivityItem, inner_w: f32, pane_h: f32) -> Element {
        let name = match &item.target {
            ActivityTarget::Pin { name } => name.clone(),
            _ => String::new(),
        };
        let detail = self.ensure_activity_detail(item, cx);
        let head = self.wants_you_header(item, detail.as_ref());
        let pin = if item.state == ActivityState::Removed { None } else { self.pins.iter().find(|p| p.name == name).cloned() };
        if let Some(pin) = pin {
            let action = Some(self.jump_button(cx, "Show in Agent Pins", item));
            let body = self.render_live_pin_well(cx, &pin, inner_w, detail.as_ref());
            self.preview_frame(head, action, pane_h, body)
        } else {
            let body = self.preview_wants_you_body(cx, item, detail.as_ref());
            self.preview_frame(head, None, pane_h, body)
        }
    }

    /// Draw `pin` as the Agent Pins tab draws it inside a scrollable BeOS sunken well.
    fn render_live_pin_well(&mut self, cx: &mut Cx<Self>, pin: &olo_armada_proto::PinInfo, inner_w: f32, detail: Option<&Load<ActivityDetail>>) -> Element {
        let within = m::STACK;
        let well_w = (inner_w - 4.0 - olo_kit::widgets::SCROLL_BAR - 2.0 * within).floor().max(160.0);
        let box_w = (well_w - 2.0 * m::BOX_INSET).max(120.0);
        let boxed = self.preview_pin_box(cx, pin, box_w);

        let mut col = div().flex().flex_col().gap(px(m::STACK)).w_full().px(px(within));
        if let Some(Load::Ready(d)) = detail {
            if let Some(cmd) = &d.command {
                let mut line = cmd.clone();
                let notes = self.format_detail_notes(&d.notes);
                if !notes.is_empty() {
                    line.push_str(" · ");
                    line.push_str(&notes.join(" · "));
                }
                col = col.child(StringView::new(line).small(true).dim(true).wrap(true));
            }
            if let Some(ans) = self.format_answer_line(d) {
                col = col.child(StringView::new(ans).small(true).dim(true).wrap(true));
            }
        }
        col = col.child(boxed);
        ScrollView::new(&self.activity.preview.scroll).margin(within, within).child(col).into_element()
    }

    // ---- Job preview -------------------------------------------------------

    fn preview_job(&mut self, cx: &mut Cx<Self>, item: &ActivityItem, _inner_w: f32, pane_h: f32) -> Element {
        let job_id = match &item.target {
            ActivityTarget::Job { job_id } => job_id.clone(),
            _ => String::new(),
        };
        let mut job = self.jobs.iter().find(|j| j.job_id == job_id).cloned();
        if job.is_none() && !job_id.is_empty() {
            match self.activity.preview.jobs.get(&job_id).cloned() {
                Some(Load::Ready(j)) => job = Some(j),
                Some(Load::Loading | Load::Failed(_)) => {}
                None => {
                    if let Some(conn) = self.conn.clone() {
                        self.activity.preview.remember_job(job_id.clone(), Load::Loading);
                        let weak = Arc::downgrade(&conn);
                        let ask_id = job_id.clone();
                        cx.work(
                            move || match conn.call(Request::JobShow { job_id: ask_id }) {
                                Ok(ResponseData::Job(record)) => Ok(Box::new(record)),
                                Ok(_) => Err(olo_kit::words::tr("The host’s answer wasn’t understood.").to_owned()),
                                Err(e) => Err(olo_kit_base::words::of_said(&e).to_string()),
                            },
                            move |res| Msg::Activity(crate::activity_tab::ActivityMsg::Preview(PreviewMsg::JobFetched(weak, job_id, res))),
                        );
                    }
                }
            }
        }

        let p = theme::palette();
        let when = self.activity_when(item.at_ms);
        let head_left: Element = if let Some(ref j) = job {
            let (mark, word) = crate::jobs_view::job_said(j);
            let mut tail = vec![olo_kit::words::tr(word).to_owned()];
            if let Some(ended) = self.job_ended_said(j) {
                tail.push(ended);
            }
            if let Some(by) = j.requested_by.as_deref() {
                tail.push(self.asker_said(by));
            }
            tail.push(when);
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(4.0))
                .w_full()
                .min_w_0()
                .child(status_mark_el(mark, p.panel_background))
                .child(div().flex_shrink_0().child(StringView::new(j.name.clone()).small(true).bold(true).height(m::LABEL_ROW)))
                .child(div().flex_1().min_w_0().child(StringView::new(format!("· {}", tail.join(" · "))).small(true).dim(true).cut(true).height(m::LABEL_ROW)))
                .into_element()
        } else {
            StringView::new(format!("{} · {when}", item.line)).small(true).dim(true).cut(true).height(m::LABEL_ROW).into_element()
        };

        let action = Some(self.jump_button(cx, "Show in Jobs", item));

        // Fetch last lines of the job's log if it ever started.
        let log_state = if let Some(ref j) = job {
            if !crate::jobs_view::active(j) && j.started_at.is_none() {
                None
            } else {
                let log_key = (j.job_id.clone(), job_status_key(j.status), j.finished_at);
                match self.activity.preview.job_logs.get(&log_key).cloned() {
                    Some(state) => Some(state),
                    None => {
                        if let Some(conn) = self.conn.clone() {
                            self.activity.preview.remember_job_log(log_key.clone(), Load::Loading);
                            let weak = Arc::downgrade(&conn);
                            let id = j.job_id.clone();
                            let lk = log_key.clone();
                            cx.work(move || fetch_job_log_tail(&conn, &id), move |res| Msg::Activity(crate::activity_tab::ActivityMsg::Preview(PreviewMsg::JobLog(weak, lk, res))));
                            Some(Load::Loading)
                        } else {
                            None
                        }
                    }
                }
            }
        } else if let ActivityTarget::Job { job_id } = &item.target {
            let log_key = (job_id.clone(), job_status_key(JobStatus::Failed), None);
            match self.activity.preview.job_logs.get(&log_key).cloned() {
                Some(state) => Some(state),
                None => {
                    if let Some(conn) = self.conn.clone() {
                        self.activity.preview.remember_job_log(log_key.clone(), Load::Loading);
                        let weak = Arc::downgrade(&conn);
                        let id = job_id.clone();
                        let lk = log_key.clone();
                        cx.work(move || fetch_job_log_tail(&conn, &id), move |res| Msg::Activity(crate::activity_tab::ActivityMsg::Preview(PreviewMsg::JobLog(weak, lk, res))));
                        Some(Load::Loading)
                    } else {
                        None
                    }
                }
            }
        } else {
            None
        };

        let (segs, empty, scroll_end) = match (&job, log_state) {
            (Some(j), None) if !crate::jobs_view::active(j) && j.started_at.is_none() => {
                let mut segs = Vec::new();
                if let Some(ended) = self.job_ended_said(j) {
                    segs.push(Segment::label(format!("{}: ", olo_kit::words::tr("Ended"))));
                    segs.push(Segment::body(format!("{ended}\n")));
                }
                if !j.command.is_empty() {
                    segs.push(Segment::label(format!("{}: ", olo_kit::words::tr("Command"))));
                    segs.push(Segment::body(crate::jobs_view::shell_words(&j.command)));
                }
                (segs, olo_kit::words::tr("It ended before it started.").to_owned(), false)
            }
            (_, Some(Load::Loading)) => (Vec::new(), olo_kit::words::tr("Reading last lines…").to_owned(), false),
            (_, Some(Load::Failed(why))) => (Vec::new(), olo_kit::tr!("Its output couldn’t be read: {}", why), false),
            (_, Some(Load::Ready(tail))) if tail.text.trim().is_empty() => (Vec::new(), olo_kit::words::tr("It ended without writing anything.").to_owned(), false),
            (_, Some(Load::Ready(tail))) => {
                let mut segs = Vec::new();
                if tail.earlier_omitted {
                    segs.push(Segment::label(format!("… ({})\n", olo_kit::words::tr("earlier lines not shown"))));
                }
                segs.push(Segment::body(tail.text));
                (segs, String::new(), true)
            }
            (_, None) => (vec![Segment::body(item.line.clone())], String::new(), false),
        };

        let reader = self.activity_set_reader(cx, true, segs, empty, scroll_end);
        let cmd_line = job.as_ref().filter(|j| !j.command.is_empty() && pane_h >= 120.0).map(|j| {
            let cmd = crate::jobs_view::shell_words(&j.command);
            StringView::new(cmd).small(true).dim(true).cut(true).height(m::LABEL_ROW)
        });
        let body = if let Some(cmd) = cmd_line {
            div().flex().flex_col().gap(px(4.0)).size_full().child(div().flex_shrink_0().child(cmd)).child(div().flex_1().min_h_0().w_full().child(reader)).into_element()
        } else {
            reader
        };
        self.preview_frame(head_left, action, pane_h, body)
    }

    // ---- Approval / Question / Decision / Conversation preview -------------

    fn preview_wants_you(&mut self, cx: &mut Cx<Self>, item: &ActivityItem, pane_h: f32) -> Element {
        let detail = self.ensure_activity_detail(item, cx);
        let head = self.wants_you_header(item, detail.as_ref());
        let action = self.wants_you_action(cx, item);
        let body = self.preview_wants_you_body(cx, item, detail.as_ref());
        self.preview_frame(head, action, pane_h, body)
    }

    fn wants_you_header(&self, item: &ActivityItem, detail: Option<&Load<ActivityDetail>>) -> Element {
        let mut parts = Vec::new();
        if let Some(who) = self.activity_who_label(item) {
            parts.push(who);
        }
        parts.push(self.activity_when(item.at_ms));
        if let Some(status) = self.item_status_label(item, detail) {
            parts.push(status);
        }
        StringView::new(parts.join(" · ")).small(true).dim(true).cut(true).height(m::LABEL_ROW).into_element()
    }

    fn wants_you_action(&self, cx: &mut Cx<Self>, item: &ActivityItem) -> Option<Element> {
        match &item.target {
            ActivityTarget::Approval { handle, .. } | ActivityTarget::Question { handle, .. } if self.agents.iter().any(|a| a.handle == *handle) => Some(self.jump_button(cx, "Show Agent", item)),
            ActivityTarget::Decision { entry_id } if self.board.iter().any(|e| e.id == *entry_id) => Some(self.jump_button(cx, "Show on Status", item)),
            ActivityTarget::Conversation { handle } if item.state == ActivityState::Open && self.agents.iter().any(|a| a.handle == *handle) => Some(self.jump_button(cx, "Choose Conversation…", item)),
            _ => None,
        }
    }

    fn format_detail_tool(&self, tool: &DetailTool) -> Option<String> {
        match tool {
            DetailTool::FolderTrust => Some(olo_kit::words::tr("Folder trust").to_owned()),
            DetailTool::Named { name } if !name.is_empty() => Some(name.clone()),
            DetailTool::Named { .. } | DetailTool::Unknown => None,
        }
    }

    /// Whole localized status phrase for the header line ("answered by …"), giving Auto Approve
    /// and allow rules their own whole-sentence catalog entries so each language can quote or
    /// order them naturally.
    fn format_answered_by_status(&self, by: &DetailAnsweredBy) -> Option<String> {
        match by {
            DetailAnsweredBy::Person { name, known_by } if !name.is_empty() => Some(olo_kit::tr!("answered by {}", self.people.named(name, *known_by).name)),
            DetailAnsweredBy::Agent { handle } if !handle.is_empty() => Some(olo_kit::tr!("answered by {}", handle)),
            DetailAnsweredBy::AutoApprove => Some(olo_kit::words::tr("answered by Auto Approve").to_owned()),
            DetailAnsweredBy::AllowRule => Some(olo_kit::words::tr("answered by an allow rule").to_owned()),
            DetailAnsweredBy::Person { .. } | DetailAnsweredBy::Agent { .. } | DetailAnsweredBy::Unknown => None,
        }
    }

    /// Whole localized attribution sentence for the Response section ("Answered by …" with an
    /// optional timestamp), giving Auto Approve and allow rules their own whole-sentence entries.
    fn format_answered_by_line(&self, by: &DetailAnsweredBy, at_ms: Option<i64>) -> Option<String> {
        let when = at_ms.map(|ms| self.activity_when(ms));
        match (by, when) {
            (DetailAnsweredBy::Person { name, known_by }, Some(t)) if !name.is_empty() => Some(olo_kit::tr!("Answered by {}, {}", self.people.named(name, *known_by).name, t)),
            (DetailAnsweredBy::Person { name, known_by }, None) if !name.is_empty() => Some(olo_kit::tr!("Answered by {}", self.people.named(name, *known_by).name)),
            (DetailAnsweredBy::Agent { handle }, Some(t)) if !handle.is_empty() => Some(olo_kit::tr!("Answered by {}, {}", handle, t)),
            (DetailAnsweredBy::Agent { handle }, None) if !handle.is_empty() => Some(olo_kit::tr!("Answered by {}", handle)),
            (DetailAnsweredBy::AutoApprove, Some(t)) => Some(olo_kit::tr!("Answered by Auto Approve, {}", t)),
            (DetailAnsweredBy::AutoApprove, None) => Some(olo_kit::words::tr("Answered by Auto Approve").to_owned()),
            (DetailAnsweredBy::AllowRule, Some(t)) => Some(olo_kit::tr!("Answered by an allow rule, {}", t)),
            (DetailAnsweredBy::AllowRule, None) => Some(olo_kit::words::tr("Answered by an allow rule").to_owned()),
            _ => None,
        }
    }

    fn format_detail_answer(&self, answer: &DetailAnswer) -> Option<String> {
        match answer {
            DetailAnswer::Text { text } if !text.is_empty() => Some(text.clone()),
            DetailAnswer::Yes => Some(olo_kit::words::tr("Yes").to_owned()),
            DetailAnswer::No => Some(olo_kit::words::tr("No").to_owned()),
            DetailAnswer::Choice { index } => Some(olo_kit::tr!("Choice {}", index)),
            DetailAnswer::Dismissed => Some(olo_kit::words::tr("Dismissed").to_owned()),
            DetailAnswer::MovedTo { section } => Some(moved_to_label(*section).to_owned()),
            DetailAnswer::PinPressed { action } if !action.is_empty() => Some(olo_kit::tr!("Pressed “{}”", action)),
            DetailAnswer::GotIt => Some(olo_kit::words::tr("Got It").to_owned()),
            DetailAnswer::ResumedConversation { conversation } if !conversation.is_empty() => Some(olo_kit::tr!("Resumed conversation {}", conversation)),
            DetailAnswer::NewConversation => Some(olo_kit::words::tr("Started a new conversation").to_owned()),
            DetailAnswer::Text { .. } | DetailAnswer::PinPressed { .. } | DetailAnswer::ResumedConversation { .. } | DetailAnswer::Unknown => None,
        }
    }

    fn format_detail_note(&self, note: &DetailNote) -> Option<String> {
        match note {
            DetailNote::Agent { handle } if !handle.is_empty() => Some(olo_kit::tr!("Agent: {}", handle)),
            DetailNote::ToAgent { handle } if !handle.is_empty() => Some(olo_kit::tr!("To: {}", handle)),
            DetailNote::ExitCode { code } => Some(olo_kit::tr!("Exit code {}", code)),
            DetailNote::LostOnRestart => Some(olo_kit::words::tr("Lost when the host’s Olo Agent Armada restarted.").to_owned()),
            DetailNote::Provider { provider } if !provider.is_empty() => Some(olo_kit::tr!("Provider: {}", provider)),
            DetailNote::Folder { path } if !path.is_empty() => Some(olo_kit::tr!("Folder: {}", path)),
            DetailNote::RunsEvery { secs } => Some(olo_kit::tr!("Runs every {} s", secs)),
            DetailNote::FilesAttached { count } if *count > 0 => Some(olo_kit::words::count(*count, "With 1 file attached", "With {n} files attached")),
            DetailNote::AttachedFiles { files } if !files.is_empty() => {
                let names: Vec<String> = files.iter().map(|f| format!("{} ({})", f.name, size_said(f.size))).collect();
                Some(olo_kit::tr!("Attached files: {}", names.join(", ")))
            }
            DetailNote::SentAsCommand => Some(olo_kit::words::tr("Sent as harness command").to_owned()),
            DetailNote::RemovedFromSection { section } => Some(removed_from_label(*section).to_owned()),
            DetailNote::BoardSection { section } => Some(olo_kit::tr!("Section: {}", crate::board::short_label(*section))),
            DetailNote::Owner { owner } if !owner.is_empty() => Some(olo_kit::tr!("Owner: {}", owner)),
            DetailNote::BoxTaller => Some(olo_kit::words::tr("Its box was taller than its terminal shows.").to_owned()),
            DetailNote::ReadFromScreen => Some(olo_kit::words::tr("Read from the screen (the harness’s hook didn’t report it).").to_owned()),
            _ => None,
        }
    }

    fn format_detail_notes(&self, notes: &[DetailNote]) -> Vec<String> {
        notes.iter().filter_map(|n| self.format_detail_note(n)).collect()
    }

    fn format_pin_press(&self, press: &DetailPinPress) -> String {
        let mut out = olo_kit::tr!("Pressed “{}” on the pin “{}”", press.action, press.title);
        if !press.fields.is_empty() {
            out.push('\n');
            for (k, v) in &press.fields {
                out.push_str(&format!("\n{k}: {v}"));
            }
        }
        out
    }

    fn item_status_label(&self, item: &ActivityItem, detail: Option<&Load<ActivityDetail>>) -> Option<String> {
        match item.state {
            ActivityState::Open => Some(olo_kit::words::tr("Waiting for an answer").to_owned()),
            ActivityState::Answered => {
                if let Some(by) = &item.answered_by {
                    return Some(olo_kit::tr!("answered by {}", self.people.named(&by.name, by.known_by).name));
                }
                if let Some(Load::Ready(d)) = detail
                    && let Some(status) = d.answered_by.as_ref().and_then(|by| self.format_answered_by_status(by))
                {
                    return Some(status);
                }
                Some(olo_kit::words::tr("answered").to_owned())
            }
            ActivityState::Removed => Some(olo_kit::words::tr("removed").to_owned()),
            ActivityState::RunningAgain => Some(olo_kit::words::tr("running again").to_owned()),
            ActivityState::AsItStood | ActivityState::Unknown => None,
        }
    }

    fn format_answer_line(&self, d: &ActivityDetail) -> Option<String> {
        let ans = d.answer.as_ref().and_then(|a| self.format_detail_answer(a));
        let by = d.answered_by.as_ref().and_then(|who| self.format_answered_by_line(who, d.answered_at_ms));
        if ans.is_none() && by.is_none() {
            return None;
        }
        let attr = by.or_else(|| d.answered_at_ms.map(|ms| olo_kit::tr!("Answered {}", self.activity_when(ms))));
        match (ans, attr) {
            (Some(ans), Some(attr)) => Some(format!("{ans}\n{attr}")),
            (Some(ans), None) => Some(ans),
            (None, Some(attr)) => Some(attr),
            (None, None) => None,
        }
    }

    fn preview_wants_you_body(&mut self, cx: &mut Cx<Self>, item: &ActivityItem, detail: Option<&Load<ActivityDetail>>) -> Element {
        // Also check live standing box on self.agents (instant, works even on older daemons).
        let live_detail = self.live_wants_detail(item);
        let resolved: Option<ActivityDetail> = match detail {
            Some(Load::Ready(d)) => Some(d.clone()),
            _ => live_detail,
        };

        let mut segs = Vec::new();
        if let Some(d) = resolved {
            if let Some(tool) = d.tool.as_ref().and_then(|t| self.format_detail_tool(t)) {
                segs.push(Segment::label(format!("{}: ", olo_kit::words::tr("Tool"))));
                segs.push(Segment::body(format!("{tool}\n")));
            }
            let raw_body = if d.body.is_empty() { item.line.as_str() } else { d.body.as_str() };
            if !raw_body.is_empty() {
                // Claude's PreToolUse AskUserQuestion hook appends " (opt1 / opt2)" to prompt;
                // strip that redundant parenthetical when the same choices are listed below.
                let body = if !d.choices.is_empty() {
                    let suffix = format!(" ({})", d.choices.join(" / "));
                    raw_body.strip_suffix(&suffix).unwrap_or(raw_body).to_owned()
                } else {
                    raw_body.to_owned()
                };
                segs.push(Segment::body(body));
            }
            if let Some(cmd) = &d.command {
                if !segs.is_empty() {
                    segs.push(Segment::body("\n\n"));
                }
                segs.push(Segment::label(format!("{}\n", olo_kit::words::tr("Command"))));
                segs.push(Segment::body(cmd.clone()));
            }
            // Show the recorded response before the offered choices/options so answered items
            // show what was decided right away without scrolling past long choice lists.
            let ans_text = d.answer.as_ref().and_then(|a| self.format_detail_answer(a));
            let who_line = d.answered_by.as_ref().and_then(|by| self.format_answered_by_line(by, d.answered_at_ms));
            let who_fallback = item.answered_by.as_ref().map(|p| olo_kit::tr!("Answered by {}", self.people.named(&p.name, p.known_by).name));
            if item.state == ActivityState::Answered || ans_text.is_some() || who_line.is_some() {
                if !segs.is_empty() {
                    segs.push(Segment::body("\n\n"));
                }
                segs.push(Segment::label(format!("{}\n", olo_kit::words::tr("Response"))));
                if let Some(ans) = ans_text {
                    segs.push(Segment::body(ans));
                    if let Some(attr) = who_line {
                        segs.push(Segment::label(format!("\n{attr}")));
                    }
                } else if let Some(attr) = who_line.or(who_fallback) {
                    segs.push(Segment::body(attr));
                } else {
                    segs.push(Segment::body(olo_kit::words::tr("Answered").to_owned()));
                }
            }
            if !d.choices.is_empty() {
                let heading = if matches!(item.target, ActivityTarget::Question { .. }) { olo_kit::words::tr("Options") } else { olo_kit::words::tr("Choices") };
                if !segs.is_empty() {
                    segs.push(Segment::body("\n\n"));
                }
                segs.push(Segment::label(format!("{heading}\n")));
                segs.push(Segment::body(d.choices.join("\n")));
            }
            let notes = self.format_detail_notes(&d.notes);
            if !notes.is_empty() {
                if !segs.is_empty() {
                    segs.push(Segment::body("\n\n"));
                }
                segs.push(Segment::label(notes.join("\n")));
            }
        } else {
            // While Loading or on an older daemon: show item.line + answered_by without blanking.
            segs.push(Segment::body(item.line.clone()));
            if item.state == ActivityState::Answered {
                segs.push(Segment::body("\n\n"));
                segs.push(Segment::label(format!("{}\n", olo_kit::words::tr("Response"))));
                if let Some(by) = &item.answered_by {
                    segs.push(Segment::body(olo_kit::tr!("Answered by {}", self.people.named(&by.name, by.known_by).name)));
                } else {
                    segs.push(Segment::body(olo_kit::words::tr("Answered").to_owned()));
                }
            }
        }

        self.activity_set_reader(cx, false, segs, String::new(), false)
    }

    /// Build [`ActivityDetail`] from the live standing state on [`Self::agents`] when the box
    /// is still open (instant, works on older daemons too).
    fn live_wants_detail(&self, item: &ActivityItem) -> Option<ActivityDetail> {
        match &item.target {
            ActivityTarget::Approval { handle, approval_id } => {
                let ag = self.agents.iter().find(|a| a.handle == *handle)?;
                let AgentState::WaitingApproval(b) = &ag.state else { return None };
                if b.approval_id != *approval_id {
                    return None;
                }
                Some(ActivityDetail {
                    body: if !b.summary.trim().is_empty() { b.summary.clone() } else { b.raw_box.clone() },
                    tool: b.tool.as_deref().map(|t| if t == olo_armada_proto::FOLDER_TRUST_TOOL { DetailTool::FolderTrust } else { DetailTool::Named { name: t.to_owned() } }),
                    command: b.command.clone().filter(|c| !c.trim().is_empty()),
                    choices: b.choices.iter().map(|c| format!("{}. {}", c.index, c.label)).collect(),
                    ..Default::default()
                })
            }
            ActivityTarget::Question { handle, question_id } => {
                let ag = self.agents.iter().find(|a| a.handle == *handle)?;
                let (AgentState::WaitingQuestion(q) | AgentState::QueuedQuestion(q)) = &ag.state else { return None };
                if q.question_id != *question_id {
                    return None;
                }
                Some(ActivityDetail { body: q.prompt.clone(), choices: q.options.clone(), ..Default::default() })
            }
            ActivityTarget::Decision { entry_id } => {
                let entry = self.board.iter().find(|e| e.id == *entry_id)?;
                Some(ActivityDetail { body: entry.text.clone(), ..Default::default() })
            }
            _ => None,
        }
    }

    // ---- People's action preview -------------------------------------------

    fn preview_people(&mut self, cx: &mut Cx<Self>, item: &ActivityItem, pane_h: f32) -> Element {
        let detail = self.ensure_activity_detail(item, cx);
        let mut parts = Vec::new();
        if let Some(who) = self.activity_who_label(item) {
            parts.push(who);
        }
        parts.push(self.activity_when(item.at_ms));
        if let Some(Load::Ready(d)) = &detail {
            parts.extend(self.format_detail_notes(&d.notes));
        }
        let head = StringView::new(parts.join(" · ")).small(true).dim(true).cut(true).height(m::LABEL_ROW).into_element();
        let action = match &item.target {
            ActivityTarget::Agent { handle } if self.agents.iter().any(|a| a.handle == *handle) => Some(self.jump_button(cx, "Show Agent", item)),
            ActivityTarget::Decision { entry_id } if self.board.iter().any(|e| e.id == *entry_id) => Some(self.jump_button(cx, "Show on Status", item)),
            ActivityTarget::Conversation { handle } if self.agents.iter().any(|a| a.handle == *handle) => Some(self.jump_button(cx, "Show Agent", item)),
            _ => None,
        };
        let body_text = match &detail {
            Some(Load::Ready(d)) => {
                if let Some(press) = &d.pin_press {
                    self.format_pin_press(press)
                } else if !d.body.is_empty() {
                    d.body.clone()
                } else {
                    item.line.clone()
                }
            }
            _ => item.line.clone(),
        };
        let reader = self.activity_set_reader(cx, false, vec![Segment::body(body_text)], String::new(), false);
        self.preview_frame(head, action, pane_h, reader)
    }

    // ---- Agent event preview -----------------------------------------------

    fn format_unknown_screen(&self, item: &ActivityItem, stalled: &DetailUnknownScreen) -> Vec<Segment> {
        let mut segs = Vec::new();
        let headline = if item.state == ActivityState::Open {
            olo_kit::words::count(stalled.kept, "1 message is held behind an unknown screen.", "{n} messages are held behind an unknown screen.")
        } else {
            olo_kit::words::count(stalled.kept, "1 message was held behind an unknown screen.", "{n} messages were held behind an unknown screen.")
        };
        segs.push(Segment::body(headline));
        if !stalled.first_words.is_empty() {
            let heading = if stalled.kept == 1 { olo_kit::words::tr("Kept message") } else { olo_kit::words::tr("Oldest kept message") };
            segs.push(Segment::body("\n\n"));
            segs.push(Segment::label(format!("{heading}\n")));
            segs.push(Segment::body(stalled.first_words.clone()));
        }
        if !stalled.screen_tail.is_empty() {
            segs.push(Segment::body("\n\n"));
            segs.push(Segment::label(format!("{}\n", olo_kit::words::tr("Last lines on screen"))));
            segs.push(Segment::body(stalled.screen_tail.clone()));
        } else if stalled.screen_blank {
            segs.push(Segment::body("\n\n"));
            segs.push(Segment::label(format!("{}\n", olo_kit::words::tr("Last lines on screen"))));
            segs.push(Segment::label(olo_kit::words::tr("Screen is blank.").to_owned()));
        }
        segs
    }

    fn preview_agent_event(&mut self, cx: &mut Cx<Self>, item: &ActivityItem, pane_h: f32) -> Element {
        // The account row already carries the whole translated message.
        let detail = match item.wording.as_deref() {
            Some(olo_armada_proto::activity::ActivityWording::Account { .. }) => None,
            _ => self.ensure_activity_detail(item, cx),
        };
        let mut parts = Vec::new();
        if let Some(who) = self.activity_who_label(item) {
            parts.push(who);
        }
        parts.push(self.activity_when(item.at_ms));
        if item.state == ActivityState::RunningAgain {
            parts.push(olo_kit::words::tr("running again").to_owned());
        }
        if let Some(Load::Ready(d)) = &detail {
            parts.extend(self.format_detail_notes(&d.notes));
        }
        let head = StringView::new(parts.join(" · ")).small(true).dim(true).cut(true).height(m::LABEL_ROW).into_element();
        let action = match &item.target {
            ActivityTarget::Agent { handle } if self.agents.iter().any(|a| a.handle == *handle) => Some(self.jump_button(cx, "Show Agent", item)),
            _ => None,
        };
        let segs = match &detail {
            Some(Load::Ready(d)) => {
                if let Some(stalled) = &d.unknown_screen {
                    self.format_unknown_screen(item, stalled)
                } else if !d.body.is_empty() {
                    vec![Segment::body(d.body.clone())]
                } else {
                    vec![Segment::body(item.line.clone())]
                }
            }
            _ => vec![Segment::body(item.line.clone())],
        };
        let reader = self.activity_set_reader(cx, false, segs, String::new(), false);
        self.preview_frame(head, action, pane_h, reader)
    }
}

/// Whole localized sentence for moving a decision to `section` (matching Status's `move_label`
/// so each language declines or quotes its section name naturally).
fn moved_to_label(section: BoardSection) -> &'static str {
    match section {
        BoardSection::DecisionsForOwner => olo_kit::words::tr("Moved to Decisions"),
        BoardSection::BlockedOn => olo_kit::words::tr("Moved to Blocked"),
        BoardSection::Doing => olo_kit::words::tr("Moved to Doing"),
        BoardSection::Next => olo_kit::words::tr("Moved to Up Next"),
    }
}

/// Whole localized sentence for removing an item from `section`.
fn removed_from_label(section: BoardSection) -> &'static str {
    match section {
        BoardSection::DecisionsForOwner => olo_kit::words::tr("Removed from Decisions"),
        BoardSection::BlockedOn => olo_kit::words::tr("Removed from Blocked"),
        BoardSection::Doing => olo_kit::words::tr("Removed from Doing"),
        BoardSection::Next => olo_kit::words::tr("Removed from Up Next"),
    }
}

// ---- Worker helpers (never run on the UI thread) ---------------------------

/// Fit picture `pixels` within `(max_w, max_h)` points at `scale`, never enlarging above 1:1
/// device pixels. Returns logical `(w, h)` and device `(dev_w, dev_h)`.
fn fitted_in(pixels: (u32, u32), max_w: f32, max_h: f32, scale: f32) -> ((f32, f32), (u32, u32)) {
    let (nw, nh) = (pixels.0.max(1) as f32 / scale, pixels.1.max(1) as f32 / scale);
    let k = (max_w / nw).min(max_h / nh).min(1.0);
    let (w, h) = ((nw * k).max(1.0), (nh * k).max(1.0));
    ((w, h), (((w * scale).round() as u32).max(1), ((h * scale).round() as u32).max(1)))
}

fn picture_dimensions(bytes: &[u8]) -> Result<(u32, u32), String> {
    let dims = olo_kit::pictures::decode_within(Cursor::new(bytes), DECODED_MOST)
        .map(|img| (img.width(), img.height()))
        .filter(|&(w, h)| w > 0 && h > 0)
        .ok_or_else(|| olo_kit::words::tr("it can’t be read as a picture").to_owned());
    #[cfg(target_env = "gnu")]
    // SAFETY: glibc's own call, with no arguments of ours to get wrong.
    unsafe {
        libc::malloc_trim(0);
    }
    dims
}

fn decode_picture(bytes: &[u8]) -> Result<Decoded, String> {
    let img = olo_kit::pictures::decode_within(Cursor::new(bytes), DECODED_MOST).ok_or_else(|| olo_kit::words::tr("it can’t be read as a picture").to_owned())?.into_rgba8();
    let size = [img.width() as usize, img.height() as usize];
    let mut rgba = img.into_raw();
    olo_kit::pictures::premultiply(&mut rgba);
    Ok(Decoded { size, rgba })
}

fn make_picture(bytes: &[u8], device: (u32, u32)) -> Result<Arc<RenderImage>, String> {
    let made = {
        let decoded = decode_picture(bytes)?;
        let from = (decoded.size[0] as u32, decoded.size[1] as u32);
        olo_kit::pictures::resampled(&decoded.rgba, from, device).ok_or_else(|| olo_kit::words::tr("it couldn’t be drawn at this size").to_owned())
    };
    #[cfg(target_env = "gnu")]
    // SAFETY: glibc's own call, with no arguments of ours to get wrong.
    unsafe {
        libc::malloc_trim(0);
    }
    made
}

fn read_local_picture(path: &Path, sha256: &str) -> Result<FetchedPicture, Failure> {
    let refused = |why: String| Failure { why, link: false };
    let bytes = std::fs::read(path).map_err(|e| refused(e.to_string()))?;
    if !sha256.is_empty() {
        let digest: String = sha2::Sha256::digest(&bytes).iter().map(|b| format!("{b:02x}")).collect();
        if digest != sha256 {
            return Err(refused(olo_kit::words::tr("the saved copy changed since it was sent").to_owned()));
        }
    }
    let dims = picture_dimensions(&bytes).map_err(refused)?;
    Ok((Arc::new(bytes), dims))
}

fn fetch_picture_bytes(conn: &ArmadaConn, tree_id: &str, item_id: &str, sha256: &str, expected_size: u64, local: Option<&Path>) -> Result<FetchedPicture, Failure> {
    if let Some(path) = local
        && let Ok(found) = read_local_picture(path, sha256)
    {
        return Ok(found);
    }
    let link = |why: String| Failure { why, link: true };
    let refused = |why: String| Failure { why, link: false };
    let stream = conn.open_files(FileAsk::Get { tree_id: tree_id.to_owned(), item_id: item_id.to_owned() }).map_err(link)?;
    let _ = stream.set_read_timeout(Some(Duration::from_secs(60)));
    let mut reader = BufReader::new(stream);
    let mut line = String::new();
    reader.by_ref().take(MAX_FILES_HEADER as u64).read_line(&mut line).map_err(|e| link(e.to_string()))?;
    if line.is_empty() {
        return Err(link(olo_kit::words::tr("the host ended the connection").to_owned()));
    }
    let first: FileAnswer = serde_json::from_str(&line).map_err(|_| refused(olo_kit::words::tr("the host’s answer wasn’t understood").to_owned()))?;
    if !first.ok {
        return Err(refused(first.why()));
    }
    if first.size > FILE_IMAGE_PREVIEW_MAX || (expected_size > 0 && first.size != expected_size) {
        return Err(refused(olo_kit::words::tr("it is bigger than an inline preview allows").to_owned()));
    }
    let mut bytes = Vec::with_capacity(first.size as usize);
    reader.take(first.size).read_to_end(&mut bytes).map_err(|e| link(e.to_string()))?;
    if bytes.len() as u64 != first.size {
        return Err(link(olo_kit::words::tr("it ended before all of it came").to_owned()));
    }
    if !sha256.is_empty() {
        let digest: String = sha2::Sha256::digest(&bytes).iter().map(|b| format!("{b:02x}")).collect();
        if digest != sha256 {
            return Err(refused(olo_kit::words::tr("what came isn’t what was sent (its SHA-256 differs)").to_owned()));
        }
    }
    let dims = picture_dimensions(&bytes).map_err(refused)?;
    Ok((Arc::new(bytes), dims))
}

fn sanitize_text_bytes(raw: &[u8], total_size: u64, truncated: bool) -> TextPreview {
    if raw.contains(&0) {
        return TextPreview { text: String::new(), truncated_from: None, binary: true };
    }
    let valid_end = match std::str::from_utf8(raw) {
        Ok(_) => raw.len(),
        Err(e) if truncated && e.error_len().is_none() => e.valid_up_to(),
        Err(_) => return TextPreview { text: String::new(), truncated_from: None, binary: true },
    };
    let s = &std::str::from_utf8(&raw[..valid_end]).unwrap_or_default();
    let cleaned: String = s.replace("\r\n", "\n").chars().map(|c| if c == '\n' || c == '\t' || !hidden(c) { c } else { '\u{fffd}' }).collect();
    TextPreview { text: cleaned, truncated_from: truncated.then_some(total_size), binary: false }
}

fn read_local_text(path: &Path, expected_size: u64) -> Result<TextPreview, String> {
    let file = std::fs::File::open(path).map_err(|e| e.to_string())?;
    let total = file.metadata().map(|m| m.len()).unwrap_or(expected_size);
    let truncated = total > FILE_TEXT_PREVIEW_MAX;
    let mut raw = Vec::new();
    file.take(FILE_TEXT_PREVIEW_MAX).read_to_end(&mut raw).map_err(|e| e.to_string())?;
    Ok(sanitize_text_bytes(&raw, total, truncated))
}

fn fetch_text_preview(conn: &ArmadaConn, tree_id: &str, item_id: &str, sha256: &str, expected_size: u64, local: Option<&Path>) -> Result<TextPreview, String> {
    if let Some(path) = local
        && let Ok(found) = read_local_text(path, expected_size)
    {
        return Ok(found);
    }
    let stream = conn.open_files(FileAsk::Get { tree_id: tree_id.to_owned(), item_id: item_id.to_owned() })?;
    let _ = stream.set_read_timeout(Some(Duration::from_secs(30)));
    let mut reader = BufReader::new(stream);
    let mut line = String::new();
    reader.by_ref().take(MAX_FILES_HEADER as u64).read_line(&mut line).map_err(|e| e.to_string())?;
    if line.is_empty() {
        return Err(olo_kit::words::tr("the host ended the connection").to_owned());
    }
    let first: FileAnswer = serde_json::from_str(&line).map_err(|_| olo_kit::words::tr("the host’s answer wasn’t understood").to_owned())?;
    if !first.ok {
        return Err(first.why());
    }
    let total = first.size;
    let truncated = total > FILE_TEXT_PREVIEW_MAX;
    let take = total.min(FILE_TEXT_PREVIEW_MAX);
    let mut raw = Vec::with_capacity(take as usize);
    reader.take(take).read_to_end(&mut raw).map_err(|e| e.to_string())?;
    if !truncated && !sha256.is_empty() {
        if raw.len() as u64 != total {
            return Err(olo_kit::words::tr("it ended before all of it came").to_owned());
        }
        let digest: String = sha2::Sha256::digest(&raw).iter().map(|b| format!("{b:02x}")).collect();
        if digest != sha256 {
            return Err(olo_kit::words::tr("what came isn’t what was sent (its SHA-256 differs)").to_owned());
        }
    }
    Ok(sanitize_text_bytes(&raw, total, truncated))
}

fn fetch_job_log_tail(conn: &ArmadaConn, job_id: &str) -> Result<JobLogTail, String> {
    let stream = conn.open_job_log(&JobLogAsk { job_id: job_id.to_owned(), tail_lines: Some(JOB_TAIL_LINES), follow: false, resume: None })?;
    let _ = stream.set_read_timeout(Some(Duration::from_secs(15)));
    let mut reader = BufReader::new(stream);
    let from = crate::jobs_view::first_line(&mut reader)?;
    let mut raw = Vec::new();
    reader.take(JOB_TAIL_MAX_BYTES as u64).read_to_end(&mut raw).map_err(|e| e.to_string())?;
    let mut strip = Stripper::default();
    let mut clean = strip.feed(&raw);
    clean.extend_from_slice(&strip.finish());
    let text = String::from_utf8_lossy(&clean).replace("\r\n", "\n").replace('\r', "\n");
    let trimmed = text.trim_end_matches('\n').to_owned();
    Ok(JobLogTail { text: trimmed, earlier_omitted: from > 0 || raw.len() >= JOB_TAIL_MAX_BYTES })
}
