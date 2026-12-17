//! The window schedules one deadline across all its hidden tabs. The
//! engine owns the document and makes the final decision about edits.

use crate::{
    next_id,
    profile::Profile,
    session::{Record, clean_title},
};
use olo_browser_engine::{Action, Identity, PageState};
use olo_kit::words::tr;
use std::{
    collections::VecDeque,
    io,
    time::{Duration, Instant},
};
use url::Url;

const THROTTLE: Duration = Duration::from_secs(5);
const DISCARD: Duration = Duration::from_secs(1200);

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Life {
    Active,
    Throttled,
    Sleeping,
    Discarded,
}

impl Life {
    pub fn label(self) -> &'static str {
        match self {
            Self::Active => tr("Active"),
            Self::Throttled => tr("Throttled"),
            Self::Sleeping => tr("Sleeping"),
            Self::Discarded => tr("Discarded"),
        }
    }
}

/// A release event can only clear its own reason. The next request
/// checks the document again, even if it still has the same address.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Blocker {
    Busy,
    NoReply,
    Worker,
    Transfer,
}

impl Blocker {
    fn label(self) -> &'static str {
        match self {
            Self::Busy => tr("Page is busy"),
            Self::NoReply => tr("Page did not respond"),
            Self::Worker => tr("Running a worker"),
            Self::Transfer => tr("Transferring data"),
        }
    }

    pub fn pending(reasons: u32) -> Option<Self> {
        if reasons & (1 << 19) != 0 {
            Some(Self::Worker)
        } else if reasons & (1 << 20) != 0 {
            Some(Self::Transfer)
        } else {
            None
        }
    }
}

pub enum PageError {
    Stopped,
    Failed(String),
}

pub struct Tab {
    pub record: Record,
    pub id: Identity,
    pub view: u64,
    pub surface: u64,
    pub state: PageState,
    pub icon: Option<std::sync::Arc<crate::favicon::Favicon>>,
    pub capture: crate::capture::Capture,
    pub inspector: Option<crate::inspector::Handle>,
    pub player: Option<crate::player::Handle>,
    pub related: Option<u64>,
    pub return_to: Option<u64>,
    pub pending_url: Option<String>,
    pub verification: Option<olo_browser_engine::Verification>,
    pub committed: String,
    pub requested: bool,
    pub life: Life,
    pub hidden: Option<Instant>,
    pub error: Option<PageError>,
    pub visible_frame: bool,
    pub bitmap: bool,
    pub generation: u64,
    pub awaiting: VecDeque<(u64, Instant)>,
    pub hung: bool,
    pub agent_work: bool,
    pub auth: bool,
    pub login: crate::passwords::LoginState,
    pub blocked: Option<Blocker>,
    pub transition: Option<u64>,
    pub draft: bool,
}

impl Tab {
    pub fn new(profile: u64, window: u64, record: Record) -> Self {
        let id = Identity { profile, window, tab: record.tab, generation: next_id() };
        let life = if record.address().is_some() { Life::Discarded } else { Life::Active };
        Self {
            record,
            id,
            view: 0,
            surface: next_id(),
            state: PageState::default(),
            icon: None,
            capture: Default::default(),
            inspector: None,
            player: None,
            related: None,
            return_to: None,
            pending_url: None,
            verification: None,
            committed: String::new(),
            requested: false,
            life,
            hidden: None,
            error: None,
            visible_frame: false,
            bitmap: false,
            generation: 0,
            awaiting: VecDeque::new(),
            hung: false,
            agent_work: false,
            auth: false,
            login: Default::default(),
            blocked: None,
            transition: None,
            draft: false,
        }
    }

    pub fn open(&mut self, profile: &std::sync::Arc<Profile>, viewport: olo_browser_engine::Viewport, dark: bool, hz: f64, recheck: bool) {
        if self.requested || self.url().is_empty() {
            return;
        }
        if self.url().len() > olo_browser_engine::MAX_ADDRESS {
            self.forget_related(profile);
            self.error = Some(PageError::Failed(std::io::Error::from(std::io::ErrorKind::InvalidInput).to_string()));
            return;
        }
        let url = self.url().to_owned();
        let check = self.verification.take();
        let grant = profile.watch.reserve(self.id, viewport, recheck);
        if matches!(grant, Ok(false)) {
            return;
        }
        let entries = self.record.entries.iter().map(|e| crate::HistoryEntry { url: Some(e.url.as_str().to_owned()), x: e.x, y: e.y }).collect();
        let passwords = !profile.private && !profile.agent && *crate::passwords::AVAILABLE;
        let open = Action::Open { url, passwords, reading: self.record.reading.flags(), at: self.record.at, entries, dark, hz, viewport, related: self.related, visible: self.hidden.is_none() };
        let result = grant.and_then(|_| profile.start(dark, check)).and_then(|()| profile.send(Some(self.id), 0, next_id(), open));
        match result {
            Ok(()) => {
                self.requested = true;
                self.bitmap = !profile.gpu.load(std::sync::atomic::Ordering::Acquire);
                self.related = None;
                self.life = Life::Active;
                self.state.loading = true;
            }
            Err(error) => {
                self.forget_related(profile);
                self.error = Some(PageError::Failed(error.to_string()));
            }
        }
    }

    pub fn blank(profile: u64, window: u64) -> Self {
        Self::new(profile, window, Record::blank(next_id()))
    }

    pub fn start_page(&self) -> bool {
        !self.requested && self.pending_url.is_none() && self.record.address().is_none() && self.error.is_none()
    }

    pub fn label(&self) -> String {
        if self.state.certificate_error.is_some() {
            return tr("Certificate error").into();
        }
        if self.start_page() {
            return tr("Start Page").into();
        }
        if !self.record.title.is_empty() {
            return clean_title(&self.record.title);
        }
        Url::parse(self.url()).ok().and_then(|u| u.host_str().map(String::from)).unwrap_or_else(|| tr("Loading…").into())
    }

    pub fn url(&self) -> &str {
        // The old document can still take input or ask a question while
        // the next site loads. Keep its address until the new page commits.
        if !self.committed.is_empty() {
            return &self.committed;
        }
        self.pending_url.as_deref().or_else(|| self.record.address()).unwrap_or_default()
    }

    pub fn origin(&self) -> String {
        if self.state.error_document || self.state.certificate_error.is_some() {
            return String::new();
        }
        Url::parse(&self.committed).ok().filter(|u| matches!(u.scheme(), "https" | "http")).map(|u| u.origin().ascii_serialization()).filter(|origin| origin.len() <= 270).unwrap_or_default()
    }

    pub fn restart_input_deadline(&mut self) {
        let now = Instant::now();
        for (_, sent) in &mut self.awaiting {
            *sent = now;
        }
    }

    pub fn post(&self, profile: &Profile, request: u64, action: Action) -> io::Result<()> {
        if !self.requested {
            return Err(io::ErrorKind::NotConnected.into());
        }
        profile.send(Some(self.id), self.view, request, action)
    }

    pub fn protect(&self) -> Option<&'static str> {
        if self.life == Life::Discarded {
            None
        } else if self.hidden.is_none() {
            Some(tr("Visible"))
        } else if self.record.keep_awake {
            Some(tr("Keep Awake"))
        } else if let Some(share) = &self.capture.display {
            Some(share.label())
        } else if self.state.camera || self.state.microphone {
            Some(tr("Capturing media"))
        } else if self.player.is_some() {
            Some(tr("Picture in Picture"))
        } else if self.state.playing {
            Some(tr("Playing audio"))
        } else if self.state.location {
            Some(tr("Using location"))
        } else if self.auth {
            Some(tr("Waiting for approval"))
        } else if self.inspector.is_some() {
            Some(tr("Web Inspector"))
        } else if self.agent_work {
            Some(tr("Agent is working"))
        } else if self.draft {
            Some(tr("Unsaved changes"))
        } else if self.state.loading || self.view == 0 {
            Some(tr("Loading…"))
        } else if self.record.address().is_none() {
            Some(tr("Cannot restore this page"))
        } else {
            self.blocked.map(Blocker::label)
        }
    }

    pub fn deadline(&self) -> Option<Instant> {
        let hidden = self.hidden?;
        if !self.requested || self.error.is_some() || self.transition.is_some() || self.protect().is_some() {
            return None;
        }
        Some(
            hidden
                + match self.life {
                    Life::Active => THROTTLE,
                    Life::Throttled => Duration::from_secs(60 * crate::preferences::options().sleep.minutes()),
                    Life::Sleeping if crate::preferences::options().release_sleepers => DISCARD,
                    Life::Sleeping | Life::Discarded => return None,
                },
        )
    }

    pub fn advance(&mut self, profile: &Profile, now: Instant) {
        if self.deadline().is_none_or(|at| at > now) {
            return;
        }
        match self.life {
            Life::Active => self.life = Life::Throttled,
            Life::Throttled => self.change_life(profile, false),
            Life::Sleeping => self.change_life(profile, true),
            Life::Discarded => {}
        }
    }

    pub fn change_life(&mut self, profile: &Profile, discard: bool) {
        if self.transition.is_some() || self.protect().is_some() {
            return;
        }
        let request = next_id();
        if self.post(profile, request, Action::Lifecycle { discard }).is_ok() {
            self.transition = Some(request);
        } else {
            self.blocked = Some(Blocker::NoReply);
        }
    }

    pub fn visibility(&mut self, profile: &Profile, visible: bool) {
        if !visible {
            self.verification = None;
        }
        if self.hidden.is_none() == visible {
            return;
        }
        if !visible && self.capture.display.as_ref().is_some_and(|share| share.window.is_none()) {
            self.stop_display(profile);
        }
        self.hidden = (!visible).then(Instant::now);
        self.visible_frame = false;
        if visible {
            self.blocked = None;
            self.transition = None;
            if self.life != Life::Discarded {
                self.life = Life::Active;
            }
        }
        if self.requested {
            let _ = self.post(profile, next_id(), Action::Visibility { visible });
        }
    }

    pub fn forget_related(&mut self, profile: &Profile) {
        if let Some(token) = self.related.take() {
            let _ = profile.send(None, 0, next_id(), Action::ForgetRelated { token });
        }
    }

    pub fn retire(&mut self, profile: &Profile) {
        self.inspector.take();
        self.forget_related(profile);
        if self.requested {
            let _ = self.post(profile, next_id(), Action::Destroy);
        }
        self.id.generation = next_id();
        self.surface = next_id();
        self.requested = false;
        self.icon = None;
        self.view = 0;
        self.visible_frame = false;
        self.transition = None;
        self.awaiting.clear();
        self.hung = false;
        self.state = PageState::default();
        self.player.take();
        self.capture = Default::default();
        self.committed.clear();
        self.pending_url = None;
        self.auth = false;
        self.login = Default::default();
        self.generation = 0;
    }
}
