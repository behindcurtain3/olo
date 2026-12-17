//! Sync from Desktop…: the sheet over Olo Rex Client's window of a host's
//! Token Pool (Ben, 2026-12-01: "a 'sync from desktop' button that when
//! pressed lets you select the desktop accounts to sync and then press
//! sync and it adds those accouts or updates them if already there on
//! remote host"). It lists this computer's pool's accounts against the
//! host's, each with what a sync would do with it ([`Would`]); the person
//! ticks the ones to sync, and Sync hands their ids to whoever opened it
//! (`go`: Rex asks this computer's pool to give them and the host's to
//! take them, `olo_token_pool::host::Ask::{Give, Take}`).
//!
//! A sign-in can be renewed by one pool only (its refresh token is good
//! once), so a synced account's sign-in is the host's from then on, and
//! this computer's pool stops using it until the account is signed in
//! here again. The sheet says so before anything is sent.

use std::sync::Arc;

use olo_kit::{
    ClickEvent, Cx, Element, FocusHandle, InteractiveElement as _, IntoElement as _, KeyDownEvent, ParentElement as _, ScrollHandle, Styled as _, View, WindowHandle, WindowOptions, div, metrics as m,
    px, style, theme,
    widgets::{AlertFrame, Button, CheckBox, ScrollView, StringView, alert_title, button_row},
};
use olo_token_pool::{gateway::same_account, host, model::Provider};

use crate::{PROVIDERS, aggregate::keeper_name};

/// What a sync would do with one of this computer's accounts.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Would {
    /// The host's pool hasn't it: added there.
    Add,
    /// The host's pool has it signed out, or signed in before this
    /// computer's was: given this computer's sign-in.
    Update,
    /// Given to this host before, and not there yet (a sync that didn't
    /// arrive): sent again.
    Finish,
    /// The host's pool has it, and can use it: nothing to sync.
    There,
    /// Its sign-in is another pool's now (its name).
    Elsewhere(String),
    /// Signed out on this computer: nothing to give.
    SignedOut,
}

impl Would {
    /// Whether it can be ticked.
    pub fn can(&self) -> bool {
        matches!(self, Would::Add | Would::Update | Would::Finish)
    }

    /// What its row says, the host named.
    fn said(&self, host: &str) -> String {
        match self {
            Would::Add => olo_kit::tr!("Not on {}", host).to_string(),
            Would::Update => olo_kit::tr!("Out of date on {}", host).to_string(),
            Would::Finish => olo_kit::tr!("Not on {} yet", host).to_string(),
            Would::There => olo_kit::tr!("On {}", host).to_string(),
            Would::Elsewhere(other) => olo_kit::tr!("Kept on {}", other).to_string(),
            Would::SignedOut => olo_kit::words::tr("Signed out here").to_string(),
        }
    }
}

/// One of this computer's accounts, as the sheet lists it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Row {
    pub id: String,
    pub name: String,
    pub provider: Provider,
    pub email: Option<String>,
    pub would: Would,
    pub chosen: bool,
}

/// The sheet's rows: this computer's accounts (`desk`, its pool's view)
/// against the host's (`there`), in the window's own order (Claude Code's,
/// then Codex's, each by name). `key`: the host as this computer's pool
/// marks an account given to it (`Account::kept_on`). None is ticked but
/// one a sync left unfinished: a sync takes a sign-in from this computer's
/// pool, so each is the person's to choose.
pub fn rows(desk: &host::View, there: &host::View, key: &str) -> Vec<Row> {
    let renewable = |view: &host::View, id: &str| view.sign_ins.get(id).is_some_and(|s| s.renewable);
    let mut rows: Vec<Row> = desk
        .accounts
        .iter()
        .filter(|a| a.provider.is_served())
        .map(|a| {
            let theirs = there.accounts.iter().find(|h| same_account(h.provider, h.email.as_deref(), a.provider, a.email.as_deref()));
            // (One the host can use, of this sign-in or a later one.)
            let has = theirs.is_some_and(|h| h.signed_out.is_none() && h.kept_on.is_none() && renewable(there, &h.id) && a.login <= h.login);
            let would = match a.kept_on.as_deref() {
                Some(k) if k != key => Would::Elsewhere(keeper_name(k)),
                Some(_) if has => Would::There,
                Some(_) => Would::Finish,
                None if a.signed_out.is_some() || !renewable(desk, &a.id) => Would::SignedOut,
                None if has => Would::There,
                None if theirs.is_some() => Would::Update,
                None => Would::Add,
            };
            Row { id: a.id.clone(), name: a.name.clone(), provider: a.provider, email: a.email.clone(), chosen: would == Would::Finish, would }
        })
        .collect();
    rows.sort_by(|a, b| {
        let place = |p: Provider| PROVIDERS.iter().position(|q| *q == p).unwrap_or(usize::MAX);
        place(a.provider).cmp(&place(b.provider)).then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase())).then_with(|| a.id.cmp(&b.id))
    });
    rows
}

/// What a sync that went through says in the host's window: how many
/// were added, updated and left as they were (`taken`: the host's answer,
/// each account's `took`).
pub fn done_said(taken: &[olo_token_pool::gateway::Taken], host: &str) -> String {
    use olo_token_pool::gateway::Took;
    let count = |took: Took| taken.iter().filter(|t| t.took == took).count();
    let (added, updated, kept) = (count(Took::Added), count(Took::Updated), count(Took::Kept));
    // (Each a sentence of its own, so every language can say it whole.)
    let mut said = vec![if added + updated > 0 { olo_kit::tr!("Synced to {}.", host).to_string() } else { olo_kit::tr!("Nothing was synced to {}.", host).to_string() }];
    if added > 0 {
        said.push(olo_kit::words::count(added as u64, "1 account added.", "{n} accounts added."));
    }
    if updated > 0 {
        said.push(olo_kit::words::count(updated as u64, "1 account updated.", "{n} accounts updated."));
    }
    if kept > 0 {
        said.push(olo_kit::words::count(kept as u64, "1 was already there.", "{n} were already there."));
    }
    said.join(" ")
}

#[derive(Clone)]
pub enum SheetMsg {
    /// The two pools' accounts read: the rows, or why not.
    Loaded(Result<Vec<Row>, String>),
    Toggle(usize, bool),
    Go,
    /// The sync ended: well (the sheet closes; the host's window says
    /// what came of it), or why not.
    Done(Result<(), String>),
    Cancel,
}

enum Stage {
    Loading,
    Choosing,
    Syncing,
}

pub struct SyncSheet {
    host: String,
    rows: Vec<Row>,
    stage: Stage,
    /// Why the accounts couldn't be read, or the sync didn't go.
    failed: Option<String>,
    /// The sync itself, given the ids ticked: its end is told with
    /// [`SheetMsg::Done`].
    go: Arc<dyn Fn(Vec<String>) + Send + Sync>,
    list: ScrollHandle,
    focus: FocusHandle,
}

const WIDTH: f32 = 480.0;
/// A row: an account's name and what a sync would do with it.
const ROW: f32 = 26.0;
/// The list at its tallest: seven rows, then it scrolls.
const LIST_MOST: f32 = 7.0 * ROW + 4.0;

impl SyncSheet {
    /// The sheet for the host named `host`, reading: its rows come with
    /// [`SheetMsg::Loaded`]. `go` is given the accounts ticked when Sync is
    /// pressed.
    pub fn open(host: String, go: Arc<dyn Fn(Vec<String>) + Send + Sync>) -> WindowHandle<SyncSheet> {
        let title = olo_kit::tr!("Sync from Desktop").to_string();
        // (As tall as what it shows, from its first line: opened 260 points
        // tall, it stayed so over "Reading…" and over a pool with no
        // accounts, half of it empty.)
        olo_kit::open_window(WindowOptions::new(title, WIDTH, 120.0).dialog().child(), move |cx| {
            let focus = FocusHandle::new();
            focus.focus(cx);
            SyncSheet { host, rows: Vec::new(), stage: Stage::Loading, failed: None, go, list: ScrollHandle::new(), focus }
        })
    }

    fn chosen(&self) -> Vec<String> {
        self.rows.iter().filter(|r| r.chosen && r.would.can()).map(|r| r.id.clone()).collect()
    }
}

impl View for SyncSheet {
    type Message = SheetMsg;

    fn message(&mut self, message: SheetMsg, cx: &mut Cx<Self>) {
        match message {
            // (Read again after a sync that didn't go: why stays said.)
            SheetMsg::Loaded(Ok(rows)) => (self.rows, self.stage) = (rows, Stage::Choosing),
            SheetMsg::Loaded(Err(why)) => (self.stage, self.failed) = (Stage::Choosing, Some(why)),
            SheetMsg::Toggle(i, on) => {
                if let Some(row) = self.rows.get_mut(i).filter(|r| r.would.can()) {
                    row.chosen = on;
                }
            }
            SheetMsg::Go => {
                let ids = self.chosen();
                if ids.is_empty() || !matches!(self.stage, Stage::Choosing) {
                    return;
                }
                (self.stage, self.failed) = (Stage::Syncing, None);
                (self.go)(ids);
            }
            SheetMsg::Done(Ok(())) | SheetMsg::Cancel => return cx.close_window(),
            SheetMsg::Done(Err(why)) => (self.stage, self.failed) = (Stage::Choosing, Some(why)),
        }
        cx.invalidate();
    }

    fn body(&mut self, cx: &mut Cx<Self>) -> Element {
        let p = theme::palette();
        let sec = style::disabled_text(&p);
        let host = self.host.clone();
        let syncing = matches!(self.stage, Stage::Syncing);
        let chosen = self.chosen().len();
        let small = |text: String| StringView::new(text).size(style::SMALL_SIZE).wrap(true);

        let mut frame = AlertFrame::new("token-pool").child(alert_title(olo_kit::tr!("Sync accounts to {}", host).to_string()));
        let gap = |h: f32| div().h(px(h)).flex_shrink_0();
        match (&self.stage, self.rows.is_empty()) {
            (Stage::Loading, _) => frame = frame.child(gap(m::TIGHT)).child(small(olo_kit::words::tr("Reading this computer’s accounts…").to_string()).color(sec)),
            (_, true) if self.failed.is_none() => {
                frame = frame.child(gap(m::TIGHT)).child(small(olo_kit::words::tr("This computer’s Token Pool has no accounts to sync. Add them in Token Pool first.").to_string()));
            }
            (_, true) => {}
            (_, false) => {
                let mut list = div().w_full().flex().flex_col();
                for (i, row) in self.rows.iter().enumerate() {
                    let can = row.would.can();
                    let ink = if can { style::c(p.list_item_text) } else { sec };
                    let said = row.would.said(&host);
                    let said_w = f32::from(style::text_width(said.clone(), style::SMALL_SIZE, style::ui_font(olo_kit::FontWeight::NORMAL))).ceil() + 1.0;
                    let mut line =
                        div().w_full().h(px(ROW)).flex_shrink_0().px(px(m::SPACING)).flex().flex_row().items_center().gap(px(6.0)).child(crate::ui::provider_swatch(&p, row.provider)).child(
                            div().flex_shrink_0().child(
                                CheckBox::new(row.name.clone(), row.chosen && can)
                                    .id(format!("sync-{}", row.id))
                                    .enabled(can && !syncing)
                                    .on_toggle(cx.msg_with(move |on: &bool| SheetMsg::Toggle(i, *on))),
                            ),
                        );
                    // (Whose it is, where the name alone doesn't say: cut
                    // short before what a sync would do with it, never over it.)
                    line = match &row.email {
                        Some(email) => line.child(div().flex_1().min_w_0().child(StringView::new(email.clone()).size(style::SMALL_SIZE).beside(style::PLAIN_SIZE).color(sec).cut(true).height(ROW))),
                        None => line.child(div().flex_1().min_w_0()),
                    };
                    line = line.child(div().w(px(said_w)).flex_shrink_0().child(StringView::new(said).size(style::SMALL_SIZE).beside(style::PLAIN_SIZE).color(ink).height(ROW)));
                    list = list.child(line);
                }
                let tall = (self.rows.len() as f32 * ROW + 4.0).min(LIST_MOST);
                frame = frame
                    .child(gap(m::TIGHT))
                    .child(small(olo_kit::words::tr("Choose the accounts of this computer’s Token Pool to sync.").to_string()))
                    .child(gap(m::SPACING))
                    .child(div().w_full().h(px(tall)).flex_shrink_0().child(ScrollView::new(&self.list).background(p.list_background).child(list)))
                    .child(gap(m::SPACING))
                    // (What a sync costs, before it's made: said once, here.)
                    .child(
                        small(
                            olo_kit::tr!(
                                "A synced account’s sign-in moves to {}: its Token Pool keeps and renews it from then on, and this computer’s stops using it, because a sign-in can be renewed by one pool only. To use an account here again, sign in here again.",
                                host
                            )
                            .to_string(),
                        )
                        .color(sec),
                    );
            }
        }
        if let Some(why) = &self.failed {
            frame = frame.child(gap(m::SPACING)).child(small(why.clone()).color(style::c(p.failure)));
        }
        let label = match (syncing, chosen) {
            (true, _) => olo_kit::words::tr("Syncing…").to_string(),
            (false, 0 | 1) => olo_kit::words::tr("Sync").to_string(),
            (false, n) => olo_kit::tr!("Sync {} Accounts", n).to_string(),
        };
        let buttons = button_row()
            .child(Button::new("Cancel").id("sync-cancel").enabled(!syncing).on_click(cx.msg::<ClickEvent>(SheetMsg::Cancel)))
            .child(Button::new(label).id("sync-go").default(true).enabled(!syncing && chosen > 0).on_click(cx.msg::<ClickEvent>(SheetMsg::Go)));
        frame.child(gap(m::WINDOW_INSET)).child(buttons).into_element().track_focus(&self.focus).on_key_down(cx.listener(|v: &mut SyncSheet, e: &KeyDownEvent, cx| {
            if e.keystroke.key == "escape" && !matches!(v.stage, Stage::Syncing) {
                cx.stop_propagation();
                cx.close_window();
            }
        }))
    }
}

/// The demo's sheet (`OLO_POOL_DEMO_HOST`), for pictures: made-up
/// accounts in each state a row has, and a sync that goes nowhere.
pub fn demo() {
    let host = crate::aggregate::demo_host().unwrap_or_else(|| "build".into());
    let row = |id: &str, name: &str, provider: Provider, email: &str, would: Would| Row {
        id: id.into(),
        name: name.into(),
        provider,
        email: Some(email.into()),
        chosen: matches!(would, Would::Finish) || id == "c1",
        would,
    };
    let rows = vec![
        row("c1", "Work Max", Provider::Claude, "alex@work.example", Would::Add),
        row("c2", "Home Pro", Provider::Claude, "alex@home.example", Would::There),
        row("x1", "Team Plus", Provider::Codex, "dev@team.example", Would::Update),
        row("x2", "Sandbox", Provider::Codex, "sandbox@team.example", Would::SignedOut),
        row("x3", "Lab", Provider::Codex, "lab@team.example", Would::Elsewhere("nas".into())),
    ];
    let failed = std::env::var("OLO_POOL_DEMO_SYNC_FAILED").ok().filter(|f| !f.is_empty());
    let sheet = SyncSheet::open(host, Arc::new(|_| {}));
    match (std::env::var("OLO_POOL_DEMO_SYNC").as_deref(), failed) {
        (Ok("reading"), _) => {}
        (Ok("none"), _) => {
            sheet.messenger().send(SheetMsg::Loaded(Ok(Vec::new())));
        }
        (_, Some(why)) => {
            sheet.messenger().send(SheetMsg::Loaded(Ok(rows)));
            sheet.messenger().send(SheetMsg::Done(Err(why)));
        }
        (_, None) => {
            sheet.messenger().send(SheetMsg::Loaded(Ok(rows)));
        }
    }
}

#[cfg(test)]
mod tests {
    use olo_token_pool::model::Account;

    use super::*;

    fn account(id: &str, email: &str, login: i64) -> Account {
        let mut a = Account::new(id.into(), id.into(), Provider::Claude);
        (a.email, a.login) = (Some(email.into()), login);
        a
    }

    fn view(accounts: Vec<Account>) -> host::View {
        let sign_ins = accounts.iter().map(|a| (a.id.clone(), host::SignIn { renewable: true, expires_at: None })).collect();
        host::View { accounts, sign_ins, ..host::View::default() }
    }

    /// What the sheet offers of each of this computer's accounts: one the
    /// host hasn't, or has signed out or older, can be synced; one the
    /// host can use, one kept on another host, and one signed out here
    /// can't; and a sync that never arrived is ticked to be sent again.
    /// (Offered wrongly, a working sign-in on the host would be replaced,
    /// or one that is another pool's sent as if it were this one's.)
    #[test]
    fn each_account_is_offered_for_what_a_sync_would_do() {
        let mut signed_out_here = account("out", "out@example.com", 5);
        signed_out_here.signed_out = Some("Refused.".into());
        let mut on_nas = account("nas", "nas@example.com", 5);
        on_nas.kept_on = Some("nas".into());
        let mut unfinished = account("half", "half@example.com", 5);
        unfinished.kept_on = Some("build".into());
        let mut arrived = account("moved", "moved@example.com", 5);
        arrived.kept_on = Some("build".into());
        let desk = view(vec![
            account("new", "new@example.com", 5),
            account("same", "Same@Example.com", 5),
            account("newer", "newer@example.com", 9),
            account("dead", "dead@example.com", 5),
            signed_out_here,
            on_nas,
            unfinished,
            arrived,
        ]);
        let mut dead_there = account("h3", "dead@example.com", 5);
        dead_there.signed_out = Some("Refused.".into());
        let there = view(vec![account("h1", "same@example.com", 5), account("h2", "newer@example.com", 5), dead_there, account("h4", "moved@example.com", 5)]);
        let rows = rows(&desk, &there, "build");
        let would = |id: &str| rows.iter().find(|r| r.id == id).map(|r| (r.would.clone(), r.chosen)).unwrap();
        assert_eq!(would("new"), (Would::Add, false));
        assert_eq!(would("same"), (Would::There, false));
        assert_eq!(would("newer"), (Would::Update, false));
        assert_eq!(would("dead"), (Would::Update, false));
        assert_eq!(would("out"), (Would::SignedOut, false));
        assert_eq!(would("nas"), (Would::Elsewhere("nas".into()), false));
        assert_eq!(would("half"), (Would::Finish, true));
        assert_eq!(would("moved"), (Would::There, false));
        assert!(rows.iter().filter(|r| !r.would.can()).all(|r| !r.chosen));
    }
}
