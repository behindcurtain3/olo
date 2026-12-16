//! Integrations, Mail, Calendar and Telegram share provider settings.
//! Each provider owns its sign-in steps. Mail and Calendar filter the
//! provider menu to the services they can use.
//!
//! Terminal uses GitHub to show pull requests and checks. The sign-in
//! comes from the login keyring, GH_TOKEN or the GitHub CLI. Checking
//! and connecting run on a worker.

pub(super) mod accounts;

use olo_sync::Mutex;
use std::sync::Arc;

use olo_kit::{
    Child, ClickEvent, Cx, Element, IntoElement, ParentElement as _, SharedString, Styled as _, WindowCx, div, metrics as m, px,
    widgets::{Button, MenuField, StringView, TabView, TextControl, TextField, TextFieldEvent},
};
use olo_system::github::{self, Source};

use crate::{Msg, PanelView, form::Ui, panel};

/// Where to make a token: a classic one with the `repo` scope, named.
const NEW_TOKEN: &str = "https://github.com/settings/tokens/new?scopes=repo&description=Olo";

#[derive(Clone, Debug, Default, PartialEq)]
enum GitHub {
    #[default]
    Checking,
    /// No token anywhere.
    None,
    Connected {
        login: String,
        source: Source,
    },
    /// GitHub didn't take the token (or couldn't be reached).
    Failed {
        source: Option<Source>,
        why: String,
    },
}

pub struct State {
    github: Arc<Mutex<GitHub>>,
    /// A token being typed, to connect with.
    token: Child<TextField>,
    adding: bool,
    proxy: olo_kit::Proxy,
    pub telegram: crate::telegram::State,
    pub fastmail: crate::fastmail::State,
    pub caldav: crate::caldav::State,
    pub imap: crate::imap::State,
    pub google: crate::google::State,
    /// The tab shown ([`TABS`]).
    pub tab: usize,
}

/// The panel's tabs: a provider's or a service's each.
pub const TABS: [&str; 6] = ["Google", "Fastmail", "CalDAV", "IMAP", "GitHub", "Telegram"];

impl State {
    pub fn new(cx: &mut Cx<PanelView>) -> State {
        let token = crate::form::text_field(cx, |f| f.password(true).hint("ghp_… or github_pat_…"));
        cx.subscribe(&token, |v, e: &TextFieldEvent, cx| {
            if matches!(e, TextFieldEvent::Entered)
                && let Some(st) = state_of(v)
            {
                st.connect(cx);
                cx.notify();
            }
        });
        let mut st = State {
            github: Arc::default(),
            token,
            adding: false,
            proxy: olo_kit::proxy(),
            telegram: crate::telegram::State::new(cx),
            fastmail: crate::fastmail::State::new(cx),
            caldav: crate::caldav::State::new(cx),
            imap: crate::imap::State::new(),
            google: crate::google::State::new(cx),
            tab: 0,
        };
        // (Tests, the layout lint, never read the keyring.)
        if cfg!(test) {
            *st.github.lock().unwrap() = GitHub::None;
        } else {
            st.check();
        }
        st
    }
}

pub fn state_of(v: &mut PanelView) -> Option<&mut State> {
    match &mut v.state {
        panel::State::Integrations(st) => Some(st),
        _ => None,
    }
}

/// A row of buttons at the right, the first given rightmost (laid out
/// right to left), a little below what's above it (room for a
/// default button's ring).
pub fn buttons(items: Vec<Element>) -> impl IntoElement {
    div().flex().flex_row().justify_end().gap(px(m::SPACING + 2.0)).pt(px(m::TIGHT)).children(items.into_iter().rev())
}

/// What went wrong, as a sentence: a capital first, a full stop last
/// (none after one that ends in "…" or "?").
pub fn sentence(why: &str) -> String {
    let mut s = why.trim().to_owned();
    if let Some(first) = s.chars().next() {
        s.replace_range(..first.len_utf8(), &first.to_uppercase().to_string());
    }
    if !s.ends_with('.') && !s.ends_with('…') && !s.ends_with('?') {
        s.push('.');
    }
    s
}

/// Who `token` signs in as, by asking GitHub.
fn login_of(token: &str) -> Result<String, String> {
    olo_pqc::tls::install_default();
    let tls = ureq::tls::TlsConfig::builder().root_certs(ureq::tls::RootCerts::PlatformVerifier).build();
    let agent: ureq::Agent =
        ureq::Agent::config_builder().tls_config(tls).user_agent("Olo Preferences").timeout_global(Some(std::time::Duration::from_secs(15))).http_status_as_error(false).build().into();
    // (Asked again across a network change: `olo_net`.)
    let resp = olo_net::across_changes(std::time::Duration::from_secs(10), || {
        agent.get("https://api.github.com/user").header("Accept", "application/vnd.github+json").header("Authorization", &format!("Bearer {}", token.trim())).call()
    })
    .map_err(|e| olo_kit::tr!("GitHub couldn’t be reached ({}).", e))?;
    match resp.status().as_u16() {
        200 => {
            let body = resp.into_body().read_to_string().map_err(|e| e.to_string())?;
            let v: serde_json::Value = serde_json::from_str(&body).map_err(|e| e.to_string())?;
            Ok(v["login"].as_str().unwrap_or("?").to_owned())
        }
        401 => Err(olo_kit::words::tr("GitHub didn’t take the token: it may have expired or been revoked.").into()),
        s => Err(olo_kit::tr!("GitHub answered {}.", s)),
    }
}

/// The token there is, and who it signs in as.
fn status() -> GitHub {
    match github::token() {
        None => GitHub::None,
        Some((t, source)) => match login_of(&t) {
            Ok(login) => GitHub::Connected { login, source },
            Err(why) => GitHub::Failed { source: Some(source), why },
        },
    }
}

impl State {
    /// Find the token and ask GitHub who it is, on a worker.
    fn check(&mut self) {
        *self.github.lock().unwrap() = GitHub::Checking;
        let (out, proxy) = (self.github.clone(), self.proxy.clone());
        std::thread::spawn(move || {
            *out.lock().unwrap() = status();
            proxy.send(Msg::Redraw);
        });
    }

    /// Try the token typed, and keep it if GitHub takes it.
    fn connect(&mut self, cx: &mut Cx<PanelView>) {
        let token = self.token.read(cx).text().to_owned();
        if token.trim().is_empty() {
            return;
        }
        self.token.update(cx, |f, cx| f.clear_secret(cx));
        self.adding = false;
        *self.github.lock().unwrap() = GitHub::Checking;
        let (out, proxy) = (self.github.clone(), self.proxy.clone());
        std::thread::spawn(move || {
            let now = match login_of(&token) {
                Ok(login) => match github::save(&token) {
                    Ok(()) => GitHub::Connected { login, source: Source::Olo },
                    Err(e) => GitHub::Failed { source: None, why: olo_kit::tr!("The token couldn’t be kept in the keyring ({}).", e) },
                },
                Err(why) => GitHub::Failed { source: None, why },
            };
            *out.lock().unwrap() = now;
            proxy.send(Msg::Redraw);
        });
    }

    /// Forget Olo's token; then whatever else gives one.
    fn disconnect(&mut self) {
        let (out, proxy) = (self.github.clone(), self.proxy.clone());
        *out.lock().unwrap() = GitHub::Checking;
        std::thread::spawn(move || {
            *out.lock().unwrap() = match github::forget() {
                Ok(()) => status(),
                Err(e) => GitHub::Failed { source: Some(Source::Olo), why: olo_kit::tr!("The token couldn’t be taken out of the keyring ({}).", e) },
            };
            proxy.send(Msg::Redraw);
        });
    }
}

/// Something done to the panel's state from a button.
fn act(ui: &Ui, f: impl Fn(&mut State, &mut Cx<PanelView>) + 'static) -> impl Fn(&ClickEvent, &mut WindowCx) + 'static {
    ui.on_click_view(move |v, cx| {
        if let Some(st) = state_of(v) {
            f(st, cx);
        }
        cx.notify();
    })
}

pub fn ui(ui: &mut Ui, st: &mut State) {
    ui_of(ui, st, &TABS);
}

/// Terminal shares the GitHub page. App accounts have a provider menu.
pub fn page_size(only: &[&str]) -> (u32, u32) {
    match only {
        ["GitHub"] => (540, 200),
        ["Telegram"] => (528, 408),
        [_] => (540, 344),
        _ => (598, 360),
    }
}

/// The tabs named in `only` ([`TABS`]'s names), and no other: the whole
/// panel, or the accounts an app uses, in its pane (the same settings,
/// where the app's others are). One alone has no tab over it.
pub fn ui_of(ui: &mut Ui, st: &mut State, only: &[&str]) {
    let shown: Vec<usize> = TABS.iter().enumerate().filter(|(_, t)| only.contains(t)).map(|(i, _)| i).collect();
    // (The tab kept is one of the panel's: on one this page doesn't
    // have, its first.)
    let tab = if shown.contains(&st.tab) { st.tab } else { shown.first().copied().unwrap_or(0) };
    st.tab = tab;
    let items = ui.collect(|ui| match tab {
        0 => crate::google::ui(ui, &mut st.google),
        1 => crate::fastmail::ui(ui, &mut st.fastmail),
        2 => crate::caldav::ui(ui, &mut st.caldav),
        3 => crate::imap::ui(ui, &mut st.imap),
        4 => github(ui, st),
        _ => crate::telegram::ui(ui, &mut st.telegram),
    });
    if shown.len() < 2 {
        for item in items {
            ui.add(item);
        }
        return;
    }
    let at = shown.clone();
    let pick = ui.on_view(move |v, i: &usize, cx| {
        if let (Some(st), Some(tab)) = (state_of(v), at.get(*i)) {
            st.tab = *tab;
        }
        cx.notify();
    });
    let tabs: Vec<SharedString> = shown.iter().map(|i| SharedString::from(TABS[*i])).collect();
    let chosen = shown.iter().position(|i| *i == tab).unwrap_or(0);
    if only != TABS {
        ui.add(div().flex().child(MenuField::new("account-provider", tabs, chosen).name("Provider").width(212.0).on_change(pick)));
        for item in items {
            ui.add(item);
        }
        return;
    }
    ui.add(div().flex_1().flex().flex_col().child(TabView::new("integrations-tabs", tabs, chosen).grows().on_select(pick).child(div().flex_1().flex().flex_col().gap(px(m::SPACING)).children(items))));
}

/// GitHub's box: how Terminal is signed in to it, and a token to connect with.
fn github(ui: &mut Ui, st: &mut State) {
    let now = st.github.lock().unwrap().clone();
    let status = match &now {
        GitHub::Checking => olo_kit::words::tr("Checking…").to_owned(),
        GitHub::None => olo_kit::words::tr("Terminal shows pull requests from public repositories only.").to_owned(),
        GitHub::Connected { login, source } => olo_kit::tr!("Connected as {}, through {}.", login, source.describe()),
        GitHub::Failed { source: Some(s), why } => format!("{why} (From {}.)", s.describe()),
        GitHub::Failed { source: None, why } => why.clone(),
    };
    let mut items = vec![StringView::new(status).wrap(true).into_element()];
    if matches!(now, GitHub::None) {
        items.push(StringView::new("Connect to see pull requests and checks for private repositories.").dim(true).wrap(true).into_element());
    }
    if st.adding {
        items.push(TextControl::new(ui.cx, &st.token).label("Token:").into_element());
        items.push(
            StringView::new("A classic token with the repo scope, or a fine-grained one that can read pull requests and checks. Olo keeps it in your login keyring.")
                .dim(true)
                .wrap(true)
                .into_element(),
        );
    }
    let row: Vec<Element> = if st.adding {
        let ready = !st.token.read(ui.cx).text().trim().is_empty();
        vec![
            Button::new("Connect").default(true).enabled(ready).on_click(act(ui, |st, cx| st.connect(cx))).into_element(),
            Button::new("Cancel")
                .on_click(act(ui, |st, cx| {
                    st.adding = false;
                    st.token.update(cx, |f, cx| f.clear_secret(cx));
                }))
                .into_element(),
            Button::new("Make a Token…")
                .on_click(|_, _| {
                    let _ = olo_xdg::open::open(&olo_xdg::open::Target::Url(NEW_TOKEN.into()));
                })
                .into_element(),
        ]
    } else {
        let checking = now == GitHub::Checking;
        let mut row = vec![Button::new("Check Again").enabled(!checking).on_click(act(ui, |st, _| st.check())).into_element()];
        if matches!(now, GitHub::Connected { source: Source::Olo, .. } | GitHub::Failed { source: Some(Source::Olo), .. }) {
            row.push(Button::new("Disconnect").on_click(act(ui, |st, _| st.disconnect())).into_element());
        }
        let label = if matches!(now, GitHub::Connected { .. }) { "Use Another Token…" } else { "Connect with a Token…" };
        let token = st.token.downgrade();
        row.push(
            Button::new(label)
                .enabled(!checking)
                .on_click(ui.on_click_view(move |v, cx| {
                    if let Some(st) = state_of(v) {
                        st.adding = true;
                    }
                    token.focus(cx);
                    cx.notify();
                }))
                .into_element(),
        );
        row
    };
    items.push(buttons(row).into_element());
    crate::windows::section(ui, "GitHub", items);
}
