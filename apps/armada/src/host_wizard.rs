//! Full zero-manual-steps **Set Up Olo Agent Armada Host** & **Deprovision Host**
//! wizards for Olo Agent Armada.
//!
//! Guides an operator through onboarding or cleanly undoing either a **Remote
//! Linux Host** (prerequisite: SSH key for a user with sudo access) or **This
//! Computer (local)** (prerequisite: local user with sudo access) with zero
//! manual commands.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use olo_kit::{
    Child, Cx, Element, IntoElement as _, ParentElement as _, ScrollHandle, SharedString, Styled as _, TimerId, View, WindowOptions, canvas, div, metrics as m, open_window, point, px, style, theme,
    widgets::{
        AlertFrame, BBox, Button, CheckBox, Light, MenuField, ScrollView, StatusBar, StringView, TextControl, TextField, TextFieldEvent, alert_title, button_row, divider_for, inline_error, light,
        separator,
    },
};
use olo_theme::{Rgba, ThemeMode};
use zeroize::Zeroizing;

use crate::host_dialog::group_title;
use crate::config::{AgentsSudo, HostEntry, LocalUserConfig, SshAuth};
use crate::host_setup::{
    AgentScreensDesktop, ContainersProbe, DeprovisionProbe, DeprovisionRequest, DeprovisionStep, DeprovisionSuccess, Fetcher, HostPoolProbe, HostProbe, KeptReason,
    LOGIN_MODE_AGENTS_ARE_YOU, LimitsDone, LimitsProbe, SetupFailure, SetupMode, SetupProgress, SetupRequest, SetupStep, SetupSuccess, SetupTarget, VaultWarning, execute_deprovision, execute_setup,
    find_local_armadad_binary, inspect_for_deprovision, inspect_host, plan_setup, plan_setup_for_release,
};
use crate::transport::HostKey;
use crate::transport::{default_host_label, parse_ssh_address};
use olo_kit::widgets::WARNING_AMBER;

pub type OnWizardComplete = Arc<dyn Fn(HostEntry, LocalUserConfig) + Send + Sync>;
pub type OnDeprovisionComplete = Arc<dyn Fn(String) + Send + Sync>;

const WIZARD_WIDTH: f32 = 660.0;
const SLATE_BAR_LIGHT: Rgba = [0x5E, 0x6E, 0x84, 0xFF];
const SLATE_BAR_DARK: Rgba = [0x8C, 0x9D, 0xB3, 0xFF];

/// Unified label column across EVERY box and section of the wizard so stacked
/// controls share one vertical axis to 0 px across all scales.
fn wizard_divider() -> f32 {
    divider_for(&["Target:", "Host Label:", "SSH Address:", "SSH Key:", "Key Reference:", "Key File:", "Daemon Mode:", "Handle:", "Email:", "Display Name:", "Sudo Password:"])
}

fn box_inner_width() -> f32 {
    WIZARD_WIDTH - 2.0 * m::WINDOW_INSET - 2.0 * m::BOX_INSET
}

fn checkbox_hint_indent() -> f32 {
    m::MARK_SIZE + m::MARK_GAP
}

/// What the daemon's mode does, under its menu (or the target, on this computer): its own
/// words, and in login mode one sentence more, plain, the same where the person reads it
/// again: there the agents are the person ([`LOGIN_MODE_AGENTS_ARE_YOU`]).
fn mode_said(mode: SetupMode, is_local: bool, div_x: f32) -> Element {
    let mut said = div().pl(px(div_x)).flex().flex_col().gap(px(m::TIGHT)).child(StringView::new(mode.description(is_local)).small(true).dim(true).wrap(true));
    if mode == SetupMode::LoginUser {
        said = said.child(StringView::new(LOGIN_MODE_AGENTS_ARE_YOU).small(true).dim(true).wrap(true));
    }
    said.into_element()
}

/// The colour of a bar that measures or waits, and means nothing else: neutral slate
/// (never a provider's, a status's or the selection's).
pub(crate) fn neutral_bar_color() -> olo_kit::Hsla {
    let p = theme::palette();
    style::c(if p.mode == ThemeMode::Dark { SLATE_BAR_DARK } else { SLATE_BAR_LIGHT })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TargetKind {
    Remote,
    Local,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum AuthKind {
    Auto,
    Agent,
    OpRef,
    KeyFile,
}

pub(crate) fn elevation_auth_labels() -> Vec<SharedString> {
    let labels = AuthKind::labels();
    vec![labels[AuthKind::Agent.index()].clone(), labels[AuthKind::OpRef.index()].clone()]
}

impl AuthKind {
    const ALL: [AuthKind; 4] = [AuthKind::Auto, AuthKind::Agent, AuthKind::OpRef, AuthKind::KeyFile];

    fn labels() -> Vec<SharedString> {
        vec![olo_kit::words::tr("Auto (SSH Agent or ~/.ssh)").into(), olo_kit::words::tr("SSH Agent (Olo Passwords / 1Password)").into(), olo_kit::words::tr("1Password / Olo Passwords (op://)").into(), olo_kit::words::tr("Private Key File").into()]
    }

    fn index(self) -> usize {
        Self::ALL.iter().position(|k| *k == self).unwrap_or(0)
    }
}

#[derive(Clone)]
enum Stage {
    Configure,
    Looking,
    Confirm { probe: Box<HostProbe>, steps: Vec<SetupStep> },
    Working { steps: Vec<SetupStep>, at: usize, done_count: usize, said: String, stopping: bool },
    Done { success: Box<SetupSuccess> },
    Failed { failure: SetupFailure },
}

#[derive(Clone)]
pub enum WizardMsg {
    SetTarget(usize),
    SetAuthKind(usize),
    /// A file panel for the key file, and the file chosen in it.
    ChooseKeyFile,
    KeyFileChosen(String),
    SetMode(usize),
    /// Take Back, ticked or not: the plan made again with its step or without.
    ToggleTakeBack(bool),
    /// Set Up's "Let ACCOUNT run containers", ticked or not ([`SetupRequest::containers`]).
    ToggleContainers(bool),
    Program(usize, bool),
    ToggleEditIdentity,
    FieldChanged,
    Inspect,
    InspectResult(u64, Result<(Box<HostProbe>, Vec<SetupStep>), SetupFailure>),
    StartSetup,
    Progress(u64, SetupProgress),
    SetupResult(u64, Result<Box<SetupSuccess>, SetupFailure>),
    StopAfterStep,
    Back,
    TryAgain,
    /// The host's key, never seen before, trusted: remembered, and the host looked at again.
    TrustHost(Box<HostKey>),
    Tick,
    Close,
}

pub struct HostSetupWizard {
    /// The listed host this sets up again ([`HostSetupWizard::open_for`]).
    host_id: Option<String>,
    /// Its SSH keys permission, kept ([`crate::config::HostEntry::ssh_keys`]).
    ssh_keys: bool,
    stage: Stage,
    turn: u64,
    target_kind: TargetKind,
    auth_kind: AuthKind,
    mode: SetupMode,
    /// The passwordless sudo an earlier Set Up gave the agents' account is taken back
    /// ([`SetupRequest::take_back_sudo`]): ticked by the person on the Confirm page, or by
    /// Take Back… where the host's notice or Manage Hosts opened this.
    take_back_sudo: bool,
    /// Kept by the person, for this host ([`HostEntry::agents_sudo_kept`]), carried.
    sudo_kept: bool,
    /// Set Up lets the account run containers ([`SetupRequest::containers`]): ticked as it
    /// comes, unless the person unticked it for this host before.
    containers: bool,
    editing_identity: bool,
    programs: [bool; 4],

    label: Child<TextField>,
    address: Child<TextField>,
    op_ref: Child<TextField>,
    key_file: Child<TextField>,
    handle: Child<TextField>,
    email: Child<TextField>,
    display_name: Child<TextField>,
    sudo_pw: Child<TextField>,

    form_error: Option<String>,
    last_request: Option<SetupRequest>,
    last_confirm: Option<(Box<HostProbe>, Vec<SetupStep>)>,
    confirm_scroll: ScrollHandle,
    stop_flag: Arc<AtomicBool>,
    phase: f32,
    tick: Option<TimerId>,
    on_complete: OnWizardComplete,
    /// The main window can't read its settings and saves nothing (found-7): the host set up
    /// is kept until it quits, which Done says.
    held: bool,
    /// Preview-only app release override (`--open setup-confirm*`), `None` in normal runs.
    preview_app_release: Option<String>,
}

impl HostSetupWizard {
    pub fn open(user: LocalUserConfig, default_local: bool, held: bool, on_complete: OnWizardComplete) {
        // (Fixed: it follows what it shows down as well as up. One the person can size is
        // never made shorter, and a short page stood in the tall one's window.)
        let opts = WindowOptions { fixed: true, ..WindowOptions::new("Set Up Olo Agent Armada Host", WIZARD_WIDTH, 120.0).dialog().child() };
        open_window(opts, move |cx| Self { held, ..Self::new(user, default_local, on_complete, cx) });
    }

    /// Opens the Confirm page for layout lint and pictures (`--open setup-confirm`,
    /// `--open setup-confirm-older`), planned through the real [`plan_setup_for_release`] against
    /// a synthetic host. When `older_daemon` is false, the host's host helper, Token Pool
    /// (`v2026.12.07`), and Agent Screens (`v2026.12.07`, pre-isolation) are behind `v2026.12.10.3`
    /// so all three steps are planned. When `older_daemon` is true, the host runs `v2026.12.11`
    /// while this preview app stands in for `v2026.12.10.3`, skipping helper/pool/Agent Screens
    /// downgrades and showing the older-daemon warning above the plan. Touches no real host.
    pub fn open_confirm_preview(user: LocalUserConfig, older_daemon: bool, held: bool, on_complete: OnWizardComplete) {
        let opts = WindowOptions { fixed: true, ..WindowOptions::new("Set Up Olo Agent Armada Host", WIZARD_WIDTH, 120.0).dialog().child() };
        open_window(opts, move |cx| {
            let mut this = Self::new(user.clone(), false, on_complete, cx);
            this.held = held;
            this.preview_app_release = Some("v2026.12.10.3".into());
            this.mode = SetupMode::LoginUser;
            this.label.update(cx, |f, cx| f.set_text("dev-box", cx));
            this.address.update(cx, |f, cx| f.set_text("dana@dev-box.example", cx));
            let probe = if older_daemon {
                HostProbe {
                    is_local: false,
                    os: "Linux".into(),
                    arch: "x86_64".into(),
                    distro: "Fedora Linux 44".into(),
                    has_systemd: true,
                    login_user: "dana".into(),
                    login_home: "/home/dana".into(),
                    login_uid: 1000,
                    is_root: false,
                    has_sudo: true,
                    passwordless_sudo: true,
                    detected_server_ip: Some("203.0.113.7".into()),
                    fetcher: Some(Fetcher::Curl),
                    armadad_installed_path: Some("/usr/local/bin/olo-armadad".into()),
                    armadad_sha256: Some("aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa".into()),
                    running_sha256: Some("aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa".into()),
                    running_release: Some("v2026.12.11".into()),
                    pkg_manager: Some("dnf".into()),
                    account_secrets: Vec::new(),
                    account_keys_unnamed: 0,
                    account_ssh_unlooked: 0,
                    account_temp: None,
                    temp_clean_days: Some(30),
                    screen_libs: true,
                    brush_installed: true,
                    dedicated_shell: Some("/usr/local/bin/brush".into()),
                    oa_installed: true,
                    dedicated_user_exists: false,
                    dedicated_key_authorized: false,
                    dedicated_keys_unread: false,
                    dedicated_linger: true,
                    quic_wrapper_ready: true,
                    linger_enabled: true,
                    service_active: true,
                    service_enabled: true,
                    service_unbounded: true,
                    service_start_limited: true,
                    daemon_healthy: true,
                    rex_detected: false,
                    program_account: String::new(),
                    verified_programs: Vec::new(),
                    installed_clis: vec!["claude".into(), "codex".into(), "agy".into(), "pi".into()],
                    authenticated_pubkey: None,
                    local_binary_path: find_local_armadad_binary("x86_64").or_else(|| std::env::current_exe().ok()),
                    existing_receipt: None,
                    agents_sudo: AgentsSudo::None,
                    containers: ContainersProbe { lacks: Vec::new(), subids: true, socket: Some(true) },
                    agent_screens_desktop: AgentScreensDesktop::Installed {
                        isolates: true,
                        tag: Some("v2026.12.11".into()),
                        version: Some("2026.12.11-cccccccc".into()),
                        repo: Some("benmyles/olo".into()),
                    },
                    carried_helper_present: false,
                    any_helper_present: true,
                    helper_release: Some("v2026.12.11".into()),
                    host_pool: HostPoolProbe {
                        installed: true,
                        current: false,
                        link: Some("olo-pool-host-newer".into()),
                        release: Some("v2026.12.11".into()),
                    },
                    limits: LimitsProbe::default(),
                }
            } else {
                HostProbe {
                    is_local: false,
                    os: "Linux".into(),
                    arch: "x86_64".into(),
                    distro: "Fedora Linux 44".into(),
                    has_systemd: true,
                    login_user: "dana".into(),
                    login_home: "/home/dana".into(),
                    login_uid: 1000,
                    is_root: false,
                    has_sudo: true,
                    passwordless_sudo: true,
                    detected_server_ip: Some("203.0.113.7".into()),
                    fetcher: Some(Fetcher::Curl),
                    armadad_installed_path: Some("/usr/local/bin/olo-armadad".into()),
                    armadad_sha256: Some("aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa".into()),
                    running_sha256: Some("aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa".into()),
                    running_release: Some("v2026.12.10.3".into()),
                    pkg_manager: Some("dnf".into()),
                    account_secrets: Vec::new(),
                    account_keys_unnamed: 0,
                    account_ssh_unlooked: 0,
                    account_temp: None,
                    temp_clean_days: Some(30),
                    screen_libs: true,
                    brush_installed: true,
                    dedicated_shell: Some("/usr/local/bin/brush".into()),
                    oa_installed: true,
                    dedicated_user_exists: false,
                    dedicated_key_authorized: false,
                    dedicated_keys_unread: false,
                    dedicated_linger: true,
                    quic_wrapper_ready: true,
                    linger_enabled: true,
                    service_active: true,
                    service_enabled: true,
                    service_unbounded: true,
                    service_start_limited: true,
                    daemon_healthy: true,
                    rex_detected: false,
                    program_account: "dana".into(),
                    verified_programs: vec!["claude".into()],
                    installed_clis: vec!["claude".into()],
                    authenticated_pubkey: None,
                    local_binary_path: None,
                    existing_receipt: None,
                    agents_sudo: AgentsSudo::None,
                    containers: ContainersProbe { lacks: Vec::new(), subids: true, socket: Some(true) },
                    agent_screens_desktop: AgentScreensDesktop::Installed {
                        isolates: false,
                        tag: None,
                        version: Some("2026.12.07-9951366e".into()),
                        repo: None,
                    },
                    carried_helper_present: false,
                    any_helper_present: true,
                    helper_release: Some("v2026.12.07".into()),
                    host_pool: HostPoolProbe {
                        installed: true,
                        current: false,
                        link: Some("olo-pool-host-legacy".into()),
                        release: Some("v2026.12.07".into()),
                    },
                    limits: LimitsProbe::default(),
                }
            };
            let req = SetupRequest {
                host_id: None,
                label: "dev-box".into(),
                target: SetupTarget::Remote { address: "dana@dev-box.example".into(), auth: SshAuth::Auto },
                mode: SetupMode::LoginUser,
                user,
                ssh_keys: crate::config::NEW_HOSTS_SSH_KEYS,
                take_back_sudo: false,
                sudo_kept: false,
                containers: true,
            };
            let steps = plan_setup_for_release(&probe, &req, Some("v2026.12.10.3"), Some("2026.12.10-bbbbbbbb"), None, true).unwrap_or_default();
            this.last_request = Some(req);
            this.last_confirm = Some((Box::new(probe.clone()), steps.clone()));
            this.stage = Stage::Confirm { probe: Box::new(probe), steps };
            this
        });
    }

    /// The wizard for a host already listed: to bring it up to date (a newer daemon,
    /// what a newer Armada asks of a host), to mend it, or to set it up anew. What is
    /// known of it is filled in, and it goes straight to looking at the host: set-up
    /// does only what the host lacks, so running it again is safe.
    pub fn open_for(host: HostEntry, user: LocalUserConfig, held: bool, on_complete: OnWizardComplete) {
        Self::open_for_host(host, user, false, held, on_complete);
    }

    /// [`Self::open_for`], with Take Back ticked: the host's notice's and Manage Hosts'
    /// Take Back…. The person still sees the plan, and its step, before anything is run.
    pub fn open_to_take_back(host: HostEntry, user: LocalUserConfig, held: bool, on_complete: OnWizardComplete) {
        Self::open_for_host(host, user, true, held, on_complete);
    }

    fn open_for_host(host: HostEntry, user: LocalUserConfig, take_back_sudo: bool, held: bool, on_complete: OnWizardComplete) {
        // (Fixed: it follows what it shows down as well as up. One the person can size is
        // never made shorter, and a short page stood in the tall one's window.)
        let opts = WindowOptions { fixed: true, ..WindowOptions::new("Set Up Olo Agent Armada Host", WIZARD_WIDTH, 120.0).dialog().child() };
        open_window(opts, move |cx| {
            let mut this = Self::new(user, host.is_local(), on_complete, cx);
            this.host_id = Some(host.id.clone());
            this.held = held;
            this.ssh_keys = host.ssh_keys;
            this.sudo_kept = host.agents_sudo_kept;
            this.take_back_sudo = take_back_sudo;
            this.containers = !host.containers_declined;
            this.label.update(cx, |f, cx| f.set_text(host.label.clone(), cx));
            if !host.is_local() {
                // (Signed in to as the account that set it up, which has sudo; the daemon's
                // own account where that wasn't kept.)
                let admin = host.admin_address.clone().unwrap_or_else(|| host.address.clone());
                this.address.update(cx, |f, cx| f.set_text(admin, cx));
                this.mode = if host.setup_mode.as_deref() == Some("login_user") { SetupMode::LoginUser } else { SetupMode::DedicatedUser };
                match host.effective_ssh_auth() {
                    SshAuth::Auto => this.auth_kind = AuthKind::Auto,
                    SshAuth::Agent { .. } => this.auth_kind = AuthKind::Agent,
                    SshAuth::OpRef { reference } => {
                        this.auth_kind = AuthKind::OpRef;
                        this.op_ref.update(cx, |f, cx| f.set_text(reference, cx));
                    }
                    SshAuth::KeyFile { path } => {
                        this.auth_kind = AuthKind::KeyFile;
                        this.key_file.update(cx, |f, cx| f.set_text(path, cx));
                    }
                }
            }
            if !this.editing_identity {
                this.begin_inspect(cx);
            }
            this
        });
    }

    fn new(user: LocalUserConfig, default_local: bool, on_complete: OnWizardComplete, cx: &mut Cx<Self>) -> Self {
        let target_kind = if default_local { TargetKind::Local } else { TargetKind::Remote };
        let mode = if default_local { SetupMode::LoginUser } else { SetupMode::DedicatedUser };
        let editing_identity = user.handle.trim().is_empty();
        let label = cx.new_view(|_| TextField::new().name("Host Label").hint("Optional — defaults to hostname"));
        let address = cx.new_view(|_| TextField::new().name("SSH Address").hint("user@host or user@host:2222"));
        let op_ref = cx.new_view(|_| TextField::new().name("Key Reference").hint("op://VAULT/ITEM/private key"));
        let key_file = cx.new_view(|_| TextField::new().name("Key File").hint("~/.ssh/id_ed25519").with_text("~/.ssh/id_ed25519"));
        let handle = cx.new_view(|_| TextField::new().name("Handle").hint("What agents and others on the host know you by").with_text(user.handle));
        let email = cx.new_view(|_| TextField::new().name("Email").hint("you@example.com").with_text(user.email));
        let display_name = cx.new_view(|_| TextField::new().name("Display Name").hint("Your name").with_text(user.display_name));
        let sudo_pw = cx.new_view(|_| TextField::new().name("Sudo Password").hint("Enter sudo password").password(true));

        for field in [&label, &address, &op_ref, &key_file, &handle, &email, &display_name] {
            cx.subscribe(field, |this, ev: &TextFieldEvent, cx| match ev {
                TextFieldEvent::Changed | TextFieldEvent::Typed(_) => this.message(WizardMsg::FieldChanged, cx),
                TextFieldEvent::Entered => {
                    if matches!(this.stage, Stage::Configure) && this.build_request(cx).is_ok() {
                        this.message(WizardMsg::Inspect, cx);
                    }
                }
            });
        }
        cx.subscribe(&sudo_pw, |this, ev: &TextFieldEvent, cx| match ev {
            TextFieldEvent::Changed | TextFieldEvent::Typed(_) => this.message(WizardMsg::FieldChanged, cx),
            TextFieldEvent::Entered => {
                if matches!(this.stage, Stage::Confirm { .. }) {
                    this.message(WizardMsg::StartSetup, cx);
                }
            }
        });

        if default_local {
            label.focus(cx);
        } else {
            address.focus(cx);
        }

        Self {
            host_id: None,
            // (A host made now: off till the person turns it on in Edit Host.)
            ssh_keys: crate::config::NEW_HOSTS_SSH_KEYS,
            stage: Stage::Configure,
            turn: 0,
            target_kind,
            auth_kind: AuthKind::Auto,
            mode,
            take_back_sudo: false,
            sudo_kept: false,
            containers: true,
            editing_identity,
            label,
            address,
            op_ref,
            key_file,
            handle,
            email,
            display_name,
            sudo_pw,
            form_error: None,
            last_request: None,
            programs: [false; 4],
            last_confirm: None,
            confirm_scroll: ScrollHandle::new(),
            stop_flag: Arc::new(AtomicBool::new(false)),
            phase: 0.0,
            tick: None,
            on_complete,
            held: false,
            preview_app_release: None,
        }
    }

    fn set_busy_timer(&mut self, active: bool, cx: &mut Cx<Self>) {
        match (active, self.tick) {
            (true, None) => {
                self.phase = 0.0;
                // 30 fps smooth barber-pole motion while actively waiting; cancelled immediately on stage change.
                self.tick = Some(cx.every(Duration::from_millis(33), || WizardMsg::Tick));
            }
            (false, Some(id)) => {
                cx.cancel(id);
                self.tick = None;
            }
            _ => {}
        }
    }

    fn build_request(&mut self, cx: &mut Cx<Self>) -> Result<SetupRequest, String> {
        let label = self.label.read(cx).text().trim().to_owned();
        let handle = self.handle.read(cx).text().trim().to_owned();
        let email = self.email.read(cx).text().trim().to_owned();
        let display_name = self.display_name.read(cx).text().trim().to_owned();
        if handle.is_empty() {
            return Err(olo_kit::words::tr("Enter your handle so the host can identify your operator session.").into());
        }
        let user = LocalUserConfig { handle: handle.clone(), email, display_name: if display_name.is_empty() { handle } else { display_name } };

        let (target, mode) = match self.target_kind {
            TargetKind::Local => (SetupTarget::Local, SetupMode::LoginUser),
            TargetKind::Remote => {
                let addr = self.address.read(cx).text().trim().to_owned();
                if addr.is_empty() {
                    return Err(olo_kit::words::tr("Enter an SSH address for a user with sudo access (e.g. admin@build-server).").into());
                }
                let (_, host, _) = parse_ssh_address(&addr);
                if host.is_empty() {
                    return Err(olo_kit::words::tr("SSH address must include a host name or IP address (e.g. user@host).").into());
                }
                let auth = match self.auth_kind {
                    AuthKind::Auto => SshAuth::Auto,
                    AuthKind::Agent => SshAuth::Agent { key_fingerprint: None },
                    AuthKind::OpRef => {
                        let r = self.op_ref.read(cx).text().trim().to_owned();
                        if !r.starts_with("op://") {
                            return Err(olo_kit::words::tr("Enter an op://VAULT/ITEM/private key reference.").into());
                        }
                        SshAuth::OpRef { reference: r }
                    }
                    AuthKind::KeyFile => {
                        let p = self.key_file.read(cx).text().trim().to_owned();
                        if p.is_empty() {
                            return Err(olo_kit::words::tr("Enter the path to your SSH private key file (e.g. ~/.ssh/id_ed25519).").into());
                        }
                        SshAuth::KeyFile { path: p }
                    }
                };
                (SetupTarget::Remote { address: addr, auth }, self.mode)
            }
        };

        let resolved_label = if label.is_empty() {
            match &target {
                SetupTarget::Local => crate::config::THIS_COMPUTER.into(),
                SetupTarget::Remote { address, .. } => default_host_label(address),
            }
        } else {
            label
        };

        Ok(SetupRequest { host_id: self.host_id.clone(), label: resolved_label, target, mode, take_back_sudo: self.take_back_sudo, sudo_kept: self.sudo_kept, containers: self.containers, user, ssh_keys: self.ssh_keys })
    }

    fn begin_inspect(&mut self, cx: &mut Cx<Self>) {
        let req = match self.build_request(cx) {
            Ok(r) => r,
            Err(e) => {
                self.form_error = Some(e);
                cx.invalidate();
                return;
            }
        };
        self.form_error = None;
        self.turn += 1;
        let turn = self.turn;
        self.last_request = Some(req.clone());
        self.stage = Stage::Looking;
        self.set_busy_timer(true, cx);
        cx.invalidate();

        let messenger = cx.messenger();
        let _ = std::thread::Builder::new().name("armada-host-inspect".into()).spawn(move || {
            let res = inspect_host(&req, None).map(|(probe, steps)| (Box::new(probe), steps));
            messenger.send(WizardMsg::InspectResult(turn, res));
        });
    }

    fn begin_execute(&mut self, cx: &mut Cx<Self>) {
        let (probe, steps) = match &self.stage {
            Stage::Confirm { probe, steps } => ((**probe).clone(), steps.clone()),
            _ => return,
        };
        let Some(req) = self.last_request.clone() else { return };

        let needs_pw = probe.needs_sudo_password(&steps);
        let sudo_pw = if needs_pw {
            let raw = self.sudo_pw.read(cx).text().to_owned();
            if raw.is_empty() {
                self.form_error = Some(olo_kit::words::tr("Enter your sudo password to continue.").into());
                cx.invalidate();
                return;
            }
            self.sudo_pw.update(cx, |f, cx| f.set_text("", cx));
            Some(Zeroizing::new(raw))
        } else {
            None
        };

        self.form_error = None;
        self.last_confirm = Some((Box::new(probe.clone()), steps.clone()));
        self.turn += 1;
        let turn = self.turn;
        let stop_flag = Arc::new(AtomicBool::new(false));
        self.stop_flag = stop_flag.clone();
        self.stage =
            Stage::Working { steps: steps.clone(), at: 0, done_count: 0, said: if steps.is_empty() { olo_kit::words::tr("Verifying live connection…").into() } else { olo_kit::words::tr("Connecting…").into() }, stopping: false };
        self.set_busy_timer(steps.is_empty(), cx);
        cx.invalidate();

        let messenger = cx.messenger();
        let _ = std::thread::Builder::new().name("armada-host-setup".into()).spawn(move || {
            let m_prog = messenger.clone();
            let res = execute_setup(&req, &probe, &steps, None, sudo_pw, stop_flag, move |p| {
                m_prog.send(WizardMsg::Progress(turn, p));
            });
            messenger.send(WizardMsg::SetupResult(turn, res.map(Box::new)));
        });
    }

    fn target_name(&self) -> crate::HostName {
        let Some(r) = &self.last_request else { return crate::HostName::Unknown };
        if r.target.is_local() && (r.label.trim().is_empty() || r.label == crate::config::THIS_COMPUTER) {
            crate::HostName::Here
        } else if r.label.trim().is_empty() {
            crate::HostName::Named(r.target.display_host())
        } else {
            crate::HostName::Named(r.label.clone())
        }
    }

    fn target_display_host(&self) -> String {
        self.last_request.as_ref().map(|r| r.target.display_host()).unwrap_or_else(|| olo_kit::words::tr("host").into())
    }

    fn render_configure(&mut self, cx: &mut Cx<Self>) -> Element {
        let div_x = divider_for(&["Target:", "Host Label:", "SSH Address:", "SSH Key:", "Key Reference:", "Key File:", "Run as:", "Handle:", "Email:", "Display Name:"]);
        let control_w = f32::from(cx.viewport_size().width) - 2.0 * m::WINDOW_INSET;
        let ready = self.build_request(cx).is_ok();

        let target_menu = MenuField::new("wizard-target", vec![olo_kit::words::tr("Remote Linux Host (SSH)").into(), olo_kit::words::tr("This Computer (local)").into()], usize::from(self.target_kind == TargetKind::Local))
            .label("Target:")
            .divider(div_x)
            .width(control_w)
            .on_change(cx.msg_with(|i: &usize| WizardMsg::SetTarget(*i)));

        let mut host_box = div().w_full().flex().flex_col().gap(px(m::STACK)).child(group_title("Host")).child(target_menu).child(TextControl::new(cx, &self.label).label("Host Label:").divider(div_x));

        if self.target_kind == TargetKind::Remote {
            let auth_menu = MenuField::new("wizard-auth", AuthKind::labels(), self.auth_kind.index())
                .label("SSH Key:")
                .divider(div_x)
                .width(control_w)
                .on_change(cx.msg_with(|i: &usize| WizardMsg::SetAuthKind(*i)));

            let mode_menu = MenuField::new("wizard-mode", vec![SetupMode::DedicatedUser.label().into(), SetupMode::LoginUser.label().into()], usize::from(self.mode == SetupMode::LoginUser))
                .label("Run as:")
                .divider(div_x)
                .width(control_w)
                .on_change(cx.msg_with(|i: &usize| WizardMsg::SetMode(*i)));

            host_box = host_box
                .child(TextControl::new(cx, &self.address).label("SSH Address:").divider(div_x))
                .child(div().pl(px(div_x)).child(StringView::new("Use an account with administrator access.").small(true).dim(true).wrap(true)))
                .child(auth_menu);

            if self.auth_kind == AuthKind::OpRef {
                host_box = host_box.child(TextControl::new(cx, &self.op_ref).label("Key Reference:").divider(div_x));
            } else if self.auth_kind == AuthKind::KeyFile {
                host_box = host_box.child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(m::SPACING))
                        .w_full()
                        .child(div().flex_1().min_w_0().child(TextControl::new(cx, &self.key_file).label("Key File:").divider(div_x)))
                        .child(Button::new("Choose…").on_click(cx.msg(WizardMsg::ChooseKeyFile))),
                );
            }

            host_box = host_box.child(div().pt(px(m::SPACING)).child(group_title("Agent account")))
                .child(mode_menu).child(mode_said(self.mode, false, div_x));

        } else {
            host_box = host_box.child(div().pt(px(m::SPACING)).child(group_title("Agent account")))
                .child(mode_said(SetupMode::LoginUser, true, 0.0));
        }

        let id_el: Element = if self.editing_identity {
            div().w_full().flex().flex_col().gap(px(m::STACK)).child(group_title("Operator Identity"))
                .child(TextControl::new(cx, &self.handle).label("Handle:").divider(div_x))
                .child(TextControl::new(cx, &self.email).label("Email:").divider(div_x))
                .child(TextControl::new(cx, &self.display_name).label("Display Name:").divider(div_x))
                .into_element()
        } else {
            let h = self.handle.read(cx).text().trim().to_owned();
            let e = self.email.read(cx).text().trim().to_owned();
            let summary = if e.is_empty() { olo_kit::tr!("Operator: {}", h) } else { olo_kit::tr!("Operator: {} ({})", h, e) };
            div()
                .w_full()
                .flex()
                .flex_row()
                .items_center()
                .justify_between()
                .gap(px(m::SPACING))
                .child(div().flex_1().min_w_0().child(StringView::new(summary).cut(true).height(m::CONTROL_HEIGHT)))
                .child(Button::new("Change Identity…").small().on_click(cx.msg(WizardMsg::ToggleEditIdentity)))
                .into_element()
        };

        let mut col = div()
            .w_full()
            .flex()
            .flex_col()
            .gap(px(m::SPACING))
            .p(px(m::WINDOW_INSET))
            .child(host_box)
            .child(id_el);

        if let Some(err) = &self.form_error {
            col = col.child(inline_error(err.clone()));
        }

        let buttons = div().w_full().pt(px(m::TIGHT)).flex().flex_row().gap(px(m::SPACING)).items_center()
            .child(div().flex_1().min_w_0().child(StringView::new("Review the steps before making changes.").dim(true).small(true).wrap(true)))
            .child(Button::new("Cancel").on_click(cx.msg(WizardMsg::Close)))
            .child(Button::new("Inspect Host…").id("wizard-inspect").enabled(ready).default(ready).on_click(cx.msg(WizardMsg::Inspect)));

        col.child(buttons).into_element()
    }

    fn render_looking(&self, cx: &mut Cx<Self>) -> Element {
        let label = self.target_name();
        let host = self.target_display_host();
        div()
            .w_full()
            .flex()
            .flex_col()
            .gap(px(m::SPACING))
            .p(px(m::WINDOW_INSET))
            .child(StringView::new(looking_at(label.in_sentence())).bold(true).size(style::PLAIN_SIZE + 2.0).wrap(true))
            .child(StatusBar::busy(self.phase).color(neutral_bar_color()).label("Checking Linux, systemd, sudo, Olo\u{00a0}Rex, and existing binaries"))
            .child(StringView::new(nothing_changed(self.last_request.as_ref().is_some_and(|r| r.target.is_local()), &host)).small(true).dim(true).cut(true).height(m::LABEL_ROW))
            .child(button_row().pt(px(m::TIGHT)).child(Button::new("Cancel").on_click(cx.msg(WizardMsg::Back))))
            .into_element()
    }

    fn render_confirm(&self, probe: &HostProbe, steps: &[SetupStep], cx: &mut Cx<Self>) -> Element {
        let label = self.target_name();
        let host = self.target_display_host();
        let needs_pw = probe.needs_sudo_password(steps);
        let pw_empty = self.sudo_pw.read(cx).text().is_empty();
        let div_x = wizard_divider();

        let mut col = div()
            .w_full()
            .flex()
            .flex_col()
            .gap(px(m::SPACING))
            .p(px(m::WINDOW_INSET))
            .child(
                StringView::new(match (label.in_sentence(), steps.is_empty()) {
                    (Some(name), true) => olo_kit::tr!("{} Is Already Set Up", name),
                    (Some(name), false) => olo_kit::tr!("Set Up {}", name),
                    (None, true) => olo_kit::tr!("This Computer Is Already Set Up").to_owned(),
                    (None, false) => olo_kit::tr!("Set Up This Computer").to_owned(),
                })
                .bold(true)
                .size(style::PLAIN_SIZE + 2.0)
                .wrap(true),
            )
            .child(StringView::new(probe.summary_line(Some(&host))).small(true).dim(true).wrap(true))
            // (Said once, where a host is set up: what an agent there can do, and what of the
            // account it can use.)
            .child(StringView::new(probe.no_sandbox_line(self.last_request.as_ref().map_or(SetupMode::DedicatedUser, |r| r.mode))).small(true).wrap(true));
        // (Where ~/tmp couldn't be looked in, no step cleans it: said, not left out unseen.)
        if let Some(line) = probe.account_temp.as_ref().and_then(|t| t.unread_line(self.last_request.as_ref().map_or(SetupMode::DedicatedUser, |r| r.mode))) {
            col = col.child(StringView::new(line).small(true).wrap(true));
        }
        // (Where Set Up can't raise the host's limits on open files and file watches, no sudo
        // here: said, not left out unseen.)
        if let Some(line) = probe.limits_unraised_line() {
            col = col.child(StringView::new(line).small(true).wrap(true));
        }
        // (Set Up from an older app onto a host already running a newer Olo daemon release:
        // warn plainly in words before replacing the daemon with an older build.)
        let app_release = self.preview_app_release.clone().or_else(crate::update_bar::current_app_release);
        if let Some(warn) = probe.older_daemon_warning(steps, app_release.as_deref()) {
            let p = theme::palette();
            col = col.child(StringView::new(warn).small(true).bold(true).color(crate::warning_ink_on(p.panel_background, &p)).wrap(true));
        }
        // (The passwordless sudo an earlier Set Up gave the agents' account, which Set Up
        // gives no more: said, in warning ink, with its Take Back; one written by hand named
        // and left.)
        if let Some(said) = probe.agents_sudo.said() {
            let p = theme::palette();
            col = col.child(StringView::new(said).small(true).color(crate::warning_ink_on(p.panel_background, &p)).wrap(true));
            if probe.agents_sudo.set_ups() {
                col = col.child(
                    CheckBox::new("Take back olo-agent-armada\u{2019}s passwordless sudo", self.take_back_sudo)
                        .id("wizard-take-back-sudo")
                        .on_toggle(cx.msg_with(|on: &bool| WizardMsg::ToggleTakeBack(*on))),
                );
            }
        }
        // (What the account's agents need to run containers, where something of it is
        // missing: ticked as it comes, its step in the plan below naming each thing it does;
        // unticked, none of it is done, and the host remembers that. Where podman is to be
        // installed and the host has no package manager Set Up knows, said instead.)
        if !probe.containers.ready() {
            if probe.pkg_manager.is_none() && !probe.containers.lacks.is_empty() {
                col = col.child(StringView::new("Agents here can\u{2019}t run containers: this host lacks some of what podman needs, and Set Up knows no package manager on this host to install it with.").small(true).wrap(true));
            } else {
                col = col.child(CheckBox::new("Let agents here run containers (podman)", self.containers).id("wizard-containers").on_toggle(cx.msg_with(|on: &bool| WizardMsg::ToggleContainers(*on))));
            }
        }

        let mut choices = div().flex().flex_row().gap(px(m::SPACING)).w_full();
        for (index, cli) in olo_armada_proto::programs::ALL.into_iter().enumerate() {
            let label = cli.display_name();
            let item = if probe.has_program(self.mode, cli) {
                div().flex().flex_col().child(StringView::new(label).height(m::CONTROL_HEIGHT)).child(StringView::new("Already installed").dim(true).small(true).wrap(true))
            } else {
                let allowed = if self.mode == SetupMode::DedicatedUser { probe.has_sudo || probe.is_root } else { !probe.is_root };
                div().child(CheckBox::new(label, self.programs[index]).height(m::CONTROL_HEIGHT).enabled(allowed).on_toggle(cx.msg_with(move |on: &bool| WizardMsg::Program(index, *on))))
            };
            choices = choices.child(item.flex_1().min_w_0());
        }
        col = col
            .child(StringView::new("Agent Programs").bold(true))
            .child(choices)
            .child(StringView::new("After setup, Armada checks the agents account and adds Olo’s skills to each selected program.").small(true).dim(true).wrap(true));
        if steps.is_empty() {
            col = col.child(
                StringView::new("olo-armadad and the “oa” command are already installed, active, and healthy on this host. No changes are needed — save the connection to start using it now.")
                    .wrap(true),
            );
        } else {
            let p = theme::palette();
            let number_w = f32::from(style::text_width(format!("{}.", steps.len()), style::PLAIN_SIZE, style::ui_font(olo_kit::FontWeight::NORMAL))).ceil() + m::TIGHT;
            let mut list = div().flex().flex_col().w_full().p(px(10.0));
            for (idx, step) in steps.iter().enumerate() {
                if idx == 0 || steps[idx - 1].needs_root != step.needs_root {
                    let (who, how) = if step.needs_root && probe.is_root {
                        (olo_kit::words::tr("As root").to_owned(), root_sign_in(probe.is_local, &host))
                    } else if step.needs_root && probe.passwordless_sudo {
                        (olo_kit::words::tr("As root, with sudo").to_owned(), sudo_sign_in(probe.is_local, &host, &probe.login_user))
                    } else if step.needs_root {
                        (olo_kit::words::tr("As root, with sudo").to_owned(), olo_kit::tr!("Runs with sudo as {} using the password entered below.", probe.login_user))
                    } else {
                        (olo_kit::tr!("As {}", probe.login_user), olo_kit::words::tr("Runs as your user account without root privileges.").to_owned())
                    };
                    list = list
                        .children((idx > 0).then(|| div().h(px(m::SECTION)).flex_shrink_0()))
                        .child(StringView::new(who).bold(true).height(m::LABEL_ROW))
                        .child(div().h(px(2.0)).flex_shrink_0())
                        .child(separator())
                        .child(div().h(px(4.0)).flex_shrink_0())
                        .child(StringView::new(how).small(true).dim(true).wrap(true))
                        .child(div().h(px(m::TIGHT)).flex_shrink_0());
                } else {
                    list = list.child(div().h(px(m::TIGHT + 2.0)).flex_shrink_0());
                }

                let step_body = div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(px(2.0))
                    .child(StringView::new(step.title.clone()).bold(true).wrap(true))
                    .child(StringView::new(step.detail.clone()).small(true).dim(true).wrap(true))
                    .child(sunken_mono_well(&step.preview_cmd, idx, false));

                list = list.child(
                    div()
                        .w_full()
                        .flex()
                        .flex_row()
                        .items_start()
                        // `.wrap(true)` matches the title's top baseline exactly (no 4pt vertical centering drift).
                        .child(div().w(px(number_w)).flex_shrink_0().child(StringView::new(format!("{}.", idx + 1)).wrap(true)))
                        .child(step_body),
                );
            }
            // Size Confirm well cleanly to content for short plans (zero dead space) and cap in a ScrollView for tall plans so Sudo Authentication + buttons always fit 1280×800.
            let sections = steps.iter().enumerate().filter(|(i, s)| *i == 0 || steps[i - 1].needs_root != s.needs_root).count();
            let cmd_lines: usize = steps.iter().map(|s| s.preview_cmd.lines().count()).sum();
            let cap_h = if needs_pw { 210.0 } else { 310.0 };
            let est_h = estimate_steps_height(sections, steps.len(), cmd_lines);
            if est_h <= cap_h - 16.0 {
                col = col.child(sunken_panel_box("wizard-confirm-panel", list.into_element()));
            } else {
                col = col.child(div().w_full().h(px(cap_h)).child(ScrollView::new(&self.confirm_scroll).border(true).background(p.panel_background).child(list)));
            }
        }

        if needs_pw {
            // Consistent m::SECTION gap and ruled heading matching "As root, with sudo" above.
            let sudo_sec = div()
                .w_full()
                .flex()
                .flex_col()
                .pt(px(m::SECTION - m::SPACING))
                .child(StringView::new("Sudo Authentication").bold(true).height(m::LABEL_ROW))
                .child(div().h(px(2.0)).flex_shrink_0())
                .child(separator())
                .child(div().h(px(m::TIGHT)).flex_shrink_0())
                .child(TextControl::new(cx, &self.sudo_pw).label("Sudo Password:").divider(div_x))
                .child(
                    div()
                        .pl(px(div_x))
                        .pt(px(2.0))
                        .child(StringView::new(olo_kit::tr!("Passwordless sudo is off for {}. Used once for setup and never saved.", probe.login_user)).small(true).dim(true).wrap(true)),
                );
            col = col.child(sudo_sec);
        }

        if let Some(err) = &self.form_error {
            col = col.child(inline_error(err.clone()));
        }

        let go_label = if steps.is_empty() { "Save & Connect" } else { "Set Up Host" };
        let can_go = !needs_pw || !pw_empty;
        let buttons = button_row()
            .pt(px(m::TIGHT))
            .child(Button::new("Back").on_click(cx.msg(WizardMsg::Back)))
            .child(Button::new(go_label).id("wizard-go").default(true).enabled(can_go).on_click(cx.msg(WizardMsg::StartSetup)));

        col.child(buttons).into_element()
    }

    fn render_working(&self, steps: &[SetupStep], at: usize, done_count: usize, said: &str, stopping: bool, cx: &mut Cx<Self>) -> Element {
        let label = self.target_name();
        let total = steps.len().max(1);
        let cur_title = steps.get(at).map(|s| s.title.clone()).unwrap_or_else(|| olo_kit::words::tr("Verifying connection").into());
        let bar = if steps.is_empty() {
            StatusBar::busy(self.phase).color(neutral_bar_color()).label("Verifying live connection")
        } else {
            StatusBar::new((at as f32 + 0.15) / total as f32).color(neutral_bar_color()).label(cur_title).trailing(olo_kit::tr!("{} of {}", (at + 1).min(total), total))
        };
        let under = if stopping {
            StringView::new("Stopping after this step…").small(true).dim(true).cut(true).height(m::LABEL_ROW)
        } else {
            StringView::new(if said.is_empty() { " ".to_owned() } else { said.to_owned() }).mono(true).small(true).dim(true).cut(true).height(m::LABEL_ROW)
        };

        let mut checklist = div().w_full().flex().flex_col().gap(px(4.0)).p(px(8.0));
        for (idx, step) in steps.iter().enumerate() {
            let is_done = idx < done_count;
            let is_active = idx == at;
            let mark = step_mark_dot(is_done, is_active, idx);
            // Distinct non-colour states inside fixed 12×12 mark column (checkmark / spinner / off dot)
            // so all step titles share one exact x-coordinate across states.
            let title_sv = if is_active {
                StringView::new(step.title.clone()).bold(true).cut(true).height(m::LABEL_ROW)
            } else if is_done {
                StringView::new(step.title.clone()).cut(true).height(m::LABEL_ROW)
            } else {
                StringView::new(step.title.clone()).dim(true).cut(true).height(m::LABEL_ROW)
            };
            checklist = checklist.child(div().w_full().flex().flex_row().items_center().gap(px(m::TIGHT)).child(mark).child(div().flex_1().min_w_0().child(title_sv)));
        }

        let checklist_well = sunken_box("wizard-working-well", checklist.into_element());

        let mut col = div()
            .w_full()
            .flex()
            .flex_col()
            .gap(px(m::SPACING))
            .p(px(m::WINDOW_INSET))
            .child(
                StringView::new(match label.in_sentence() {
                    Some(name) => olo_kit::tr!("Setting Up {}…", name),
                    None => olo_kit::tr!("Setting Up This Computer…").to_owned(),
                })
                .bold(true)
                .size(style::PLAIN_SIZE + 2.0)
                .wrap(true),
            )
            .child(bar)
            .child(under);

        if !steps.is_empty() {
            col = col.child(checklist_well);
        }

        col.child(button_row().pt(px(m::TIGHT)).child(Button::new("Stop After This Step").enabled(!stopping).on_click(cx.msg(WizardMsg::StopAfterStep)))).into_element()
    }

    fn render_done(&self, success: &SetupSuccess, cx: &mut Cx<Self>) -> Element {
        let mut rows = vec![("Address:", success.host_entry.address.clone()), ("Daemon:", olo_kit::tr!("olo-armadad v{} active", success.daemon_version)), ("Transport:", success.transport_label.clone())];
        if success.rex_untouched {
            rows.push(("Olo Rex:", olo_kit::words::tr("Untouched").into()));
        }
        if let Some(limits) = &success.limits {
            rows.push(("Limits:", limits.row()));
        }
        if !success.screens_held.is_empty() {
            rows.push(("Agent Screens:", olo_kit::tr!("Waiting for {} to stop", success.screens_held.join(", "))));
        }

        let p = theme::palette();
        let warn_ink = crate::warning_ink_on(p.panel_background, &p);
        let held_note = (!success.screens_held.is_empty()).then(|| {
            let names = success.screens_held.join(", ");
            olo_kit::tr!("Agent Screens will update automatically once {} stops. Running screens were not interrupted.", names)
        });

        AlertFrame::new("info")
            .child(alert_title(if success.host_entry.is_this_computer() { olo_kit::tr!("This Computer Is Ready").to_owned() } else { olo_kit::tr!("{} Is Ready", success.host_entry.shown_label()) }))
            .child(div().h(px(m::TIGHT)).flex_shrink_0())
            .child(
                StringView::new(if self.held {
                    "Olo Agent Armada installed and verified this host. Your main window is connecting now."
                } else {
                    "Olo Agent Armada installed, verified, and saved this host. Your main window is connecting now."
                })
                .wrap(true),
            )
            .children(self.held.then(|| {
                div().pt(px(m::TIGHT)).child(StringView::new("Armada can’t save its settings: this host is kept until it quits, or for good once you start fresh.").small(true).dim(true).wrap(true))
            }))
            .child(div().h(px(m::SPACING)).flex_shrink_0())
            .child(key_value_well("wizard-done-well", &rows))
            // (What of the host's limits takes effect only later, or not at all: under its row.)
            .children(success.limits.as_ref().and_then(LimitsDone::notes).map(|notes| div().pt(px(m::TIGHT)).child(StringView::new(notes).small(true).dim(true).wrap(true))))
            .children(held_note.map(|note| div().pt(px(m::TIGHT)).child(StringView::new(note).small(true).color(warn_ink).wrap(true))))
            .children(success.deferred_notes.iter().map(|note| div().pt(px(m::TIGHT)).child(StringView::new(note.clone()).small(true).color(warn_ink).wrap(true))))
            .child(div().h(px(m::SPACING)).flex_shrink_0())
            .child(button_row().child(Button::new("Done").default(true).on_click(cx.msg(WizardMsg::Close))))
            .into_element()
    }

    fn render_failed(&self, failure: &SetupFailure, cx: &mut Cx<Self>) -> Element {
        // A host whose key this computer has never seen: its fingerprint, to check and trust.
        if let Some(key) = HostKey::in_error(&failure.output) {
            return unknown_host_alert(&key, cx.msg(WizardMsg::Back), cx.msg(WizardMsg::TrustHost(Box::new(key.clone()))), KeyCard::default());
        }
        let icon = if failure.is_cant { "warning" } else { "stop" };
        let mut frame = AlertFrame::new(icon).child(alert_title(failure.title.clone())).child(div().h(px(m::TIGHT)).flex_shrink_0()).child(StringView::new(failure.detail.clone()).wrap(true));

        if !failure.completed_steps.is_empty() {
            let heading = if failure.title == olo_kit::words::tr("Setup Stopped") || failure.title == olo_kit::words::tr("Deprovision Stopped") { "Completed before stopping:" } else { "Completed before failure:" };
            frame = frame.child(div().h(px(m::TIGHT)).flex_shrink_0()).child(render_completed_steps_box("wizard-partial-done", heading, &failure.completed_steps));
        }

        if !failure.output.trim().is_empty() {
            frame = frame.child(div().h(px(m::TIGHT)).flex_shrink_0()).child(sunken_mono_well(failure.output.trim(), 999, true));
        }

        // Before anything changed (e.g. rejected SSH key), Back is the default so Enter lets you fix the key/address (M5).
        let buttons = if failure.is_cant {
            button_row().child(Button::new("Back").default(true).on_click(cx.msg(WizardMsg::Back)))
        } else if !failure.changed_host {
            button_row().child(Button::new("Try Again").on_click(cx.msg(WizardMsg::TryAgain))).child(Button::new("Back").default(true).on_click(cx.msg(WizardMsg::Back)))
        } else {
            button_row().child(Button::new("Back").on_click(cx.msg(WizardMsg::Back))).child(Button::new("Try Again").default(true).on_click(cx.msg(WizardMsg::TryAgain)))
        };

        frame.child(div().h(px(m::SPACING)).flex_shrink_0()).child(buttons).into_element()
    }
}

/// The alert for a host whose key this computer has never seen (as `ssh` asks on a first
/// connection): what it is, the fingerprint to check, and Trust; laid out as `fit` says
/// (a wizard's: [`KeyCard::default`]).
pub(crate) fn unknown_host_alert(
    key: &HostKey,
    back: impl Fn(&olo_kit::ClickEvent, &mut olo_kit::WindowCx) + 'static,
    trust: impl Fn(&olo_kit::ClickEvent, &mut olo_kit::WindowCx) + 'static,
    fit: KeyCard,
) -> Element {
    let said = StringView::new(key_card_advice(key));
    let said = match fit.said_lines {
        Some(lines) => said.lines(lines),
        None => said.wrap(true),
    };
    let well = if fit.key_across || fit.wrap_values { key_well(key, fit.key_across) } else { key_value_well("wizard-host-key", &key_card_rows(key)) };
    let buttons = button_row().child(Button::new("Back").default(true).on_click(back)).child(Button::new("Trust This Host").on_click(trust));
    let title = alert_title(key_card_title(key));
    let title = if fit.title_wraps { title.wrap(true) } else { title };
    let frame = AlertFrame::new("warning").child(title).child(div().h(px(m::TIGHT)).flex_shrink_0()).child(said).child(div().h(px(m::TIGHT)).flex_shrink_0());
    if fit.buttons_beside {
        frame.child(div().w_full().flex().flex_row().items_center().gap(px(m::SECTION)).child(div().flex_1().min_w_0().child(well)).child(buttons)).into_element()
    } else {
        frame.child(well).child(div().h(px(m::SPACING)).flex_shrink_0()).child(buttons).into_element()
    }
}

/// The card's title in the person's language: as it is drawn, and as it is measured
/// ([`KeyCard::words`]).
fn key_card_title(key: &HostKey) -> String {
    olo_kit::tr!("This Computer Hasn’t Connected to {} Before", key.host)
}

/// The card's advice in the person's language, drawn and measured alike.
fn key_card_advice(key: &HostKey) -> String {
    let place = if key.port == 22 { key.host.clone() } else { olo_kit::tr!("{}, port {}", key.host, key.port) };
    olo_kit::tr!("Check that this is the key of the host you mean ({}) before trusting it: whoever set the host up can read it out, or its console shows it. Nothing has been sent to the host.", place)
}

fn key_card_rows(key: &HostKey) -> [(&'static str, String); 2] {
    [("Key:", key.kind.clone()), ("Fingerprint:", key.fingerprint.clone())]
}

/// The key and its fingerprint in a well, in a page laid out for its size: `across`, both on
/// one line; else each under the other, its value wrapped where it is too long for its line
/// (the fingerprint is what is checked: cut, it can't be), its label level with its first.
fn key_well(key: &HostKey, across: bool) -> Element {
    let rows = key_card_rows(key);
    let mut col = div().w_full().flex().flex_col().gap(px(2.0)).px(px(10.0)).py(px(8.0));
    if across {
        let mut line = div().w_full().flex().flex_row().items_center().gap(px(m::SECTION)).h(px(m::LABEL_ROW));
        for (k, v) in rows {
            line = line.child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .flex_shrink_0()
                    .gap(px(m::LABEL_GAP))
                    .child(StringView::new(k).small(true).dim(true).height(m::LABEL_ROW))
                    .child(StringView::new(v).small(true).height(m::LABEL_ROW)),
            );
        }
        col = col.child(line);
    } else {
        let key_w = divider_for(&rows.iter().map(|(k, _)| *k).collect::<Vec<_>>());
        for (k, v) in rows {
            col = col.child(
                div()
                    .w_full()
                    .flex()
                    .flex_row()
                    .items_start()
                    .child(div().w(px(key_w)).flex_shrink_0().child(StringView::new(k).small(true).dim(true).line(style::SMALL_SIZE * style::LINE_HEIGHT)))
                    .child(div().flex_1().min_w_0().child(StringView::new(v).small(true).wrap(true))),
            );
        }
    }
    sunken_box("wizard-host-key", col.into_element())
}

/// How the card for a host whose key this computer has never seen is laid out in a page of
/// its own size ([`KeyCard::fitted`]: Armada's, where the host can't be reached). A wizard
/// shows it as it always has: [`KeyCard::default`].
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct KeyCard {
    /// Its title wrapped: too long for its line (a long host name).
    title_wraps: bool,
    /// The key and its fingerprint on one line.
    key_across: bool,
    /// Each under the other, a value too long for its line wrapped, not cut.
    wrap_values: bool,
    /// Back and Trust This Host beside the key, not under it.
    buttons_beside: bool,
    /// The lines its advice has, where it is cut (its whole in its tip).
    said_lines: Option<usize>,
}

/// What the card's words take at a width: its title's lines and its advice's; each value's,
/// under its label; whether both stand on one line, and the buttons beside them.
struct KeyCardWords {
    title_rows: usize,
    said_rows: usize,
    value_rows: [usize; 2],
    across: bool,
    beside: bool,
}

impl KeyCard {
    /// The card for `key` in a page `page_w` × `page_h` (the page's own size), and its width:
    /// the narrowest from 560 (or the page's, less its sides) that holds its words whole, as
    /// it always is where that fits; else with the key and its fingerprint on one line where
    /// both fit whole, else with Back and Trust This Host beside them too. Where no width to
    /// the page's sides holds them, its advice is cut to the lines left, whole in its tip. A
    /// fingerprint too long for its line wraps; so does its title. (Held at 560 and never
    /// shorter, in a horizontal third its buttons stood 41 points past the page's foot, 21
    /// past the window's; in a vertical third its title ran past the window and its
    /// fingerprint was cut: found-9.)
    pub(crate) fn fitted(key: &HostKey, page_w: f32, page_h: f32) -> (f32, KeyCard) {
        let widest = (page_w - 2.0 * m::SECTION).max(1.0);
        let mut width = widest.min(560.0);
        loop {
            let words = KeyCard::words(key, width);
            let plain = KeyCard { title_wraps: words.title_rows > 1, ..KeyCard::default() };
            let stacked = KeyCard { wrap_values: words.value_rows.iter().any(|&rows| rows > 1), ..plain };
            let across = KeyCard { key_across: true, ..plain };
            let beside = KeyCard { buttons_beside: true, ..across };
            let ways = [Some(stacked), words.across.then_some(across), words.beside.then_some(beside)];
            if let Some(card) = ways.iter().flatten().find(|card| card.height(&words) <= page_h) {
                return (width, *card);
            }
            if width >= widest {
                // (No width holds it whole: the least its advice can lose, at the most
                // compact it can be.)
                let card = ways.iter().flatten().last().copied().unwrap_or(stacked);
                let lines = (1..words.said_rows).rev().find(|&lines| KeyCard { said_lines: Some(lines), ..card }.height(&words) <= page_h).unwrap_or(1);
                return (width, KeyCard { said_lines: Some(lines), ..card });
            }
            width = (width + 20.0).min(widest);
        }
    }

    /// `key`'s words in a card `width` wide, as shown (in the person's language), as
    /// [`AlertFrame`] and [`unknown_host_alert`] lay them out.
    fn words(key: &HostKey, width: f32) -> KeyCardWords {
        use olo_kit::{FontWeight, LineFragment, SharedString, text_system};
        // (The words' column: the card less the stripe and the icon over it, and its margin.)
        let column = (width - olo_kit::widgets::ALERT_TEXT_X - m::WINDOW_INSET).max(1.0);
        let rows = |text: &str, size: f32, weight: FontWeight, room: f32| -> usize {
            let mut wrapper = text_system().line_wrapper(style::ui_font(weight), px(size));
            text.split('\n').map(|line| 1 + wrapper.wrap_line(&[LineFragment::text(line)], px(room.max(1.0))).count()).sum()
        };
        // (Its labels looked up in the person's language, as `StringView` shows them.)
        let small = |text: SharedString| f32::from(style::text_width(olo_kit::words::of(text), style::SMALL_SIZE, style::ui_font(FontWeight::NORMAL))).ceil();
        let pairs = key_card_rows(key);
        let key_w = divider_for(&pairs.iter().map(|(k, _)| *k).collect::<Vec<_>>());
        let in_well = column - 2.0 * 10.0;
        let across_w = pairs.iter().map(|(k, v)| small(SharedString::new_static(k)) + m::LABEL_GAP + small(SharedString::new(v.clone()))).sum::<f32>() + m::SECTION;
        let buttons = ["Back", "Trust This Host"].map(|label| olo_kit::widgets::button_width(label, false)).iter().sum::<f32>() + m::SPACING + 2.0 + 2.0 * olo_kit::widgets::DEFAULT_RING;
        KeyCardWords {
            title_rows: rows(&key_card_title(key), style::PLAIN_SIZE, FontWeight::BOLD, column),
            said_rows: rows(&key_card_advice(key), style::PLAIN_SIZE, FontWeight::NORMAL, column),
            value_rows: pairs.each_ref().map(|(_, v)| rows(v, style::SMALL_SIZE, FontWeight::NORMAL, in_well - key_w)),
            across: across_w <= in_well,
            beside: across_w + 2.0 * 10.0 + m::SECTION + buttons <= column,
        }
    }

    /// Its height with `words`: the frame's margins, the title, the advice, the well and
    /// the buttons, under it or beside it.
    fn height(&self, words: &KeyCardWords) -> f32 {
        let lines = |size: f32, n: usize| (n as f32 * size * style::LINE_HEIGHT).ceil();
        let title = if self.title_wraps { lines(style::PLAIN_SIZE, words.title_rows) } else { m::LABEL_ROW };
        let said = lines(style::PLAIN_SIZE, self.said_lines.map_or(words.said_rows, |n| n.min(words.said_rows)));
        let row = |n: usize| if self.wrap_values { lines(style::SMALL_SIZE, n) } else { m::LABEL_ROW };
        let well = 2.0 * 8.0 + if self.key_across { m::LABEL_ROW } else { row(words.value_rows[0]) + 2.0 + row(words.value_rows[1]) };
        let foot = if self.buttons_beside { well.max(m::CONTROL_HEIGHT) } else { well + m::SPACING + m::CONTROL_HEIGHT };
        2.0 * m::WINDOW_INSET + title + m::TIGHT + said + m::TIGHT + foot
    }
}

fn sunken_box(key: &'static str, child: Element) -> Element {
    div()
        .relative()
        .w_full()
        .child(
            canvas(|g, b| {
                let p = theme::palette();
                let inner = style::inset(g, b, 2.0);
                style::fill_rect(g, inner, style::c(style::card_paper(&p).0));
                style::sunken(g, b, &p, false);
            })
            .paint_key(style::key(key))
            .absolute()
            .inset_0(),
        )
        .child(child)
        .into_element()
}

fn sunken_panel_box(key: &'static str, child: Element) -> Element {
    div()
        .relative()
        .w_full()
        .child(
            canvas(|g, b| {
                let p = theme::palette();
                let inner = style::inset(g, b, 2.0);
                style::fill_rect(g, inner, style::c(p.panel_background));
                style::sunken(g, b, &p, false);
            })
            .paint_key(style::key(key))
            .absolute()
            .inset_0(),
        )
        .child(child)
        .into_element()
}

fn estimate_steps_height(sections: usize, step_count: usize, cmd_lines: usize) -> f32 {
    24.0 + sections as f32 * 52.0 + sections.saturating_sub(1) as f32 * m::SECTION + step_count as f32 * 64.0 + cmd_lines as f32 * 15.0
}

fn render_completed_steps_box(key: &'static str, heading: &'static str, completed_steps: &[String]) -> Element {
    let mut done_col = div().w_full().flex().flex_col().gap(px(2.0)).px(px(8.0)).py(px(6.0));
    done_col = done_col.child(StringView::new(heading).small(true).bold(true).height(m::LABEL_ROW));
    for (idx, title) in completed_steps.iter().enumerate() {
        done_col = done_col.child(
            div()
                .w_full()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(m::TIGHT))
                .child(step_mark_dot(true, false, 300 + idx))
                .child(div().flex_1().min_w_0().child(StringView::new(title.clone()).small(true).cut(true).height(m::LABEL_ROW))),
        );
    }
    sunken_box(key, done_col.into_element())
}

fn key_value_well(key: &'static str, rows: &[(&'static str, String)]) -> Element {
    let labels: Vec<&str> = rows.iter().map(|(k, _)| *k).collect();
    let key_w = divider_for(&labels);
    let mut col = div().w_full().flex().flex_col().gap(px(2.0)).px(px(10.0)).py(px(8.0));
    for (k, v) in rows {
        col = col.child(
            div()
                .w_full()
                .flex()
                .flex_row()
                .items_center()
                .h(px(m::LABEL_ROW))
                .child(div().w(px(key_w)).flex_shrink_0().child(StringView::new(*k).small(true).dim(true).height(m::LABEL_ROW)))
                .child(div().flex_1().min_w_0().child(StringView::new(v.clone()).small(true).cut(true).height(m::LABEL_ROW))),
        );
    }
    sunken_box(key, col.into_element())
}

fn step_mark_dot(done: bool, active: bool, idx: usize) -> Element {
    let inner: Element = if active {
        canvas(|g, b| {
            // (A step under way: the kit's turning ring, as a working agent's.)
            olo_kit::widgets::paint_turning(g, b.center(), 9.0);
        })
        .paint_key(style::key(("wizard-step-busy", idx)))
        .size_full()
        .into_element()
    } else if done {
        canvas(|g, b| {
            let p = theme::palette();
            style::check_mark(g, style::inset(g, b, 1.5), style::c(p.success));
        })
        .paint_key(style::key(("wizard-step-done", idx)))
        .size_full()
        .into_element()
    } else {
        light(Light::Off).into_element()
    };
    div().w(px(12.0)).h(px(12.0)).flex().items_center().justify_center().flex_shrink_0().child(inner).into_element()
}

/// Monospace command / output well. When `tail_mode` is true (error output),
/// keeps the LAST 8 lines (where the actual error lives) and indicates omitted
/// earlier lines; otherwise renders every command line with clean hanging indent.
fn sunken_mono_well(text: &str, key_idx: usize, tail_mode: bool) -> Element {
    let all_lines: Vec<&str> = text.lines().collect();
    let mut shown: Vec<Element> = Vec::new();
    const MAX_ERR_LINES: usize = 8;
    if tail_mode && all_lines.len() > MAX_ERR_LINES {
        let omitted = all_lines.len() - MAX_ERR_LINES;
        shown.push(StringView::new(olo_kit::tr!("… ({} earlier lines omitted)", omitted)).mono(true).size(style::SMALL_SIZE).dim(true).wrap(true).into_element());
        for l in &all_lines[omitted..] {
            shown.push(StringView::new((*l).to_owned()).mono(true).size(style::SMALL_SIZE).wrap(true).into_element());
        }
    } else {
        for l in all_lines {
            // (Indented as written: each leading space half the 12 pt a continuation line
            // always had, so a script's nesting shows (a step's `if` in a `case`), and a
            // wrapped line hangs under its own start.)
            let indent = l.len() - l.trim_start_matches(' ').len();
            let sv = StringView::new(l.trim_start().to_owned()).mono(true).size(style::SMALL_SIZE).wrap(true);
            if indent > 0 {
                shown.push(div().pl(px(6.0 * indent as f32)).w_full().child(sv).into_element());
            } else {
                shown.push(sv.into_element());
            }
        }
    }
    div()
        .relative()
        .w_full()
        .child(
            canvas(|g, b| {
                let p = theme::palette();
                let inner = style::inset(g, b, 2.0);
                style::fill_rect(g, inner, style::c(style::card_paper(&p).0));
                style::sunken(g, b, &p, false);
            })
            .paint_key(style::key(("wizard-mono-well", key_idx)))
            .absolute()
            .inset_0(),
        )
        .child(div().w_full().flex().flex_col().gap(px(1.0)).px(px(8.0)).py(px(5.0)).children(shown))
        .into_element()
}

impl View for HostSetupWizard {
    type Message = WizardMsg;

    fn window_closing(&mut self, cx: &mut Cx<Self>) {
        self.stop_flag.store(true, Ordering::SeqCst);
        self.set_busy_timer(false, cx);
    }

    fn message(&mut self, msg: WizardMsg, cx: &mut Cx<Self>) {
        match msg {
            WizardMsg::SetTarget(i) => {
                self.target_kind = if i == 1 { TargetKind::Local } else { TargetKind::Remote };
                self.mode = if self.target_kind == TargetKind::Local { SetupMode::LoginUser } else { SetupMode::DedicatedUser };
                self.form_error = None;
                cx.invalidate();
            }
            WizardMsg::SetAuthKind(i) => {
                self.auth_kind = AuthKind::ALL.get(i).copied().unwrap_or(AuthKind::Auto);
                self.form_error = None;
                cx.invalidate();
            }
            WizardMsg::ChooseKeyFile => {
                let to = cx.messenger();
                crate::host_setup::choose_key_file(move |path| {
                    to.send(WizardMsg::KeyFileChosen(path));
                });
            }
            WizardMsg::KeyFileChosen(path) => {
                self.key_file.update(cx, |f, cx| f.set_text(path, cx));
                self.form_error = None;
                cx.invalidate();
            }
            WizardMsg::SetMode(i) => {
                self.mode = if i == 1 { SetupMode::LoginUser } else { SetupMode::DedicatedUser };
                self.programs = [false; 4];
                self.form_error = None;
                cx.invalidate();
            }
            WizardMsg::Program(index, on) => {
                if let Stage::Confirm { probe, steps } = &mut self.stage {
                    self.programs[index] = on;
                    crate::host_setup::add_program_steps(probe, self.mode, steps, self.programs);
                    cx.invalidate();
                }
            }
            WizardMsg::ToggleTakeBack(on) | WizardMsg::ToggleContainers(on) => {
                let containers = matches!(msg, WizardMsg::ToggleContainers(_));
                if containers {
                    self.containers = on;
                } else {
                    self.take_back_sudo = on;
                }
                if let Some(req) = self.last_request.as_mut() {
                    if containers {
                        req.containers = on;
                    } else {
                        req.take_back_sudo = on;
                    }
                }
                // (The plan made again from what was found: the host isn't looked at again.)
                if let (Stage::Confirm { probe, steps }, Some(req)) = (&mut self.stage, self.last_request.as_ref())
                    && let Ok(planned) = plan_setup(probe, req)
                {
                    *steps = planned;
                    crate::host_setup::add_program_steps(probe, self.mode, steps, self.programs);
                }
                self.form_error = None;
                cx.invalidate();
            }
            WizardMsg::ToggleEditIdentity => {
                self.editing_identity = !self.editing_identity;
                cx.invalidate();
            }
            WizardMsg::FieldChanged => {
                self.form_error = None;
                cx.invalidate();
            }
            WizardMsg::Inspect => self.begin_inspect(cx),
            WizardMsg::InspectResult(turn, res) => {
                if turn != self.turn {
                    return;
                }
                self.set_busy_timer(false, cx);
                match res {
                    Ok((probe, mut steps)) => {
                        crate::host_setup::add_program_steps(&probe, self.mode, &mut steps, self.programs);
                        let needs_pw = probe.needs_sudo_password(&steps);
                        self.confirm_scroll.set_offset(cx, point(px(0.0), px(0.0)));
                        self.stage = Stage::Confirm { probe, steps };
                        if needs_pw {
                            self.sudo_pw.focus(cx);
                        }
                    }
                    Err(failure) => {
                        self.stage = Stage::Failed { failure };
                    }
                }
                cx.invalidate();
            }
            WizardMsg::StartSetup => self.begin_execute(cx),
            WizardMsg::Progress(turn, prog) => {
                if turn != self.turn {
                    return;
                }
                if let Stage::Working { at, done_count, said, .. } = &mut self.stage {
                    match prog {
                        SetupProgress::StepStarted { index } => {
                            *at = index;
                            said.clear();
                        }
                        SetupProgress::OutputLine { line } => {
                            *said = line;
                        }
                        SetupProgress::StepDone { index } => {
                            *done_count = (*done_count).max(index + 1);
                        }
                    }
                    cx.invalidate();
                }
            }
            WizardMsg::SetupResult(turn, res) => {
                if turn != self.turn {
                    return;
                }
                self.set_busy_timer(false, cx);
                match res {
                    Ok(success) => {
                        if let Some(req) = &self.last_request {
                            (self.on_complete)(success.host_entry.clone(), req.user.clone());
                        }
                        self.stage = Stage::Done { success };
                    }
                    Err(failure) if failure.sudo_rejected => {
                        if let Some((probe, steps)) = self.last_confirm.take() {
                            self.stage = Stage::Confirm { probe, steps };
                            self.form_error = Some(failure.detail);
                            self.sudo_pw.update(cx, |f, cx| f.set_text("", cx));
                            self.sudo_pw.focus(cx);
                        } else {
                            self.stage = Stage::Failed { failure };
                        }
                    }
                    Err(failure) => {
                        self.stage = Stage::Failed { failure };
                    }
                }
                cx.invalidate();
            }
            WizardMsg::StopAfterStep => {
                self.stop_flag.store(true, Ordering::SeqCst);
                if let Stage::Working { stopping, .. } = &mut self.stage {
                    *stopping = true;
                }
                cx.invalidate();
            }
            WizardMsg::Back => {
                self.programs = [false; 4];
                self.turn += 1;
                self.stop_flag.store(true, Ordering::SeqCst);
                self.set_busy_timer(false, cx);
                self.form_error = None;
                self.confirm_scroll.set_offset(cx, point(px(0.0), px(0.0)));
                self.stage = Stage::Configure;
                cx.invalidate();
            }
            WizardMsg::TryAgain => self.begin_inspect(cx),
            WizardMsg::TrustHost(key) => match key.trust() {
                Ok(()) => self.begin_inspect(cx),
                Err(why) => {
                    self.stage = Stage::Failed {
                        failure: SetupFailure {
                            title: olo_kit::words::tr("The Host’s Key Couldn’t Be Remembered").into(),
                            detail: olo_kit::words::of_said(&why),
                            output: String::new(),
                            is_cant: true,
                            changed_host: false,
                            sudo_rejected: false,
                            completed_steps: Vec::new(),
                        },
                    };
                    cx.invalidate();
                }
            },
            WizardMsg::Tick => {
                self.phase += 0.017;
                cx.invalidate();
            }
            WizardMsg::Close => {
                self.stop_flag.store(true, Ordering::SeqCst);
                self.set_busy_timer(false, cx);
                cx.close_window();
            }
        }
    }

    fn body(&mut self, cx: &mut Cx<Self>) -> Element {
        let content = match self.stage.clone() {
            Stage::Configure => self.render_configure(cx),
            Stage::Looking => self.render_looking(cx),
            Stage::Confirm { probe, steps } => self.render_confirm(&probe, &steps, cx),
            Stage::Working { steps, at, done_count, said, stopping } => self.render_working(&steps, at, done_count, &said, stopping, cx),
            Stage::Done { success } => self.render_done(&success, cx),
            Stage::Failed { failure } => self.render_failed(&failure, cx),
        };
        crate::dialog_csd_wrap(olo_kit::words::tr("Set Up Olo Agent Armada Host"), "host-wizard-border", content, cx)
    }
}

// ============================================================================
// Deprovision Host Wizard — cleanly reverses everything provisioning installed
// ============================================================================

#[derive(Clone)]
enum DeprovStage {
    Configure,
    Looking,
    Confirm { probe: Box<DeprovisionProbe>, steps: Vec<DeprovisionStep> },
    Working { steps: Vec<DeprovisionStep>, at: usize, done_count: usize, said: String, stopping: bool },
    Done { success: DeprovisionSuccess },
    Failed { failure: SetupFailure },
}

#[derive(Clone)]
pub enum DeprovMsg {
    SetAuthKind(usize),
    /// A file panel for the key file, and the file chosen in it.
    ChooseKeyFile,
    KeyFileChosen(String),
    ToggleRemoveData(bool),
    FieldChanged,
    Inspect,
    InspectResult(u64, Result<(Box<DeprovisionProbe>, Vec<DeprovisionStep>), SetupFailure>),
    StartDeprovision,
    Progress(u64, SetupProgress),
    DeprovResult(u64, Result<DeprovisionSuccess, SetupFailure>),
    StopAfterStep,
    Back,
    TryAgain,
    TrustHost(Box<HostKey>),
    Tick,
    Close,
}

pub struct HostDeprovisionWizard {
    host_id: String,
    host_label: String,
    this_computer: bool,
    is_local: bool,
    can_remove_entry: bool,
    stage: DeprovStage,
    turn: u64,
    auth_kind: AuthKind,
    remove_data_and_user: bool,

    admin_address: Child<TextField>,
    op_ref: Child<TextField>,
    key_file: Child<TextField>,
    sudo_pw: Child<TextField>,

    form_error: Option<String>,
    last_request: Option<DeprovisionRequest>,
    last_confirm: Option<(Box<DeprovisionProbe>, Vec<DeprovisionStep>)>,
    confirm_scroll: ScrollHandle,
    stop_flag: Arc<AtomicBool>,
    phase: f32,
    tick: Option<TimerId>,
    on_complete: OnDeprovisionComplete,
}

fn looking_at(name: Option<&str>) -> String {
    match name {
        Some(name) => olo_kit::tr!("Looking at {}…", name),
        None => olo_kit::tr!("Looking at This Computer…").to_owned(),
    }
}

fn nothing_changed(local: bool, host: &str) -> String {
    if local { olo_kit::tr!("Nothing on this computer has been changed yet.").to_owned() } else { olo_kit::tr!("Nothing on {} has been changed yet.", host) }
}

fn root_sign_in(local: bool, host: &str) -> String {
    if local { olo_kit::tr!("Signed in directly as root on this computer.").to_owned() } else { olo_kit::tr!("Signed in directly as root on {}.", host) }
}

fn sudo_sign_in(local: bool, host: &str, user: &str) -> String {
    if local { olo_kit::tr!("{} can use passwordless sudo on this computer.", user) } else { olo_kit::tr!("{} can use passwordless sudo on {}.", user, host) }
}

fn deprovision_title(name: Option<&str>) -> String {
    match name {
        Some(name) => olo_kit::tr!("Deprovision {}", name),
        None => olo_kit::tr!("Deprovision This Computer").to_owned(),
    }
}

impl HostDeprovisionWizard {
    fn name_in_sentence(&self) -> Option<&str> {
        (!self.this_computer).then_some(self.host_label.as_str())
    }

    fn preview_host() -> HostEntry {
        HostEntry {
            id: "box".into(),
            label: "build-box".into(),
            address: "dana@build-box.invalid".into(),
            ssh_key_op_ref: None,
            ssh_auth: SshAuth::Auto,
            socket_path: None,
            admin_address: None,
            setup_mode: None,
            ssh_keys: false,
            agents_sudo: Default::default(),
            agents_sudo_kept: false,
            containers_declined: false,
        }
    }

    /// Preview the removal warnings without inspecting a host. There is
    /// no saved request for begin_execute to run.
    pub fn open_confirm_preview(warning: VaultWarning) {
        let host = Self::preview_host();
        let opts = WindowOptions { fixed: true, ..WindowOptions::new(olo_kit::tr!("Deprovision {}", host.shown_label()), WIZARD_WIDTH, 120.0).dialog().child() };
        open_window(opts, move |cx| {
            let mut this = Self::new(host, false, Arc::new(|_| {}), cx);
            this.remove_data_and_user = warning != VaultWarning::KeepService;
            let installed = match warning {
                VaultWarning::DeleteAccount | VaultWarning::KeepService => "SYS_UNIT=1\nUSR_LOCAL_FD=1\nDED_USER=1\nVAULT_SERVICE=1",
                VaultWarning::DeleteState => "USR_UNIT=1\nUSR_STATE=1",
            };
            let probe = Box::new(crate::host_setup::parse_deprovision_probe(
                &format!("OS=Linux\nARCH=x86_64\nDISTRO=Fedora Linux 44\nUSER=dana\nHOME=/home/dana\nHAS_SUDO=1\nNOPASS_SUDO=1\n{installed}"), false,
            ));
            let request = this.build_request(cx).unwrap();
            let steps = crate::host_setup::plan_deprovision(&probe, &request).unwrap();
            this.stage = DeprovStage::Confirm { probe, steps };
            this
        });
    }

    pub fn open(host: HostEntry, can_remove_entry: bool, on_complete: OnDeprovisionComplete) {
        let title = deprovision_title(crate::HostName::of(Some(&host)).in_sentence());
        // (Fixed: it follows what it shows down as well as up. One the person can size is
        // never made shorter, and a short page stood in the tall one's window.)
        let opts = WindowOptions { fixed: true, ..WindowOptions::new(title, WIZARD_WIDTH, 120.0).dialog().child() };
        open_window(opts, move |cx| Self::new(host, can_remove_entry, on_complete, cx));
    }

    fn new(host: HostEntry, can_remove_entry: bool, on_complete: OnDeprovisionComplete, cx: &mut Cx<Self>) -> Self {
        let is_local = host.is_local();
        let shown_label = host.shown_label();
        let this_computer = host.is_this_computer();
        let eff_auth = host.effective_ssh_auth();
        let auth_kind = match &eff_auth {
            SshAuth::Auto => AuthKind::Auto,
            SshAuth::Agent { .. } => AuthKind::Agent,
            SshAuth::OpRef { .. } => AuthKind::OpRef,
            SshAuth::KeyFile { .. } => AuthKind::KeyFile,
        };
        let default_admin = host.admin_address.clone().unwrap_or_else(|| host.address.clone());
        let op_default = match &eff_auth {
            SshAuth::OpRef { reference } => reference.clone(),
            _ => String::new(),
        };
        let kf_default = match &eff_auth {
            SshAuth::KeyFile { path } => path.clone(),
            _ => "~/.ssh/id_ed25519".into(),
        };

        let admin_address = cx.new_view(|_| TextField::new().name("SSH Address").hint("user-with-sudo@host:22").with_text(default_admin));
        let op_ref = cx.new_view(|_| TextField::new().name("Key Reference").hint("op://VAULT/ITEM/private key").with_text(op_default));
        let key_file = cx.new_view(|_| TextField::new().name("Key File").hint("~/.ssh/id_ed25519").with_text(kf_default));
        let sudo_pw = cx.new_view(|_| TextField::new().name("Sudo Password").hint("Enter sudo password").password(true));

        for field in [&admin_address, &op_ref, &key_file] {
            cx.subscribe(field, |this, ev: &TextFieldEvent, cx| match ev {
                TextFieldEvent::Changed | TextFieldEvent::Typed(_) => this.message(DeprovMsg::FieldChanged, cx),
                TextFieldEvent::Entered => {
                    if matches!(this.stage, DeprovStage::Configure) {
                        this.message(DeprovMsg::Inspect, cx);
                    }
                }
            });
        }
        cx.subscribe(&sudo_pw, |this, ev: &TextFieldEvent, cx| match ev {
            TextFieldEvent::Changed | TextFieldEvent::Typed(_) => this.message(DeprovMsg::FieldChanged, cx),
            TextFieldEvent::Entered => {}
        });

        Self {
            host_id: host.id,
            host_label: shown_label,
            this_computer,
            is_local,
            can_remove_entry,
            stage: DeprovStage::Configure,
            turn: 0,
            auth_kind,
            remove_data_and_user: true,
            admin_address,
            op_ref,
            key_file,
            sudo_pw,
            form_error: None,
            last_request: None,
            last_confirm: None,
            confirm_scroll: ScrollHandle::new(),
            stop_flag: Arc::new(AtomicBool::new(false)),
            phase: 0.0,
            tick: None,
            on_complete,
        }
    }

    fn target_display_host(&self) -> String {
        self.last_request.as_ref().map(|r| r.target.display_host()).unwrap_or_else(|| self.host_label.clone())
    }

    fn set_busy_timer(&mut self, active: bool, cx: &mut Cx<Self>) {
        match (active, self.tick) {
            (true, None) => {
                self.phase = 0.0;
                self.tick = Some(cx.every(Duration::from_millis(33), || DeprovMsg::Tick));
            }
            (false, Some(id)) => {
                cx.cancel(id);
                self.tick = None;
            }
            _ => {}
        }
    }

    fn build_request(&self, cx: &Cx<Self>) -> Result<DeprovisionRequest, String> {
        let target = if self.is_local {
            SetupTarget::Local
        } else {
            let addr = self.admin_address.read(cx).text().trim().to_owned();
            if addr.is_empty() {
                return Err(olo_kit::words::tr("Enter an SSH address for a user with sudo access (e.g. admin@build-server).").into());
            }
            let (_, host, _) = parse_ssh_address(&addr);
            if host.is_empty() {
                return Err(olo_kit::words::tr("SSH address must include a host name or IP address.").into());
            }
            let auth = match self.auth_kind {
                AuthKind::Auto => SshAuth::Auto,
                AuthKind::Agent => SshAuth::Agent { key_fingerprint: None },
                AuthKind::OpRef => {
                    let r = self.op_ref.read(cx).text().trim().to_owned();
                    if !r.starts_with("op://") {
                        return Err(olo_kit::words::tr("Enter an op://VAULT/ITEM/private key reference.").into());
                    }
                    SshAuth::OpRef { reference: r }
                }
                AuthKind::KeyFile => {
                    let p = self.key_file.read(cx).text().trim().to_owned();
                    if p.is_empty() {
                        return Err(olo_kit::words::tr("Enter the path to your SSH private key file.").into());
                    }
                    SshAuth::KeyFile { path: p }
                }
            };
            SetupTarget::Remote { address: addr, auth }
        };
        Ok(DeprovisionRequest { host_id: self.host_id.clone(), label: self.host_label.clone(), target, remove_data_and_user: self.remove_data_and_user })
    }

    fn begin_inspect(&mut self, cx: &mut Cx<Self>) {
        let req = match self.build_request(cx) {
            Ok(r) => r,
            Err(e) => {
                self.form_error = Some(e);
                cx.invalidate();
                return;
            }
        };
        self.form_error = None;
        self.turn += 1;
        let turn = self.turn;
        self.last_request = Some(req.clone());
        self.stage = DeprovStage::Looking;
        self.set_busy_timer(true, cx);
        cx.invalidate();

        let messenger = cx.messenger();
        let _ = std::thread::Builder::new().name("armada-host-deprov-inspect".into()).spawn(move || {
            let res = inspect_for_deprovision(&req, None).map(|(probe, steps)| (Box::new(probe), steps));
            messenger.send(DeprovMsg::InspectResult(turn, res));
        });
    }

    fn begin_execute(&mut self, cx: &mut Cx<Self>) {
        let (probe, steps) = match &self.stage {
            DeprovStage::Confirm { probe, steps } => ((**probe).clone(), steps.clone()),
            _ => return,
        };
        let Some(req) = self.last_request.clone() else { return };

        let needs_pw = probe.needs_sudo_password(&steps);
        let sudo_pw = if needs_pw {
            let raw = self.sudo_pw.read(cx).text().to_owned();
            if raw.is_empty() {
                self.form_error = Some(olo_kit::words::tr("Enter your sudo password to continue.").into());
                cx.invalidate();
                return;
            }
            self.sudo_pw.update(cx, |f, cx| f.set_text("", cx));
            Some(Zeroizing::new(raw))
        } else {
            None
        };

        self.form_error = None;
        self.last_confirm = Some((Box::new(probe.clone()), steps.clone()));
        self.turn += 1;
        let turn = self.turn;
        let stop_flag = Arc::new(AtomicBool::new(false));
        self.stop_flag = stop_flag.clone();
        self.stage = DeprovStage::Working { steps: steps.clone(), at: 0, done_count: 0, said: olo_kit::words::tr("Connecting…").into(), stopping: false };
        self.set_busy_timer(false, cx);
        cx.invalidate();

        let messenger = cx.messenger();
        let _ = std::thread::Builder::new().name("armada-host-deprov".into()).spawn(move || {
            let m_prog = messenger.clone();
            let res = execute_deprovision(&req, &probe, &steps, None, sudo_pw, stop_flag, move |p| {
                m_prog.send(DeprovMsg::Progress(turn, p));
            });
            messenger.send(DeprovMsg::DeprovResult(turn, res));
        });
    }

    fn render_configure(&mut self, cx: &mut Cx<Self>) -> Element {
        let div_x = wizard_divider();
        let control_w = box_inner_width();

        let mut box_el = BBox::new("Deprovision Access");
        if self.is_local {
            box_el = box_el.child(
                StringView::new("Inspects this computer and removes Olo Agent Armada binaries, systemd unit, and state while leaving Olo\u{00a0}Rex and your files untouched.")
                    .small(true)
                    .dim(true)
                    .wrap(true),
            );
        } else {
            let auth_menu = MenuField::new("deprov-auth", AuthKind::labels(), self.auth_kind.index())
                .label("SSH Key:")
                .divider(div_x)
                .width(control_w)
                .on_change(cx.msg_with(|i: &usize| DeprovMsg::SetAuthKind(*i)));

            box_el = box_el
                .child(TextControl::new(cx, &self.admin_address).label("SSH Address:").divider(div_x))
                .child(div().pl(px(div_x)).child(StringView::new("Sign in as an account with sudo access (e.g. sam@host, not olo-agent-armada).").small(true).dim(true).wrap(true)))
                .child(auth_menu);

            if self.auth_kind == AuthKind::OpRef {
                box_el = box_el.child(TextControl::new(cx, &self.op_ref).label("Key Reference:").divider(div_x));
            } else if self.auth_kind == AuthKind::KeyFile {
                box_el = box_el.child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(m::SPACING))
                        .w_full()
                        .child(div().flex_1().min_w_0().child(TextControl::new(cx, &self.key_file).label("Key File:").divider(div_x)))
                        .child(Button::new("Choose…").on_click(cx.msg(DeprovMsg::ChooseKeyFile))),
                );
            }
        }

        let cb_left = if self.is_local { 0.0 } else { div_x };
        let cb_label = if self.is_local { "Also remove Olo Agent Armada state and logs" } else { "Also remove state, logs, and olo-agent-armada user" };
        let rm_hint = if self.is_local {
            "Deletes ~/.local/state/olo-armada. Olo\u{00a0}Rex, repos, and your SSH keys stay untouched."
        } else {
            "Deletes /home/olo-agent-armada and Olo Agent Armada state. Olo\u{00a0}Rex, repos, and your SSH keys stay untouched."
        };
        box_el = box_el
            .child(
                div().pl(px(cb_left)).pt(px(4.0)).child(CheckBox::new(cb_label, self.remove_data_and_user).id("deprov-rm-data").on_toggle(cx.msg_with(|on: &bool| DeprovMsg::ToggleRemoveData(*on)))),
            )
            .child(div().pl(px(cb_left + checkbox_hint_indent())).child(StringView::new(rm_hint).small(true).dim(true).wrap(true)));

        let mut col = div()
            .w_full()
            .flex()
            .flex_col()
            .gap(px(m::SPACING))
            .p(px(m::WINDOW_INSET))
            .child(StringView::new(deprovision_title(self.name_in_sentence())).bold(true).size(style::PLAIN_SIZE + 2.0).wrap(true))
            .child(StringView::new("Inspects the host first and shows every removal command before changing anything.").small(true).dim(true).wrap(true))
            .child(box_el);

        if let Some(err) = &self.form_error {
            col = col.child(inline_error(err.clone()));
        }

        col.child(button_row().pt(px(m::TIGHT)).child(Button::new("Cancel").on_click(cx.msg(DeprovMsg::Close))).child(Button::new("Inspect Host…").default(true).on_click(cx.msg(DeprovMsg::Inspect))))
            .into_element()
    }

    fn render_looking(&self, cx: &mut Cx<Self>) -> Element {
        let host = self.target_display_host();
        div()
            .w_full()
            .flex()
            .flex_col()
            .gap(px(m::SPACING))
            .p(px(m::WINDOW_INSET))
            .child(StringView::new(looking_at(self.name_in_sentence())).bold(true).size(style::PLAIN_SIZE + 2.0).wrap(true))
            .child(StatusBar::busy(self.phase).color(neutral_bar_color()).label("Checking Olo Agent Armada services, binaries, user account, and Olo\u{00a0}Rex"))
            .child(StringView::new(nothing_changed(self.last_request.as_ref().is_some_and(|r| r.target.is_local()), &host)).small(true).dim(true).cut(true).height(m::LABEL_ROW))
            .child(button_row().pt(px(m::TIGHT)).child(Button::new("Cancel").on_click(cx.msg(DeprovMsg::Back))))
            .into_element()
    }

    fn render_confirm(&self, probe: &DeprovisionProbe, steps: &[DeprovisionStep], cx: &mut Cx<Self>) -> Element {
        let host = self.target_display_host();
        let needs_pw = probe.needs_sudo_password(steps);
        let pw_empty = self.sudo_pw.read(cx).text().is_empty();
        let div_x = wizard_divider();
        let removes_user = steps.iter().any(|s| s.id == "rm-dedicated-user");
        let removes_state = steps.iter().any(|s| s.id == "rm-user-state");
        let has_leftover = probe.has_any_leftover_data_or_user();

        let confirm_title = if steps.is_empty() {
            // (Not "clean" where a record of Set Up's couldn't be read: what Deprovision keeps for it stands.)
            match (self.name_in_sentence(), (has_leftover && !self.remove_data_and_user) || probe.receipt_unread.any()) {
                (Some(name), true) => olo_kit::tr!("Nothing to Remove on {}", name),
                (Some(name), false) => olo_kit::tr!("{} Is Already Clean", name),
                (None, true) => olo_kit::tr!("Nothing to Remove on This Computer").to_owned(),
                (None, false) => olo_kit::tr!("This Computer Is Already Clean").to_owned(),
            }
        } else {
            deprovision_title(self.name_in_sentence())
        };

        let mut col = div()
            .w_full()
            .flex()
            .flex_col()
            .gap(px(m::SPACING))
            .p(px(m::WINDOW_INSET))
            .child(StringView::new(confirm_title).bold(true).size(style::PLAIN_SIZE + 2.0).wrap(true))
            .child(StringView::new(probe.summary_line(Some(&host))).small(true).dim(true).wrap(true));

        if steps.is_empty() {
            // (What was kept, in a whole sentence of its own for each: its verb agrees with it.)
            let kept_said = |remove_entry: bool| match (probe.dedicated_user_exists, probe.has_user_state_dir, remove_entry) {
                (true, true, true) => olo_kit::words::tr("No Olo Agent Armada binaries or systemd services are installed. The olo-agent-armada account and ~/.local/state/olo-armada were kept as requested. Click Remove Host to remove this entry from this computer, or go Back and check the removal box to delete them."),
                (true, true, false) => olo_kit::words::tr("No Olo Agent Armada binaries or systemd services are installed. The olo-agent-armada account and ~/.local/state/olo-armada were kept as requested. Go Back and check the removal box if you want to delete them."),
                (true, false, true) => olo_kit::words::tr("No Olo Agent Armada binaries or systemd services are installed. The olo-agent-armada account and /home/olo-agent-armada were kept as requested. Click Remove Host to remove this entry from this computer, or go Back and check the removal box to delete them."),
                (true, false, false) => olo_kit::words::tr("No Olo Agent Armada binaries or systemd services are installed. The olo-agent-armada account and /home/olo-agent-armada were kept as requested. Go Back and check the removal box if you want to delete them."),
                (false, true, true) => olo_kit::words::tr("No Olo Agent Armada binaries or systemd services are installed. ~/.local/state/olo-armada was kept as requested. Click Remove Host to remove this entry from this computer, or go Back and check the removal box to delete it."),
                (false, true, false) => olo_kit::words::tr("No Olo Agent Armada binaries or systemd services are installed. ~/.local/state/olo-armada was kept as requested. Go Back and check the removal box if you want to delete it."),
                (false, false, true) => olo_kit::words::tr("No Olo Agent Armada binaries or systemd services are installed. Existing state was kept as requested. Click Remove Host to remove this entry from this computer, or go Back and check the removal box to delete it."),
                (false, false, false) => olo_kit::words::tr("No Olo Agent Armada binaries or systemd services are installed. Existing state was kept as requested. Go Back and check the removal box if you want to delete it."),
            };
            // (Where Set Up's record couldn't be read, the account kept isn't said to be one from
            // before Set Up: the record's sentence says why it stays.)
            let unread = probe.receipt_unread.any();
            let empty_msg = match (has_leftover, self.remove_data_and_user, self.can_remove_entry) {
                (true, true, true) if unread => olo_kit::words::tr("No Olo Agent Armada binaries or systemd services remain on this host. Click Remove Host to remove it from this computer.").to_owned(),
                (true, true, false) if unread => olo_kit::words::tr("No Olo Agent Armada binaries or systemd services remain on this host.").to_owned(),
                (false, _, true) => olo_kit::words::tr("No Olo Agent Armada binaries, services, state, or dedicated account were found on this host. Click Remove Host to remove it from this computer.").to_owned(),
                (false, _, false) => if self.is_local {
                    olo_kit::words::tr("No Olo Agent Armada binaries, services, or state were found on this computer. Nothing needs to be removed.").to_owned()
                } else {
                    olo_kit::words::tr("No Olo Agent Armada binaries, services, state, or dedicated account were found on this host. Nothing needs to be removed.").to_owned()
                },
                (true, false, remove_entry) => kept_said(remove_entry).to_owned(),
                (true, true, true) => olo_kit::words::tr("No Olo Agent Armada binaries or systemd services remain on this host. The olo-agent-armada account already existed before setup and was left untouched. Click Remove Host to remove it from this computer.").to_owned(),
                (true, true, false) => olo_kit::words::tr("No Olo Agent Armada binaries or systemd services remain on this host. The olo-agent-armada account already existed before setup and was left untouched.").to_owned(),
            };
            col = col.child(StringView::new(empty_msg).wrap(true));
            if let Some(said) = crate::host_setup::deprovision_unread(probe, self.remove_data_and_user) {
                let p = theme::palette();
                col = col.child(StringView::new(said).small(true).color(crate::warning_ink_on(p.panel_background, &p)).wrap(true));
            }
        } else {
            let p = theme::palette();
            // Destructive BeOS warning banner explicitly naming what stops & gets deleted (B6).
            let pre_existing_user_kept = probe.dedicated_user_exists && self.remove_data_and_user && !removes_user && !probe.receipt_unread.any();
            let warn_detail = if removes_user {
                "Stops olo-armadad and all running agents, and permanently deletes the olo-agent-armada account, /home/olo-agent-armada, state, and logs. Olo\u{00a0}Rex and your own account are not touched."
            } else if removes_state {
                "Stops olo-armadad and all running agents, and deletes ~/.local/state/olo-armada. Olo\u{00a0}Rex, your repos, and your SSH keys are not touched."
            } else if pre_existing_user_kept {
                "Stops olo-armadad and removes Olo Agent Armada binaries and systemd units. The olo-agent-armada account existed before setup and will be left untouched. Olo\u{00a0}Rex is not touched."
            } else {
                "Stops olo-armadad and removes Olo Agent Armada binaries and systemd units. Existing state directories and Olo\u{00a0}Rex are left intact."
            };
            let mut warnings = vec![StringView::new(warn_detail).small(true).dim(true).wrap(true).into_element()];
            if let Some(warning) = probe.vault_warning(steps) {
                let text = match warning {
                    VaultWarning::DeleteAccount => "Removing this account permanently deletes the Vault’s passwords and keys on this host.",
                    VaultWarning::KeepService => "The Vault service and its passwords and keys stay on this host.",
                    VaultWarning::DeleteState => "Deleting this data permanently deletes the Vault’s passwords and keys on this host.",
                };
                warnings.push(StringView::new(text).small(true).wrap(true).into_element());
            }
            let warn_banner = crate::beos_alert_card_opt(
                "deprov-destructive-warn",
                "warning",
                WARNING_AMBER,
                if removes_user || removes_state { "Stops running agents and deletes Olo Agent Armada data" } else { "Stops running agents and removes Olo Agent Armada" },
                warnings,
                None,
            );
            col = col.child(warn_banner);
            // (What Set Up installed and gave for containers, and Deprovision leaves: said.)
            if let Some(left) = crate::host_setup::deprovision_leaves(probe, removes_user) {
                col = col.child(StringView::new(left).small(true).wrap(true));
            }
            // (A sudoers file of the agents' account's that no Set Up wrote, where the account
            // stays: left, and named in warning ink, as Set Up's Confirm page names it.)
            if let Some(said) = crate::host_setup::deprovision_leaves_sudoers(probe, removes_user) {
                let p = theme::palette();
                col = col.child(StringView::new(said).small(true).color(crate::warning_ink_on(p.panel_background, &p)).wrap(true));
            }
            // (A record of Set Up's there and unread: what Deprovision keeps for it, said once.)
            if let Some(said) = crate::host_setup::deprovision_unread(probe, self.remove_data_and_user) {
                let p = theme::palette();
                col = col.child(StringView::new(said).small(true).color(crate::warning_ink_on(p.panel_background, &p)).wrap(true));
            }

            let number_w = f32::from(style::text_width(format!("{}.", steps.len()), style::PLAIN_SIZE, style::ui_font(olo_kit::FontWeight::NORMAL))).ceil() + m::TIGHT;
            let mut list = div().flex().flex_col().w_full().p(px(10.0));
            for (idx, step) in steps.iter().enumerate() {
                if idx == 0 || steps[idx - 1].needs_root != step.needs_root {
                    let (who, how) = if step.needs_root && probe.is_root {
                        (olo_kit::words::tr("As root").to_owned(), root_sign_in(probe.is_local, &host))
                    } else if step.needs_root && probe.passwordless_sudo {
                        (olo_kit::words::tr("As root, with sudo").to_owned(), sudo_sign_in(probe.is_local, &host, &probe.login_user))
                    } else if step.needs_root {
                        (olo_kit::words::tr("As root, with sudo").to_owned(), olo_kit::tr!("Runs with sudo as {} using the password entered below.", probe.login_user))
                    } else {
                        (olo_kit::tr!("As {}", probe.login_user), olo_kit::words::tr("Runs as your user account without root privileges.").to_owned())
                    };
                    list = list
                        .children((idx > 0).then(|| div().h(px(m::SECTION)).flex_shrink_0()))
                        .child(StringView::new(who).bold(true).height(m::LABEL_ROW))
                        .child(div().h(px(2.0)).flex_shrink_0())
                        .child(separator())
                        .child(div().h(px(4.0)).flex_shrink_0())
                        .child(StringView::new(how).small(true).dim(true).wrap(true))
                        .child(div().h(px(m::TIGHT)).flex_shrink_0());
                } else {
                    list = list.child(div().h(px(m::TIGHT + 2.0)).flex_shrink_0());
                }

                let step_body = div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(px(2.0))
                    .child(StringView::new(step.title.clone()).bold(true).wrap(true))
                    .child(StringView::new(step.detail.clone()).small(true).dim(true).wrap(true))
                    .child(sunken_mono_well(&step.preview_cmd, 500 + idx, false));

                list =
                    list.child(div().w_full().flex().flex_row().items_start().child(div().w(px(number_w)).flex_shrink_0().child(StringView::new(format!("{}.", idx + 1)).wrap(true))).child(step_body));
            }
            // Size Confirm well cleanly to content for short plans and cap in a ScrollView for tall plans so warning card, Sudo Authentication, and buttons stay fixed inside 1280×800.
            let sections = steps.iter().enumerate().filter(|(i, s)| *i == 0 || steps[i - 1].needs_root != s.needs_root).count();
            let cmd_lines: usize = steps.iter().map(|s| s.preview_cmd.lines().count()).sum();
            let cap_h = if needs_pw { 245.0 } else { 340.0 };
            let est_h = estimate_steps_height(sections, steps.len(), cmd_lines);
            if est_h <= cap_h - 16.0 {
                col = col.child(sunken_panel_box("deprov-confirm-panel", list.into_element()));
            } else {
                col = col.child(div().w_full().h(px(cap_h)).child(ScrollView::new(&self.confirm_scroll).border(true).background(p.panel_background).child(list)));
            }
        }

        if needs_pw {
            let sudo_sec = div()
                .w_full()
                .flex()
                .flex_col()
                .pt(px(m::SECTION - m::SPACING))
                .child(StringView::new("Sudo Authentication").bold(true).height(m::LABEL_ROW))
                .child(div().h(px(2.0)).flex_shrink_0())
                .child(separator())
                .child(div().h(px(m::TIGHT)).flex_shrink_0())
                .child(TextControl::new(cx, &self.sudo_pw).label("Sudo Password:").divider(div_x))
                .child(
                    div().pl(px(div_x)).pt(px(2.0)).child(StringView::new(olo_kit::tr!("Passwordless sudo is off for {}. Used once and never saved.", probe.login_user)).small(true).dim(true).wrap(true)),
                );
            col = col.child(sudo_sec);
        }

        if let Some(err) = &self.form_error {
            col = col.child(inline_error(err.clone()));
        }

        let can_go = !needs_pw || !pw_empty;
        // (Back the default, Return's and Escape's, on the right, where what is asked removes:
        // Enter never deletes by mistake (B6). With nothing on the host to take away, Remove
        // Host was the default all the same, and removed the host from the list, found-3.)
        let buttons = if steps.is_empty() {
            if self.can_remove_entry {
                crate::keep_or_go(cx, Button::new("Remove Host").on_click(cx.msg(DeprovMsg::StartDeprovision)), "Back", DeprovMsg::Back).pt(px(m::TIGHT))
            } else {
                button_row().pt(px(m::TIGHT)).child(Button::new("Back").on_click(cx.msg(DeprovMsg::Back))).child(Button::new("Close").default(true).on_click(cx.msg(DeprovMsg::Close)))
            }
        } else {
            crate::keep_or_go(cx, Button::new("Deprovision Host").enabled(can_go).on_click(cx.msg(DeprovMsg::StartDeprovision)), "Back", DeprovMsg::Back).pt(px(m::TIGHT))
        };
        col.child(buttons).into_element()
    }

    fn render_working(&self, steps: &[DeprovisionStep], at: usize, done_count: usize, said: &str, stopping: bool, cx: &mut Cx<Self>) -> Element {
        let total = steps.len().max(1);
        let cur_title = steps.get(at).map(|s| s.title.clone()).unwrap_or_else(|| olo_kit::words::tr("Cleaning up").into());
        let bar = StatusBar::new((at as f32 + 0.15) / total as f32).color(neutral_bar_color()).label(cur_title).trailing(olo_kit::tr!("{} of {}", (at + 1).min(total), total));
        let under = if stopping {
            StringView::new("Stopping after this step…").small(true).dim(true).cut(true).height(m::LABEL_ROW)
        } else {
            StringView::new(if said.is_empty() { " ".to_owned() } else { said.to_owned() }).mono(true).small(true).dim(true).cut(true).height(m::LABEL_ROW)
        };

        let mut checklist = div().w_full().flex().flex_col().gap(px(4.0)).p(px(8.0));
        for (idx, step) in steps.iter().enumerate() {
            let is_done = idx < done_count;
            let is_active = idx == at;
            let mark = step_mark_dot(is_done, is_active, 100 + idx);
            let title_sv = if is_active {
                StringView::new(step.title.clone()).bold(true).cut(true).height(m::LABEL_ROW)
            } else if is_done {
                StringView::new(step.title.clone()).cut(true).height(m::LABEL_ROW)
            } else {
                StringView::new(step.title.clone()).dim(true).cut(true).height(m::LABEL_ROW)
            };
            checklist = checklist.child(div().w_full().flex().flex_row().items_center().gap(px(m::TIGHT)).child(mark).child(div().flex_1().min_w_0().child(title_sv)));
        }

        div()
            .w_full()
            .flex()
            .flex_col()
            .gap(px(m::SPACING))
            .p(px(m::WINDOW_INSET))
            .child(
                StringView::new(match self.name_in_sentence() {
                    Some(name) => olo_kit::tr!("Deprovisioning {}…", name),
                    None => olo_kit::tr!("Deprovisioning This Computer…").to_owned(),
                })
                .bold(true)
                .size(style::PLAIN_SIZE + 2.0)
                .wrap(true),
            )
            .child(bar)
            .child(under)
            .child(sunken_box("deprov-working-well", checklist.into_element()))
            .child(button_row().pt(px(m::TIGHT)).child(Button::new("Stop After This Step").enabled(!stopping).on_click(cx.msg(DeprovMsg::StopAfterStep))))
            .into_element()
    }

    fn render_done(&self, success: &DeprovisionSuccess, cx: &mut Cx<Self>) -> Element {
        let mut rows: Vec<(&'static str, String)> = Vec::new();
        if !success.any_step_ran {
            rows.push(("Host Status:", olo_kit::words::tr("Already clean").into()));
        }
        if success.removed_daemon_or_cli {
            rows.push(("Daemon & CLI:", olo_kit::words::tr("Stopped and removed").into()));
        }
        if success.removed_linger {
            rows.push(("Systemd Linger:", olo_kit::words::tr("Restored to off").into()));
        }
        if success.removed_sudoers {
            rows.push(("Sudoers Drop-In:", olo_kit::words::tr("/etc/sudoers.d/olo-agent-armada removed").into()));
        }
        if success.put_back_limits {
            rows.push(("Limits:", olo_kit::words::tr("Put back, where still Set Up\u{2019}s").into()));
        }
        if success.removed_dedicated_user {
            rows.push(("Host Account:", olo_kit::words::tr("olo-agent-armada and home directory removed").into()));
        } else if let Some(reason) = success.kept_dedicated_user {
            let desc = match reason {
                KeptReason::ByRequest => "olo-agent-armada and /home/olo-agent-armada kept as requested",
                KeptReason::ExistedBefore => "olo-agent-armada existed before setup (left untouched)",
            };
            rows.push(("Host Account:", olo_kit::words::tr(desc).into()));
        }
        if success.removed_user_state {
            rows.push(("State & Logs:", olo_kit::words::tr("~/.local/state/olo-armada removed").into()));
        } else if success.kept_user_state {
            rows.push(("State & Logs:", olo_kit::words::tr("~/.local/state/olo-armada kept as requested").into()));
        }
        if self.can_remove_entry {
            rows.push(("Host List:", olo_kit::words::tr("Removed from this computer").into()));
        }
        if success.rex_untouched {
            rows.push(("Olo Rex:", olo_kit::words::tr("Untouched").into()));
        }

        let body_text = if !success.any_step_ran {
            olo_kit::words::tr("No Olo Agent Armada installation was found on this host.")
        } else if success.kept_dedicated_user == Some(KeptReason::ByRequest) {
            olo_kit::words::tr("Olo Agent Armada binaries and systemd units have been removed. The olo-agent-armada account and /home/olo-agent-armada were kept as requested.")
        } else if success.kept_dedicated_user == Some(KeptReason::ExistedBefore) {
            olo_kit::words::tr("Olo Agent Armada has been removed from this host. The olo-agent-armada account existed before setup and was left untouched.")
        } else if success.kept_user_state {
            olo_kit::words::tr("Olo Agent Armada binaries and systemd units have been removed. ~/.local/state/olo-armada was kept as requested.")
        } else {
            olo_kit::words::tr("Olo Agent Armada has been removed from this host.")
        };
        // (The entry's going, a sentence after the rest: its own words, joined as the language joins them.)
        let body_text = if self.can_remove_entry { olo_kit::tr!("{} Its saved entry has been removed from this computer.", body_text) } else { body_text.to_owned() };

        AlertFrame::new("info")
            .child(alert_title(if self.this_computer { olo_kit::tr!("This Computer Deprovisioned").to_owned() } else { olo_kit::tr!("{} Deprovisioned", success.label) }))
            .child(div().h(px(m::TIGHT)).flex_shrink_0())
            .child(StringView::new(body_text).wrap(true))
            .child(div().h(px(m::SPACING)).flex_shrink_0())
            .child(key_value_well("deprov-done-well", &rows))
            .child(div().h(px(m::SPACING)).flex_shrink_0())
            .child(button_row().child(Button::new("Done").default(true).on_click(cx.msg(DeprovMsg::Close))))
            .into_element()
    }

    fn render_failed(&self, failure: &SetupFailure, cx: &mut Cx<Self>) -> Element {
        if let Some(key) = HostKey::in_error(&failure.output) {
            return unknown_host_alert(&key, cx.msg(DeprovMsg::Back), cx.msg(DeprovMsg::TrustHost(Box::new(key.clone()))), KeyCard::default());
        }
        let icon = if failure.is_cant { "warning" } else { "stop" };
        let mut frame = AlertFrame::new(icon).child(alert_title(failure.title.clone())).child(div().h(px(m::TIGHT)).flex_shrink_0()).child(StringView::new(failure.detail.clone()).wrap(true));
        if !failure.completed_steps.is_empty() {
            let heading = if failure.title == olo_kit::words::tr("Setup Stopped") || failure.title == olo_kit::words::tr("Deprovision Stopped") { "Completed before stopping:" } else { "Completed before failure:" };
            frame = frame.child(div().h(px(m::TIGHT)).flex_shrink_0()).child(render_completed_steps_box("deprov-partial-done", heading, &failure.completed_steps));
        }
        if !failure.output.trim().is_empty() {
            frame = frame.child(div().h(px(m::TIGHT)).flex_shrink_0()).child(sunken_mono_well(failure.output.trim(), 998, true));
        }
        let buttons = if failure.is_cant {
            button_row().child(Button::new("Back").default(true).on_click(cx.msg(DeprovMsg::Back)))
        } else if !failure.changed_host {
            button_row().child(Button::new("Try Again").on_click(cx.msg(DeprovMsg::TryAgain))).child(Button::new("Back").default(true).on_click(cx.msg(DeprovMsg::Back)))
        } else {
            button_row().child(Button::new("Back").on_click(cx.msg(DeprovMsg::Back))).child(Button::new("Try Again").default(true).on_click(cx.msg(DeprovMsg::TryAgain)))
        };
        frame.child(div().h(px(m::SPACING)).flex_shrink_0()).child(buttons).into_element()
    }
}

impl View for HostDeprovisionWizard {
    type Message = DeprovMsg;

    fn window_closing(&mut self, cx: &mut Cx<Self>) {
        self.stop_flag.store(true, Ordering::SeqCst);
        self.set_busy_timer(false, cx);
    }

    fn message(&mut self, msg: DeprovMsg, cx: &mut Cx<Self>) {
        match msg {
            DeprovMsg::SetAuthKind(i) => {
                self.auth_kind = AuthKind::ALL.get(i).copied().unwrap_or(AuthKind::Auto);
                self.form_error = None;
                cx.invalidate();
            }
            DeprovMsg::ChooseKeyFile => {
                let to = cx.messenger();
                crate::host_setup::choose_key_file(move |path| {
                    to.send(DeprovMsg::KeyFileChosen(path));
                });
            }
            DeprovMsg::KeyFileChosen(path) => {
                self.key_file.update(cx, |f, cx| f.set_text(path, cx));
                self.form_error = None;
                cx.invalidate();
            }
            DeprovMsg::ToggleRemoveData(on) => {
                self.remove_data_and_user = on;
                cx.invalidate();
            }
            DeprovMsg::FieldChanged => {
                if self.form_error.is_some() {
                    self.form_error = None;
                    cx.invalidate();
                } else if matches!(self.stage, DeprovStage::Confirm { .. }) {
                    cx.invalidate();
                }
            }
            DeprovMsg::Inspect => self.begin_inspect(cx),
            DeprovMsg::InspectResult(turn, res) => {
                if turn != self.turn {
                    return;
                }
                self.set_busy_timer(false, cx);
                match res {
                    Ok((probe, steps)) => {
                        let needs_pw = probe.needs_sudo_password(&steps);
                        self.confirm_scroll.set_offset(cx, point(px(0.0), px(0.0)));
                        self.stage = DeprovStage::Confirm { probe, steps };
                        if needs_pw {
                            self.sudo_pw.focus(cx);
                        }
                    }
                    Err(failure) => self.stage = DeprovStage::Failed { failure },
                }
                cx.invalidate();
            }
            DeprovMsg::StartDeprovision => self.begin_execute(cx),
            DeprovMsg::Progress(turn, prog) => {
                if turn != self.turn {
                    return;
                }
                if let DeprovStage::Working { at, done_count, said, .. } = &mut self.stage {
                    match prog {
                        SetupProgress::StepStarted { index } => {
                            *at = index;
                            said.clear();
                        }
                        SetupProgress::OutputLine { line } => {
                            *said = line;
                        }
                        SetupProgress::StepDone { index } => {
                            *done_count = (*done_count).max(index + 1);
                        }
                    }
                    cx.invalidate();
                }
            }
            DeprovMsg::DeprovResult(turn, res) => {
                if turn != self.turn {
                    return;
                }
                self.set_busy_timer(false, cx);
                match res {
                    Ok(success) => {
                        (self.on_complete)(success.host_id.clone());
                        self.stage = DeprovStage::Done { success };
                    }
                    Err(failure) if failure.sudo_rejected => {
                        if let Some((probe, steps)) = self.last_confirm.take() {
                            self.stage = DeprovStage::Confirm { probe, steps };
                            self.form_error = Some(failure.detail);
                            self.sudo_pw.update(cx, |f, cx| f.set_text("", cx));
                            self.sudo_pw.focus(cx);
                        } else {
                            self.stage = DeprovStage::Failed { failure };
                        }
                    }
                    Err(failure) => self.stage = DeprovStage::Failed { failure },
                }
                cx.invalidate();
            }
            DeprovMsg::StopAfterStep => {
                self.stop_flag.store(true, Ordering::SeqCst);
                if let DeprovStage::Working { stopping, .. } = &mut self.stage {
                    *stopping = true;
                }
                cx.invalidate();
            }
            DeprovMsg::Back => {
                self.turn += 1;
                self.stop_flag.store(true, Ordering::SeqCst);
                self.set_busy_timer(false, cx);
                self.form_error = None;
                self.confirm_scroll.set_offset(cx, point(px(0.0), px(0.0)));
                self.stage = DeprovStage::Configure;
                cx.invalidate();
            }
            DeprovMsg::TryAgain => self.begin_inspect(cx),
            DeprovMsg::TrustHost(key) => {
                // (Not remembered: looked at again, it is asked about again.)
                let _ = key.trust();
                self.begin_inspect(cx);
            }
            DeprovMsg::Tick => {
                self.phase += 0.017;
                cx.invalidate();
            }
            DeprovMsg::Close => {
                self.stop_flag.store(true, Ordering::SeqCst);
                self.set_busy_timer(false, cx);
                cx.close_window();
            }
        }
    }

    fn body(&mut self, cx: &mut Cx<Self>) -> Element {
        let content = match self.stage.clone() {
            DeprovStage::Configure => self.render_configure(cx),
            DeprovStage::Looking => self.render_looking(cx),
            DeprovStage::Confirm { probe, steps } => self.render_confirm(&probe, &steps, cx),
            DeprovStage::Working { steps, at, done_count, said, stopping } => self.render_working(&steps, at, done_count, &said, stopping, cx),
            DeprovStage::Done { success } => self.render_done(&success, cx),
            DeprovStage::Failed { failure } => self.render_failed(&failure, cx),
        };
        crate::dialog_csd_wrap(&deprovision_title(self.name_in_sentence()), "host-deprov-border", content, cx)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::projects::test_host::{ask, press_key};

    /// The deprovision wizard's question, with nothing on the host to take away, asks
    /// Remove Host (from this computer's list) with Back on the right, the default: a Return
    /// and an Escape go back, and nothing is removed. (Fault: Remove Host was the default:
    /// found-3.)
    #[test]
    fn removing_a_hosts_entry_goes_back_at_return_and_at_escape() {
        let _lint = olo_kit::lint::Lint::new();
        let host = HostDeprovisionWizard::preview_host();
        let window = olo_kit::open_window(WindowOptions::new("Deprovision build-box", WIZARD_WIDTH, 500.0), move |cx| HostDeprovisionWizard::new(host, true, Arc::new(|_| {}), cx));
        let probe = Box::new(crate::host_setup::parse_deprovision_probe("", false));
        for key in ["enter", "escape"] {
            let probe = probe.clone();
            ask(&window, move |w, cx| {
                let turn = w.turn;
                w.message(DeprovMsg::InspectResult(turn, Ok((probe, Vec::new()))), cx);
            });
            let nodes = olo_kit::lint::nodes(&window);
            let at = |name: &str| nodes.iter().find(|n| n.role == "Button" && n.name.as_deref() == Some(name)).map(|n| n.x).unwrap_or_else(|| panic!("no {name}"));
            assert!(at("Remove Host") < at("Back"), "Back isn't on the right");
            press_key(&window, key);
            assert!(ask(&window, |w, _| matches!(w.stage, DeprovStage::Configure)), "{key} didn't go back");
        }
        window.close();
    }
}
