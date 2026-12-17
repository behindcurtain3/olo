//! The kit sends commands to a worker that hosts the Ladybird UI adapter.
//! No Ladybird library or build tool is needed to open the Start Page.
mod host;
pub mod package;
mod private;
mod transport;
mod wire;

pub use host::serve;
use serde::{Deserialize, Serialize};
use std::{os::fd::OwnedFd, path::PathBuf};
pub use transport::{Engine, Lease, Verification};

pub const MAX_UPLOADS: usize = 128;
pub const MAX_ADDRESS: usize = 8192;
pub const MAX_SPELLING_GUESS: usize = 256;
pub const VERSION: &str = "2026.50.2";
const REVISION: &str = "d43b0f6e43e4be440db2fd6a34e4b9d38c64eaf4";
const HUB_PROTOCOL: &str = "de9afe85611192dc2f8167044c5e18600c44d21c406fb1905475c8bb090600ac";

#[derive(Serialize, Deserialize)]
pub struct Launch {
    pub root: PathBuf,
    pub profile: PathBuf,
    pub private: bool,
    pub agent: bool,
    pub spelling: bool,
    pub language: String,
    pub dark: bool,
    pub modifiers: Vec<u64>,
    pub memory_limit_mib: u32,
}

/// A fresh generation identifies every new instance of a restored page.
/// A command for the renderer that died cannot affect its replacement.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Identity {
    pub profile: u64,
    pub window: u64,
    pub tab: u64,
    pub generation: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub struct Viewport {
    pub width: u32,
    pub height: u32,
    pub scale: f64,
}

#[derive(Serialize)]
pub struct Command {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub id: Option<Identity>,
    pub view: u64,
    pub request: u64,
    #[serde(flatten)]
    pub action: Action,
}

#[derive(Clone, Copy, Serialize)]
pub struct FileDrop {
    pub space: u64,
    pub serial: u64,
    pub x: i32,
    pub y: i32,
}

#[derive(Serialize)]
pub struct SpellingError {
    pub offset: u32,
    pub length: u32,
}

#[derive(Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Action {
    Location {
        ticket: u64,
        position: Option<[f64; 3]>,
        denied: bool,
    },
    Notice {
        notification: u64,
        answer: NoticeAnswer,
    },
    Checked {
        ticket: u64,
        errors: Vec<SpellingError>,
    },
    Guessed {
        ticket: u64,
        guesses: Vec<String>,
    },
    ReplaceSpelling {
        guess: String,
    },
    Open {
        url: String,
        related: Option<u64>,
        visible: bool,
        passwords: bool,
        reading: u8,
        dark: bool,
        hz: f64,
        entries: Vec<HistoryEntry>,
        at: usize,
        #[serde(flatten)]
        viewport: Viewport,
    },
    ForgetRelated {
        token: u64,
    },
    Processes,
    VideoGrant {
        server: u64,
        sink: u64,
        token: u64,
        allow: bool,
    },
    Trim,
    Resize(Viewport),
    PipBind {
        owner: u64,
        #[serde(flatten)]
        viewport: Viewport,
    },
    PipEnd {
        keep_playing: bool,
    },
    Subtitle {
        choice: u32,
    },
    PlaybackRate {
        rate: f64,
    },
    Display {
        hz: f64,
    },
    Navigate {
        url: String,
    },
    Back,
    Forward,
    Reload {
        bypass: bool,
    },
    Stop,
    CheckClose,
    MediaControl {
        control: u8,
    },
    Copy,
    Paste,
    Cut,
    Undo,
    Redo,
    SelectAll,
    Destroy,
    DeclineDiscard,
    Lifecycle {
        discard: bool,
    },
    AlertClosed,
    ConfirmClosed {
        accepted: bool,
    },
    PromptClosed {
        response: Option<String>,
    },
    Answer {
        accepted: bool,
    },
    DownloadPath {
        path: Option<String>,
    },
    Clipboard {
        text: String,
    },
    Transfer {
        window: u64,
    },
    Theme {
        dark: bool,
    },
    Focus {
        focused: bool,
    },
    Fullscreen {
        response: FullscreenReply,
    },
    Visibility {
        visible: bool,
    },
    Mute,
    ZoomIn,
    ZoomOut,
    ResetZoom,
    Reading {
        reading: u8,
    },
    Find {
        query: String,
    },
    Next,
    Previous,
    EndFind,
    Pointer(Pointer),
    Key {
        down: bool,
        key: String,
        code: u32,
        physical: Option<u32>,
        modifiers: u8,
        repeat: bool,
        insert: bool,
    },
    Commit {
        text: String,
        start: i32,
        length: i32,
    },
    Preedit {
        text: String,
    },
    Passwords {
        payload: zeroize::Zeroizing<String>,
    },
    PasskeyChoice {
        index: Option<u32>,
    },
    Pin {
        pin: Option<zeroize::Zeroizing<String>>,
    },
    ScanOtpSetup,
    FillField {
        ticket: u64,
        require_empty: bool,
        purpose: u8,
        value: zeroize::Zeroizing<String>,
    },
    Inspect {
        session: u64,
        operation: u8,
        space: u64,
        serial: u64,
        node_id: i64,
        value: String,
    },
    DocumentQuery {
        operation: u8,
        space: u64,
        serial: u64,
        node_id: i64,
        value: String,
    },
    PermissionShown,
    Permission {
        decision: Decision,
        device: Option<usize>,
    },
    ClearSiteData {
        origin: String,
    },
    SetShield {
        origin: String,
        enabled: bool,
    },
    ResetPermissions {
        origin: String,
    },
    ChooseDisplay {
        node: u32,
        window: bool,
        #[serde(skip)]
        remote: OwnedFd,
    },
    StopDisplay,
    Print {
        url: String,
        width: i32,
        height: i32,
        #[serde(skip)]
        output: OwnedFd,
    },
    Files {
        #[serde(skip_serializing_if = "Option::is_none")]
        drop_at: Option<FileDrop>,
        names: Vec<String>,
        #[serde(skip)]
        handles: Vec<OwnedFd>,
    },
    RevokePermission {
        origin: String,
        name: String,
    },
    BlockPermission {
        origin: String,
        name: String,
    },
    Pause {
        download: u64,
    },
    Resume {
        download: u64,
    },
    Cancel {
        download: u64,
    },
    Fallback,
    Release {
        lease: u64,
    },
}

#[derive(Serialize)]
#[serde(rename_all = "snake_case")]
pub enum FullscreenReply {
    Accept,
    Deny,
    Exit,
    Left,
}

#[derive(Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Decision {
    Once,
    Block,
    Cancel,
}

#[derive(Default, Serialize)]
pub struct Pointer {
    pub kind: u8,
    pub x: f64,
    pub y: f64,
    pub button: u8,
    pub buttons: u8,
    pub modifiers: u8,
    pub dx: f64,
    pub dy: f64,
    pub ticks_x: f64,
    pub ticks_y: f64,
    pub phase: u8,
    pub precise: bool,
    pub count: u8,
}

#[derive(Deserialize, Debug, Clone)]
pub struct Member {
    pub view: u64,
    pub pid: u32,
}

#[derive(Deserialize)]
pub struct Event {
    #[serde(default)]
    pub id: Option<Identity>,
    #[serde(default)]
    pub view: u64,
    #[serde(flatten)]
    pub change: Change,
}

#[derive(Serialize, Clone, Copy)]
#[serde(rename_all = "snake_case")]
pub enum NoticeAnswer {
    Shown,
    Clicked,
    Closed,
    Failed,
}

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Change {
    GeolocationRequestPosition {
        item_id: u64,
    },
    GeolocationStartWatching {
        item_id: u64,
    },
    GeolocationCancelPositionRequest {
        item_id: u64,
    },
    GeolocationStopWatching {
        item_id: u64,
    },
    NotificationShow {
        notification: u64,
        replaces: Option<u64>,
        origin: String,
        title: String,
        body: String,
        sticky: bool,
    },
    NotificationClose {
        item_id: u64,
    },
    FocusFromNotification,
    OpenFromNotification {
        url: String,
    },
    SpellCheckerCheck {
        request_id: u64,
        text: String,
    },
    SpellCheckerGuesses {
        request_id: u64,
        word: String,
    },
    PipOpen {
        player: u64,
        width: i32,
        height: i32,
    },
    PipSize {
        width: i32,
        height: i32,
    },
    PipClose,
    Related {
        token: u64,
        active: bool,
        window: bool,
        url: Option<String>,
    },
    Processes {
        members: Vec<Member>,
        more: bool,
    },
    AppMemoryActivity,
    AppVideoDemand {
        server: u64,
        sink: u64,
        priority: u8,
        large: bool,
    },
    AppVideoRetired {
        server: u64,
        sink: u64,
        token: u64,
    },
    AppMediaClosed {
        server: u64,
    },
    Ready {
        hub: u32,
        gpu: bool,
    },
    Error {
        message: String,
    },
    State(PageState),
    Favicon {
        width: u32,
        height: u32,
        premultiplied: bool,
        pixels: Vec<u32>,
    },
    Frame(Frame),
    Clear,
    Fallback,
    History {
        entries: Vec<HistoryEntry>,
        at: usize,
    },
    ViewVisitedPage {
        url: String,
        title: Option<String>,
    },
    ViewVisitedPageTitleChange {
        url: String,
        title: String,
    },
    ViewShowForClose {
        request_id: u64,
    },
    ViewClosePreflightFinished {
        request_id: u64,
        may_close: bool,
    },
    #[serde(rename = "view_lifecycle")]
    Lifecycle {
        request: u64,
        sleeping: bool,
        discard: bool,
        blockers: u32,
    },
    ViewSelectedText {
        request_id: u64,
        text: Option<String>,
    },
    ViewFullscreenWindow,
    ViewExitFullscreenWindow,
    ViewLoadStart,
    ViewLoadFinish {
        url: String,
    },
    ViewTopLevelNavigationCommit,
    ViewLinkHover {
        url: String,
    },
    ViewLinkUnhover,
    ViewWebContentCrashed,
    ViewClose,
    ViewDiscard,
    ViewActivateTab,
    ViewFindInPage {
        current_match_index: usize,
        total_match_count: Option<usize>,
    },
    ViewInspectorEvent {
        session: u64,
        space: u64,
        serial: u64,
        channel: String,
        resource: u64,
        payload: String,
    },
    ViewDocumentCount {
        request: u64,
        count: u32,
    },
    ViewDocumentReply {
        request: u64,
        space: u64,
        serial: u64,
        frame_space: u64,
        frame_serial: u64,
        parent_space: u64,
        parent_serial: u64,
        accepted: bool,
        result: String,
    },
    ViewSiteDataCleared {
        origin: String,
        success: bool,
    },
    ViewRequestDisplay {
        ticket: u64,
        origin: String,
    },
    ViewDisplayState {
        ticket: u64,
        sharing: bool,
        window: bool,
    },
    ViewRequestPrint,
    ViewRequestAlert {
        message: String,
    },
    ViewRequestConfirm {
        message: String,
    },
    ViewRequestPrompt {
        message: String,
        default_value: String,
    },
    ViewRequestBeforeUnload {
        answer_id: u64,
        source: String,
    },
    ViewReleaseInput {
        input_id: u64,
    },
    ViewFinishHandlingMouseEvent {
        input_id: u64,
    },
    ViewFinishHandlingKeyEvent {
        input_id: u64,
    },
    Permission {
        answer: u64,
        name: String,
        origin: String,
        devices: Vec<Device>,
        requester: String,
        subframe: bool,
        synthetic: bool,
        notice: bool,
    },
    Context {
        #[serde(default)]
        guesses: Vec<String>,
        editable: bool,
        selected: bool,
        inspect: bool,
        link: Option<String>,
        media: Option<MediaMenu>,
    },
    ViewAskPasswords {
        answer_id: u64,
        payload: String,
    },
    ViewDismissPasskeyPrompt,
    ViewRequestPasskeyChoice {
        answer_id: u64,
        kind: i32,
        rp_id: String,
        options: Vec<String>,
    },
    ViewRequestPin {
        answer_id: u64,
        reason: i32,
        rp_id: String,
    },
    SecurityKey {
        answer_id: u64,
        create: bool,
        rp_id: String,
        qr: zeroize::Zeroizing<String>,
    },
    ViewUpdatePhonePrompt {
        state: i32,
    },
    ViewShowPasskeyMessage {
        message: i32,
        rp_id: String,
    },
    FilePicker {
        request: u64,
        origin: String,
        multiple: bool,
        accepts: Vec<String>,
    },
    ViewOfferLogin {
        origin: String,
        username: String,
        password: zeroize::Zeroizing<String>,
    },
    ViewLoginFilled {
        ticket: u64,
        accepted: bool,
    },
    ViewOtpImage {
        request: u64,
        origin: String,
        image: zeroize::Zeroizing<String>,
    },
    ViewLoginField {
        ticket: u64,
        origin: String,
        purpose: u8,
        field_key: String,
    },
    ViewCancelPermissionPrompt {
        answer: u64,
    },
    AppOpenUrlInNewTab {
        url: String,
        activate_tab: i32,
        source_view_id: Option<u64>,
    },
    AppOpenUrlInNewWindow {
        url: String,
        is_private: i32,
    },
    ViewReadClipboard {
        answer_id: u64,
        origin: String,
    },
    ViewWriteClipboard {
        text: String,
    },
    ViewRequestExternalUrlConfirmation {
        answer_id: u64,
    },
    AppDisplayErrorDialog {
        message: String,
    },
    AppOpenUrlsInNewTabs {
        urls: Vec<String>,
    },
    AppAskUserForDownloadPath {
        request_id: u64,
        file: String,
    },
    Download(Download),
    /// Local progress while reading the signed inventory, before a worker starts.
    #[serde(skip)]
    Checking(u8),
    #[serde(skip)]
    Lost(String),
    #[serde(other)]
    Other,
}

#[derive(Clone, Serialize, Deserialize)]
pub struct HistoryEntry {
    pub url: Option<String>,
    pub x: i32,
    pub y: i32,
}

/// Ladybird reports UTF-16 positions. Wayland counts UTF-8 bytes and
/// requires the entire selection to fit inside the surrounding text.
#[derive(Clone, Deserialize, PartialEq)]
#[serde(try_from = "(String, String, i32)")]
pub struct Surrounding {
    text: String,
    cursor: usize,
    anchor: Option<usize>,
}

impl TryFrom<(String, String, i32)> for Surrounding {
    type Error = &'static str;

    fn try_from((mut text, after, delta): (String, String, i32)) -> Result<Self, Self::Error> {
        if text.len() > 4096 || after.len() > 4096 {
            return Err("Input method context exceeds the renderer limit");
        }
        let cursor = text.len();
        text.push_str(&after);
        let mut anchor = cursor;
        let mut remaining = delta.unsigned_abs() as usize;
        while remaining > 0 {
            let next = if delta < 0 { text[..anchor].chars().next_back() } else { text[anchor..].chars().next() };
            let Some(ch) = next else { break };
            if ch.len_utf16() > remaining {
                break;
            }
            remaining -= ch.len_utf16();
            if delta < 0 {
                anchor -= ch.len_utf8();
            } else {
                anchor += ch.len_utf8();
            }
        }
        Ok(Self { text, cursor, anchor: (remaining == 0).then_some(anchor) })
    }
}

impl Surrounding {
    pub fn selection(&self) -> Option<(&str, usize, usize)> {
        let anchor = self.anchor?;
        let first = self.cursor.min(anchor);
        let last = self.cursor.max(anchor);
        let margin = 4000usize.checked_sub(last - first)? / 2;
        let start = self.text.ceil_char_boundary(first.saturating_sub(margin));
        let end = self.text.floor_char_boundary(last + margin);
        Some((&self.text[start..end], self.cursor - start, anchor - start))
    }
}

#[derive(Default, Clone, Deserialize, PartialEq)]
pub struct PageState {
    pub document_space: u64,
    pub document_serial: u64,
    pub error_document: bool,
    pub certificate_error: Option<CertificateError>,
    pub title: String,
    pub url: String,
    pub loading: bool,
    pub back: bool,
    pub forward: bool,
    pub crashed: bool,
    pub memory_limit: bool,
    pub zoom: f64,
    pub renderer: i32,
    pub playing: bool,
    pub muted: bool,
    pub camera: bool,
    pub microphone: bool,
    pub location: bool,
    pub editing: bool,
    pub sensitive: bool,
    pub surrounding: Option<Surrounding>,
    pub blocked: u32,
    pub shield: Option<bool>,
    pub shield_site: Option<String>,
    pub permissions: Vec<Permission>,
    pub caret: Option<[i32; 4]>,
}

#[derive(Clone, PartialEq, Deserialize)]
pub struct CertificateError {
    pub origin: String,
    pub reason: String,
}

#[derive(Clone, PartialEq, Deserialize)]
pub struct Permission {
    pub name: String,
    pub decision: Option<i32>,
    pub live: bool,
}

#[derive(Deserialize)]
pub struct MediaMenu {
    pub video: bool,
    pub playing: bool,
    pub muted: bool,
    pub looped: bool,
    pub can_pop_out: bool,
    pub in_window: bool,
    pub subtitles: Vec<String>,
    pub showing_subtitles: u32,
}

#[derive(Deserialize)]
pub struct Device {
    pub name: String,
    pub default: bool,
}

#[derive(Clone, Deserialize)]
pub struct Download {
    pub download: u64,
    pub restored: bool,
    pub url: String,
    pub path: String,
    pub status: u8,
    pub received: u64,
    pub total: Option<u64>,
    pub rate: Option<u64>,
    pub resumable: bool,
    pub error: Option<String>,
}

#[derive(Deserialize)]
pub struct Frame {
    pub installation: u64,
    pub page: u64,
    pub bitmap: i32,
    pub width: u32,
    pub height: u32,
    pub storage_width: u32,
    pub storage_height: u32,
    pub scale: f64,
    pub damage: [i32; 4],
    pub fourcc: Option<u32>,
    pub modifier: Option<u64>,
    pub bgra: Option<bool>,
    pub planes: Vec<Plane>,
    #[serde(skip)]
    pub files: Vec<OwnedFd>,
    lease: u64,
    /// Dropping a stale frame also returns its credit to Hub.
    #[serde(skip)]
    pub credit: Option<Lease>,
}

#[derive(Deserialize)]
pub struct Plane {
    pub offset: u32,
    pub stride: u32,
}
