//! Providers asks only a host that advertises this account directory.
//! The host supplies the next deadline. A push during a read supersedes it.
use super::*;
use olo_armada_proto::provider_accounts::*;
use olo_kit::words::tr;
use std::{sync::{Mutex, Weak}, time::{Duration, Instant}};

type Login = (HostEntry, Weak<ArmadaConn>, String);
pub(super) struct Pane {
    programs: Vec<Program>,
    selected: Option<(CliKind, String)>,
    list: ListModel,
    loading: bool,
    again: bool,
    failed: bool,
    sending: bool,
    timer: Option<olo_kit::TimerId>,
    login: Arc<Mutex<Option<Login>>>,
}

impl Default for Pane {
    fn default() -> Self {
        Self { programs: Vec::new(), selected: None, list: ListModel::new(false), loading: false, again: false,
            failed: false, sending: false, timer: None, login: Default::default() }
    }
}

#[derive(Clone)]
pub(super) enum Event {
    Program(usize),
    Select(CliKind),
    Details(CliKind),
    Add(CliKind),
    Request(u64, Command),
    Clear(u64, Command, Mode),
    Listed(u64, Instant, Option<Snapshot>),
    Answer(u64, Result<Option<Preview>, &'static str>),
    Refresh,
}

pub(super) fn event(e: Event) -> Msg {
    Msg::Accounts(Box::new(e))
}

pub(super) fn mode_name(mode: Mode) -> &'static str {
    match mode {
        Mode::AccountPool => "Account Pool",
        Mode::TokenPool => "Token Pool",
        Mode::Direct => "Its own sign-in",
    }
}

pub(super) fn label(a: &Account) -> &str {
    a.label.as_deref().filter(|s| !s.trim().is_empty()).unwrap_or(&a.id)
}

pub(super) fn phase(p: &Program) -> String {
    match p.phase {
        Phase::Ready => tr("Ready").into(),
        Phase::SigningIn => tr("Signing in").into(),
        Phase::Pausing => olo_kit::tr!("{} of {} paused", p.counts.paused, p.counts.runs),
        Phase::Stopping => tr("Stopping").into(),
        Phase::Syncing => tr("Saving sign-in").into(),
        Phase::Switching if matches!(p.reason, Some(Reason::ModeChange)) => tr("Changing sign-in mode").into(),
        Phase::Switching => tr("Changing account").into(),
        Phase::Starting => tr("Starting fresh sessions").into(),
        Phase::Blocked => tr(match p.reason {
            Some(Reason::NoAccount) => "No accounts yet",
            Some(Reason::WaitingForQuota) => "No account ready",
            Some(Reason::SaveFailed) => "Couldn’t save sign-in",
            Some(Reason::Repair) => "Transcript needs repair",
            _ => "Couldn’t verify accounts",
        }).into(),
    }
}

pub(super) fn time(ms: i64) -> String {
    olo_kit::when::date_and_time(ms.div_euclid(1000), chrono::Utc::now().timestamp(), olo_kit::when::twenty_four_hour())
}

fn read(conn: Arc<ArmadaConn>) -> Option<Snapshot> {
    let reply = conn.call(Request::ProviderAccounts(Command::List { revision: REVISION })).ok()?;
    let ResponseData::ProviderAccounts(s) = reply else { return None };
    let mut seen = HashSet::new();
    if s.revision != REVISION || s.programs.iter().any(|p| p.cli == CliKind::Pi || !seen.insert(p.cli)) { return None }
    Some(s)
}

fn execute(conn: Arc<ArmadaConn>, command: &Command) -> Result<Option<Preview>, &'static str> {
    let unknown = "Couldn’t verify the account change. Refresh Providers and try again.";
    let reply = conn.call_reply(Request::ProviderAccounts(command.clone())).map_err(|_| unknown)?;
    if !reply.ok {
        return Err(match reply.error_code.as_deref() {
            Some("busy") => "Another change is in progress. Check Providers before trying again.",
            Some("incomplete") => "Check the required sign-ins and resolve any conflicts before continuing.",
            Some("denied") => "Only a verified operator can manage accounts.",
            _ => unknown,
        });
    }
    match reply.data {
        Some(ResponseData::ProviderPreview(p)) if p.revision == REVISION && !p.operation.is_empty() => {
            let matches = match (command, p.action) {
                (Command::Mode { cli, target, .. }, Action::Mode) => p.cli == *cli && p.target == Some(*target),
                (Command::Change { cli, account, .. }, Action::Change) => p.cli == *cli && p.next_account.as_ref() == Some(account),
                (Command::StopNow { cli, .. }, Action::StopNow) => p.cli == *cli && p.missing > 0 && p.missing == p.waiting.len(),
                _ => false,
            };
            if matches { Ok(Some(p)) } else { Err(unknown) }
        }
        Some(ResponseData::Ok) if matches!(command, Command::ClearPin { .. } | Command::Retry { .. } | Command::Confirm { .. }) => Ok(None),
        _ => Err(unknown),
    }
}

impl ArmadaApp {
    pub(super) fn account_capable(&self) -> bool {
        self.status.as_ref().and_then(|s| s.account_pool_revision) == Some(REVISION)
    }

    pub(super) fn account_program(&self, cli: CliKind) -> Option<&Program> {
        self.accounts.programs.iter().find(|p| p.cli == cli)
    }

    pub(super) fn forget_accounts(&mut self, cx: &mut Cx<Self>) {
        if let Some(timer) = self.accounts.timer.take() { cx.cancel(timer); }
        let login = self.accounts.login.clone();
        *login.lock().unwrap() = None;
        self.accounts = Pane { login, ..Default::default() };
    }

    pub(super) fn account_ticket(&mut self, conn: &Arc<ArmadaConn>, ticket: &str) {
        *self.accounts.login.lock().unwrap() = self.connected_host.clone().filter(|_| !ticket.is_empty()).map(|host| (host, Arc::downgrade(conn), ticket.into()));
    }

    pub(super) fn list_accounts(&mut self, cx: &mut Cx<Self>) {
        if !self.account_capable() {
            if self.accounts_loaded() || self.accounts.failed { self.forget_accounts(cx); }
            return;
        }
        let Some(conn) = self.conn.clone() else { return };
        if self.accounts.loading {
            self.accounts.again = true;
            return;
        }
        if let Some(timer) = self.accounts.timer.take() { cx.cancel(timer); }
        self.accounts.loading = true;
        let visit = self.connect_generation;
        cx.work(move || (Instant::now(), read(conn)), move |(at, answer)| event(Event::Listed(visit, at, answer)));
    }

    fn show_accounts(&mut self, at: Instant, answer: Option<Snapshot>, cx: &mut Cx<Self>) {
        self.accounts.loading = false;
        if std::mem::take(&mut self.accounts.again) {
            self.list_accounts(cx);
            return;
        }
        self.accounts.failed = answer.as_ref().is_none_or(|s| s.programs.is_empty());
        self.accounts.programs = answer.map(|s| s.programs).unwrap_or_default();
        if let Some(next) = self.accounts.programs.iter().filter_map(|p| p.refresh_after_ms)
            .filter(|&ms| ms > 0).filter_map(|ms| at.checked_add(Duration::from_millis(ms))).min()
        {
            let wait = next.saturating_duration_since(Instant::now());
            self.accounts.timer = Some(cx.after_do(wait, |app: &mut Self, cx| {
                app.accounts.timer = None;
                app.list_accounts(cx);
            }));
        }
        if let Some((cli, id)) = &self.accounts.selected {
            let index = self.account_program(*cli).and_then(|p| p.accounts.iter().position(|a| a.id == *id));
            if let Some(i) = index {
                self.accounts.list.select_row(i);
            } else {
                self.accounts.selected = None;
                self.accounts.list.state_mut().selected.clear();
            }
        }
    }

    pub(super) fn account_event(&mut self, e: Event, cx: &mut Cx<Self>) {
        if !self.account_capable() { return }
        let visit = self.connect_generation;
        let repeat = if let Event::Clear(_, _, target) = &e { Some(*target) } else { None };
        match e {
            Event::Clear(n, ..) | Event::Listed(n, ..) | Event::Request(n, ..) | Event::Answer(n, ..) if n != visit => return,
            Event::Refresh => self.list_accounts(cx),
            Event::Listed(_, at, snapshot) => self.show_accounts(at, snapshot, cx),
            Event::Program(i) => {
                let Some(&cli) = crate::providers::PROGRAMS.get(i) else { return };
                self.program_list.select_row(i);
                self.select_account_program(Some(cli));
            }
            Event::Select(cli) => {
                self.accounts.selected = self.accounts.list.selected_row().and_then(|i| self.account_program(cli)?.accounts.get(i).map(|a| (cli, a.id.clone())));
            }
            Event::Details(cli) => {
                if let Some(row) = self.account_program(cli) {
                    crate::account_dialog::details(row, self.picked_account(row));
                }
            }
            Event::Add(cli) => {
                let Some(p) = self.account_program(cli) else { return };
                if !p.actions.iter().any(|a| matches!(a, Action::Add)) || matches!(p.phase, Phase::SigningIn) { return }
                let Some(conn) = &self.conn else { return };
                let Some(host) = self.connected_host.clone() else { return };
                let user = conn.user().clone();
                let login = Arc::downgrade(&self.accounts.login);
                crate::private_login::open(cli, move || {
                    let pair = login.upgrade()?.lock().unwrap().clone()?;
                    let conn = pair.1.upgrade()?;
                    (conn.user() == &user && pair.0 == host).then_some((conn, pair.2))
                });
            }
            Event::Request(_, command) | Event::Clear(_, command, _) => {
                if self.accounts.sending { return }
                let Some(conn) = self.conn.clone() else { return };
                self.accounts.sending = true;
                cx.work(move || {
                    let answer = execute(conn.clone(), &command)?;
                    if let (Command::ClearPin { cli, .. }, Some(target)) = (command, repeat) {
                        return execute(conn, &Command::Mode { revision: REVISION, cli, target });
                    }
                    Ok(answer)
                }, move |result| event(Event::Answer(visit, result)));
            }
            Event::Answer(_, result) => {
                self.accounts.sending = false;
                match result {
                    Ok(Some(preview)) => {
                        let label = self.account_program(preview.cli).and_then(|p| p.accounts.iter().find(|a| Some(&a.id) == preview.next_account.as_ref())).map(|a| label(a).to_owned());
                        crate::account_dialog::review(preview, label, visit, cx.messenger());
                    }
                    Ok(None) => self.list_accounts(cx),
                    Err(why) => {
                        self.say(tr(why).into(), true, cx);
                        self.list_accounts(cx);
                    }
                }
            }
        }
        cx.invalidate();
    }

    fn picked_account<'a>(&self, p: &'a Program) -> Option<&'a Account> {
        let (cli, id) = self.accounts.selected.as_ref()?;
        p.accounts.iter().find(|a| p.cli == *cli && a.id == *id)
    }
}

pub(super) fn eligibility(a: &Account) -> &'static str {
    tr(match a.eligibility {
        Eligibility::Active => "Active",
        Eligibility::Disabled => "Disabled",
        Eligibility::Rejected => "Sign in again",
        Eligibility::Limited => "Limited",
        Eligibility::Check => "Needs check",
        Eligibility::Ready => "Standby",
    })
}

pub(super) fn percentage(value: f64) -> String {
    let rounded = format!("{value:.2}");
    // Show which side of a threshold the host saw, even if rounding would hide it.
    for (cutoff, at) in [(0., "0.00"), (1., "1.00"), (5., "5.00")] {
        if value > cutoff && rounded == at {
            return format!(">{cutoff}%");
        }
    }
    format!("{}%", rounded.trim_end_matches('0').trim_end_matches('.'))
}

pub(super) fn reading(a: &Account) -> &'static str {
    tr(match a.reading {
        Reading::Unavailable => "Quota unavailable",
        Reading::Conflict => "Conflicting readings",
        Reading::LastSession => "Last session",
        Reading::Current => "Current",
    })
}

pub(super) fn why(p: &Program) -> Option<String> {
    if !p.fault && !p.waiting.is_empty() {
        if p.waiting.len() > 2 {
            return Some(olo_kit::words::count(p.waiting.len() as u64, "1 handoff is missing", "{n} handoffs are missing"));
        }
        let names = p.waiting.iter().map(|w| format!("{}/{}", w.tree, w.handle)).collect::<Vec<_>>().join(", ");
        return Some(olo_kit::tr!("Waiting for {}", names));
    }
    if !p.fault && let Some(at) = p.wake {
        return Some(match p.accounts.iter().find(|a| Some(&a.id) == p.next_account.as_ref()) {
            Some(a) => olo_kit::tr!("Next check for {} at {}", label(a), time(at)),
            None => olo_kit::tr!("Next check at {}", time(at)),
        });
    }
    Some(match p.reason? {
        Reason::NoAccount => tr("Add an account to sign in on this host.").into(),
        Reason::ModeChange => tr("Close other clients to let the change finish.").into(),
        Reason::WaitingForQuota => tr("Armada will resume work when quota returns.").into(),
        Reason::SaveFailed => tr("The original files are still on this host. Retry the save.").into(),
        Reason::Unverified => tr("Refresh Providers to check the active account.").into(),
        Reason::Repair => tr("Check Activity for the transcript to restore.").into(),
        Reason::Ownership(reason) => account_hold_action(&olo_armada_proto::AccountHold { reason, programs: vec![p.cli], repair: None }).into(),
    })
}

impl ArmadaApp {
    pub(super) fn account_mode_field(&self, cli: CliKind, width: f32, cx: &Cx<Self>) -> MenuField {
        let row = self.account_program(cli);
        let mode = row.and_then(|r| r.mode);
        let choices = match (cli, mode) {
            (_, None) => vec![],
            (CliKind::Antigravity, _) => vec![Mode::Direct, Mode::AccountPool],
            (_, Some(Mode::AccountPool)) => vec![Mode::TokenPool, Mode::AccountPool],
            _ => vec![Mode::TokenPool, Mode::Direct, Mode::AccountPool],
        };
        let selected = choices.iter().position(|&m| Some(m) == mode).unwrap_or(0);
        let mut options = choices.iter().map(|&m| SharedString::from(mode_name(m))).collect::<Vec<_>>();
        if choices.is_empty() {
            options.push(SharedString::from(if self.accounts.failed { "Unavailable" } else { "Checking…" }));
        }
        let enabled = row.is_some_and(|p| p.actions.iter().any(|a| matches!(a, Action::Mode)))
            && self.providers.iter().any(|c| c.cli == cli && c.cli_available) && !self.accounts.sending && mode.is_some();
        let visit = self.connect_generation;
        let mut field = MenuField::new("armada-program-signs-in-with", options, selected).enabled(enabled)
            .on_change(cx.msg_with(move |i: &usize| match choices.get(*i).copied() {
                Some(target) if target == Mode::AccountPool || mode == Some(Mode::AccountPool) =>
                    event(Event::Request(visit, Command::Mode { revision: REVISION, cli, target })),
                Some(target) => Msg::SetProviderPool(cli, target == Mode::TokenPool),
                None => event(Event::Refresh),
            }));
        let title = olo_kit::tr!("{} signs in with:", cli.display_name());
        field = if width >= 460. { field.label(title) } else { field.name(title) };
        field
    }

    pub(super) fn account_page(&self, cli: CliKind, programs: Element, width: f32, height: f32, cx: &mut Cx<Self>) -> Element {
        let row = self.account_program(cli);
        let enabled = |action: fn(&Action) -> bool| !self.accounts.sending && row.is_some_and(|p| p.actions.iter().any(action));
        let mut top = div().w_full().flex().flex_row().items_center().gap(px(m::SPACING)).flex_shrink_0();
        let field = self.account_mode_field(cli, width, cx);
        let add = row.is_some_and(|p| p.actions.iter().any(|a| matches!(a, Action::Add)));
        let add_width = olo_kit::widgets::button_width("Add Account…", false);
        let beside = field.natural_width() + add_width + m::SPACING <= width;
        let add_button = || Button::new("Add Account…").enabled(!self.accounts.sending && self.accounts.login.lock().unwrap().is_some()
            && !row.is_some_and(|p| matches!(p.phase, Phase::SigningIn))).on_click(cx.msg(event(Event::Add(cli))));
        top = top.child(field).child(div().flex_1().min_w_0());
        if add && beside { top = top.child(add_button()); }
        let short = height < 330.;
        let mut page = div().size_full().flex().flex_col().gap(px(if short { m::TIGHT } else { m::SPACING })).child(programs).child(top);
        let Some(row) = row else {
            let line = if self.accounts.failed { "Couldn’t load accounts." } else { "Checking accounts…" };
            return page.child(StringView::new(line)).child(button_row().child(Button::new("Refresh").enabled(!self.accounts.loading).on_click(cx.msg(event(Event::Refresh))))).into_element();
        };
        let visit = self.connect_generation;
        let selected = self.picked_account(row);
        let empty = matches!(row.reason, Some(Reason::NoAccount)) && row.accounts.is_empty() && height >= 530.;
        let status = if self.accounts.sending {
            tr("Checking change…").into()
        } else if !short && (matches!(row.phase, Phase::Ready) || row.fault || empty) {
            olo_kit::tr!("{} accounts", cli.display_name())
        } else {
            phase(row)
        };
        let mut progress = StringView::new(status).bold(true).height(m::LABEL_ROW);
        if short && row.fault { let p = theme::palette(); progress = progress.color(warning_ink_on(p.panel_background, &p)); }
        let mut heading = div().w_full().flex_shrink_0().flex().flex_row().gap(px(m::SPACING)).items_center().child(progress);
        let info = if empty { None } else { why(row) };
        if let Some(text) = info.as_ref().filter(|_| width >= 430. || short) {
            heading = heading.child(div().flex_1().min_w_0().child(StringView::new(text.clone()).small(true).beside(style::PLAIN_SIZE).height(m::LABEL_ROW).dim(true).cut_words(true)));
        } else if info.is_none() && !row.accounts.is_empty() {
            heading = heading.child(div().flex_1()).child(StringView::new(olo_kit::words::count(row.accounts.len() as u64, "1 account", "{n} accounts")).dim(true));
        }
        page = page.child(heading);
        if width < 430. && !short && let Some(text) = info { page = page.child(StringView::new(text).small(true).dim(true).cut_words(true)); }
        let room = width - 4. - olo_kit::widgets::SCROLL_BAR;
        if empty {
            let well = armada_empty_well("token-pool", "No accounts yet", "Add an account to sign in on this host.", height < 560.);
            page = page.child(div().w_full().flex_1().min_h_0().child(well));
        } else if !row.accounts.is_empty() {
            let status = if room >= 430. { 144. } else { 107. };
            let extra = if room >= 555. { 170. } else { 0. };
            let quota = if room >= 300. { 100. } else { 0. };
            let mut cols = vec![Column::new("Account", (room - status - extra - quota).max(72.)).no_sort(), Column::new("Status", status).no_sort()];
            if quota > 0. { cols.push(Column::new("Remaining", quota).no_sort().right()); }
            if extra > 0. { cols.push(Column::new("Quota", extra).no_sort()); }
            let list = ColumnListView::new(cx, "provider-accounts", &self.accounts.list, cols, row.accounts.len(),
                move |this: &Self, cell: &mut Cell, g: &mut Painter| {
                    let Some(a) = this.account_program(cli).and_then(|p| p.accounts.get(cell.row)) else { return };
                    let lowest = a.windows.iter().map(|w| w.remaining).min_by(f64::total_cmp);
                    match cell.column {
                        0 => cell.text(g, label(a).to_owned()),
                        1 => cell.text(g, eligibility(a)),
                        2 => {
                            let text = lowest.map_or_else(|| tr("Unknown").to_owned(), percentage);
                            if !cell.selected && lowest.is_some_and(|v| v <= 5.) {
                                let p = theme::palette();
                                cell.text_with(g, text, style::ui_font(FontWeight::NORMAL), warning_ink_on(p.document_background, &p));
                            } else { cell.text(g, text); }
                        }
                        _ => cell.text(g, reading(a)),
                    }
                }).on_select(cx.msg(event(Event::Select(cli)))).on_open(cx.msg(event(Event::Details(cli))));
            let list = if short { list.no_header() } else { list };
            let well = div().w_full().flex_1().min_h_0();
            // Leave the extra space outside the list when only one full row fits.
            let controls = 3. * m::CONTROL_HEIGHT + m::LABEL_ROW + 4. * m::TIGHT;
            page = if height < controls + olo_kit::widgets::list_height(2, m::LIST_ROW, false) {
                let one = olo_kit::widgets::list_height(1, m::LIST_ROW, false);
                page.child(well.flex().flex_col().justify_center().child(div().w_full().h(px(one)).child(list)))
            } else {
                page.child(well.child(list))
            };
        } else {
            page = page.child(div().flex_1().min_h_0());
        }
        if let Some(a) = selected.filter(|_| !short) {
            page = page.child(StringView::new(crate::account_dialog::summary(a)).small(true).dim(true).cut_words(true));
        }
        let mut footer = div().flex_shrink_0().w_full().flex().flex_row().gap(px(m::SPACING)).items_center();
        if add && !beside { footer = footer.child(add_button()); }
        let details = Button::new("Details…").on_click(cx.msg(event(Event::Details(cli))));
        let mut room = width - if add && !beside { add_width + m::SPACING } else { 0. };
        let mut actions = Vec::new();
        if enabled(|a| matches!(a, Action::StopNow)) {
            actions.push(("Stop Now…", Some(Command::StopNow { revision: REVISION, cli })));
        }
        if enabled(|a| matches!(a, Action::Retry)) {
            actions.push(("Retry", row.change_id.clone().filter(|id| !id.is_empty()).map(|operation| Command::Retry { revision: REVISION, cli, operation })));
        }
        if enabled(|a| matches!(a, Action::Change)) {
            actions.push(("Change Account…", selected.filter(|a| !a.active && !a.disabled && matches!(a.eligibility, Eligibility::Ready | Eligibility::Check))
                .map(|a| Command::Change { revision: REVISION, cli, account: a.id.clone() })));
        }
        for (name, _) in &actions { room -= olo_kit::widgets::button_width(name, false) + m::SPACING; }
        let detail_w = olo_kit::widgets::button_width("Details…", false);
        if room >= detail_w && !empty { footer = footer.child(details); }
        footer = footer.child(div().flex_1().min_w_0());
        for (name, command) in actions {
            let mut button = Button::new(name).enabled(command.is_some());
            if let Some(command) = command {
                button = button.on_click(cx.msg(event(Event::Request(visit, command))));
            }
            footer = footer.child(button);
        }
        if room >= detail_w + m::SPACING + olo_kit::widgets::button_width("Refresh", false) {
            footer = footer.child(Button::new("Refresh").on_click(cx.msg(event(Event::Refresh))));
        }
        page.child(footer).into_element()
    }
}

impl ArmadaApp {
    pub(super) fn select_account_program(&mut self, program: Option<CliKind>) {
        if self.accounts.selected.as_ref().is_some_and(|(cli, _)| Some(*cli) != program) {
            self.accounts.selected = None;
            self.accounts.list.state_mut().selected.clear();
        }
    }

    pub(super) fn accounts_loaded(&self) -> bool {
        self.accounts.loading || !self.accounts.programs.is_empty()
    }

    pub(super) fn accounts_pending(&self) -> &'static str {
        tr(if self.accounts.failed { "Unavailable" } else { "Checking…" })
    }

    pub(super) fn uses_account_page(&self, cli: CliKind) -> bool {
        cli != CliKind::Pi && self.account_capable()
            && !matches!(self.account_program(cli).and_then(|p| p.mode), Some(Mode::Direct | Mode::TokenPool))
    }
}
