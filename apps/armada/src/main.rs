//! Olo Agent Armada — cross-platform multi-user desktop client for persistent
//! agent fleets (`claude`, `codex`, `agy`, `pi`), daemon-owned jobs & counted
//! resource slots, remote Host Token Pool management, and remote Host Agent
//! Screens viewing & interaction.
//!
//! Runs natively on Olo Desktop AND as a zero-dependency standalone binary on
//! any Linux Wayland x86_64 desktop or macOS ARM64 (with bundled Noto Sans/Mono
//! fonts, SVG icons, `libghostty-vt`, and `op` CLI SSH key lookup).

#[cfg(test)]
mod account_tests;
mod activity_preview;
mod activity_tab;
mod advanced;
mod agent_head;
mod agent_request;
mod arrivals;
mod assets;
mod attachments;
mod badges;
mod board;
mod brings_said;
mod config;
mod connections;
mod elevation;
mod fleet;
mod file_manager;
mod file_manager_pane;
mod glibc_compat;
mod home_upload;
mod host_dialog;
mod host_setup;
mod host_wizard;
mod integrations_tab;
mod jobs_view;
mod keyboard;
mod keys_channel;
mod launch_lead_dialog;
mod change_harness_dialog;
mod goal_dialog;
mod message_row;
mod helm;
mod navigation;
mod people;
mod pin_draw;
mod pin_pictures;
mod pins;
mod ports;
mod ports_view;
mod program_dialog;
mod provider_login_dialog;
mod account_dialog;
mod provider_accounts;
mod private_login;
mod providers;
mod project_dialog;
mod project_picker;
mod projects;
mod pushed;
mod quick_answers;
mod remote_folder_dialog;
mod remove_agent;
mod saving;
mod screens_host;
mod screens_tab;
mod settings_notice;
mod shell;
mod sidebar_filter;
#[cfg(test)]
mod table_sorts;
mod term_sync;
mod terminal_copies;
mod terminal_view;
#[cfg(test)]
#[path = "../../../tools/dev/test_language.rs"]
mod test_language;
#[cfg(test)]
mod test_dir;
mod transfers;
mod transport;
mod update_bar;
mod vault_add_dialog;
mod vault_import_dialog;
mod vault_tab;

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::rc::Rc;
use std::sync::Arc;

use olo_armada_proto::{
    AgentState, AgentView, AgyAuthStatus, AuthLevel, BoardEntry, BoardSection, CliKind, DaemonStatus, Effort, JobRecord, JobStatus, MessageEnvelope, PoolStatus, PresenceEntry, ProviderConfigInfo,
    RemoteScreenInfo, Request, ResponseData, ServerPush, SkillsStand, LockInfo, SlotInfo, TargetSelector, TreeSummary, UserIdentity, UserProfile, VaultItemSummary, VaultShare, VaultSnapshot, VaultStorage,
};
use olo_kit::{
    Bounds, Child, Cx, Element, FontWeight, Hsla, InteractiveElement as _, IntoElement, Menu, MenuBar, MouseButton, Painter, ParentElement as _, PathBuilder, Pixels, SharedString, Styled as _, View,
    WindowOptions, canvas, div, fill, icons, metrics as m, open_window, point, px, size, style, theme,
    widgets::{
        ArrowButton, Button, Cell, CheckBox, Column, ColumnListView, Front, Light, ListModel, MenuField, Panes, SidePane, SortKey, StringView, TextControl, TextField, TextFieldEvent, button_row,
        divider_for, level_bar, side_divider_within,
    },
};
use olo_theme::{Rgba, ThemeMode};
use serde::{Deserialize, Serialize};

use crate::config::{AppFiles, ClientConfig, HostEntry, LocalUserConfig, Settings, load_config, load_settings_at, save_config_at};
use crate::host_dialog::ManageHostsDialog;
use crate::host_wizard::{HostDeprovisionWizard, HostSetupWizard};
use crate::launch_lead_dialog::LaunchLeadDialog;
use crate::provider_login_dialog::ProviderLoginDialog;
use crate::providers::{PoolPane, ProvidersMsg};
use crate::remote_folder_dialog::RemoteFolderDialog;
use crate::settings_notice::SettingsNotice;
use crate::terminal_view::{Lock, LockSay, Redirect, TerminalEvent, TerminalView};
use crate::transport::ArmadaConn;
use crate::vault_import_dialog::VaultImportDialog;
use olo_kit::widgets::WARNING_AMBER;

const APP_ID: &str = "olo.armada";

/// What a terminal (a shell the daemon keeps on the host) is told apart from an agent by.
/// (Every terminal is in a project, as every agent is: ARMADA-HOST-12.)
use olo_armada_proto::TERMINAL_ROLE;
/// How long the status line says what became of something the person did: a success long
/// enough to see, a failure long enough to read a sentence the host said. Neither for good.
const SAID_FOR: std::time::Duration = std::time::Duration::from_secs(6);
const FAILED_FOR: std::time::Duration = std::time::Duration::from_secs(20);
/// How long an action waits for its host's answer before the status line says it waits.
const WAIT_SAID_AFTER: std::time::Duration = std::time::Duration::from_secs(1);
/// The width under which Auto Approve's countdown says its short words ("Yes in 8 s"), as
/// Terminal's.
const COUNTDOWN_SHORT: f32 = 480.0;
/// What Auto Approve's countdown box takes besides its words (its Stop, gap and padding):
/// the words of a request no box is tied to are cut to what is left of the terminal's width.
const COUNTDOWN_BESIDES: f32 = 72.0;
const MIN_WIDTH: f32 = 346.0;
/// The window's least height: what holds its tightest page whole, the agent's head given
/// way to a box taller than its terminal, its words two rows, the terminal's least and the
/// message bar (222 points with the window's own rows; at 220 Send ran 2 past the tab's
/// foot, B4), with room for the rounding of other scales. A horizontal third of the
/// smallest screen holds it.
const MIN_HEIGHT: f32 = 230.0;
const SIDEBAR_DEFAULT: f32 = 244.0;
const SIDEBAR_MIN: f32 = 204.0;
const REST_MIN: f32 = 470.0;
const GUTTER: f32 = 20.0;
/// A window shorter than this is tight: its pages 4 pt from its bottom edge, no status line.
pub(crate) const TIGHT_WINDOW_H: f32 = 270.0;
/// The least the sidebar's list of agents is given beside the host's warnings: three rows
/// and its frame.
const SIDEBAR_LIST_LEAST: f32 = 3.0 * 40.0 + 4.0;
/// The turning ring under a project's or a host's name while it is read, in points.
const READING_RING: f32 = 16.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum MainTab {
    #[default]
    Agent,
    Board,
    Pins,
    Vault,
    Integrations,
    TokenPool,
    Screens,
    Activity,
}

impl MainTab {
    const ALL: [MainTab; 8] = [MainTab::Agent, MainTab::Board, MainTab::Pins, MainTab::Vault, MainTab::Integrations, MainTab::TokenPool, MainTab::Screens, MainTab::Activity];

    fn index(self) -> usize {
        Self::ALL.iter().position(|tab| *tab == self).unwrap_or(0)
    }

    fn from_index(i: usize) -> Self {
        Self::ALL.get(i).copied().unwrap_or(Self::Agent)
    }
}

/// How long a host's folders stream is kept after its last file manager closes: one opened
/// again at once finds it open.
const FILES_LINGER: std::time::Duration = std::time::Duration::from_secs(20);

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
struct SavedWindowState {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    manage_hosts: Option<host_dialog::Draft>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    navigation: Option<navigation::Saved>,
    host_id: Option<String>,
    tree_id: Option<String>,
    agent_handle: Option<String>,
    tab: MainTab,
    sidebar_width: Option<f32>,
    sidebar_collapsed: bool,
    /// Which view of Status (the list, the board, the fleet, the jobs): none in what an
    /// older build saved. (Their order is the saved state's: Jobs is fourth.)
    #[serde(default)]
    board_view: usize,
    #[serde(default)]
    integrations: Vec<integrations_tab::Place>,
    /// How the person sorted each of the window's other tables (by its list's id): its
    /// column's English title (a pin's table's, "pin/PROJECT/PIN/…": as its agent gave it), and
    /// ascending. None in what an older build saved.
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    table_sorts: std::collections::BTreeMap<String, (String, bool)>,
    /// The Jobs view's own (its list's width, search, sort, the job chosen): none in what
    /// an older build saved.
    #[serde(default)]
    jobs: Option<crate::jobs_view::Kept>,
    /// The order the person chose for Activity's list (none: newest first, and in what an
    /// older build saved).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    activity_sort: Option<olo_armada_proto::activity::ActivitySort>,
    /// Activity's preview pane: its height and whether it was put away (none in what an
    /// older build saved).
    #[serde(default)]
    activity_split: Option<(f32, bool)>,
    /// What was written in the message bar to each agent and not yet sent.
    #[serde(default)]
    message_drafts: std::collections::HashMap<String, String>,
    /// What was written in Status's message bar, a draft a project, and not yet sent.
    #[serde(default)]
    status_drafts: std::collections::HashMap<String, String>,
    /// And in the Agent Pins tab's, a draft a project.
    #[serde(default)]
    pins_drafts: std::collections::HashMap<String, String>,
    /// Status's pane of the selected item: its height and whether it was put away (none
    /// in what an older build saved).
    #[serde(default)]
    status_split: Option<(f32, bool)>,
    /// The agents whose terminals the person unlocked (by their draft's key): kept through
    /// an in-place reload, which isn't the person leaving; never across quitting, nor onto
    /// an agent screen.
    #[serde(default)]
    unlocked_terminals: Vec<String>,
    /// The file managers open, in the order opened (none in what an older build saved).
    #[serde(default)]
    file_managers: Vec<crate::file_manager::Kept>,
    /// Which of them was shown, where one was.
    #[serde(default)]
    file_manager_shown: Option<usize>,
    /// Whether the file managers show hidden files.
    #[serde(default)]
    hidden_files: bool,
    /// The project sidebar's active search query (kept across reload; starts empty on project switch).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    sidebar_query: String,
    /// Whether the project sidebar shows stopped rows (kept across project switches and restarts).
    #[serde(default)]
    sidebar_show_stopped: bool,
    /// Folded agent handles per host/project key (`host\0tree`).
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    sidebar_folds: std::collections::BTreeMap<String, Vec<String>>,
    /// Agent Screens search query (kept across reload; starts empty on project switch).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    screens_query: String,
    /// Whether Agent Screens shows stopped screens (kept across project switches and restarts,
    /// independent of the sidebar's Show Stopped).
    #[serde(default)]
    screens_show_stopped: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    screen: Option<screens_tab::SavedScreen>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum InlineSheet {
    None,
    FillScreenVault,
}

#[derive(Default)]
enum FillTargetState {
    #[default]
    Unchecked,
    Checking,
    Ready(olo_screen_fill_wire::Target),
    Typing,
    Refused(olo_screen_fill_wire::Report),
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum ConfirmAction {
    RemoveVaultItem {
        item_id: String,
        title: String,
        /// What the question says of it ([`crate::vault_tab::removal_said`]).
        said: &'static str,
    },
    RemoveVaultItems { tree_id: String, item_ids: Vec<String> },
    /// Stopped screens and everything each kept, to the host's Trash: each by its name and
    /// the name it is shown by.
    DeleteScreens { targets: crate::screens_tab::ScreenTargets },
    /// Jobs' runs ended where they run, or their waits for their turn (Status ▸ Jobs): each
    /// by its id and name.
    CancelJobs { jobs: Vec<(String, String)> },
    /// Several entries of Status's List or Board done with, by id (one is dismissed with
    /// no question, as Complete Item was).
    DismissBoardEntries { ids: Vec<String> },
}

/// What a daemon action's toast says when it went: words of the app's own, or the
/// daemon's answer in words (a stop's: it may have waited behind a restart), the app's own
/// where it gives none (a host from before, whose stop answers with its agents).
enum ActionSaid {
    CodexEffort,
    Ours(String),
    Daemons { otherwise: String },
    /// How many jobs the host's answer has, in `words::count`'s words (`one`, `many`): what
    /// an archive asked of the host for "every ended job" did, which only the host knows.
    Jobs { one: &'static str, many: &'static str },
}

impl<T: Into<String>> From<T> for ActionSaid {
    fn from(text: T) -> Self {
        ActionSaid::Ours(text.into())
    }
}

/// What an attach of an agent's terminal was answered with.
#[derive(Clone, Debug)]
enum AttachAnswer {
    /// Its snapshot (`seq`: the number of the last change of its screen it holds; none
    /// from a daemon that doesn't number them).
    Snapshot { pty_id: String, seq: Option<u64>, bytes: Vec<u8> },
    /// Its program in the middle of writing a sequence past the host's wait: asked again
    /// when it next writes.
    Refused,
    /// The host has withdrawn access to the terminal.
    Denied(String),
    /// No terminal to show: what is said in its place.
    Said(String),
    /// No answer at all, or a fault said on the status line.
    Failed,
}

struct ProjectStart {
    from: std::sync::Weak<ArmadaConn>,
    tree: String,
    name: String,
    ids: Vec<String>,
}

#[derive(Clone)]
enum Msg {
    Helm(helm::Message),
    Go(isize),
    ResumeVisit(u64, bool),
    VisitReady(u64, std::sync::Weak<ArmadaConn>, Result<Option<Box<navigation::Loaded>>, ()>),
    /// The status line's people pressed, where they are: the list of who is here.
    WhosHere(Bounds<Pixels>),
    /// A person chosen from that list (their handle): what they have in front of them now,
    /// shown here too (the agent, or the tab, and the tree).
    GoToPerson(String),
    SelectHost(usize),
    SelectTree(usize),
    SelectAgentRow,
    /// Sidebar search field changed by typing, suggestion, or clear.
    SidebarSearched,
    /// Sidebar filter text set from the Filter menu or Clear Filter button.
    SidebarFiltered(String),
    /// Toggle whether the sidebar tree shows stopped rows.
    SidebarShowStopped(bool),
    /// Toggle fold on a parent row (second bool: recursive for Option-click).
    ToggleFold(crate::sidebar_filter::RowKey, bool),
    /// Fold (`true`) or expand (`false`) every foldable row in the active project.
    FoldAll(bool),
    /// Left / Right key navigation in the sidebar tree (`true` = Right, `false` = Left).
    TreeStep(bool),
    /// The project shown's agent of this handle, shown (Show Lead).
    ShowAgent(String),
    /// An agent's row pressed, or opened (Return, a double click): its terminal takes the
    /// keyboard. (The arrow keys walking the tree select without either.)
    AgentRowChosen,
    SelectTab(usize),
    PaneMoved,
    ShowSidebar,
    OpenManageHosts,
    OpenSetupWizard(bool),
    OpenSetupConfirmPreview(bool),
    /// Set-up run again for the host connected to: its daemon updated, what it lacks added.
    UpdateHost,
    /// The passwordless sudo an earlier Set Up gave the agents' account on the host shown:
    /// kept, for this host alone (said over the agents' list no more), or taken back (Set Up
    /// for the host, Take Back ticked).
    KeepAgentsSudo,
    TakeBackAgentsSudo,
    /// The folder limits no build keeps taken out of every stored manifest and kind that
    /// names them (`Request::PathLimitsRemove`).
    RemovePathLimits,
    OpenDeprovisionWizard,
    OpenDeprovisionPreview(host_setup::VaultWarning),
    HostsUpdated(Vec<HostEntry>, Option<String>, LocalUserConfig, host_dialog::Change),
    HostSaved(HostEntry, LocalUserConfig),
    HostDeprovisioned(String),
    /// Start Fresh… on the notice that the settings file didn't read: its question.
    StartFresh,
    /// The question's Cancel: the file kept, nothing saved.
    KeepUnread,
    /// The question's Start Fresh: the file put aside, and the settings saved from now on.
    PutAside,
    /// Close on the notice that says where the file was put.
    CloseFreshNotice,
    /// The notice's title in the menu bar's line, clicked: its whole shown below the bar, or
    /// put away.
    ShowSettingsNotice,
    /// Close on the notice's whole, shown from the menu bar's line.
    HideSettingsNotice,
    OpenProviderLoginDialog(CliKind),
    ProviderAuthUpdated(u64, CliKind, AgyAuthStatus),
    SetProviderPool(CliKind, bool),
    /// The Launch Lead Agent dialog, its harness chosen where one is given.
    OpenLaunchLeadDialog(Option<CliKind>),
    /// New Project…, Rename Project…, Project Folder… (the project shown's).
    OpenNewProject,
    OpenRenameProject,
    ChooseProjectFolder,
    /// A folder chosen for project `.1`, on that connection.
    ProjectFolderChosen(std::sync::Weak<ArmadaConn>, String, String),
    /// Only New Project can select a project. It carries the choice number from when the dialog opened.
    ProjectMade(std::sync::Weak<ArmadaConn>, String, Vec<TreeSummary>, Option<u64>),
    /// Project `.1` given another folder, or not: the host's projects, or its words.
    ProjectMoved(std::sync::Weak<ArmadaConn>, String, Result<Vec<TreeSummary>, String>),
    /// A lead launched on a connection (taken only while it is still the app's).
    LeadLaunched(std::sync::Weak<ArmadaConn>, Box<AgentView>),
    /// A terminal on the host, in the project shown, in the folder given (else the project's).
    NewTerminal(Option<String>),
    /// A folder chosen for a new terminal, with the connection and the project it was chosen
    /// in: by then another host's, a terminal opened there, in a folder of the same name.
    NewTerminalIn(std::sync::Weak<ArmadaConn>, String, String),
    ChooseTerminalFolder,
    /// A terminal opened on a connection (taken only while it is still the app's).
    TerminalOpened(std::sync::Weak<ArmadaConn>, Result<Box<AgentView>, String>),
    ToggleAgentAutoApprove(bool),
    ToggleAgentKeepGoing(bool),
    ChangeAnswered(Arc<agent_head::Question>, bool),
    ProjectStartAnswered(Arc<ProjectStart>, bool),
    /// What the terminal shown told the window (typing it refused, locked, unlocked).
    Terminal(TerminalEvent),
    /// Unlock the terminal shown (asking first), or lock it again.
    ToggleTerminalLock,
    ElevationChoose(u32),
    ElevationPick(elevation::Target),
    ElevationStart(elevation::Target, elevation::Credentials),
    ElevationResult(elevation::Target, Result<(), elevation::Failure>),
    ElevationEnd,
    ElevationEnded(String, Result<(), String>),
    /// A named key sent to the agent shown through its daemon, with the words of what it
    /// does there (Agent ▸ Interrupt, Agent ▸ Send Key).
    SendKey(String, String),
    /// The agent shown's own window of settings.
    OpenAdvanced,
    StartupShown(Option<String>),
    /// An agent's row's own menu asked for, where.
    AgentRowContext(usize, olo_kit::Point<olo_kit::Pixels>),
    /// The side list's own menu asked for past its rows, where: what its New ▾ makes.
    SideListContext(olo_kit::Point<olo_kit::Pixels>),
    /// Table `.0` sorted by the person: by the column of that English title, and ascending
    /// (none: in the order the window has its rows) ([`sorts`]).
    TableSorted(&'static str, Option<(String, bool)>),
    /// A file manager's view asked something, or folders followed changed.
    FileManager(crate::file_manager::Told),
    HomeUpload(home_upload::Told),
    /// A while after a host's last file manager closed: its stream let go, if none has
    /// been opened since.
    FileManagersGone(String),
    /// What the host (none: none was asked) said of a path a terminal asked of, written as
    /// the `String` says ([`ArmadaApp::look_path`]).
    PathLooked(crate::file_manager_pane::PathsOf, String, crate::terminal_view::PathLook, Option<String>),
    /// Armada ▸ New File Manager.
    NewFileManager,
    /// A command of a menu's (a row's own menu shares the Agent menu's).
    RunCommand(String),
    CopyAgentReference { text: String, handle: String },
    OpenVaultImportDialog,
    OpenVaultAddDialog,
    /// An item the host has put in the Vault, from this app: imported (true) or added by hand.
    VaultItemLanded(u64, VaultItemSummary, bool),
    RemoveSelectedVaultItem,
    /// The Vault tab's notice of the update that shared it with every agent, closed.
    CloseVaultNotice,
    /// The fill sheet's item, by the id of the one its menu showed at that row.
    SelectFillVaultItem(Option<String>),
    /// Attach `.1` of an agent's terminal (tree, handle) answered, over the connection it
    /// was asked of.
    Attached(std::sync::Weak<ArmadaConn>, u64, String, String, AttachAnswer),
    QuickAction(quick_answers::Action),
    QuickPanel(quick_answers::panel::Command),
    QuickReply(std::sync::Weak<ArmadaConn>, u64, olo_armada_proto::quick::Status),
    /// Resize `.0` of the terminal shown answered by its host: set (its screen made that
    /// size and pushed before the answer), or not.
    PtyResizeAnswered(u64, bool),
    /// A screen's agent's vault, as the daemon gave it for the fill sheet.
    /// The answer to the fill sheet's asking number `.0`.
    ScreenFillItems(u64, Result<(String, VaultSnapshot), String>),
    CheckFillTarget,
    FillTargetChecked(u64, Result<olo_screen_fill_wire::Target, olo_screen_fill_wire::Report>),
    ScreenFillDone(u64, olo_screen_fill_wire::Report),
    /// The fill sheet's field: the item its menu was drawn for, and the field's key there.
    SelectFillVaultField(Option<(String, String)>),
    // (Boxed, as the daemon's pushes below are: a whole snapshot of a host is over a
    // kilobyte, and every message would be as large.)
    HostPush(String, u64, Box<ServerPush>),
    HostLost(String, u64),
    Connected(String, u64, Result<Box<ConnectedPayload>, String>),
    /// A snapshot read on a connection: applied only while it is still the app's (one read
    /// on the host before, answered after a switch, was laid over the new host's).
    Refreshed(std::sync::Weak<ArmadaConn>, Result<Box<FullSnapshot>, String>),
    /// The daemon's status and its trees, asked again after an agent started or ended,
    /// with the host they were asked of (its id).
    /// The status and trees read again on a connection: taken only while it is still the
    /// app's (by its host's id, one read before a daemon was updated, and answered after the
    /// app connected to the new one, was taken for the new one's).
    StatusLoaded(std::sync::Weak<ArmadaConn>, Option<Box<(DaemonStatus, Vec<TreeSummary>)>>),
    ActionResult(u64, u64, Result<String, String>),
    /// An action of [`ArmadaApp::run_daemon_action`]'s answered (or failed): said as
    /// [`Msg::ActionResult`] is, and no longer waited on.
    ActionDone(u64, u64, Result<String, String>),
    /// A call that met no answer from the host (the transport's words): said on the status
    /// line in a person's words, the transport's in its tip, until the host answers again.
    CallTrouble(std::sync::Weak<ArmadaConn>, String),
    Push(Box<ServerPush>),
    /// A push as a connection heard it, or what an ask of a connection's answered as one:
    /// applied as [`Msg::Push`] while it is the window's connection, and dropped after.
    /// (Posted as the window connected to another host, and before it let this one go, a
    /// push of the host left was applied over the next one's listing.)
    Heard(std::sync::Weak<ArmadaConn>, Box<ServerPush>),
    /// The colours the terminal shown is drawn in, to tell its host.
    PtyColors {
        foreground: [u8; 3],
        background: [u8; 3],
        cursor: Option<[u8; 3]>,
        palette: Vec<[u8; 3]>,
    },
    /// What was typed into the terminal shown, and its number among what is typed there.
    PtyBytes(Vec<u8>, u64),
    /// A key pressed in the terminal shown: its bytes, the key, and its number.
    PtyKey(Vec<u8>, olo_armada_proto::PtyKey, u64),
    /// What a program copied in a terminal (`ServerPush::PtyCopied`), taken from its host
    /// for the person at it: that terminal's, and its text.
    PtyCopied { tree_id: String, handle: String, pty_id: String, text: String },
    PtyResized(u16, u16),
    Message(message_row::MessageMsg),
    ApproveChoice(Arc<agent_request::Standing>, usize),
    ReviewRequest(Arc<agent_request::Standing>),
    ShowRefusal,
    /// Stop in Auto Approve's countdown of the agent shown: over its box (its approval id),
    /// or over its hook's request (its number) where no box is tied to it.
    StopAutoAnswer(agent_head::Run, String, Option<u64>),
    /// The keyboard to the agent's terminal: its box is answered there (an unread box's
    /// card, `ApprovalBox::unread`).
    AnswerInTerminal(Arc<agent_request::Standing>),
    /// A second of a countdown gone.
    CountdownTick,
    StartAgent,
    StopAgent,
    ForkAgent,
    CompactAgent,
    AdoptFork,
    SetEffort(Effort),
    /// What is selected on the Status tab's List or Board, done with: one at once, as
    /// Complete Item did; several once the person has said so.
    DismissSelectedBoardEntries,
    RemoveBoardEntry(String),
    Board(crate::board::BoardMsg),
    Pins(crate::pins::PinsMsg),
    Attach(crate::attachments::AttachMsg),
    Activity(crate::activity_tab::ActivityMsg),
    /// What arrived for the person and was gathered for a moment: said now ([`arrivals`]).
    ArrivalsDue,
    /// What the person did with a desktop note of ours. (None in tests: they send no
    /// desktop note, `arrivals_said`.)
    #[cfg_attr(test, allow(dead_code))]
    Arrival(olo_kit_base::notify::NoteEvent),
    /// The selection of the Vault tab's table changed.
    VaultPicked,
    Integrations(integrations_tab::Action),
    VaultSetUp,
    VaultSetUpWith(String, elevation::Credentials),
    VaultSetUpDone(String, Result<bool, String>),
    VaultRetry,
    VaultShareChoice(crate::vault_tab::ShareChoice),
    VaultShareAt { host: String, tree: String, items: Vec<String>, share: VaultShare },
    /// A row's own menu asked for in the Vault tab's table.
    VaultContext(usize, olo_kit::Point<olo_kit::Pixels>),
    /// A tree's jobs and the daemon's slots, as just asked for.
    JobsLoaded(u64, String, Option<Vec<JobRecord>>, Option<Vec<SlotInfo>>, Option<Vec<LockInfo>>),
    Ports(ports_view::Action),
    /// Status ▸ Jobs' own.
    Jobs(crate::jobs_view::JobsMsg),
    Providers(ProvidersMsg),
    Accounts(Box<provider_accounts::Event>),
    PoolStood(String, Result<olo_pool_ui::remote::PoolStands, String>, crate::providers::Asked),
    PoolInstalled(String, Result<(), String>),
    /// Install Skills answered for host and program: the programs as they now stand, or why not.
    SkillsInstalled(String, CliKind, Result<Vec<ProviderConfigInfo>, String>),
    Screens(crate::screens_tab::ScreensMsg),
    Files(crate::transfers::FilesMsg),
    /// Agent ▸ Remove Agent…, and what comes of it.
    Remove(crate::remove_agent::RemoveMsg),
    OpenSheet(InlineSheet),
    CloseSheet,
    SubmitSheet,
    CancelConfirm,
    ExecuteConfirm,
    RetryConnect,
    /// The project shown, read again after a read of it failed.
    ReadProjectAgain,
    /// What the app's writer of terminal input says of what was typed.
    Typing(TypingTold),
    /// The keys channel opened for connection number `.0` ended, to be opened again or not.
    KeysChannelEnded(u64, bool),
    /// Time to open connection number `.0`'s keys channel again.
    ReopenKeysChannel(u64),
    /// A choice in View ▸ Terminal.
    TerminalLook(TerminalLook),
    /// The host stopped sending updates, or a probe found the connection gone.
    #[cfg(test)]
    PushEnded(std::sync::Weak<ArmadaConn>),
    /// Only the attempt that scheduled this retry can still need it.
    AutoReconnect(String, u64),
    NetworkChanged(bool),
    /// The host's key, never seen before, trusted: remembered, and connected to again.
    TrustHost(Box<crate::transport::HostKey>),
    ToggleStandaloneTheme(ThemeMode),
    /// The Olo desktop's `Heard` file presence and newer release tag `Y` (or cleared).
    DesktopHeard { exists: bool, newer: Option<String> },
    /// The top-level main-window Update bar's action button was pressed.
    RunUpdateAction(crate::update_bar::UpdateAction),
    /// Background `Request::HostSyncRetry` finished.
    HostSyncRetried,
}

#[derive(Clone)]
struct ConnectedPayload {
    host_id: String,
    /// The host's entry as it was connected to: what the keys channel is opened for.
    host: crate::config::HostEntry,
    conn: Arc<ArmadaConn>,
    status: DaemonStatus,
    /// The host's daemon is another build than the one this app carries for it.
    daemon_behind: bool,
    profile: UserProfile,
    snapshot: FullSnapshot,
    /// Its pushes, heard from before `snapshot` was asked: applied after it.
    hearing: transport::Hearing,
}

#[derive(Clone, Default)]
struct FullSnapshot {
    trees: Vec<TreeSummary>,
    agents: Vec<AgentView>,
    board: Vec<BoardEntry>,
    jobs: Vec<JobRecord>,
    slots: Vec<SlotInfo>,
    locks: Vec<LockInfo>,
    pool: PoolStatus,
    providers: Vec<ProviderConfigInfo>,
    agy_auth: AgyAuthStatus,
    vault: VaultSnapshot,
    screens: Vec<RemoteScreenInfo>,
    presence: Vec<PresenceEntry>,
    pins: Vec<olo_armada_proto::PinInfo>,
    active_tree: Option<String>,
    /// The daemon's status as of this snapshot (how many agents are live on the host,
    /// its version): none where it didn't say.
    status: Option<DaemonStatus>,
    /// A listing asked again: how many pushes the window had applied as it was asked, what
    /// was pushed after it laid over it as the window has it ([`ArmadaApp::as_pushed_since`]).
    asked: Option<u64>,
    /// The project it was asked for (none: the host's first): an answer for a project no
    /// longer shown is dropped as it comes.
    asked_for: Option<String>,
    /// Of the project alone ([`fetch_project`]): its agents, board, jobs, Vault and pins;
    /// the host's parts (its projects, status, places, Token Pool, providers, screens, who
    /// is here) are the window's, kept as they are.
    project_only: bool,
}

/// What the window showed of a project as another was chosen: shown again at once when
/// it is chosen again, then brought up to date by the project's listing.
#[derive(Default)]
struct ProjectLeft {
    agents: Vec<AgentView>,
    selected_agent: Option<String>,
    board: Vec<BoardEntry>,
    jobs: Vec<JobRecord>,
    vault: VaultSnapshot,
    selected_vault_items: Vec<String>,
    pins: Vec<olo_armada_proto::PinInfo>,
    /// The screens selected on Agent Screens.
    screens: crate::screens_tab::ScreensKept,
}


struct ArmadaApp {
    standalone: bool,
    standalone_csd: bool,
    config: ClientConfig,
    /// Where it keeps its settings and Activity's places: the account's (a test's own).
    files: AppFiles,
    /// The settings file as the window found it, where it didn't read: nothing is saved over
    /// it until the person starts fresh (found-7).
    settings_unread: Option<crate::config::Unread>,
    /// What the notice says of it, as the person has gone on.
    settings_notice: SettingsNotice,
    /// Where Start Fresh put the file it couldn't read: said in the notice's place till the
    /// person closes it.
    settings_aside: Option<std::path::PathBuf>,
    /// The notice's whole shown below the menu bar, from its line there (a short window's).
    settings_notice_shown: bool,
    /// A save that failed, said once in the notice's place until one works.
    save_failed: Option<std::io::ErrorKind>,
    conn: Option<Arc<ArmadaConn>>,
    /// The connected host's daemon is another build than this app's own: Update… offered.
    daemon_behind: bool,
    /// The connected host's daemon is older than `bridge`: the person's name, email and key
    /// fingerprint are on its bridges' command lines while connected, for every account
    /// there to read ([`ArmadaConn::person_on_command_line`]). Said, with Update….
    person_on_command_line: bool,
    /// What is typed into a terminal, on its way to the host in the order it was typed
    /// ([`pty_writer`]: one sender a connection).
    pty_tx: std::sync::mpsc::Sender<PtyWrite>,
    /// The connection that writer types through (the app's own, as it changes).
    typing_conn: TypingConn,
    /// The connected host's terminals' way to this desktop's SSH keys, while its entry
    /// allows it (`keys_channel.rs`).
    keys_channel: Option<crate::keys_channel::KeysChannel>,
    /// The number of the connection terminal input goes through (raised at each), and how
    /// often its keys channel has been opened again.
    keys_conn: u64,
    keys_tries: u32,
    /// When the keys channel there is now was opened: one that lasted a while ends with its
    /// tries counted afresh (a daemon updated now and again, one connection kept).
    keys_opened: Option<std::time::Instant>,
    /// The app's own messages, from its other threads.
    messenger: olo_kit::Messenger<Msg>,
    connected_host_id: Option<String>,
    /// The host's entry as the connection there now was made to it (its address, its keys
    /// permission): the keys channel is opened only while the entry is still that.
    connected_host: Option<crate::config::HostEntry>,
    navigation: navigation::Navigation,
    helm: helm::Helm,
    picker: project_picker::Picker,
    new_project_host: Option<String>,
    connections: connections::Connections,
    /// Identifies the current visit, including a return to the same host.
    connect_generation: u64,
    /// Whether the connection being made gives the agent's terminal the keyboard: the
    /// window's first, and one the person asked for (a host chosen, Retry); never one made
    /// again by itself after a drop, which would take it from where the person is.
    connect_gives_keyboard: bool,
    /// Whether the window has been connected yet.
    ever_connected: bool,
    connecting: bool,
    /// Which try at connecting again by itself this is, after the host went quiet; 0: none.
    reconnect_try: u32,
    online: bool,
    connection_error: Option<String>,
    /// What became of the person's own last action (its words, whether it failed), for a
    /// moment ([`Self::say`]): gone when another replaces it, the tree shown changes, or its
    /// timer ends (`toast_timer`, running only while there is one).
    toast: Option<(String, bool)>,
    /// Files being put on the host, from a paste or a drop (`transfers.rs`).
    upload: Option<crate::transfers::Upload>,
    toast_timer: Option<olo_kit::TimerId>,
    /// Auto Approve's countdowns as the daemon last told them, by agent, and when (its own
    /// clock's: counted on from when it came).
    counted: HashMap<String, (olo_armada_proto::AutoAnswer, std::time::Instant)>,
    /// A second's tick, only while one of them counts.
    countdown_timer: Option<olo_kit::TimerId>,
    elevation_timer: Option<(i64, olo_kit::TimerId)>,
    elevation_clock: fn() -> i64,
    /// What the last call to the host met where it failed ("QUIC read: connection lost"):
    /// state, said while it is true, gone as soon as a call to the host succeeds again, it
    /// pushes news, or the app has connected again. (Said as a toast, it stayed after the
    /// app was back, until another tree was shown.)
    call_trouble: Option<String>,
    /// Where the copy of the terminal shown stands with its host ([`term_sync`]).
    term_sync: term_sync::TermSync,
    /// The agent terminal currently attached on the active presence channel (`(tree_id, handle,
    /// conn, weak_conn)`): detached when switching away so unviewed agents stop streaming PTYs.
    attached_agent: Option<(String, String, u64, std::sync::Weak<ArmadaConn>)>,
    /// Monotonic view counter sent on agent `PtyAttach` and `PtyDetach` so out-of-order RPCs
    /// across separate connections never drop the currently shown terminal.
    agent_attach_seq: u64,
    /// The resize of the terminal shown asked of its host and not yet answered, by its
    /// number, and the size wanted meanwhile: one at a time, a drag's latest size asked
    /// when the last is answered (each is a repaint of its program, and of every window
    /// showing it).
    resizing: Option<u64>,
    resize_asks: u64,
    resize_wanted: Option<(u16, u16)>,
    /// Actions asked of the host and not yet answered; whether one has waited long enough
    /// ([`WAIT_SAID_AFTER`]) for the status line to say so, and the timer that says it.
    /// (A press the host didn't answer showed nothing for the thirty seconds its call
    /// waited: the lead's live run, 2026-12-08.)
    actions_out: usize,
    waiting_said: bool,
    waiting_timer: Option<olo_kit::TimerId>,
    last_updated: Option<chrono::NaiveTime>,

    status: Option<DaemonStatus>,
    profile: Option<UserProfile>,
    trees: Vec<TreeSummary>,
    /// The project shown (its id: the tree's, as the daemon and `oa` call it).
    active_tree: Option<String>,
    /// Distinguish staying in Amber from switching to Blue and back while a dialog is open.
    project_generation: u64,
    /// What the window showed of each project it left for another, by the host it is on
    /// and the project's id ([`ArmadaApp::set_active_tree`]).
    left_projects: HashMap<(String, String), ProjectLeft>,
    /// The project shown is being read and the window has nothing of it yet: its list and
    /// its Agent tab say so, with a turning ring, never another project's rows.
    reading_project: bool,
    /// The project shown couldn't be read, and why, as the connection said it: its list and
    /// Agent tab say so, with Try Again (`Msg::ReadProjectAgain`). (Its ring turned on,
    /// with nothing to press, till the host was changed.)
    project_unread: Option<String>,
    /// The host the window was last shown, as it was saved: its project is asked for there
    /// again, and only there.
    restored_host: Option<String>,
    /// `--open vault-add`: the Add dialog, opened once the host has said its project.
    open_vault_add: bool,
    /// `--open new-project`, `rename-project` or `launch-lead-HARNESS` (`launch-lead-codex`,
    /// that harness chosen): opened once the host has said its projects (the last two only
    /// with one shown).
    open_after: Option<Msg>,
    /// `--open conversation`: the `--agent`'s Advanced… window at Conversation, opened once
    /// the host has said its agents.
    open_conversation: bool,
    /// `--open remove-agent`: Remove Agent… for the `--agent`, once the host has said its
    /// agents (for the lint and pictures).
    open_remove: bool,
    /// Remove Agent's alert, while it is open: what it is about and says.
    removing: Option<crate::remove_agent::RemoveAlert>,
    agents: Vec<AgentView>,
    selected_agent: Option<String>,
    board: Vec<BoardEntry>,
    /// The entries selected on Status's List or Board, by id, in the order shown: what a
    /// message from its bar is said to be about, and what its pane shows whole.
    selected_board_entries: Vec<String>,
    jobs: Vec<JobRecord>,
    slots: Vec<SlotInfo>,
    locks: Vec<LockInfo>,
    pool: PoolStatus,
    providers: Vec<ProviderConfigInfo>,
    agy_auth: AgyAuthStatus,
    vault: VaultSnapshot,
    screens: Vec<RemoteScreenInfo>,
    presence: Vec<PresenceEntry>,
    /// Who else is here, and where (`people`): from the daemon's pushes.
    people: people::People,
    /// Where this app says what it has in front of it (a daemon with a presence channel).
    presence_out: Option<transport::PresenceOut>,
    quick: quick_answers::Answers,
    /// When the window last applied a push of each kind a listing holds.
    pushed: pushed::Pushed,
    /// What it said last there.
    place_said: Option<olo_armada_proto::presence::Place>,
    /// The notifications said together now: the first's words, how many more came while
    /// they were said, whether any is urgent, and the line said of them.
    notices: Option<(String, usize, bool, String)>,
    /// Typing to an agent (its handle), where, and when the last key was.
    typing_now: Option<(olo_armada_proto::presence::TypingInto, String, std::time::Instant)>,
    /// What says the typing stopped, while it lasts.
    typing_timer: Option<olo_kit::TimerId>,

    tab: MainTab,
    side_pane: SidePane,
    /// The page is drawn without a surrounding tab panel.
    pub(crate) tabs_folded: bool,
    agent_list: ListModel,
    // Wait until the tree includes the new row before scrolling to it.
    reveal_side_selection: bool,
    /// The side list's rows as they were last built (after stopped-row hiding, filtering,
    /// and folding), in the order the person sees: the list's rows, selection, presses, and
    /// keyboard navigation all refer to these, never to an undrawn order.
    side_rows: Vec<crate::sidebar_filter::VisibleRow>,
    /// Unified row-kind inputs matching the last sidebar projection (for ancestor lookup,
    /// Option-click recursive folds, and folded-parent selection highlighting).
    side_inputs: Vec<crate::sidebar_filter::TreeRowInput>,
    /// Painted left edge of the sidebar tree's rows in window coordinates, for latch hit-testing.
    side_list_left: std::cell::Cell<f32>,
    /// Count of stopped rows hidden across the active project while `sidebar_show_stopped` is off.
    side_hidden_stopped: usize,
    /// Count of hidden stopped rows that match the current search query.
    side_hidden_stopped_matching: usize,
    /// Foldable rows currently open / folded in the active project (for View menu enablement).
    side_foldable_open: usize,
    side_foldable_closed: usize,
    /// Sidebar search field (`olo_kit::search::SearchField`) shared with the Filter menu.
    sidebar_search: Child<olo_kit::search::SearchField>,
    /// Whether the sidebar search field was drawn on the last frame (for `edit_field`).
    sidebar_search_drawn: bool,
    sidebar_find_requested: bool,
    /// Active sidebar search query text.
    sidebar_query: String,
    /// Whether stopped rows (agents/terminals with `!state.is_live()`) show in the sidebar.
    sidebar_show_stopped: bool,
    /// Folded parent rows per `(host_key, tree_id)`: kept across project switches and restarts.
    sidebar_folds: HashMap<(String, String), BTreeSet<crate::sidebar_filter::RowKey>>,
    /// The file managers open, in the order opened: a host's home each, in a folder view.
    file_managers: Vec<crate::file_manager::FileManager>,
    home_uploads: Vec<home_upload::Upload>,
    /// The one shown where an agent's terminal shows, when one is chosen in the side list.
    selected_files: Option<u64>,
    /// Whether the file managers show hidden files (View ▸ Show Hidden Files of each).
    hidden_files: bool,
    program_list: ListModel,
    program_editor: Option<(std::sync::Weak<ArmadaConn>, olo_kit::WindowHandle<program_dialog::ProgramDialog>)>,
    pool_account_list: ListModel,
    pool_pane: PoolPane,
    skills_pane: crate::providers::SkillsPane,
    /// Where the Providers tab is scrolled to, at a height it scrolls in.
    providers_scroll: olo_kit::ScrollHandle,
    /// The host's real screens, as the Agent Screens tab shows them.
    screens_pane: crate::screens_tab::ScreensPane,
    screen_name_field: Child<TextField>,
    board_pane: crate::board::BoardPane,
    ports: ports_view::Pane,
    accounts: provider_accounts::Pane,
    /// Status ▸ Jobs' own ([`crate::jobs_view`]).
    jobs_pane: crate::jobs_view::JobsPane,
    /// How the person sorted each table of the window's (by its list's id): its column's
    /// English title, and ascending ([`ArmadaApp::sorted`]).
    table_sorts: std::collections::BTreeMap<String, (String, bool)>,
    vault_pane: crate::vault_tab::VaultPane,
    integrations: integrations_tab::Pane,
    vault_setting_up: Option<String>,
    /// The tree's Agent Pins, and what the person has put in their controls.
    pins: Vec<olo_armada_proto::PinInfo>,
    pins_pane: crate::pins::PinsPane,
    /// Pins the daemon asked this app to draw for their agents (`pin_draw`).
    pin_drawing: crate::pin_draw::Drawing,
    /// The Activity tab's ([`activity_tab`]), and the desktop notes of what arrives.
    activity: crate::activity_tab::ActivityPane,
    arrivals: crate::arrivals::Arrivals,
    selected_vault_items: Vec<String>,
    /// The item and field the fill sheet shows chosen, by the item's id and the field's key:
    /// what is typed is what was shown. (By their places in the lists, a share that ended
    /// while the sheet was open moved the next item into the first one's place, and a field
    /// shown as the only one, "username", was asked for as "password".)
    fill_choice: Option<(String, String)>,
    /// The title of the item chosen there, to name it once it has gone (with the item, its
    /// title went, and the line said only "the item chosen" beside an empty menu).
    fill_chosen_title: String,
    /// What the daemon's answer for the sheet's screen offers to type, worked out once as it
    /// came (worked out at each use, a redraw filtered the whole vault five times over).
    fill_offered: Vec<VaultItemSummary>,
    /// The asking of [`Self::fill_asked`] still out, if one is, and whether the vault changed
    /// again since it went: one read at a time, and one more after it (each push asked
    /// again, and a burst of imports queued a read apiece on the shared workers).
    fill_out: Option<u64>,
    fill_again: bool,
    /// The screen the fill sheet was opened for, and its agent's vault as the daemon gave it
    /// then (None while it is asked): the selected tree's said nothing of another tree's
    /// screen, whose lead may have the same name. Forgotten as the sheet closes.
    screen_fill: Option<(String, Option<VaultSnapshot>)>,
    /// Which asking of the daemon the open fill sheet's is: an answer to an earlier one,
    /// coming late, is no answer of this sheet's (its error closed the one opened since).
    fill_asked: u64,
    fill_target: FillTargetState,
    fill_scroll: olo_kit::ScrollHandle,
    fill_target_ticket: u64,

    terminal: Child<TerminalView>,
    /// Whether something is selected in it ([`TerminalView::selection_flag`]): Edit ▸ Copy
    /// goes by it.
    term_selected: Rc<std::cell::Cell<bool>>,
    /// Who may write in it ([`TerminalView::lock_flag`]): the Agent menu's Unlock Terminal…
    /// goes by it, and never reads the terminal.
    term_lock: Rc<std::cell::RefCell<Lock>>,
    /// The call of a box taller than its terminal (`ApprovalBox::unread`), to read, select and
    /// copy over it, by the box's id: made as its card first shows, kept while it stands.
    unread_call: Option<(String, Child<olo_kit::widgets::TextView>)>,

    /// The message row under the agent's terminal.
    agent_message: message_row::MessageRow,
    /// The agents whose terminals the person unlocked, by their draft's key (host, tree,
    /// handle): the one terminal view shows each agent in turn, locked unless it is here.
    unlocked_terminals: HashSet<String>,
    /// Each agent's Advanced… window while it is open, by the same key.
    advanced_windows: HashMap<String, olo_kit::WindowHandle<advanced::AdvancedWindow>>,
    request_focus: bool,
    standing: Option<Arc<agent_request::Standing>>,
    review: Option<olo_kit::WindowHandle<agent_request::Review>>,
    asking: Option<agent_head::Asking>,
    starting_project: Option<(Arc<ProjectStart>, olo_kit::LocalWindow<olo_kit::widgets::Alert>)>,
    startup_shown: Option<String>,
    details_window: Option<(olo_kit::WindowHandle<agent_head::Details>, agent_head::Details)>,

    /// Status's message bar, to the selected item's owner or the project's lead; and whether
    /// it was drawn when the tab last was (it gives way to Fleet and Jobs in a short tab).
    status_message: message_row::MessageRow,
    status_bar_drawn: bool,
    /// The Agent Pins tab's message bar, to the project's lead about its pins; and whether
    /// it was drawn when the tab last was (it gives way to the pins in a short tab).
    pub(crate) pins_message: message_row::MessageRow,
    pub(crate) pins_bar_drawn: bool,
    /// Status's pane of the selected items, read whole, under the List or the Board.
    status_split: olo_kit::widgets::Split,
    status_reader: Child<olo_kit::widgets::TextView>,
    /// What the reader holds: the entries' ids, when each changed and its line, and the look.
    status_read: Option<board::ReaderHolds>,

    sheet: InlineSheet,
    pending_confirm: Option<ConfirmAction>,
    /// Manage Hosts while it is open, and the connection's state as it was last told:
    /// the host the app is on, the one connected, connecting or not, and the error.
    hosts_dialog: Option<olo_kit::WindowHandle<ManageHostsDialog>>,
    hosts_dialog_told: crate::host_dialog::HostsConnection,
    /// Whether each agent of the other trees was live when last heard of (by its id):
    /// those aren't in `agents`, and a push about one is asked about (the status and the
    /// trees' counts) only when it starts or ends, or is first heard of. Asked on every
    /// push, it was two requests and a redraw every look of the daemon's watch, 0.6 s,
    /// for each agent at work in another tree. Forgotten at each snapshot.
    other_live: HashMap<String, bool>,
    /// The status and the trees are being asked for, and are to be asked for once more
    /// when that answer comes: an agent started or ended meanwhile. (One ask at a time:
    /// two answers could come back in either order, the older last, and a restore of a
    /// tree of 70 asked 70 times.)
    status_asking: bool,
    status_ask_again: bool,
    /// Whether the Olo session's `Heard` file exists on disk (false on standalone desktops).
    desktop_heard_exists: bool,
    /// Newer Olo release tag `Y` read from the Olo session's `Heard` file (`None` on standalone desktops).
    desktop_heard_newer: Option<String>,
    /// Zero-polling inotify watch on the Olo session's `Heard` file.
    _heard_watch: Option<olo_kit::watch::Watch>,
    /// Set when Set Up Again finishes so the new connection pokes the daemon's host-sync worker once.
    retry_host_sync_after_connect: bool,
}

impl ArmadaApp {
    fn new(saved: Option<SavedWindowState>, cx: &mut Cx<Self>) -> Self {
        // Only the main window owns the connection. The kernel wakes this hook on
        // a change of address or route, including on standalone Wayland desktops.
        #[cfg(target_os = "linux")]
        {
            let to = cx.messenger();
            olo_kit::app_kit::pool::run(move || {
                olo_net::on_change(move || {
                    to.send(Msg::NetworkChanged(olo_net::online()));
                });
            })
            .detach();
        }
        let files = AppFiles::the_accounts();
        let settings = load_settings_at(&files.hosts);
        Self::with_files(saved, settings, files, cx)
    }

    /// The window with `config`'s hosts, keeping its files in a folder of its own (a test's).
    #[cfg(test)]
    fn with_config(saved: Option<SavedWindowState>, config: ClientConfig, cx: &mut Cx<Self>) -> Self {
        Self::with_files(saved, Settings { config, unread: None }, AppFiles::of_a_test(), cx)
    }

    /// The window with the `settings`' hosts (a test's: none, so nothing is dialled), keeping
    /// its settings and Activity's places in `files`.
    fn with_files(saved: Option<SavedWindowState>, settings: Settings, files: AppFiles, cx: &mut Cx<Self>) -> Self {
        let Settings { config, unread: settings_unread } = settings;
        let (helm_tiles, active_only) = (config.helm_tiles, config.helm_active_only);
        let typing_conn = TypingSlot::new();
        let typing_lost = cx.messenger();
        let pty_tx = pty_writer(typing_conn.clone(), move |told| {
            typing_lost.send(Msg::Typing(told));
        });
        let standalone = theme::is_standalone();

        let saved_tab = saved.as_ref().map(|s| s.tab).unwrap_or(MainTab::Agent);
        let side_pane = SidePane::new(SIDEBAR_DEFAULT, SIDEBAR_MIN).first(Front::Rest).restored(saved.as_ref().and_then(|s| s.sidebar_width), saved.as_ref().is_some_and(|s| s.sidebar_collapsed));

        let view_ref_in = cx.view_ref();
        let on_input: terminal_view::OnInput = Rc::new(move |bytes, typed, wcx| {
            view_ref_in.send(wcx, Msg::PtyBytes(bytes, typed));
        });
        let view_ref_key = cx.view_ref();
        let on_key: terminal_view::OnKey = Rc::new(move |bytes, key, typed, wcx| {
            view_ref_key.send(wcx, Msg::PtyKey(bytes, key, typed));
        });
        let view_ref_sz = cx.view_ref();
        let on_resize: terminal_view::OnResize = Rc::new(move |cols, rows, wcx| {
            view_ref_sz.send(wcx, Msg::PtyResized(cols, rows));
        });
        let terminal_look = config.terminal.clone();
        let jobs_look = config.terminal.clone();
        let view_ref_colors = cx.view_ref();
        let view_ref_files = cx.view_ref();
        let terminal = cx.new_view(move |cx| {
            let mut view = TerminalView::new(Some(on_input), Some(on_resize));
            view.finds_paths();
            view.on_key(on_key);
            view.set_look(terminal_look, cx);
            view.on_files(Rc::new(move |dropped, wcx| view_ref_files.send(wcx, Msg::Files(crate::transfers::FilesMsg::Offered(dropped)))));
            view.on_colors(Rc::new(move |theme, wcx| {
                let rgb = |c: olo_rex_vt::Rgb| [c.r, c.g, c.b];
                view_ref_colors.send(
                    wcx,
                    Msg::PtyColors {
                        foreground: rgb(theme.foreground),
                        background: rgb(theme.background),
                        cursor: theme.cursor.map(rgb),
                        palette: theme.palette.iter().take(16).map(|c| rgb(*c)).collect(),
                    },
                );
            }));
            view
        });

        let term_selected = terminal.read(cx).selection_flag();
        let term_lock = terminal.read(cx).lock_flag();
        cx.subscribe(&terminal, |this, ev: &TerminalEvent, cx| this.message(Msg::Terminal(ev.clone()), cx));

        let agent_message = message_row::MessageRow::new(message_row::MessageFrom::Agent, saved.as_ref().map(|s| s.message_drafts.clone()).unwrap_or_default(), cx);

        let status_message = message_row::MessageRow::new(message_row::MessageFrom::Status, saved.as_ref().map(|s| s.status_drafts.clone()).unwrap_or_default(), cx);
        let pins_message = message_row::MessageRow::new(message_row::MessageFrom::Pins, saved.as_ref().map(|s| s.pins_drafts.clone()).unwrap_or_default(), cx);
        let kept_split = saved.as_ref().and_then(|s| s.status_split);
        let status_split = olo_kit::widgets::Split::new(crate::board::READER_HEIGHT, crate::board::READER_LEAST).restored(kept_split.map(|(h, _)| h), kept_split.is_some_and(|(_, away)| away));
        let status_reader = olo_kit::widgets::text_view(cx, |v| v.wrap(true).empty_text(olo_kit::words::tr("Select an item to read it whole.")));

        let screen_name_field = cx.new_view(|_| TextField::new().name("New Screen’s Name").hint("Name"));
        cx.subscribe(&screen_name_field, |this, ev: &TextFieldEvent, cx| match ev {
            TextFieldEvent::Entered => this.message(Msg::Screens(crate::screens_tab::ScreensMsg::New), cx),
            TextFieldEvent::Changed | TextFieldEvent::Typed(_) => this.message(Msg::Screens(crate::screens_tab::ScreensMsg::NameTyped), cx),
        });

        let sidebar_query = saved.as_ref().map(|s| s.sidebar_query.clone()).unwrap_or_default();
        let sidebar_show_stopped = saved.as_ref().is_some_and(|s| s.sidebar_show_stopped);
        let sidebar_search = olo_kit::search::search_field(cx, "Filter…");
        sidebar_search.update(cx, |s, cx| s.set_text(sidebar_query.clone(), cx));
        cx.subscribe(&sidebar_search, |this: &mut ArmadaApp, ev: &olo_kit::search::SearchEvent, cx| {
            if let olo_kit::search::SearchEvent::Changed = ev {
                this.message(Msg::SidebarSearched, cx);
            }
        });
        let mut sidebar_folds: HashMap<(String, String), BTreeSet<crate::sidebar_filter::RowKey>> = HashMap::new();
        if let Some(saved) = &saved {
            for (k, handles) in &saved.sidebar_folds {
                if let Some((host_key, tree_id)) = k.split_once('\0') {
                    let set: BTreeSet<crate::sidebar_filter::RowKey> = handles.iter().map(|h| crate::sidebar_filter::RowKey::Agent(h.clone())).collect();
                    if !set.is_empty() {
                        sidebar_folds.insert((host_key.to_owned(), tree_id.to_owned()), set);
                    }
                }
            }
        }
        let screens_pane = crate::screens_tab::ScreensPane::new(saved.as_ref(), cx);

        let standalone_csd = needs_standalone_csd(standalone);
        let app_release_display = olo_armada_proto::release::format_release_name(
            olo_armada_proto::release::build_release_tag(),
            olo_armada_proto::release::build_release_version(),
        );
        let _heard_watch = crate::update_bar::start_heard_watch(standalone, app_release_display, cx.messenger());
        let mut app = Self {
            standalone,
            standalone_csd,
            config,
            conn: None,
            daemon_behind: false,
            person_on_command_line: false,
            pty_tx,
            typing_conn,
            keys_channel: None,
            keys_conn: 0,
            keys_tries: 0,
            keys_opened: None,
            messenger: cx.messenger(),
            connected_host_id: None,
            connected_host: None,
            helm: helm::Helm::new(helm_tiles, active_only, cx),
            picker: project_picker::Picker::new(cx),
            new_project_host: None,
            navigation: navigation::Navigation::new(saved.as_ref().filter(|_| settings_unread.is_none()).and_then(|s| s.navigation.clone())),
            connections: Default::default(),
            connect_generation: 0,
            connect_gives_keyboard: true,
            ever_connected: false,
            connecting: false,
            reconnect_try: 0,
            online: true,
            connection_error: None,
            toast: None,
            upload: None,
            toast_timer: None,
            counted: HashMap::new(),
            countdown_timer: None,
            elevation_timer: None,
            elevation_clock: olo_armada_proto::now_ms,
            call_trouble: None,
            term_sync: term_sync::TermSync::default(),
            attached_agent: None,
            agent_attach_seq: 0,
            resizing: None,
            resize_asks: 0,
            resize_wanted: None,
            actions_out: 0,
            waiting_said: false,
            waiting_timer: None,
            last_updated: None,
            status: None,
            profile: None,
            trees: Vec::new(),
            active_tree: saved.as_ref().and_then(|s| s.tree_id.clone()),
            project_generation: 0,
            left_projects: HashMap::new(),
            reading_project: false,
            project_unread: None,
            restored_host: saved.as_ref().and_then(|s| s.host_id.clone()),
            open_after: None,
            open_vault_add: false,
            open_conversation: false,
            open_remove: false,
            removing: None,
            agents: Vec::new(),
            selected_agent: saved.as_ref().and_then(|s| s.agent_handle.clone()),
            board: Vec::new(),
            selected_board_entries: Vec::new(),
            jobs: Vec::new(),
            slots: Vec::new(),
            locks: Vec::new(),
            pool: PoolStatus::default(),
            providers: Vec::new(),
            agy_auth: AgyAuthStatus::default(),
            vault: VaultSnapshot::default(),
            screens: Vec::new(),
            presence: Vec::new(),
            people: people::People::default(),
            presence_out: None,
            quick: Default::default(),
            pushed: pushed::Pushed::default(),
            place_said: None,
            notices: None,
            typing_now: None,
            typing_timer: None,
            tab: saved_tab,
            side_pane,
            tabs_folded: false,

            agent_list: ListModel::new(false),
            reveal_side_selection: false,
            side_rows: Vec::new(),
            side_inputs: Vec::new(),
            side_list_left: std::cell::Cell::new(0.0),
            side_hidden_stopped: 0,
            side_hidden_stopped_matching: 0,
            side_foldable_open: 0,
            side_foldable_closed: 0,
            sidebar_search,
            sidebar_search_drawn: false,
            sidebar_find_requested: false,
            sidebar_query,
            sidebar_show_stopped,
            sidebar_folds,
            file_managers: Vec::new(),
            home_uploads: Vec::new(),
            selected_files: None,
            hidden_files: saved.as_ref().is_some_and(|s| s.hidden_files),
            program_list: ListModel::new(false),
            program_editor: None,
            pool_account_list: ListModel::new(false),
            pool_pane: PoolPane::default(),
            skills_pane: crate::providers::SkillsPane::default(),
            providers_scroll: Default::default(),
            screens_pane,
            screen_name_field,
            board_pane: Default::default(),
            ports: Default::default(),
            accounts: Default::default(),
            jobs_pane: crate::jobs_view::JobsPane::new(saved.as_ref().and_then(|s| s.jobs.as_ref()), jobs_look, cx),
            table_sorts: saved.as_ref().map(|s| s.table_sorts.iter().filter(|(id, _)| !id.starts_with("pin/")).map(|(id, sort)| (id.clone(), sort.clone())).collect()).unwrap_or_default(),
            vault_pane: Default::default(),
            integrations: integrations_tab::Pane::new(saved.as_ref().map(|s| s.integrations.clone()).unwrap_or_default(), cx),
            pins: Vec::new(),
            pins_pane: crate::pins::PinsPane::sorted(
                saved.as_ref().map(|s| s.table_sorts.iter().filter(|(id, _)| id.starts_with("pin/")).map(|(id, sort)| (id.clone(), sort.clone())).collect()).unwrap_or_default(),
            ),
            pin_drawing: Default::default(),
            activity: crate::activity_tab::ActivityPane::new(files.activity_saved.clone(), saved.as_ref().and_then(|s| s.activity_sort), saved.as_ref().and_then(|s| s.activity_split), cx),
            files,
            settings_unread,
            settings_notice: SettingsNotice::Unread,
            settings_aside: None,
            settings_notice_shown: false,
            save_failed: None,
            arrivals: Default::default(),
            selected_vault_items: Vec::new(),
            vault_setting_up: None,
            fill_choice: None,
            fill_chosen_title: String::new(),
            fill_offered: Vec::new(),
            fill_out: None,
            fill_again: false,
            screen_fill: None,
            fill_target: FillTargetState::default(),
            fill_scroll: Default::default(),
            fill_target_ticket: 0,
            fill_asked: 0,
            terminal,
            unread_call: None,
            term_selected,
            term_lock,
            agent_message,
            // (Kept through a re-execution of this run on the person's display: an upgrade in
            // place, app_server or the GPU lost and back. Never onto an agent screen, the app
            // or a window of it moved there, where an agent has the keyboard: it arrives
            // locked, and goes home so. Nothing else hands state on: a quit and a launch, a
            // login's too, start with none.)
            unlocked_terminals: saved.as_ref().filter(|_| olo_kit::moving::menus_offer()).map(|s| s.unlocked_terminals.iter().cloned().collect()).unwrap_or_default(),
            advanced_windows: HashMap::new(),
            request_focus: false,
            standing: None,
            review: None,
            asking: None,
            starting_project: None,
            startup_shown: None,
            details_window: None,
            status_message,
            status_bar_drawn: true,
            pins_message,
            pins_bar_drawn: true,
            status_split,
            status_reader,
            status_read: None,
            sheet: InlineSheet::None,
            pending_confirm: None,
            hosts_dialog: None,
            hosts_dialog_told: Default::default(),
            other_live: HashMap::new(),
            status_asking: false,
            status_ask_again: false,
            desktop_heard_exists: false,
            desktop_heard_newer: None,
            _heard_watch,
            retry_host_sync_after_connect: false,
        };

        let cli_args: Vec<String> = std::env::args().skip(1).collect();
        if let Some(arg_tab) = cli_args.windows(2).find(|w| w[0] == "--tab").map(|w| w[1].as_str()) {
            app.tab = match arg_tab {
                "board" | "status" => MainTab::Board,
                "pins" | "agent-pins" => MainTab::Pins,
                "vault" | "passwords" => MainTab::Vault,
                "mcps" | "mcps-skills" | "skills" => {
                    app.integrations.start_skills = arg_tab == "skills";
                    MainTab::Integrations
                }
                "pool" | "token-pool" | "providers" => MainTab::TokenPool,
                "screens" | "agent-screens" => MainTab::Screens,
                "activity" => MainTab::Activity,
                _ => MainTab::Agent,
            };
        }
        if cli_args.iter().any(|arg| arg == "--show-stopped") {
            app.sidebar_show_stopped = true;
            app.screens_message(crate::screens_tab::ScreensMsg::ShowStopped(true), cx);
        }
        // (Status as it was left; or as asked for: `--board fleet` (or `list`, `board`,
        // `jobs`, `ports`), with `--tab board`, opens on the fleet. The layout lint's second look at
        // this app.)
        if let Some(saved) = &saved {
            app.board_pane.view = crate::board::BoardView::from_index(saved.board_view);
        }
        // (The file managers as they were: each lists again once its host is connected.)
        crate::file_manager::start(cx.messenger().map(Msg::FileManager));
        if let Some(saved) = &saved {
            for kept in &saved.file_managers {
                app.add_file_manager(&kept.host, kept.tree_id.clone(), kept.folder.root_path(), Some(kept.folder.clone()), cx);
            }
            app.selected_files = saved.file_manager_shown.and_then(|i| app.file_managers.get(i)).map(|f| f.id);
        }
        if let Some(view) = cli_args.windows(2).find(|w| w[0] == "--board").map(|w| w[1].as_str()) {
            app.board_pane.view = match view {
                "board" | "columns" => crate::board::BoardView::Board,
                "fleet" => crate::board::BoardView::Fleet,
                "jobs" => crate::board::BoardView::Jobs,
                "ports" => crate::board::BoardView::Ports,
                _ => crate::board::BoardView::List,
            };
        }
        // (Status ▸ Jobs on a job: `--job ID`, or the newest of a name. For the layout lint.)
        if let Some(job) = cli_args.windows(2).find(|w| w[0] == "--job").map(|w| w[1].clone()) {
            app.jobs_pane.show_job(job);
        }
        if let Some(arg_agent) = cli_args.windows(2).find(|w| w[0] == "--agent").map(|w| w[1].clone()) {
            app.choose_agent(arg_agent);
        }
        // (Its message bar written in: `--draft TEXT`. For the layout lint, which can't type,
        // to see the bar grown to its lines and scrolled past five.)
        if let Some(draft) = cli_args.windows(2).find(|w| w[0] == "--draft").map(|w| w[1].clone()) {
            app.agent_message.field.update(cx, |f, cx| f.set_text(draft, cx));
        }
        // (A dialog opened as the app starts: `--open hosts`, `setup`, `deprovision`,
        // `vault-add` or `launch-lead-HARNESS`; or Install Skills pressed,
        // `install-skills-HARNESS`. For
        // the layout lint, which looks at the windows an app starts with and can't press its
        // way to one: Manage Hosts' row of buttons ran out of its window for a release,
        // unseen.)
        if let Some(draft) = saved.as_ref().and_then(|s| s.manage_hosts.clone()) {
            app.message(Msg::OpenManageHosts, cx);
            if let Some(dialog) = &app.hosts_dialog {
                dialog.update(move |d, cx| d.restore(draft, cx));
            }
        } else if let Some(dialog) = cli_args.windows(2).find(|w| w[0] == "--open").map(|w| w[1].as_str()) {
            let open = match dialog {
                "hosts" => Some(Msg::OpenManageHosts),
                "setup" => Some(Msg::OpenSetupWizard(false)),
                "setup-confirm" => Some(Msg::OpenSetupConfirmPreview(false)),
                "setup-confirm-older" => Some(Msg::OpenSetupConfirmPreview(true)),
                "deprovision" => Some(Msg::OpenDeprovisionWizard),
                "deprovision-confirm" => Some(Msg::OpenDeprovisionPreview(host_setup::VaultWarning::DeleteAccount)),
                "deprovision-keep" => Some(Msg::OpenDeprovisionPreview(host_setup::VaultWarning::KeepService)),
                "deprovision-legacy" => Some(Msg::OpenDeprovisionPreview(host_setup::VaultWarning::DeleteState)),
                // (A file manager over the host's home, shown: for the layout lint and pictures.)
                "files" => {
                    app.open_after = Some(Msg::NewFileManager);
                    None
                }
                // (The Vault's Add, for the lint and pictures: on the project the host's first
                // snapshot says, there being none to add to before it.)
                "vault-add" => {
                    app.open_vault_add = true;
                    None
                }
                // (A project's dialogs, and Launch Lead Agent with its harness chosen
                // (`launch-lead-codex`), for the lint and pictures: once the host has said its
                // projects.)
                d if d == "new-project" || d == "rename-project" || d.starts_with("launch-lead") => {
                    app.open_after = Some(match d {
                        "new-project" => Msg::OpenNewProject,
                        "rename-project" => Msg::OpenRenameProject,
                        _ => Msg::OpenLaunchLeadDialog(Some(d.strip_prefix("launch-lead-").and_then(CliKind::parse).unwrap_or(CliKind::Claude))),
                    });
                    None
                }
                // (Install Skills pressed for a program (`install-skills-claude`), its row chosen
                // on the Providers tab, once the host has said its projects: for the layout lint,
                // whose daemon, keeping a state folder of its own, refuses it, so the tab is
                // seen with the refusal under its list. A name of none of its programs presses
                // nothing, and the press keeps its button's rule: nothing where it is grey.)
                d if d.starts_with("install-skills-") => {
                    let program = d.strip_prefix("install-skills-").and_then(CliKind::parse).and_then(|cli| crate::providers::PROGRAMS.iter().position(|c| *c == cli).map(|row| (row, cli)));
                    if let Some((row, cli)) = program {
                        app.tab = MainTab::TokenPool;
                        app.program_list.select_row(row);
                        app.open_after = Some(Msg::Providers(ProvidersMsg::InstallSkills(cli)));
                    }
                    None
                }
                // (An agent's Advanced… at Conversation (`--agent HANDLE`), which no tab leads
                // to: for the lint and pictures.)
                "conversation" => {
                    app.open_conversation = true;
                    None
                }
                // (Remove Agent… for the `--agent`, which no window starts with: for the lint
                // and pictures.)
                "remove-agent" => {
                    app.open_remove = true;
                    None
                }
                _ => None,
            };
            if let Some(open) = open {
                cx.messenger().send(open);
            }
        }

        app.restore_helm(cx);
        let valid = |id: &String| app.config.hosts.iter().any(|host| host.id == *id);
        let target_host = saved.and_then(|s| s.host_id).filter(valid).or_else(|| app.config.active_host_id.clone().filter(valid)).or_else(|| app.config.hosts.first().map(|h| h.id.clone()));
        if let Some(hid) = target_host {
            app.config.active_host_id = Some(hid.clone());
            app.connect_host(&hid, cx);
        }

        app
    }

    /// What the host connected to (or chosen) is called.
    fn active_host_label(&self) -> String {
        self.config
            .active_host_id
            .as_deref()
            .and_then(|id| self.config.hosts.iter().find(|h| h.id == id))
            .or_else(|| self.config.hosts.first())
            .map(HostEntry::shown_label)
            .unwrap_or_else(|| olo_kit::words::tr("this host").into())
    }

    /// Which host the app is connected to, as what is typed is kept to it: its entry and
    /// address (empty with none).
    fn host_key(&self) -> String {
        self.connected_host.as_ref().map(|h| format!("{}\n{}", h.id, h.address)).unwrap_or_default()
    }

    /// The daemon's account's home on the host connected to (empty before it says).
    fn host_home(&self) -> String {
        self.host_home_ref().to_owned()
    }

    fn host_home_ref(&self) -> &str {
        self.status.as_ref().map_or("", |s| s.home.as_str())
    }

    /// Who else is here, worked out again from what the daemon said (once a push, and as
    /// the trees' names change). Only a daemon with presence channels says it: an older
    /// one listed each app's requests for an instant, and nobody is shown of that.
    fn people_changed(&mut self) {
        if !self.status.as_ref().is_some_and(|s| s.presence_channel) {
            self.people.gone();
        }
        self.people.rebuild(&self.config.user.handle, &self.trees);
    }

    /// What this app has in front of it now, as its presence channel says it: the tree, the
    /// tab, the agent shown on the Agent tab, typing to it, its terminal unlocked.
    fn place_now(&self, cx: &Cx<Self>) -> olo_armada_proto::presence::Place {
        use olo_armada_proto::presence::{Place, PlaceTab};
        let Some(tree) = self.active_tree.clone() else { return Place::default() };
        let tab = match self.tab {
            MainTab::Agent => PlaceTab::Agent,
            MainTab::Board => PlaceTab::Board,
            MainTab::Pins => PlaceTab::Pins,
            MainTab::Vault => PlaceTab::Vault,
            MainTab::Integrations => PlaceTab::Other,
            MainTab::TokenPool => PlaceTab::TokenPool,
            MainTab::Screens => PlaceTab::Screens,
            MainTab::Activity => PlaceTab::Activity,
        };
        // (A file manager shown in the agent's place: the tab, no agent, nor typing to one.)
        let agent = self.agent_in_front().map(str::to_owned);
        let typing = self.typing_now.as_ref().filter(|(_, on, _)| Some(on) == agent.as_ref()).map(|(into, ..)| *into);
        let unlocked = agent.is_some() && matches!(self.terminal.read(cx).lock(), Lock::Unlocked(_));
        Place { tree_id: Some(tree), tab: Some(tab), agent, typing, unlocked }
    }

    /// What this app has in front of it, said on its presence channel when it changed (a
    /// comparison of a few words after each message; nothing sent otherwise).
    fn say_where(&mut self, cx: &Cx<Self>) {
        let visit = self.quick_visit();
        let Some(out) = &self.presence_out else { return };
        let place = self.place_now(cx);
        if let Some((number, showing)) = visit {
            out.visit(out.quick, place.clone(), number, showing);
            self.place_said = Some(place);
        } else if self.place_said.as_ref() != Some(&place) {
            out.say(place.clone());
            self.place_said = Some(place);
        }
    }

    /// A key typed to the agent shown, `into` its terminal or its message bar: typing is
    /// said as it starts, and as it stops, [`TYPING_QUIET`] after the last key (one timer
    /// while it lasts, never one a key).
    fn typed(&mut self, into: olo_armada_proto::presence::TypingInto, cx: &mut Cx<Self>) {
        let (Some(_), Some(agent)) = (&self.presence_out, self.agent_in_front().map(str::to_owned)) else { return };
        self.typing_now = Some((into, agent, std::time::Instant::now()));
        if self.typing_timer.is_none() {
            self.typing_timer = Some(cx.after_do(TYPING_QUIET, |app: &mut Self, cx| app.typing_quiet(cx)));
        }
    }

    /// The typing timer's time: stopped where no key came since, else looked at again when
    /// the last key's quiet ends.
    fn typing_quiet(&mut self, cx: &mut Cx<Self>) {
        self.typing_timer = None;
        let Some((.., at)) = &self.typing_now else { return };
        let left = TYPING_QUIET.saturating_sub(at.elapsed());
        if left.is_zero() {
            self.stopped_typing(cx);
        } else {
            self.typing_timer = Some(cx.after_do(left, |app: &mut Self, cx| app.typing_quiet(cx)));
        }
    }

    /// Typing said to have stopped: quiet for a while, or its message sent.
    fn stopped_typing(&mut self, cx: &mut Cx<Self>) {
        self.typing_now = None;
        if let Some(timer) = self.typing_timer.take() {
            cx.cancel(timer);
        }
        self.say_where(cx);
    }

    /// A notification for this app's person (`notify_users`, on their own channel): said in
    /// the status line, but never one about the agent in front of them (its own banner and
    /// card say it; not one a file manager covers, which says nothing of it), and a burst
    /// said once, as more of the first ("… (and 19 more)"), never one line over another as
    /// twenty agents end at once.
    fn notified(&mut self, n: olo_armada_proto::QueuedNotification, cx: &mut Cx<Self>) {
        let in_front = self.active_tree.as_deref() == Some(n.tree_id.as_str()) && n.handle.is_some() && n.handle.as_deref() == self.agent_in_front();
        if in_front {
            return;
        }
        let words = format!("{}: {}", n.title, n.body);
        let said_still = |line: &str| self.toast.as_ref().is_some_and(|(text, _)| text == line);
        let (first, more, urgent) = match self.notices.take() {
            Some((first, more, urgent, line)) if said_still(&line) => (first, more + 1, urgent || n.urgent),
            _ => (words, 0, n.urgent),
        };
        let line = if more == 0 { first.clone() } else { olo_kit::tr!("{} (and {} more)", first, more).to_owned() };
        self.say(line.clone(), urgent, cx);
        self.notices = Some((first, more, urgent, line));
    }

    /// Keep terminal input and requests for SSH keys on the foreground connection.
    fn typing_through_conn(&mut self) {
        self.typing_conn.set(self.conn.clone().map(|conn| (conn, self.host_key())));
        self.keys_conn += 1;
        self.keys_tries = 0;
        self.open_keys_channel();
    }

    /// The connection's keys channel opened (again), where the entry connected to, as it
    /// still is, allows it: an address changed since, or keys turned off, has none, though
    /// the connection lasts till the next.
    fn open_keys_channel(&mut self) {
        self.keys_channel = None;
        let connected = self.connected_host.as_ref();
        let host = connected.and_then(|was| self.config.hosts.iter().find(|h| h.id == was.id && h.address == was.address));
        let (Some(conn), Some(host)) = (&self.conn, host) else { return };
        if !host.ssh_keys {
            return;
        }
        let (number, messenger) = (self.keys_conn, self.messenger.clone());
        let ended = move |again| {
            messenger.send(Msg::KeysChannelEnded(number, again));
        };
        match crate::keys_channel::KeysChannel::open(conn.clone(), crate::keys_channel::writer_id(), crate::keys_channel::desktop_answerer(host.label.clone(), host.address.clone()), ended) {
            Ok(channel) => {
                self.keys_channel = Some(channel);
                self.keys_opened = Some(std::time::Instant::now());
            }
            Err(why) => tracing::warn!("{}: no keys channel: {why}", host.label),
        }
    }

    /// Whether a change to the hosts' entries ends the keys channel at once (not at the
    /// reconnection it may start): the entry connected to gone, its address changed, or
    /// its keys turned off.
    fn keys_channel_still_allowed(&mut self) {
        let changed = self.connected_host.as_ref().is_some_and(|was| self.config.hosts.iter().find(|h| h.id == was.id).is_none_or(|h| h.address != was.address || !h.ssh_keys));
        if changed {
            self.keys_channel = None;
            // (And what may yet end it: none is opened again for this connection.)
            self.keys_conn += 1;
        }
    }

    /// The window's text field with the keyboard, of those it shows now: Edit's Copy,
    /// Paste and Select All are its then, not the terminal's. (Chosen with the pointer
    /// while typing a message, Paste went into the agent's terminal; in the Board's field,
    /// a screen's name or a sheet's, Edit was all off: a reviewer's, 2026-12-05. Their
    /// keys were the fields' already.) Only those drawn: a field taken out of the window
    /// keeps the keyboard it had (the Board's under Fleet, a sheet's once it closes), and
    /// Edit would have put what it pasted in one nobody sees.
    fn edit_field(&self, cx: &Cx<Self>) -> Option<EditTarget<'_>> {
        if self.is_disconnected() {
            return None;
        }
        let shown: Vec<&Child<TextField>> = match self.tab {
            MainTab::Agent if self.current_agent().is_some_and(|agent| agent.cli != CliKind::Command) => vec![&self.agent_message.field],
            MainTab::Board if self.status_bar_drawn => vec![&self.status_message.field],
            MainTab::Pins => self.pins_pane.fields().chain(self.pins_bar_drawn.then_some(&self.pins_message.field)).collect(),
            MainTab::Activity if !self.activity.split.collapsed() && !self.activity.split.gave_way() => self.pins_pane.fields().collect(),
            MainTab::Screens => vec![&self.screen_name_field],
            MainTab::Integrations if self.integrations.filter_drawn => vec![&self.integrations.filter],
            _ => Vec::new(),
        };
        if let Some(field) = shown.into_iter().find(|field| field.is_focused(cx)) {
            return Some(EditTarget::Field(field));
        }
        if self.picker.open && self.picker.search.read(cx).is_focused(cx) {
            return Some(EditTarget::Search(&self.picker.search));
        }
        if self.helm.active && self.helm.search.read(cx).is_focused(cx) {
            return Some(EditTarget::Search(&self.helm.search));
        }
        if self.sidebar_search_drawn && self.sidebar_search.read(cx).is_focused(cx) {
            return Some(EditTarget::Search(&self.sidebar_search));
        }
        if self.tab == MainTab::Board && self.board_pane.view == crate::board::BoardView::Jobs && !self.jobs.is_empty() && self.jobs_pane.search_focused(cx) {
            return Some(EditTarget::Search(self.jobs_pane.search_view()));
        }
        if self.tab == MainTab::Screens && self.screens_ready() && self.screens_pane.has_any_screens() && self.screens_pane.search_focused(cx) {
            return Some(EditTarget::Search(self.screens_pane.search_view()));
        }
        None
    }

    /// Whether any search field in the window (sidebar, Jobs, or Agent Screens) holds focus.
    pub(crate) fn any_search_focused(&self, cx: &Cx<Self>) -> bool {
        self.picker.open
            || (self.helm.active && self.helm.search.read(cx).is_focused(cx))
            || self.sidebar_search.read(cx).is_focused(cx)
            || self.jobs_pane.search_focused(cx)
            || self.screens_pane.search_focused(cx)
    }

    /// Which tab's message bar is shown and eligible for Edit ▸ Earlier/Later Message right now.
    /// None while disconnected, viewing a shell or file manager, on tabs without a bar, when a
    /// bar gave way in a short tab, or while another text field (a pin's own input or search) has focus.
    pub(crate) fn active_message_bar(&self, cx: &Cx<Self>) -> Option<message_row::MessageFrom> {
        if self.is_disconnected() || self.any_search_focused(cx) {
            return None;
        }
        match self.tab {
            MainTab::Agent if self.shown_file_manager().is_none() && self.current_agent().is_some_and(|a| a.cli != CliKind::Command) => Some(message_row::MessageFrom::Agent),
            MainTab::Board if self.status_bar_drawn => Some(message_row::MessageFrom::Status),
            MainTab::Pins if self.pins_bar_drawn && !self.pins_pane.fields().any(|f| f.is_focused(cx)) => Some(message_row::MessageFrom::Pins),
            _ => None,
        }
    }

    /// A focused read-only preview/reader [`olo_kit::widgets::TextView`] on the active tab:
    /// Edit ▸ Copy and Select All act on it when it has the keyboard.
    fn focused_reader(&self, cx: &Cx<Self>) -> Option<&Child<olo_kit::widgets::TextView>> {
        if self.is_disconnected() {
            return None;
        }
        match self.tab {
            MainTab::Board if crate::board::reading_view(self.board_pane.view) && !self.status_split.collapsed() && !self.status_split.gave_way() => {
                self.status_reader.is_focused(cx).then_some(&self.status_reader)
            }
            MainTab::Activity if !self.activity.split.collapsed() && !self.activity.split.gave_way() => {
                [&self.activity.preview.reader, &self.activity.preview.mono_reader].into_iter().find(|v| v.is_focused(cx))
            }
            _ => None,
        }
    }

    /// The resizable bottom split pane of the current tab (Status's reader or Activity's
    /// preview), if that tab has one shown.
    fn active_split(&self) -> Option<&olo_kit::widgets::Split> {
        if self.is_disconnected() {
            return None;
        }
        match self.tab {
            MainTab::Board if crate::board::reading_view(self.board_pane.view) => Some(&self.status_split),
            MainTab::Activity if !self.activity.items.is_empty() && self.activity.reading.is_none() => Some(&self.activity.split),
            _ => None,
        }
    }

    /// What a page takes off the width it is told for the tab view's panel round it:
    /// [`PAGE_INSETS`], or nothing where the tabs are folded into their pop-up and no
    /// panel is round the page (it is told its own width there). Every page asks this,
    /// never a flat 16: taken off folded too, Activity's, Status's, Vault's and Screens'
    /// pages were laid out 16 points narrower than drawn (builder-6, folded-width).
    pub(crate) fn page_insets(&self) -> f32 {
        if self.tabs_folded { 0.0 } else { PAGE_INSETS }
    }

    /// A page has the way back to the agents in its own head: the window shows one pane
    /// at a time, and the tabs aren't folded (folded, the pop-up's row has it).
    pub(crate) fn back_in_page(&self) -> bool {
        self.side_pane.alone() && !self.tabs_folded
    }

    /// The tree's agents (its terminals apart) don't all run one program.
    fn programs_differ(&self) -> bool {
        let mut programs = self.agents.iter().filter(|a| a.role.as_deref() != Some(TERMINAL_ROLE)).map(program_word);
        match programs.next() {
            Some(first) => programs.any(|other| other != first),
            None => false,
        }
    }

    fn is_disconnected(&self) -> bool {
        self.conn.is_none() && !self.connecting
    }

    /// The settings saved as the window has them now: held while the file it found didn't
    /// read (nothing reaches the disk until the person starts fresh); a save that fails is
    /// said once, in the notice's place, until one works.
    fn keep_settings(&mut self, cx: &mut Cx<Self>) {
        if self.settings_unread.is_some() {
            return;
        }
        let failed = save_config_at(&self.files.hosts, &self.config).err().map(|e| e.kind());
        if failed != self.save_failed {
            self.save_failed = failed;
            cx.invalidate();
        }
    }

    fn refresh_live(&mut self, cx: &mut Cx<Self>) {
        self.clear_message_history_asked();
        let Some(conn) = self.conn.clone() else { return };
        let tree = self.active_tree.clone();
        let asked = Some(self.pushed.count());
        let from = Arc::downgrade(&conn);
        cx.work(move || fetch_snapshot(&conn, tree, asked).map(Box::new), move |read| Msg::Refreshed(from, read));
    }

    /// Opens a terminal, a shell the daemon keeps (it is there again after this app closes,
    /// as an agent is): in the project shown, never with none; in `folder`, or the
    /// project's own.
    fn open_terminal(&mut self, folder: Option<String>, cx: &mut Cx<Self>) {
        let Some(conn) = self.conn.clone() else {
            self.say(olo_kit::words::tr("Connect to a host before opening a terminal.").into(), true, cx);
            cx.invalidate();
            return;
        };
        let Some(tree) = self.shown_project().map(|t| t.tree_id.clone()) else {
            self.say(projects::no_project(), true, cx);
            return;
        };
        let cwd = folder.or_else(|| self.trees.iter().find(|t| t.tree_id == tree).map(|t| t.root_cwd.clone())).filter(|f| !f.is_empty()).unwrap_or_else(|| self.host_home());
        let taken: HashSet<&str> = self.agents.iter().filter(|a| a.tree_id == tree).map(|a| a.handle.as_str()).collect();
        let handle = (1..).map(|n| format!("term-{n}")).find(|h| !taken.contains(h.as_str())).unwrap_or_default();
        let mut manifest = olo_armada_proto::AgentManifest::minimal(&tree, &handle, CliKind::Command, &cwd);
        manifest.role = Some(TERMINAL_ROLE.into());
        manifest.tags = vec![TERMINAL_ROLE.into()];
        manifest.owner_label = Some(self.config.user.handle.clone());
        let from = Arc::downgrade(&conn);
        let host = self.connection_name();
        let messenger = cx.messenger();
        let from_conn = from.clone();
        cx.work(
            move || match conn.call_reply(Request::AgentUpsert { manifest, start_now: true }) {
                Ok(reply) if reply.ok => match reply.data {
                    Some(ResponseData::Agent(view)) => Ok(Box::new(view)),
                    _ => Err(olo_kit::words::tr("The host answered something else than the terminal.").to_owned()),
                },
                Ok(reply) => Err(reply.error.unwrap_or_else(|| olo_kit::words::tr("daemon error").into())),
                // (No answer: in a person's words, and the connection's trouble on the line.)
                Err(trouble) => {
                    let said = host.trouble(&trouble);
                    messenger.send(Msg::CallTrouble(from_conn, trouble));
                    Err(said)
                }
            },
            move |opened| Msg::TerminalOpened(from, opened),
        );
    }

    /// Whether `from` is the app's connection now, to the host shown: while another host is
    /// reached, what the last one answers or tells is of a host no longer shown, and changes
    /// nothing.
    fn still_connected_by(&self, from: &std::sync::Weak<ArmadaConn>) -> bool {
        !self.leaving_host() && self.conn.as_ref().is_some_and(|c| std::ptr::eq(from.as_ptr(), Arc::as_ptr(c)))
    }

    /// Whether the window is reaching another host than the one it was connected to.
    fn leaving_host(&self) -> bool {
        self.connecting && self.connected_host_id.is_some() && self.config.active_host_id != self.connected_host_id
    }

    /// Asks the daemon its status and its trees again, off the UI thread: the status
    /// line's count of live agents is the host's, and was the one read when the app
    /// connected ("0 live" beside an agent at work); so were the tree picker's ("big
    /// (0/70)" over an agent at work).
    fn ask_status(&mut self, cx: &mut Cx<Self>) {
        let Some(conn) = self.conn.clone() else { return };
        if self.status_asking {
            self.status_ask_again = true;
            return;
        }
        self.status_asking = true;
        let from = Arc::downgrade(&conn);
        cx.work(
            move || match (conn.call(Request::DaemonStatus), conn.call(Request::TreeList)) {
                (Ok(ResponseData::DaemonStatus(status)), Ok(ResponseData::Trees(trees))) => Some(Box::new((status, trees))),
                _ => None,
            },
            move |loaded| Msg::StatusLoaded(from, loaded),
        );
    }

    /// Says what became of something the person did, in the status line, for a moment: a
    /// success for `SAID_FOR`, a failure for `FAILED_FOR`, or until another replaces it or
    /// another tree is shown. One timer, while it is said.
    fn say(&mut self, text: String, failed: bool, cx: &mut Cx<Self>) {
        if let Some(timer) = self.toast_timer.take() {
            cx.cancel(timer);
        }
        self.toast = Some((text, failed));
        self.toast_timer = Some(cx.after_do(if failed { FAILED_FOR } else { SAID_FOR }, |app: &mut Self, cx| {
            app.toast = None;
            app.toast_timer = None;
            cx.invalidate();
        }));
        cx.invalidate();
    }

    /// Shows another tree, or the same: what the Fleet listed and drew as passing was
    /// the last tree's (its messages were listed under a tree with none of its agents).
    /// Every change of the tree shown goes through here.
    fn set_active_tree(&mut self, tree: Option<String>, cx: &mut Cx<Self>) {
        if self.active_tree == tree {
            return;
        }
        self.board_pane.fleet.tree_changed();
        self.pushed.project_left();
        // (What was said was of the last tree: "Shared “Sam’s key” with helper" stood
        // under a tree with neither. So was a question open: confirmed, it sent the last
        // tree's share with this one's name.)
        self.toast = None;
        if let Some(timer) = self.toast_timer.take() {
            cx.cancel(timer);
        }
        self.pending_confirm = None;
        if let Some((_, alert)) = self.starting_project.take() {
            alert.close(cx);
        }
        // (A job looked up was this project's: chosen still, it stood under the next.)
        self.jobs_pane.let_go_of_held();
        // (What the window shows of a project is that project's alone, from the frame it is
        // chosen in: the last one's kept to come back to, the chosen one's shown as the
        // window last had it, or said to be read. The last one's rows stayed until the
        // chosen one's listing came, under its name, and news of the chosen one's agents
        // meanwhile was added to them: two projects in one list, 2026-12-10.)
        let host = self.host_key();
        let left = ProjectLeft {
            agents: std::mem::take(&mut self.agents),
            selected_agent: self.selected_agent.take(),
            board: std::mem::take(&mut self.board),
            jobs: std::mem::take(&mut self.jobs),
            vault: std::mem::take(&mut self.vault),
            selected_vault_items: std::mem::take(&mut self.selected_vault_items),
            pins: std::mem::take(&mut self.pins),
            screens: self.screens_pane.keep(),
        };
        // (Its agents are another project's now, as news of them is heard.)
        for a in &left.agents {
            self.other_live.insert(a.agent_id.clone(), a.state.is_live());
        }
        // (Before any project has loaded, keep an agent asked for at launch (`--agent`)
        // or restored from saved state so the first snapshot does not wipe it to `lead`.)
        let asked_agent = if let Some(was) = self.active_tree.take() {
            self.left_projects.insert((host.clone(), was), left);
            None
        } else {
            left.selected_agent
        };
        let back = tree.clone().and_then(|t| self.left_projects.remove(&(host, t)));
        self.reading_project = tree.is_some() && back.is_none();
        self.project_unread = None;
        let back = back.unwrap_or_default();
        for a in &back.agents {
            self.other_live.remove(&a.agent_id);
        }
        self.active_tree = tree;
        self.project_generation += 1;
        self.place_file_managers();
        // (A project chosen starts with no search words; Show Stopped and each project's
        // folds stay as the person set them.)
        self.sidebar_query.clear();
        self.sidebar_search.update(cx, |s, cx| s.set_text("", cx));
        self.screens_pane.project_changed(cx);
        self.agents = back.agents;
        self.selected_agent = back.selected_agent.or(asked_agent);
        self.board = back.board;
        self.selected_board_entries.clear();
        self.jobs = back.jobs;
        self.vault = back.vault;
        self.selected_vault_items = back.selected_vault_items;
        self.vault_changed();
        // (As they were, not through `pins_came`: with the chosen project's pins not read
        // yet, it would take what is attached to them off as if each pin were removed.)
        self.pins = back.pins;
        // (Agent Screens lists this project's screens, those selected as it left them: the
        // last one's screen never stays in its watch pane.)
        self.screens_pane.restore(back.screens);
        self.screens_listed(cx);
        self.counted.clear();
        for view in self.agents.clone() {
            self.note_countdown(&view);
        }
        self.keep_counting(cx);
        // (The row lit was the last project's: this one's agent shown is lit as its rows are
        // drawn, `keep_agent_row`, and with none shown none is.)
        {
            let mut list = self.agent_list.state_mut();
            list.selected.clear();
            (list.anchor, list.cursor) = (None, None);
        }
        self.activity_tree(cx);
        self.sync_terminal_for_selected(cx);
        cx.invalidate();
    }

    /// What the window says while the project shown, or the host, is read and it has
    /// nothing of it: a title and a line under it. None once it has.
    fn reading_said(&self) -> Option<(&'static str, &'static str)> {
        if self.connecting {
            Some(("Connecting to Host…", "Asking the host for its projects."))
        } else if self.reading_project && self.conn.is_some() {
            Some(("Reading Project…", "Asking the host for this project’s agents."))
        } else {
            None
        }
    }

    /// The project shown read from the host, its own parts alone: its agents, board, jobs,
    /// Vault and pins, five requests over one line. The host's parts are the window's
    /// already, kept current by its news. (A project chosen asked for all fourteen, one
    /// after another: over a tunnel, the window waited on nine that said nothing of it.)
    fn refresh_project(&mut self, cx: &mut Cx<Self>) {
        let (Some(conn), Some(tree)) = (self.conn.clone(), self.active_tree.clone()) else {
            self.refresh_live(cx);
            return;
        };
        let asked = Some(self.pushed.count());
        let from = Arc::downgrade(&conn);
        cx.work(move || fetch_project(&conn, tree, asked).map(Box::new), move |read| Msg::Refreshed(from, read));
    }

    /// New Project… (`new`), or Rename Project… of the project shown.
    fn open_project_dialog(&mut self, new: bool, cx: &mut Cx<Self>) {
        let Some(conn) = self.conn.clone() else {
            self.say(olo_kit::words::tr("Connect to a host before making a project.").to_owned(), true, cx);
            return;
        };
        let ask = if new {
            crate::project_dialog::ProjectAsk::New
        } else {
            let Some(project) = self.shown_project() else { return };
            crate::project_dialog::ProjectAsk::Rename { tree_id: project.tree_id.clone(), name: projects::name(project).to_owned() }
        };
        let messenger = cx.messenger();
        let from = Arc::downgrade(&conn);
        let select_at = new.then_some(self.project_generation);
        crate::project_dialog::ProjectDialog::open(
            conn,
            self.connection_name(),
            self.host_home(),
            ask,
            self.host_makes_projects(),
            self.trees.clone(),
            Arc::new(move |tree_id, trees| {
                messenger.send(Msg::ProjectMade(from.clone(), tree_id, trees, select_at));
            }),
        );
    }

    fn project_agents(&self) -> impl Iterator<Item = &AgentView> {
        self.agents.iter().filter(|a| self.active_tree.as_deref() == Some(a.tree_id.as_str()) && a.role.as_deref() != Some(TERMINAL_ROLE) && !a.lineage.opened_by_person)
    }

    fn held_agents(&self) -> impl Iterator<Item = &AgentView> {
        self.project_agents().filter(|a| matches!(a.state, AgentState::Paused { .. } | AgentState::Draining { .. }))
    }

    fn stopped_agents(&self) -> impl Iterator<Item = &AgentView> {
        self.project_agents().filter(|a| !a.state.is_live())
    }

    fn start_candidates(&self) -> Vec<String> {
        let mut ids: Vec<_> = self.stopped_agents().map(|a| a.agent_id.clone()).collect();
        ids.sort_unstable();
        ids
    }

    fn ask_start_project(&mut self, cx: &mut Cx<Self>) {
        let (Some(conn), Some(tree)) = (&self.conn, self.shown_project()) else { return };
        if self.leaving_host() || self.starting_project.is_some() {
            return;
        }
        let ids = self.start_candidates();
        if ids.is_empty() {
            return;
        }
        let name = projects::name(tree);
        let title = olo_kit::tr!("Start “{}”?", name);
        let count = olo_kit::words::count(ids.len() as u64, "This starts 1 stopped agent.", "This starts {n} stopped agents.");
        let resume = olo_kit::tr!("To resume paused or draining agents, choose “{}”.", olo_kit::words::tr("Resume Project"));
        let question = Arc::new(ProjectStart { from: Arc::downgrade(conn), tree: tree.tree_id.clone(), name: name.to_owned(), ids });
        let to = cx.messenger();
        let which = question.clone();
        if let Some(alert) = olo_kit::widgets::open_alert(cx, "Olo Agent Armada", "warning", &format!("{title}\n\n{count}\n\n{resume}"), &["Start", "Cancel"], move |choice, _| {
            to.send(Msg::ProjectStartAnswered(which.clone(), *choice == Some(0)));
        }) {
            self.starting_project = Some((question, alert));
        }
    }

    fn answer_start_project(&mut self, which: Arc<ProjectStart>, yes: bool, cx: &mut Cx<Self>) {
        if !self.starting_project.as_ref().is_some_and(|(q, _)| Arc::ptr_eq(q, &which)) {
            return;
        }
        self.starting_project = None;
        if !yes || !self.still_connected_by(&which.from) || !self.shown_project().is_some_and(|p| p.tree_id == which.tree && projects::name(p) == which.name) {
            return;
        }
        // Two different sets can have the same count. Up starts every
        // stopped agent, so the person must see the question again.
        if which.ids != self.start_candidates() {
            self.say(olo_kit::tr!("The list of stopped agents changed. Choose “{}” again.", olo_kit::words::tr("Start Project (Up)")), true, cx);
            cx.invalidate();
            return;
        }
        self.run_daemon_action(Request::TreeUp { tree_id: which.tree.clone(), tag: None, stagger_ms: Some(2_000) }, olo_kit::words::tr("Project started."), cx);
    }

    /// The project's own commands, as the Project menu and the picker's menu end with them:
    /// a project made from nothing, and the one shown renamed or given another folder (by a
    /// daemon that knows projects: one from before can't).
    fn project_actions(&self) -> Menu {
        let shown = self.conn.is_some() && self.shown_project().is_some();
        let changes = shown && self.host_makes_projects();
        let mut menu = Menu::new("Project")
            .item("New Project…", "project.new")
            .shortcut(olo_kit_base::keys::Shortcut { key: olo_kit::keys::evdev("n"), shift: false, command: true, alt: true })
            .enabled(self.conn.is_some())
            .item("Rename Project…", "project.rename")
            .enabled(changes);
        // (Why not, where the host's daemon is from before projects: said once, at the
        // second, as a menu says it.)
        menu = menu.item("Project Folder…", "project.folder").enabled(changes);
        if shown && !changes {
            menu = menu.detail(projects::update_first());
        }
        menu
    }

    /// The project shown, where there is one.
    fn shown_project(&self) -> Option<&TreeSummary> {
        let id = self.active_tree.as_deref()?;
        self.shown_projects().find(|t| t.tree_id == id)
    }

    /// The lead of the project shown, where it has one, as the daemon says who leads: the
    /// agent the project names, where it can lead (a harness agent, not a read-only fork: a
    /// fork made the lead too, whatever its parent); else an agent there with no parent, of a
    /// harness, not a fork, a lead by its role (one lead a project).
    fn project_lead(&self) -> Option<&AgentView> {
        let project = self.shown_project()?;
        let here = |a: &&AgentView| a.tree_id == project.tree_id && a.cli != CliKind::Command;
        let named = project.owner_role_handle.as_deref().and_then(|owner| self.agents.iter().filter(here).find(|a| a.handle == owner && !a.lineage.read_only_fork));
        named.or_else(|| self.agents.iter().filter(here).find(|a| a.parent_handle.is_none() && !a.lineage.is_fork && a.role.as_deref() == Some("lead")))
    }

    /// The shown project's lead where it is a command (a program the host runs, no agent's
    /// harness) and no agent leads it: it takes no messages, which the message bar says in
    /// place of how to start a lead. The command the project names; else one at the top that
    /// says it leads, by its role or a tag; else the one at the top the others hang from.
    /// (The daemon names no command a project's lead, and the layout lint's Website names its
    /// own by a tag alone: found by role and name only, the bar offered to launch a lead it
    /// had.)
    pub(crate) fn project_command_lead(&self) -> Option<&AgentView> {
        let project = self.shown_project()?;
        let command = |a: &&AgentView| a.tree_id == project.tree_id && a.cli == CliKind::Command;
        let top = |a: &&AgentView| command(a) && a.parent_handle.is_none() && !a.lineage.is_fork;
        let named = project.owner_role_handle.as_deref().and_then(|owner| self.agents.iter().filter(command).find(|a| a.handle == owner));
        named
            .or_else(|| self.agents.iter().filter(top).find(|a| a.role.as_deref() == Some("lead") || a.tags.iter().any(|t| t == "lead")))
            .or_else(|| self.agents.iter().filter(top).find(|a| self.agents.iter().any(|c| c.tree_id == a.tree_id && c.parent_handle.as_deref() == Some(a.handle.as_str()))))
    }

    /// An old list can omit the current project or one with a folder still open.
    /// Confirm those removals before switching projects or stopping an upload.
    fn project_list_reply(&mut self, trees: Vec<TreeSummary>, cx: &mut Cx<Self>) {
        if self.shown_project().is_some_and(|current| !projects::is_shown(&trees, &current.tree_id, self.host_makes_projects()))
            || self.managers_missing_from(&trees).next().is_some()
        {
            self.refresh_live(cx);
        } else {
            self.trees_told(trees, cx);
        }
    }

    fn managers_missing_from<'a>(&'a self, trees: &'a [TreeSummary]) -> impl Iterator<Item = u64> + 'a {
        self.file_managers.iter().filter_map(move |fm| {
            let project = fm.tree_id.as_deref()?;
            (self.connected_host_id.as_ref() == Some(&fm.host) && !projects::is_shown(trees, project, self.host_makes_projects())).then_some(fm.id)
        })
    }

    fn set_host_projects(&mut self, trees: Vec<TreeSummary>, cx: &mut Cx<Self>) {
        let removed: Vec<_> = self.managers_missing_from(&trees).collect();
        self.trees = trees;
        for id in removed {
            self.close_file_manager(id, cx);
        }
    }

    /// The host's projects as it has just said them (an answer, its news): the project
    /// shown kept where it still is, else the first (none where there is none), and what
    /// is shown read again where that changed.
    fn trees_told(&mut self, trees: Vec<TreeSummary>, cx: &mut Cx<Self>) {
        self.set_host_projects(trees, cx);
        // (What was kept of a project gone is let go: one made again of its id is another.)
        let (host, trees) = (self.host_key(), &self.trees);
        self.left_projects.retain(|(on, tree), _| *on != host || trees.iter().any(|t| t.tree_id == *tree));
        // (Who is in which, read again with them.)
        self.people_changed();
        let kept = self.active_tree.as_deref().is_some_and(|id| self.shown_projects().any(|t| t.tree_id == id));
        // (Not while a connection is made: its listing says the project, the person's
        // choice there, which the host's first chosen here would be saved over.)
        if !kept && !self.connecting {
            let first = self.shown_projects().next().map(|t| t.tree_id.clone());
            if first != self.active_tree {
                self.set_active_tree(first, cx);
                self.persist_profile();
                self.refresh_project(cx);
            }
        }
        cx.invalidate();
    }

    /// Whether the host's daemon makes projects (one from before makes them as trees, and
    /// can't rename one or give it another folder).
    fn host_makes_projects(&self) -> bool {
        self.status.as_ref().is_some_and(|s| s.projects)
    }

    /// The host's projects as the window shows them ([`projects::shown`], by its daemon).
    fn shown_projects(&self) -> impl Iterator<Item = &TreeSummary> {
        projects::shown(&self.trees, self.host_makes_projects())
    }

    /// Whether the daemon's agent views can be put in order by their times
    /// ([`DaemonStatus::ordered_views`]).
    fn views_ordered(&self) -> bool {
        self.status.as_ref().is_some_and(|s| s.ordered_views)
    }

    /// Whether what is shown of `view`'s agent is newer than it.
    fn shown_newer(&self, view: &AgentView) -> bool {
        self.views_ordered() && self.agents.iter().any(|a| view.older_than(a))
    }

    /// The first launch can arrive before the project list. Once the user has
    /// chosen a project, leave other launches for their own project's listing.
    fn select_launch(&mut self, view: &AgentView, cx: &mut Cx<Self>) -> bool {
        if let Some(project) = &self.active_tree {
            if project != &view.tree_id {
                return false;
            }
        } else {
            self.set_active_tree(Some(view.tree_id.clone()), cx);
            self.persist_profile();
        }
        self.choose_agent(view.handle.clone());
        true
    }

    /// A launch's answer, `view`, first in its tree's list in place of its handle's row: what
    /// is shown of it kept where that is newer (told running by a push before this answer
    /// came). (By handle alone, a lead launched took the row of every tree's lead.)
    fn show_launched(&mut self, view: AgentView) {
        let view = if self.shown_newer(&view) { self.agents.iter().find(|a| a.agent_id == view.agent_id).cloned().unwrap_or(view) } else { view };
        // (The list is one tree's, the launch's now: another's kept, two leads stood in it,
        // one name for both, until the tree was read again.)
        self.agents.retain(|a| a.tree_id == view.tree_id && a.handle != view.handle);
        self.agents.insert(0, view);
    }

    /// `snap` shown: as it is where it is a connection's first (`baseline`), else with each
    /// agent as the newer of what it says and what was pushed meanwhile.
    fn apply_snapshot(&mut self, snap: FullSnapshot, baseline: bool, cx: &mut Cx<Self>) {
        // (A project's alone, read as it was chosen: the host's parts are the window's.)
        let host_too = !snap.project_only;
        // (Activity asked for again where its project is the one it lists; a project chosen
        // here has its own asked for as it is, `set_active_tree`.)
        let same = self.activity.tree_id == snap.active_tree && self.activity.host == self.host_key();
        if snap.status.is_some() {
            self.status = snap.status;
        }
        if host_too {
            self.set_host_projects(snap.trees, cx);
        }
        // (What the window had of the agents, where the listing puts another project in
        // front: the listing's are set against it below, as against what is restored of the
        // chosen one. Put away first by `set_active_tree`, a listing read before a push of
        // an agent shown with no project chosen put its older view back over the push.)
        let had = if self.active_tree != snap.active_tree { self.agents.clone() } else { Vec::new() };
        // A restored window can already name this project before the host connects.
        if baseline && self.active_tree == snap.active_tree {
            self.place_file_managers();
        }
        self.set_active_tree(snap.active_tree, cx);
        self.reading_project = false;
        self.project_unread = None;
        if self.active_tree.is_some() && std::mem::take(&mut self.open_vault_add) {
            cx.messenger().send(Msg::OpenVaultAddDialog);
        }
        if self.new_project_host.is_some() && self.new_project_host == self.connected_host_id {
            self.new_project_host = None;
            self.message(Msg::OpenNewProject, cx);
        }
        if let Some(open) = self.open_after.take_if(|open| matches!(open, Msg::OpenNewProject | Msg::NewFileManager) || self.active_tree.is_some()) {
            cx.messenger().send(open);
        }
        // (Merged only with what this connection was told, and only by a daemon whose views
        // can be put in order: another host's agent of the same id, restored from the same
        // database, was kept over this one's.)
        self.agents = if baseline || !self.views_ordered() {
            snap.agents
        } else {
            let mut known = std::mem::take(&mut self.agents);
            known.extend(had);
            olo_armada_proto::newest_views(snap.agents, &known)
        };
        if self.current_agent().is_some() && std::mem::take(&mut self.open_remove) {
            cx.messenger().send(Msg::Remove(crate::remove_agent::RemoveMsg::Asked));
        }
        if self.current_agent().is_some() && std::mem::take(&mut self.open_conversation) {
            self.open_advanced(cx);
            if let Some(agent) = self.current_agent() {
                self.tell_advanced(&agent.tree_id, &agent.handle, advanced::AdvancedMsg::Conversation(advanced::ConversationMsg::Show));
            }
        }
        self.counted.clear();
        for view in self.agents.clone() {
            self.note_countdown(&view);
        }
        self.keep_counting(cx);
        self.other_live.clear();
        self.board = snap.board;
        self.jobs = snap.jobs;
        if host_too {
            self.slots = snap.slots;
            self.locks = snap.locks;
            self.pool = snap.pool;
            self.providers = snap.providers;
            self.list_accounts(cx);
            self.pool_told();
            self.agy_auth = snap.agy_auth;
        }
        self.vault = snap.vault;
        self.vault_changed();
        self.last_updated = Some(chrono::Local::now().time());
        self.close_gone_advanced();
        // (An entry gone is selected no more; nothing is selected for the person: what is
        // selected is what a message from Status's bar is said to be about.)
        let board = &self.board;
        self.selected_board_entries.retain(|id| board.iter().any(|e| &e.id == id));
        if host_too {
            self.screens = snap.screens;
            self.screens_listed(cx);
        }
        // (Not for a project's own listing, asked as it was chosen: its Activity was asked
        // for then.)
        if let Some(tree) = self.active_tree.clone().filter(|_| same && host_too) {
            self.activity_poke(&tree, cx);
        }
        if host_too {
            self.presence = snap.presence;
            self.people.told(self.presence.clone());
            self.people_changed();
        }
        self.pins_came(snap.pins, cx);

        // (The agent shown stays, while it is there; its row is lit where the tree is next
        // drawn, in the order drawn then: `keep_agent_row`. On initial load with Show Stopped
        // off, prefer a running agent rather than silently pinning a hidden stopped one.)
        let restoring = self.restoring_agent();
        let ordered = self.ordered_agents();
        if !restoring && self.selected_agent.as_ref().is_none_or(|sel| !ordered.iter().any(|(a, _)| &a.handle == sel)) {
            let pick = if self.sidebar_show_stopped {
                ordered.first()
            } else {
                ordered.iter().find(|(a, _)| !crate::sidebar_filter::agent_is_stopped(a))
            };
            self.selected_agent = pick.map(|(first, _)| first.handle.clone());
        }
        self.sync_terminal_for_selected(cx);
        cx.invalidate();
    }

    /// Key for per-project sidebar folds: `(host_key, active_tree)`.
    fn active_fold_key(&self) -> (String, String) {
        (self.host_key(), self.active_tree.clone().unwrap_or_default())
    }

    /// The current project's agents, terminals, screens and file managers.
    fn build_side_inputs(&self, query: &olo_kit::search::Query) -> Vec<crate::sidebar_filter::TreeRowInput> {
        use crate::sidebar_filter::{
            AttentionSeverity, RowKey, RowKind, TreeRowInput, agent_attention_severity, agent_is_stopped, agent_matches_query, file_manager_matches_query, screen_is_stopped, screen_matches_query,
        };
        let query_active = !query.is_empty();
        let mut out = Vec::with_capacity(self.agents.len() + self.file_managers.len());
        for a in &self.agents {
            let kind = if a.role.as_deref() == Some(TERMINAL_ROLE) { RowKind::Terminal } else { RowKind::Agent };
            let is_stopped = agent_is_stopped(a);
            out.push(TreeRowInput {
                key: RowKey::Agent(a.handle.clone()),
                parent: a.parent_handle.as_ref().map(|p| RowKey::Agent(p.clone())),
                kind,
                is_stopped,
                is_working: matches!(a.state, AgentState::Working),
                needs_attention: a.needs_someone() || matches!(a.state, AgentState::QuotaExhausted { .. } | AgentState::ProviderCapacity { .. }),
                attention_severity: agent_attention_severity(a),
                matches_query: !query_active || agent_matches_query(a, query),
                group: 0,
                priority: agent_priority(&a.state),
                sort_name: a.handle.clone(),
            });
        }
        let owners: BTreeSet<_> = self.agents.iter().map(|a| (a.tree_id.as_str(), a.handle.as_str())).collect();
        for listed in &self.screens {
            let (Some(tree), Some(owner)) = (listed.tree_id.as_deref(), listed.assigned_agent.as_deref()) else { continue };
            if !owners.contains(&(tree, owner)) {
                continue;
            }
            let Some(screen) = self.screens_pane.project_screen(&listed.screen_id) else { continue };
            let stopped = screen_is_stopped(screen);
            out.push(TreeRowInput {
                key: RowKey::Screen(listed.screen_id.clone()),
                parent: Some(RowKey::Agent(owner.to_owned())),
                kind: RowKind::Screen,
                is_stopped: stopped,
                is_working: false,
                needs_attention: false,
                attention_severity: AttentionSeverity::None,
                matches_query: !query_active || screen_matches_query(screen, Some(owner), query),
                group: 1,
                priority: u8::from(stopped),
                sort_name: listed.name.clone(),
            });
        }
        for (idx, fm) in self.project_file_managers().enumerate() {
            let name = if fm.place == "~" { olo_kit::words::tr("Home").to_owned() } else { fm.place.rsplit('/').next().unwrap_or(&fm.place).to_owned() };
            out.push(TreeRowInput {
                key: RowKey::Files(fm.id),
                parent: None,
                kind: RowKind::FileManager,
                is_stopped: false,
                is_working: false,
                needs_attention: false,
                attention_severity: crate::sidebar_filter::AttentionSeverity::None,
                matches_query: !query_active || file_manager_matches_query(&name, &fm.place, query),
                group: 1,
                priority: idx.min(u8::MAX as usize) as u8,
                sort_name: format!("{idx:06}"),
            });
        }
        out
    }

    fn selected_side_key(&self) -> Option<crate::sidebar_filter::RowKey> {
        use crate::sidebar_filter::RowKey;
        if self.tab == MainTab::Screens
            && let Some(id) = self.screens_pane.selected_name()
            && self.screens_pane.project_screen(&id).is_some()
        {
            return Some(RowKey::Screen(id));
        }
        self.selected_files.map(RowKey::Files).or_else(|| self.selected_agent.clone().map(RowKey::Agent))
    }

    /// Highlight the current row, or its nearest folded ancestor. A filter can hide both.
    fn keep_agent_row(&mut self) {
        let selected_key = self.selected_side_key();
        let query_active = !olo_kit::search::Query::parse(&self.sidebar_query, crate::sidebar_filter::SIDEBAR_KEYS).is_empty();
        let view = crate::sidebar_filter::TreeView {
            rows: self.side_rows.clone(),
            hidden_stopped: self.side_hidden_stopped,
            hidden_stopped_matching: self.side_hidden_stopped_matching,
            foldable_open: self.side_foldable_open,
            foldable_closed: self.side_foldable_closed,
        };
        let row = crate::sidebar_filter::resolve_selected_row(&view, &self.side_inputs, selected_key.as_ref(), query_active);
        match row {
            Some(row) if self.agent_list.state().single() != Some(row) => {
                self.agent_list.state_mut().select(row);
            }
            None if !self.agent_list.state().selected.is_empty() => {
                let mut state = self.agent_list.state_mut();
                state.selected.clear();
                (state.anchor, state.cursor) = (None, None);
            }
            _ => {}
        }
    }

    /// Hierarchical agent tree ordering (roots first, children indented under parent;
    /// siblings with attention/problems float to the top of their sibling group).
    fn ordered_agents(&self) -> Vec<(AgentView, usize)> {
        let mut by_parent: HashMap<Option<String>, Vec<AgentView>> = HashMap::new();
        let handles: std::collections::HashSet<&str> = self.agents.iter().map(|a| a.handle.as_str()).collect();
        for a in &self.agents {
            let parent_key = a.parent_handle.as_ref().filter(|p| handles.contains(p.as_str())).cloned();
            by_parent.entry(parent_key).or_default().push(a.clone());
        }
        for list in by_parent.values_mut() {
            // (Names in natural order, as everywhere in Olo: w2 before w10.)
            list.sort_by(|a, b| agent_priority(&a.state).cmp(&agent_priority(&b.state)).then_with(|| olo_kit_base::files::natural_cmp(&a.handle, &b.handle)));
        }
        fn walk(parent: Option<String>, depth: usize, map: &HashMap<Option<String>, Vec<AgentView>>, out: &mut Vec<(AgentView, usize)>) {
            if let Some(children) = map.get(&parent) {
                for c in children {
                    out.push((c.clone(), depth));
                    walk(Some(c.handle.clone()), depth + 1, map, out);
                }
            }
        }
        let mut out = Vec::with_capacity(self.agents.len());
        walk(None, 0, &by_parent, &mut out);
        out
    }

    /// Auto Approve's countdown over `view`'s box, as it was told.
    fn note_countdown(&mut self, view: &AgentView) {
        match &view.auto_answer {
            Some(a) => {
                self.counted.insert(view.agent_id.clone(), (a.clone(), std::time::Instant::now()));
            }
            None => {
                self.counted.remove(&view.agent_id);
            }
        }
    }

    /// The seconds left of `agent`'s countdown (over its box standing, or a request its
    /// hook holds that no box is tied to), and what the daemon told of it.
    fn counting(&self, agent: &AgentView) -> Option<(u64, olo_armada_proto::AutoAnswer)> {
        let told = agent.auto_answer.as_ref()?;
        let (was, at) = self.counted.get(&agent.agent_id).filter(|(was, _)| was.approval_id == told.approval_id && was.request == told.request)?;
        let left = was.left_ms.saturating_sub(at.elapsed().as_millis() as u64);
        Some((left.div_ceil(1000), told.clone()))
    }

    /// The second's tick on while a countdown counts, off when none does (idle costs
    /// nothing).
    fn keep_counting(&mut self, cx: &mut Cx<Self>) {
        let any = self.counted.values().any(|(told, at)| (at.elapsed().as_millis() as u64) < told.left_ms);
        match (any, self.countdown_timer.is_some()) {
            (true, false) => self.countdown_timer = Some(cx.every(std::time::Duration::from_secs(1), || Msg::CountdownTick)),
            (false, true) => {
                if let Some(timer) = self.countdown_timer.take() {
                    cx.cancel(timer);
                }
            }
            _ => {}
        }
    }

    /// The agent whose terminal is in front of the person: the Agent tab's, unless a file
    /// manager is shown in its place (where the person is on no agent: not for others to
    /// see as there, typing or unlocked, nor its news passed over as seen).
    pub(crate) fn agent_in_front(&self) -> Option<&str> {
        if self.tab != MainTab::Agent || self.selected_files.is_some() {
            return None;
        }
        self.selected_agent.as_deref()
    }

    /// Agent `handle` shown where the agents' terminals are (its terminal attached): a file
    /// manager shown in its place is put away (its row kept), for what shows an agent (a
    /// note pressed, the Fleet, a launch, a person followed, Show Lead) to show it. Every
    /// agent shown is chosen here; the agent kept behind one (a project's list read again,
    /// a terminal ended) shows nothing, and is set as it is.
    pub(crate) fn choose_agent(&mut self, handle: String) {
        // Unfold every ancestor of `handle` so jumping to an agent from Activity, Fleet,
        // Show Lead, a launch, or the command palette reveals its row in the tree.
        let key = crate::sidebar_filter::RowKey::Agent(handle.clone());
        let empty = olo_kit::search::Query::default();
        let inputs = self.build_side_inputs(&empty);
        let ancestors = crate::sidebar_filter::ancestors_of(&inputs, &key);
        if !ancestors.is_empty() {
            let fold_key = self.active_fold_key();
            if let Some(folded) = self.sidebar_folds.get_mut(&fold_key) {
                for a in ancestors {
                    folded.remove(&a);
                }
            }
        }
        self.reveal_side_selection |= self.selected_files.is_some() || self.selected_agent.as_ref() != Some(&handle);
        self.selected_files = None;
        self.selected_agent = Some(handle);
    }

    fn current_agent(&self) -> Option<AgentView> {
        self.current_agent_ref().cloned()
    }

    fn current_agent_ref(&self) -> Option<&AgentView> {
        // (A file manager shown is in the agent's place: no agent's menu acts unseen.)
        if self.selected_files.is_some() {
            return None;
        }
        let sel = self.selected_agent.as_deref()?;
        self.agents.iter().find(|a| a.handle == sel)
    }

    fn focused_reference_agent(&self, cx: &Cx<Self>) -> Option<&AgentView> {
        if !self.side_pane.showing() || !self.agent_list.is_focused(cx) {
            return None;
        }
        let row = self.agent_list.state().single()?;
        let crate::sidebar_filter::RowKey::Agent(handle) = &self.side_rows.get(row)?.key else { return None };
        self.agents.iter().find(|a| &a.handle == handle)
    }

    fn reference_text(&self, agent: &AgentView) -> String {
        let project = self.trees.iter().find(|p| p.tree_id == agent.tree_id).map_or(agent.tree_id.as_str(), |p| p.name.as_str());
        let host = self.connected_host_id.as_deref().and_then(|id| self.config.hosts.iter().find(|h| h.id == id && !h.is_local())).map(HostEntry::shown_label);
        agent_reference(agent, project, host.as_deref())
    }

    fn copy_agent_reference(&mut self, text: String, handle: &str, cx: &mut Cx<Self>) {
        olo_kit::clipboard::write(olo_kit::ClipboardItem::new_string(text));
        self.say(olo_kit::tr!("Copied a reference to {}.", handle), false, cx);
    }

    fn next_agent_attach_seq(&mut self) -> u64 {
        self.agent_attach_seq += 1;
        self.agent_attach_seq
    }

    /// Detaches any previously attached agent terminal on the active presence channel so the
    /// daemon stops sending PTY output for an agent no longer shown here.
    fn detach_agent_pty(&mut self) {
        let Some((tree_id, handle, present, weak)) = self.attached_agent.take() else { return };
        let Some(conn) = weak.upgrade() else { return };
        let view_seq = Some(self.next_agent_attach_seq());
        olo_kit::app_kit::pool::run(move || {
            let _ = conn.call(Request::PtyDetach { tree_id, handle, present, view_seq });
        })
        .detach();
    }

    fn sync_terminal_for_selected(&mut self, cx: &mut Cx<Self>) {
        let Some(agent) = self.current_agent() else {
            self.detach_agent_pty();
            self.term_sync.show(None);
            self.terminal.update(cx, |t, cx| {
                t.set_lock(Lock::Open, cx);
                t.set_waiting(None, cx);
                // (A notice, not a shell: no cursor under it.)
                t.load_content(format!("{}\r\n\x1b[?25l", olo_kit::words::tr("No agent selected.")).as_bytes(), cx);
            });
            return;
        };
        // (Another agent's: its copy emptied while its own is asked for, never this one's
        // output written over the last one's screen.)
        let another = self.term_sync.show_agent(self.host_key(), self.conn.as_deref(), &agent);
        if another {
            self.detach_agent_pty();
            self.resize_wanted = None;
        }
        let lock = self.terminal_lock(&agent);
        self.terminal.update(cx, |t, cx| {
            if !self.term_sync.denied() {
                t.set_lock(lock, cx);
            }
            if another {
                t.set_waiting(None, cx);
                t.empty(cx);
            }
        });
        let Some(n) = self.term_sync.ask() else { return };
        if !another {
            self.attach(n, &agent, cx);
            return;
        }
        // The shared terminal still has the previous pane's grid. Let the
        // message bar take or give back its rows before the host resizes.
        let attach = cx.listener(move |app, agent, cx| {
            if app.term_sync.asking(n) {
                app.attach(n, agent, cx);
            }
        });
        cx.after_flush(move |cx| attach(&agent, cx));
    }

    /// Ask `n` for `agent`'s terminal (attach), on a worker: its answer comes as
    /// [`Msg::Attached`].
    fn attach(&mut self, n: u64, agent: &AgentView, cx: &mut Cx<Self>) {
        let Some(conn) = self.conn.clone() else {
            let _ = self.term_sync.answered(n, term_sync::Answer::Failed);
            return;
        };
        let tree_id = agent.tree_id.clone();
        let handle = agent.handle.clone();
        let present = self.people.channel();
        if let Some((old_tree, old_handle, old_present, _)) = &self.attached_agent
            && (*old_tree != tree_id || *old_handle != handle || Some(*old_present) != present)
        {
            self.detach_agent_pty();
        }
        let view_seq = if let Some(ch) = present {
            self.attached_agent = Some((tree_id.clone(), handle.clone(), ch, Arc::downgrade(&conn)));
            Some(self.next_agent_attach_seq())
        } else {
            None
        };
        let messenger = cx.messenger();
        let from_conn = Arc::downgrade(&conn);
        let from = from_conn.clone();
        self.quick_attaching(agent, view_seq);
        let decode = self.term_sync.decoder();
        let grid = self.terminal.read(cx).copy_size();
        // (The host's terminal is made the size of this view; before the view has been
        // laid out, or while rows of it are lent to an alert, it is left as it is, and the
        // view says its size once the snapshot is in.)
        let (cols, rows) = self.terminal.read(cx).attach_grid();
        let live = agent.state.is_live();
        // (A start waiting for Codex has no terminal yet: said where it will be, with when
        // and why, never the daemon's "no live PTY" in red.)
        let waits = agent.start_waits.as_ref().map(|wait| format!("{}\r\n\x1b[?25l", olo_kit::tr!("{} starts at {}: {}.", handle, start_wait_time(wait), wait.why)));
        let (tree, who) = (tree_id.clone(), handle.clone());
        let (visit, project) = (self.connect_generation, self.project_generation);
        cx.work(
            move || match conn
                .call_reply(Request::PtyAttach { tree_id: tree_id.clone(), handle: handle.clone(), cols, rows, present, view_seq })
                .map(|reply| if reply.ok { Ok(reply.data.unwrap_or(ResponseData::Ok)) } else { Err((reply.error_code.unwrap_or_default(), reply.error.unwrap_or_else(|| olo_kit::words::tr("daemon error").into()))) })
            {
                // (No answer at all: the connection's trouble, on the status line in a
                // person's words, never the transport's in red.)
                Err(trouble) => {
                    messenger.send(Msg::CallTrouble(from_conn, trouble));
                    AttachAnswer::Failed
                }
                Ok(Ok(ResponseData::PtyAttached { snapshot, pty_id, seq, .. })) => decode.answer(pty_id, seq, snapshot, grid),
                Ok(Ok(_)) => AttachAnswer::Failed,
                Ok(Err((code, why))) if matches!(code.as_str(), "forbidden" | "denied" | "unauthorized" | "no_channel") => AttachAnswer::Denied(why),
                // (One that has never run, or whose terminal went with a restart of its
                // host, has no screen to show: said where its screen would be. It was
                // the daemon's "agent `big/w1` has no live PTY", in red in the status
                // line, for choosing a tree whose first agent wasn't running.)
                Ok(Err(_)) if !live || waits.is_some() => AttachAnswer::Said(waits.unwrap_or_else(|| format!("{}\r\n\x1b[?25l", olo_kit::tr!("{} isn't running. Start it to see its terminal.", handle)))),
                // (Its program in the middle of drawing past the host's wait: shown when it
                // next writes, said quietly over the pane, never "invalid value" in red.)
                Ok(Err((code, _))) if code == "snapshot_err" => AttachAnswer::Refused,
                Ok(Err((_, e))) => {
                    messenger.send(Msg::ActionResult(visit, project, Err(e)));
                    AttachAnswer::Failed
                }
            },
            move |answer| Msg::Attached(from, n, tree, who, answer),
        );
    }

    /// What the copy of the terminal shown is to do ([`term_sync`]), done.
    fn apply_term(&mut self, dos: Vec<term_sync::Do>, cx: &mut Cx<Self>) {
        for todo in dos {
            match todo {
                term_sync::Do::Load { bytes, numbered } => {
                    // The header can now offer Unlock even if the host
                    // already gave us the terminal ID in the agent list.
                    cx.invalidate();
                    // (One whose program has ended, kept to show why: no cursor, which
                    // said it could be typed in.)
                    let ended = self.current_agent_ref().is_some_and(|a| !a.state.is_live());
                    let ready = self.term_sync.take_ready();
                    let run = self.term_sync.numbered_pty();
                    self.terminal.update(cx, |t, cx| {
                        if let Some(term) = ready {
                            t.install_agent(term, run, cx);
                        } else if numbered {
                            t.load_host(&bytes, cx);
                        } else {
                            t.load_content(&bytes, cx);
                        }
                        if ended {
                            t.write_vt(b"\x1b[?25l", cx);
                        }
                    });
                }
                term_sync::Do::Apply(term_sync::Change::Out(bytes)) => self.terminal.update(cx, |t, cx| t.write_vt(&bytes, cx)),
                term_sync::Do::Apply(term_sync::Change::Size(cols, rows)) => self.terminal.update(cx, |t, cx| t.resize_copy(cols, rows, cx)),
                term_sync::Do::Attach(n) => match self.current_agent() {
                    Some(agent) => self.attach(n, &agent, cx),
                    None => {
                        let _ = self.term_sync.answered(n, term_sync::Answer::Failed);
                    }
                },
            }
        }
        // (Refused, the pane says when it is shown, quietly, over the empty screen.)
        let waiting = if self.term_sync.refused() {
            self.current_agent_ref().map(|a| olo_kit::tr!("{}’s screen is shown when its program next writes.", a.handle))
        } else {
            None
        };
        self.terminal.update(cx, |t, cx| t.set_waiting(waiting, cx));
    }

    /// The size the terminal shown wants asked of its host, one at a time.
    fn ask_resize(&mut self, cols: u16, rows: u16, cx: &mut Cx<Self>) {
        let (Some(agent), Some(conn)) = (self.current_agent(), self.conn.clone()) else {
            self.terminal.update(cx, |t, cx| t.resize_answered(cx));
            return;
        };
        self.resize_asks += 1;
        let n = self.resize_asks;
        self.resizing = Some(n);
        let (tree_id, handle) = (agent.tree_id, agent.handle);
        let (cell_w, cell_h) = self.terminal.read(cx).cell_px();
        cx.work(move || conn.call_reply(Request::PtyResize { tree_id, handle, cols, rows, cell_w, cell_h }).is_ok_and(|reply| reply.ok), move |set| Msg::PtyResizeAnswered(n, set));
    }

    /// An agent's key among the window's (its draft's, its unlocked terminal's, its
    /// Advanced… window's): the same agent on another host is another agent.
    pub(crate) fn agent_key(&self, tree_id: &str, handle: &str) -> String {
        format!("{}\u{1f}{tree_id}\u{1f}{handle}", self.connected_host_id.as_deref().unwrap_or_default())
    }

    /// Agent ▸ Advanced… for the agent shown: its window, one an agent, brought to the front
    /// where it is open. (None for a shell, nor a fork's pane: neither has its settings.)
    fn open_advanced(&mut self, _cx: &mut Cx<Self>) {
        let (Some(agent), Some(conn)) = (self.current_agent(), self.conn.clone()) else { return };
        if !agent_head::settings(&agent) {
            return;
        }
        let key = self.agent_key(&agent.tree_id, &agent.handle);
        if olo_kit::raise(self.advanced_windows.get(&key)) {
            return;
        }
        let window = advanced::AdvancedWindow::open(conn, self.connection_name(), agent, self.pool.clone(), self.providers.clone());
        self.advanced_windows.insert(key, window);
    }

    /// Tells every open Advanced… window the host's Token Pool and programs, as read again:
    /// what its agent's next start does with the pool follows them.
    fn pool_told(&mut self) {
        self.advanced_windows.retain(|_, window| window.is_open());
        for window in self.advanced_windows.values() {
            let _ = window.messenger().send(advanced::AdvancedMsg::PoolChanged(Box::new((self.pool.clone(), self.providers.clone()))));
        }
    }

    /// Tells agent `handle`'s Advanced… window, where it is open, what the daemon said.
    fn tell_advanced(&mut self, tree_id: &str, handle: &str, message: advanced::AdvancedMsg) {
        let key = self.agent_key(tree_id, handle);
        match self.advanced_windows.get(&key) {
            Some(window) if window.is_open() => {
                let _ = window.messenger().send(message);
            }
            Some(_) => {
                self.advanced_windows.remove(&key);
            }
            None => {}
        }
    }

    /// Closes the Advanced… windows of agents that are gone: pruned, or of another host
    /// than the one the window is on now (each keyed by its host).
    fn close_gone_advanced(&mut self) {
        let here: std::collections::HashSet<String> = self.agents.iter().map(|a| self.agent_key(&a.tree_id, &a.handle)).collect();
        self.advanced_windows.retain(|key, window| {
            let keep = window.is_open() && here.contains(key);
            if !keep {
                window.close();
            }
            keep
        });
    }

    /// Who may write in `agent`'s terminal here: a person's shell, anyone; a fork's pane,
    /// its owner alone; an agent's, the person once they unlock it (kept unlocked while
    /// the window is open, and through a reload).
    fn terminal_lock(&self, agent: &AgentView) -> Lock {
        if agent.lineage.read_only_fork {
            return Lock::Fork;
        }
        if agent.cli == CliKind::Command {
            return Lock::Open;
        }
        let handle = agent.handle.as_str();
        let key = olo_kit_base::keys::Shortcut::command(olo_kit::keys::evdev(".")).label();
        let say = LockSay {
            title: olo_kit::tr!("Olo Agent Armada").to_owned(),
            ask: olo_kit::tr!("Unlock {}’s terminal?", handle).to_owned(),
            means: olo_kit::tr!(
                "What you type goes into {}’s own input as it stands, and a message arriving as you type can land in the middle of it. The message bar below can’t be disturbed that way: unlock the terminal only for what the bar can’t do.",
                handle
            )
            .to_owned(),
            unlock: olo_kit::tr!("Unlock Terminal").to_owned(),
            notice: olo_kit::tr!("Locked: write in the message bar below, or Unlock Terminal").to_owned(),
            interrupt: Some(olo_kit::tr!("Locked: Agent ▸ Interrupt ({}) stops {}’s turn", key, handle).to_owned()),
            redirect: Redirect::Bar,
        };
        if self.unlocked_terminals.contains(&self.agent_key(&agent.tree_id, handle)) { Lock::Unlocked(say) } else { Lock::Locked(say) }
    }

    fn elevation_host(&self) -> Option<&HostEntry> {
        let id = self.connected_host_id.as_deref()?;
        self.config.hosts.iter().find(|host| host.id == id)
    }

    fn elevation_menu(&self, menu: Menu, agent: Option<&AgentView>) -> Menu {
        let held = self.status.as_ref().and_then(|status| status.elevation_holder.as_ref());
        let reason = elevation::reason(self.status.as_ref(), agent, self.elevation_host());
        if reason.is_none()
            && let Some(other) = held.filter(|other| agent.is_none_or(|agent| agent.tree_id != other.tree_id || agent.handle != other.handle))
        {
            return menu
                .item("Elevate", "agent.elevation_unavailable")
                .enabled(false)
                .note(olo_kit::tr!("End elevation for {} before elevating another run.", format!("{}/{}", other.tree_id, other.handle)));
        }
        elevation::menu(menu, reason, agent.is_some_and(|agent| elevation::active(agent, (self.elevation_clock)()).is_some()))
    }

    fn open_elevation_admin(&self, target: elevation::Target, cx: &mut Cx<Self>) {
        let Some(host) = self.elevation_host().filter(|host| host.id == target.host).cloned() else { return };
        let tell = cx.messenger();
        elevation::select_admin(host, move |credentials| {
            tell.send(Msg::ElevationStart(target.clone(), credentials));
        });
    }

    fn elevation_timer(&mut self, visible: Option<(i64, i64)>, cx: &mut Cx<Self>) {
        if self.elevation_timer.map(|(until, _)| until) == visible.map(|(until, _)| until) {
            return;
        }
        if let Some((_, timer)) = self.elevation_timer.take() {
            cx.cancel(timer);
        }
        if let Some((until, now_ms)) = visible
            && let Some(delay) = elevation::next_redraw(until, now_ms)
        {
            let timer = cx.after_do(delay, |app, cx| {
                app.elevation_timer = None;
                cx.invalidate();
            });
            self.elevation_timer = Some((until, timer));
        }
    }

    fn can_set_goal(&self, agent: &AgentView) -> bool {
        self.conn.is_some()
            && self.status.as_ref().is_some_and(|s| s.native_goals)
            && agent.state.is_live()
            && agent.has_pty
            && agent.pty_id.is_some()
            && !agent.lineage.read_only_fork
            && olo_armada_proto::GoalAction::supports(agent.cli)
    }

    /// The Agent menu's items for the agent shown, the menu bar's and an agent's row's own.
    fn agent_menu(&self) -> Menu {
        let cur = self.current_agent();
        let has_agent = cur.is_some();
        let is_ro_fork = cur.as_ref().is_some_and(|a| a.lineage.read_only_fork);
        let is_shell = cur.as_ref().is_some_and(|a| a.cli == CliKind::Command);
        let live = cur.as_ref().is_some_and(|a| a.has_pty && a.state.is_live());
        let mut effort_sub = Menu::new("Effort");
        let cli = cur.as_ref().map_or(CliKind::Claude, |a| a.cli);
        for &effort in Effort::choices_at(cli, cur.as_ref().and_then(|a| a.model.as_deref()), self.status.as_ref().map_or(0, |s| s.wire)) {
            effort_sub = effort_sub.item(launch_lead_dialog::effort_label(effort), format!("effort.{}", effort.as_str())).enabled(has_agent && !is_ro_fork && !is_shell);
        }
        // (Keys sent without unlocking, through the daemon: each under the name of what it
        // does where the harness has one.)
        let mut send_key = Menu::new("Send Key");
        for (label, key) in send_keys(cur.as_ref().map(|a| a.cli)) {
            send_key = send_key.item(label, format!("key:{key}")).enabled(live && !is_ro_fork);
        }
        let mut function_keys = Menu::new("Function Keys");
        for number in 1..=12 {
            function_keys = function_keys.item(format!("F{number}"), format!("key:f{number}")).enabled(live && !is_ro_fork);
        }
        function_keys = function_keys.separator();
        for (label, modifier) in [("Shift", "shift"), ("Control", "ctrl"), ("Alt", "alt")] {
            let mut modified = Menu::new(label);
            for number in 1..=12 {
                modified = modified.item(format!("F{number}"), format!("key:{modifier}-f{number}")).enabled(live && !is_ro_fork);
            }
            function_keys = function_keys.submenu(modified);
        }
        send_key = send_key.separator().submenu(function_keys);
        let mut menu = Menu::new("Agent");
        if let Some(agent) = &cur {
            let facts = self.facts(agent);
            if !facts.is_empty() {
                menu = menu.note(facts.join(" · "));
            }
        }
        let menu = menu
            .item("Focus Request", "agent.focus_request")
            .enabled(self.tab == MainTab::Agent && cur.as_ref().is_some_and(|a| matches!(a.state, AgentState::WaitingApproval(_))))
            .item("Interrupt", "agent.interrupt")
            .key(".")
            .enabled(live && !is_ro_fork)
            .submenu(send_key)
            .separator()
            .item("Start / Resume", "agent.start")
            .enabled(has_agent)
            .item("Fork into New Pane", "agent.fork")
            .enabled(has_agent)
            .separator();
        let menu = agent_head::settings_menu(menu, cur.as_ref())
            .separator()
            .item("Goal…", "agent.goal")
            .enabled(cur.as_ref().is_some_and(|agent| self.can_set_goal(agent)))
            .item("Compact Context", "agent.compact")
            .enabled(has_agent)
            .submenu(effort_sub)
            .separator()
            // (On for any agent that takes files: what is there is read as it is chosen.
            // Not while a paste is under way, whose files it would take as they arrive.)
            .item("Remove Pasted Files…", "agent.remove_pasted")
            .enabled(has_agent && !is_ro_fork && self.upload.is_none() && self.status.as_ref().is_some_and(|s| s.files))
            .separator();
        let menu = self.actions_menu(menu, cur.as_ref(), false);
        // (Apart, at the foot: what can't be taken back. Off while it runs, as the host
        // refuses it then; asked about each time, Cancel the default.)
        let supported = self.status.as_ref().is_some_and(|status| status.change_harness);
        let menu = if has_agent && !is_shell {
            let menu = menu.item("Change Harness or Model…", "agent.harness").enabled(supported && !is_ro_fork && self.conn.is_some());
            if supported { menu } else { menu.note(olo_kit::words::tr(change_harness_dialog::OLDER)) }
        } else {
            menu
        };
        menu.item("Agent Details…", "agent.details")
            .enabled(has_agent)
            .separator()
            .item("Remove Agent…", "agent.remove")
            .enabled(has_agent && self.conn.is_some() && !cur.as_ref().is_some_and(|a| a.state.is_live()))
            .separator()
            .item("Copy Reference", "agent.copy_reference")
            .enabled(has_agent)
    }

    /// What the daemon keeps of the screen selected in the Agent Screens tab (whose it is).
    pub(crate) fn current_screen(&self) -> Option<RemoteScreenInfo> {
        let name = self.screens_pane.selected_name()?;
        self.screens.iter().find(|s| s.screen_id == name).cloned()
    }

    fn persist_profile(&self) {
        {}
        let Some(conn) = self.conn.clone() else { return };
        let Some(mut profile) = self.profile.clone() else { return };
        profile.active_tree = self.active_tree.clone();
        profile.layout_mode = if self.side_pane.collapsed() { "collapsed".into() } else { format!("split:{:.0}", self.side_pane.width()) };
        olo_kit::app_kit::pool::run(move || {
            let _ = conn.call(Request::ProfileSave { profile });
        })
        .detach();
    }

    fn run_daemon_action(&mut self, req: Request, ok_msg: impl Into<ActionSaid>, cx: &mut Cx<Self>) {
        self.run_daemon_actions(vec![req], ok_msg, cx);
    }

    /// `reqs` asked of the daemon one after another, on a worker, until one is refused
    /// (said in its words): what is said once all went (`ok_msg`), from the last's answer.
    fn run_daemon_actions(&mut self, reqs: Vec<Request>, ok_msg: impl Into<ActionSaid>, cx: &mut Cx<Self>) {
        let ok_msg: ActionSaid = ok_msg.into();
        let Some(conn) = self.conn.clone() else {
            self.say(olo_kit::words::tr("Not connected to olo-armadad.").into(), true, cx);
            cx.invalidate();
            return;
        };
        let tree = self.active_tree.clone();
        let asked = Some(self.pushed.count());
        let messenger = cx.messenger();
        let from = Arc::downgrade(&conn);
        self.actions_out += 1;
        if self.waiting_timer.is_none() {
            self.waiting_timer = Some(cx.after_do(WAIT_SAID_AFTER, |app: &mut Self, cx| {
                app.waiting_timer = None;
                app.waiting_said = app.actions_out > 0;
                cx.invalidate();
            }));
        }
        let (visit, project) = (self.connect_generation, self.project_generation);
        cx.work(
            move || {
                // (The daemon's refusal is said as it is, in its words; an answer that never
                // came is the connection's trouble, said on the status line.)
                let mut answer = ResponseData::Ok;
                for req in reqs {
                    let reply = match conn.call_reply(req) {
                        Ok(reply) => reply,
                        Err(trouble) => {
                            messenger.send(Msg::CallTrouble(from, trouble));
                            return Ok(String::new());
                        }
                    };
                    if !reply.ok {
                        return Err(reply.error.unwrap_or_else(|| olo_kit::words::tr("daemon error").into()));
                    }
                    answer = reply.data.unwrap_or(ResponseData::Ok);
                }
                if let Ok(snap) = fetch_snapshot(&conn, tree, asked) {
                    messenger.send(Msg::Refreshed(from, Ok(Box::new(snap))));
                }
                Ok(match (ok_msg, answer) {
                    (ActionSaid::Ours(text), _) => text,
                    (ActionSaid::CodexEffort, ResponseData::Verb(v)) if v.supported && v.applied => olo_kit::words::tr("Effort changed for this session and the next start.").into(),
                    (ActionSaid::CodexEffort, ResponseData::Verb(v)) if v.supported => olo_kit::words::tr("Effort saved for the next start.").into(),
                    (ActionSaid::CodexEffort, ResponseData::Verb(v)) => return Err(v.message),
                    (ActionSaid::CodexEffort, _) => return Err(olo_kit::words::tr("Unexpected reply from the daemon.").into()),
                    // (A stop that waited behind a restart says so: "b-1 stopped, after its
                    // restart finished.")
                    (ActionSaid::Daemons { .. }, ResponseData::Verb(v)) if !v.message.is_empty() => format!("{}.", v.message.replace('`', "")),
                    (ActionSaid::Daemons { otherwise }, _) => otherwise,
                    (ActionSaid::Jobs { one, many }, ResponseData::Jobs(jobs)) => olo_kit::words::count(jobs.len() as u64, one, many),
                    (ActionSaid::Jobs { one, many }, _) => olo_kit::words::count(0, one, many),
                })
            },
            move |res| Msg::ActionDone(visit, project, res),
        );
    }

    // ---- Menu Bar ----------------------------------------------------------

    fn menus(&mut self, cx: &mut Cx<Self>) -> Vec<Menu> {
        if self.helm.active {
            return self.helm_menus();
        }
        let cur = self.current_agent();
        let has_agent = cur.is_some();
        let is_ro_fork = cur.as_ref().is_some_and(|a| a.lineage.read_only_fork);
        let sidebar_label = if self.side_pane.showing() { "Hide Sidebar" } else { "Show Sidebar" };
        let has_project = self.conn.is_some() && self.shown_project().is_some();

        let armada_menu = Menu::new("Armada")
            .app_items(None)
            .separator()
            .item("Manage Hosts…", "host.manage")
            .item("Set Up New Host…", "host.setup")
            .item("Set Up This Host Again…", "host.update")
            .item("Deprovision Host…", "host.deprovision")
            .separator()
            .item("New File Manager", "files.new")
            .key("n")
            .enabled(self.conn.is_some())
            // (In the project shown: with none, there is nowhere to open one.)
            .item("New Terminal", "terminal.new")
            .key("t")
            .enabled(has_project)
            .item("New Terminal in Folder…", "terminal.new_in")
            .enabled(has_project)
            .separator()
            .item("Manage Token Pool…", "pool.manage")
            .item("Add to the Vault…", "vault.add")
            .item("Import from Passwords…", "vault.import")
            .separator()
            .item("Refresh", "refresh")
            .key("r")
            .close_quit();

        // The terminal's text (its own keys by the profile, as Olo Terminal's and Olo Rex
        // Client's: `armada.copy` and the rest). Copy goes by what is selected, so that ⌘C
        // with nothing selected is the program's, an interrupt, as in theirs. With one of
        // the window's fields in front, the field's text, as its own Edit menu has it
        // ([`Self::edit_field`]).
        let on_terminal = self.tab == MainTab::Agent && has_agent;
        let files_shown = self.tab == MainTab::Agent && self.shown_file_manager().is_some();
        let edit_field = self.edit_field(cx);
        let editing_field = edit_field.is_some();
        let (copy, paste, select_all) = match edit_field {
            Some(target) => target.edit_state(cx),
            None if let Some(reader) = self.focused_reader(cx).map(|r| r.read(cx)) => (!reader.selected_text().is_empty(), false, !reader.text().is_empty()),
            None if self.focused_reference_agent(cx).is_some() => (true, false, false),
            // (A file manager shown: its location's field takes Copy and Paste while it is
            // edited; Select All selects its items.)
            None if files_shown => {
                let editing = self.shown_file_manager().is_some_and(|f| f.view.read(cx).editing_location());
                let file_paste = self.shown_file_manager().is_some_and(|f| self.files_can_upload(&f.host)) && home_upload::offer_has_files();
                (editing, if editing { olo_kit::clipboard::has_text() } else { file_paste }, true)
            }
            // (The keyboard in a pin's attach block: Paste attaches files or a picture there.)
            None if self.tab == MainTab::Pins && self.pins_pane.attach_keyboard.is_some() => (false, crate::transfers::offers_files(), false),
            // (Paste as the terminal's own menu has it: on for text, files or a picture.)
            None => (on_terminal && self.term_selected.get(), on_terminal && !is_ro_fork && (olo_kit::clipboard::has_text() || crate::transfers::offers_files()), on_terminal),
        };
        // (Select All over Activity's list, which selects many.)
        let select_all = select_all || (!editing_field && self.tab == MainTab::Activity && self.focused_reader(cx).is_none() && !self.activity.items.is_empty());
        // (And over the Jobs view's, which selects many too.)
        let jobs_shown = self.tab == MainTab::Board && self.board_pane.view == crate::board::BoardView::Jobs;
        let select_all = select_all || (!editing_field && jobs_shown && !self.jobs.is_empty());
        // (And over Agent Screens', which selects many too.)
        let screens_shown = self.tab == MainTab::Screens && self.screens_ready();
        let select_all = select_all || (!editing_field && screens_shown && self.screens_pane.lists_any());
        let active_bar = self.active_message_bar(cx);
        let earlier_msg = active_bar.is_some_and(|from| self.can_step_history(from, -1));
        let later_msg = active_bar.is_some_and(|from| self.can_step_history(from, 1));
        let edit_menu = Menu::new("Edit").item("Copy", "terminal.copy").key("c").enabled(copy).item("Paste", "terminal.paste").key("v").enabled(paste);
        let edit_menu = if files_shown && !paste { self.upload_menu_note(edit_menu) } else { edit_menu };
        let edit_menu = edit_menu
            .separator()
            .item("Select All", "terminal.select_all")
            .key("a")
            .enabled(select_all)
            .separator()
            .item("Find…", "edit.find")
            .key("f")
            .enabled(!self.is_disconnected() && !self.connecting)
            .separator()
            .item("Earlier Message", "message.earlier")
            .shortcut(olo_kit_base::keys::Shortcut { key: olo_kit::keys::evdev("up"), shift: false, command: false, alt: true })
            .enabled(earlier_msg)
            .item("Later Message", "message.later")
            .shortcut(olo_kit_base::keys::Shortcut { key: olo_kit::keys::evdev("down"), shift: false, command: false, alt: true })
            .enabled(later_msg);

        let dismissing = self.selected_board_entries.len();
        let board_action_label = crate::board::dismiss_label(dismissing);
        // (The project's own commands first, as the picker's menu ends with them; New
        // Project… on ⌥⌘N, ⌘N being New File Manager's on this desktop.)
        let tree_menu = self
            .project_actions()
            .separator()
            .item("Launch Lead Agent…", "lead.launch")
            .enabled(has_project && self.project_lead().is_none())
            .separator()
            .item("Start Project (Up)", "tree.up")
            .enabled(has_project && !self.leaving_host() && self.stopped_agents().next().is_some())
            .item("Pause Project", "tree.pause")
            .enabled(has_project)
            .item("Drain Project", "tree.drain")
            .enabled(has_project)
            .item("Resume Project", "tree.restore")
            .enabled(has_project && !self.leaving_host() && self.held_agents().next().is_some())
            .separator()
            .item(board_action_label, "board.dismiss")
            .enabled(dismissing > 0 && self.pending_confirm.is_none())
            .item("Make This Fork the Lead", "tree.adopt")
            .enabled(is_ro_fork);

        let agent_menu = self.agent_menu();

        let (preview_label, preview_enabled) = match self.active_split() {
            Some(split) => (if !split.collapsed() && !split.gave_way() { "Hide Preview" } else { "Show Preview" }, !split.gave_way()),
            None => ("Show Preview", false),
        };
        let mut view_menu = Menu::new("View")
            .item(sidebar_label, "sidebar")
            .key("s")
            .item(preview_label, "preview")
            .enabled(preview_enabled)
            .separator()
            .item("Agent", "tab.agent")
            .checked(self.tab == MainTab::Agent)
            .item("Status", "tab.board")
            .checked(self.tab == MainTab::Board)
            .item("Agent Pins", "tab.pins")
            .checked(self.tab == MainTab::Pins)
            .item("Vault", "tab.vault")
            .checked(self.tab == MainTab::Vault)
            .item("MCPs & Skills", "tab.integrations")
            .checked(self.tab == MainTab::Integrations)
            .item("Providers", "tab.pool")
            .checked(self.tab == MainTab::TokenPool)
            .item("Agent Screens", "tab.screens")
            .checked(self.tab == MainTab::Screens)
            .item("Activity", "tab.activity")
            .checked(self.tab == MainTab::Activity)
            .separator()
            .item("Collapse All", "tree.fold-all")
            .enabled(!self.is_disconnected() && self.side_foldable_open > 0)
            .item("Expand All", "tree.open-all")
            .enabled(!self.is_disconnected() && self.side_foldable_closed > 0);
        if self.tab == MainTab::Integrations {
            view_menu = view_menu.separator()
                .item("MCP Servers", "integrations.servers").checked(!self.integrations.skills())
                .item("Skills", "integrations.skills").checked(self.integrations.skills());
        }
        // (The pins folded or opened, all of them: on the Pins tab, where the daemon keeps
        // folds. A pin's own is in its menu and on its box's latch.)
        {
            let folds = self.tab == MainTab::Pins && !self.pins.is_empty() && self.status.as_ref().is_some_and(|s| s.pins >= olo_armada_proto::PINS_FOLD);
            view_menu = view_menu
                .separator()
                .item("Collapse All Pins", "pins.fold-all")
                .enabled(folds && self.pins.iter().any(|p| !p.is_folded()))
                .item("Expand All Pins", "pins.open-all")
                .enabled(folds && self.pins.iter().any(olo_armada_proto::PinInfo::is_folded));
        }

        // The terminals: the text's size, light or dark, and which of Olo's terminal themes
        // (as Terminal's and Olo Rex Client's: the same themes, the same choices).
        {
            use olo_rex_term::settings::{SchemeChoice, TEXT_SIZE, TEXT_SIZES};
            let look = &self.config.terminal;
            let dark = match look.scheme_choice {
                SchemeChoice::Auto => theme::palette().mode == ThemeMode::Dark,
                SchemeChoice::Light => false,
                SchemeChoice::Dark => true,
            };
            let mode = if dark { ThemeMode::Dark } else { ThemeMode::Light };
            let chosen = if dark { look.dark_theme_id.as_deref() } else { look.light_theme_id.as_deref() };
            let mut colors = Menu::new("Colors").item("The Look’s Own", "term.colors:").checked(chosen.is_none()).separator();
            for terminal in olo_theme::looks::terminals(olo_theme::looks::DEFAULT, mode) {
                colors = colors.item(terminal.name.clone(), format!("term.colors:{}", terminal.id)).checked(chosen == Some(terminal.id.as_str()));
            }
            let terminal_menu = Menu::new("Terminal")
                .item("Bigger Text", "term.bigger")
                .shift_key("=")
                .enabled(look.font_size < TEXT_SIZES.1)
                .item("Smaller Text", "term.smaller")
                .shift_key("-")
                .enabled(look.font_size > TEXT_SIZES.0)
                .item("Default Text Size", "term.default-size")
                .shift_key("0")
                .enabled(look.font_size != TEXT_SIZE)
                .separator()
                .item("Follow the Look", "term.scheme:auto")
                .checked(look.scheme_choice == SchemeChoice::Auto)
                .item("Always Light", "term.scheme:light")
                .checked(look.scheme_choice == SchemeChoice::Light)
                .item("Always Dark", "term.scheme:dark")
                .checked(look.scheme_choice == SchemeChoice::Dark)
                .separator()
                .submenu(colors);
            view_menu = view_menu.separator().submenu(terminal_menu);
        }

        if self.standalone {
            let mode = theme::palette().mode;
            let theme_sub = Menu::new("Appearance").item("Light", "theme.light").checked(mode == ThemeMode::Light).item("Dark", "theme.dark").checked(mode == ThemeMode::Dark);
            view_menu = view_menu.separator().submenu(theme_sub);
        }

        // (While a file manager is shown, its own menu: what it does, as Tracker's window has
        // it, and closing it.)
        let files_menu = self.shown_file_manager().filter(|_| self.tab == MainTab::Agent).map(|fm| {
            self.upload_menu_note(fm.view.read(cx).pane_menu("Files", "files:").separator().item("Upload…", "files.upload").enabled(self.files_can_upload(&fm.host)))
                .separator()
                .item("Close File Manager", "files.close")
        });
        let mut all = vec![armada_menu, edit_menu];
        all.extend(files_menu);
        // (And, while Agent Screens lists the host's, its commands on the screens selected.)
        all.extend(screens_shown.then(|| self.screens_menu(Menu::new("Screen"))));
        all.extend([tree_menu, agent_menu, view_menu, olo_kit::history::go_items(Menu::new("Go"), self.can_go(-1), self.can_go(1)).separator().item("Helm", "helm")]);
        all
    }

    // ---- Sidebar -----------------------------------------------------------

    /// The agent tree's column, `width` by `height` points (the main row's: the window less
    /// its menu bar and status line), `foot` more under it than over it (the page beside it
    /// has as much: [`Self::body`]); its tools at its foot are `menus`' commands.
    fn build_sidebar(&mut self, cx: &mut Cx<Self>, width: f32, height: f32, tight_v: bool, foot: f32, menus: &[Menu]) -> Element {
        use crate::sidebar_filter::{
            AttentionSeverity, LATCH_W, RowKey, SIDEBAR_KEYS, agent_attention_severity, build_tree_view, fold_summary_fit, fold_summary_line, in_latch_hit_zone, query_wants_stopped, sidebar_facets,
        };
        // Project the unified row-kind tree through stopped-row hiding, search, and folding.
        let query = olo_kit::search::Query::parse(&self.sidebar_query, SIDEBAR_KEYS);
        let query_active = !query.is_empty();
        let inputs = self.build_side_inputs(&query);
        // Keep the shown agent visible in the tree when it stops so Stop doesn't make its row
        // vanish under the pointer, until the person picks another item or switches project.
        let kept_stopped = self.selected_side_key();
        let fold_key = self.active_fold_key();
        let folded = self.sidebar_folds.get(&fold_key).cloned().unwrap_or_default();
        let view = build_tree_view(&inputs, query_active, self.sidebar_show_stopped, query_wants_stopped(&query), kept_stopped.as_ref(), &folded);
        let screen_ids = inputs
            .iter()
            .filter_map(|row| match &row.key {
                RowKey::Screen(id) => self.screens_pane.project_screen(id),
                _ => None,
            })
            .collect::<Vec<_>>();
        let facets = sidebar_facets(&self.agents, &screen_ids);
        let stopped_total = inputs.iter().filter(|row| row.is_stopped).count();
        self.side_inputs = inputs;
        self.side_rows = view.rows;
        self.side_hidden_stopped = view.hidden_stopped;
        self.side_hidden_stopped_matching = view.hidden_stopped_matching;
        self.side_foldable_open = view.foldable_open;
        self.side_foldable_closed = view.foldable_closed;
        self.keep_agent_row();
        self.restore_anchor(cx);

        self.sidebar_search.update(cx, |s, cx| s.set_facets(facets.clone(), cx));
        let (edge, gap) = Self::sidebar_spacing(tight_v, height);
        let available = f32::from(cx.viewport_size().height) - olo_kit::menu::BAR_HEIGHT - if self.standalone_csd { CSD_BAR_HEIGHT } else { 0. };
        let header = shell::header_height(available);
        let mut col = div()
            .flex()
            .flex_col()
            .gap(px(gap))
            .px(px(m::SPACING))
            .pb(px(edge + foot))
            .size_full()
            .relative()
            .bg(shell::ground())
            .child(shell::backdrop(header));
        let mut notices = Vec::new();
        // (A daemon older than `bridge` first: a warning, in its ink, with what it shows
        // every account there said under it in secondary ink, the same Update… on its row.)
        if self.person_on_command_line && self.conn.is_some() {
            let p = theme::palette();
            notices.push(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(m::TIGHT))
                    .w_full()
                    .child(Self::update_row(olo_kit::tr!("Daemon out of date"), Some(warning_ink_on(p.panel_background, &p)), width, cx))
                    .child(Self::command_line_notice().lines(Self::notice_lines(width))).into_element(),
            );
        }
        // (Each agent and kind whose stored manifest still names folders to keep it from or
        // to, which no build since ARMADA-HOST-15 keeps: named till they are taken out.)
        if let Some(named) = self.status.as_ref().map(|s| &s.path_limits_unkept).filter(|n| !n.is_empty() && self.conn.is_some()) {
            notices.push(
                div()
                    .flex()
                    .flex_row()
                    .items_start()
                    .gap(px(m::TIGHT))
                    .w_full()
                    // (Its first line on the button's label: a small line's row centred
                    // in the button's height.)
                    .child(div().flex_1().min_w_0().pt(px((olo_kit::widgets::SMALL_BUTTON_HEIGHT - m::LABEL_ROW) / 2.0)).child(StringView::new(olo_kit::tr!("Folder limits no longer kept: {}", named.join(", "))).small(true).wrap(true)))
                    .child(
                        Button::new("Remove Limits")
                            .small()
                            .tip("Olo Agent Armada doesn’t sandbox agents: these folder limits (path_acl) aren’t kept. Takes them out of these manifests and kinds; nothing is restarted.")
                            .on_click(cx.msg(Msg::RemovePathLimits)),
                    ).into_element(),
            );
        }

        // (How tall the host's warnings are as set: the tools at the foot fit beside them or not.)
        let mut warned_h = 0.0;
        // Find can request focus before the field has been laid out.
        let find = std::mem::take(&mut self.sidebar_find_requested);
        let stopped_in_filter = tight_v && self.side_hidden_stopped > 0 && !self.side_rows.is_empty();
        let filter_in_use = find || query_active || self.sidebar_show_stopped || self.sidebar_search.read(cx).is_focused(cx);
        // (Where agents' sockets will be lost when the account's last login ends, with the
        // line to run; and agents cut off: said beforehand. `oa status` says the same in
        // English, `DaemonStatus::sockets_said`.)
        if self.conn.is_some()
            && let Some(st) = self.status.as_ref()
        {
            let p = theme::palette();
            let mut said = Vec::new();
            // (The passwordless sudo an earlier Set Up gave the agents' account here, as this
            // app's Set Up of the host found it: first, till the person keeps it or takes it
            // back, its two buttons under the host's warnings.)
            let sudo = self.agents_sudo_said();
            if let Some(line) = sudo {
                said.push(olo_kit::words::tr(line).to_owned());
            }
            if st.sockets_in_logins > 0 && st.lingers == Some(false) {
                let n = st.sockets_in_logins as u64;
                said.push(olo_kit::words::fill(
                    &olo_kit::words::count(
                        n,
                        "1 agent’s sockets are in a login’s runtime folder, and this account doesn’t linger: they will be lost when its last login ends, and that agent cut off. On the host, as this account: {} (or start it again: a new run’s sockets are in the daemon’s own folder).",
                        "{n} agents’ sockets are in a login’s runtime folder, and this account doesn’t linger: they will be lost when its last login ends, and those agents cut off. On the host, as this account: {} (or start them again: a new run’s sockets are in the daemon’s own folder).",
                    ),
                    &[&olo_armada_proto::LINGER_LINE],
                ));
            }
            if st.cut_off > 0 {
                said.push(olo_kit::words::count(
                    st.cut_off as u64,
                    "1 agent is cut off from the daemon: its sockets were removed and couldn’t be made again. Start it again.",
                    "{n} agents are cut off from the daemon: their sockets were removed and couldn’t be made again. Start them again.",
                ));
            }
            // Keep the full explanation in the tip and the agent tree
            // when a wrapped warning would crowd out the list.
            let others = self.sidebar_fixed_h(tight_v, foot, width, height, true) + SIDEBAR_LIST_LEAST;
            let wide = (width - 2.0 * m::SPACING).max(1.0);
            let font = style::ui_font(FontWeight::NORMAL);
            let wrapped: f32 = said
                .iter()
                // (Lines as wrapped at words: a tenth more than the width alone says.)
                .map(|t| (style::text_width_app(t, style::SMALL_SIZE, &font) * 1.1 / wide).ceil() * style::SMALL_SIZE * style::LINE_HEIGHT + gap)
                .sum();
            let in_full = others + wrapped <= height;
            let ink = warning_ink_on(p.panel_background, &p);
            if in_full {
                warned_h = wrapped;
                notices.extend(said.into_iter().map(|text| StringView::new(text).small(true).color(ink).wrap(true).into_element()));
            } else {
                if sudo.is_some() {
                    notices.push(StringView::new(said.remove(0)).small(true).color(ink).cut_words(true).height(m::LABEL_ROW).into_element());
                    warned_h += m::LABEL_ROW + gap;
                }
                if !said.is_empty() {
                    let mut captions = Vec::new();
                    if st.sockets_in_logins > 0 && st.lingers == Some(false) {
                        captions.push(olo_kit::tr!("{} cut off at logout", st.sockets_in_logins));
                    }
                    if st.cut_off > 0 {
                        captions.push(olo_kit::tr!("{} disconnected", st.cut_off));
                    }
                    let across = tight_v && (filter_in_use || stopped_in_filter) && captions.len() == 2;
                    warned_h += (if across { 1. } else { captions.len() as f32 }) * (m::LABEL_ROW + gap);
                    let mut group = div().flex().gap(px(gap)).w_full().flex_shrink_0();
                    if !across {
                        group = group.flex_col();
                    }
                    for (i, (caption, text)) in captions.into_iter().zip(said).enumerate() {
                        let key = style::key(("socket-warning", &caption, &text));
                        let line = canvas(move |g, b| {
                            let font = style::ui_font(FontWeight::NORMAL);
                            let shown = style::fit(g, caption.clone().into(), style::SMALL_SIZE, &font, b.size.width);
                            style::label(g, b.left(), b.center().y, style::Align::Left, shown, style::SMALL_SIZE, font, ink);
                            g.note_cut(text.clone().into(), b);
                            g.agent(olo_kit::agent::Node { role: "Label", name: Some(text.clone().into()), bounds: b, enabled: true, ..Default::default() });
                        }).paint_key(key).h(px(m::LABEL_ROW));
                        group = group.child(if across && i == 0 { line.w(px((wide - gap) * 0.56)) } else if across { line.flex_1() } else { line.w_full() });
                    }
                    notices.push(group.into_element());
                }
            }
            if sudo.is_some() {
                notices.push(
                    div()
                        .flex()
                        .flex_row()
                        .justify_end()
                        .gap(px(m::TIGHT))
                        .w_full()
                        .child(Button::new("Keep It").small().id("keep-agents-sudo").on_click(cx.msg(Msg::KeepAgentsSudo)))
                        .child(Button::new("Take Back…").small().id("take-back-agents-sudo").on_click(cx.msg(Msg::TakeBackAgentsSudo))).into_element(),
                );
            }
        }

        // Count the agents the waiting filter will find. A matching child can
        // already have brought a waiting parent into the filtered list.
        let mut waiting = HashSet::new();
        if query_active {
            waiting.extend(self.agents.iter().filter(|a| a.needs_someone()).map(|a| a.handle.as_str()));
        }
        let pending = waiting.len();
        if pending > 0 {
            for handle in self.side_rows.iter().filter_map(|r| r.key.as_agent()) {
                waiting.remove(handle);
            }
        }
        let hidden = !waiting.is_empty();
        let budget = height - self.sidebar_fixed_h(tight_v, foot, width, height, true) - warned_h - SIDEBAR_LIST_LEAST;
        // The fixed height includes the picker and one project menu.
        let base = header - edge;
        let tabs = 8. * shell::ROW + gap + 2. - m::CONTROL_HEIGHT;
        let full = budget >= base + shell::picker_gap(header) + tabs;
        // In a horizontal third, put the two project controls on one line
        // if the host warnings would cut into the second agent row.
        let row = m::CONTROL_HEIGHT + gap;
        let fold_strip = stopped_in_filter && warned_h > 0. && budget < base;
        let spare = budget - base - shell::picker_gap(header) + if filter_in_use || fold_strip { 0. } else { row };
        let paired = tight_v && warned_h > 0. && spare < -40.;
        let w = width - 2. * m::SPACING;
        let menu_width = if paired { ((w - m::TIGHT) / 2.).floor().min(w - m::TIGHT - 100.) } else { w };
        let (sections, tools) = self.project_sections(width, full, menu_width, cx);
        let mut local = if full { tabs } else if tools.is_some() { shell::ROW + gap } else { 0. };
        if hidden {
            local += shell::ROW + if tools.is_none() { gap } else { 0. };
        }
        let nav_extra = base + local + shell::picker_gap(header);
        let nav = div().flex().flex_col().flex_shrink_0().w_full()
            .child(self.mode_header(width, header, false, cx))
            .child(div().h(px(shell::picker_gap(header))));
        if paired {
            let picker = self.project_bar(w - menu_width - m::TIGHT, cx);
            let project = div().flex().items_center().gap(px(m::TIGHT)).child(picker).child(sections);
            col = col.child(nav.child(project)).children(notices);
        } else {
            col = col.child(nav.child(self.project_bar(w, cx))).children(notices).child(sections);
        }
        let room = budget - nav_extra;
        let new_fits = room >= m::CONTROL_HEIGHT + gap;
        if new_fits {
            let menu = side_new_menu(menus);
            let can = menu.items.iter().any(|item| matches!(item,olo_kit::menu::MenuItem::Action(a) if a.enabled));
            let view = cx.view_ref();
            let mut header = div()
                .w_full()
                .flex()
                .items_center()
                .gap(px(m::TIGHT))
                .flex_shrink_0()
                .h(px(m::CONTROL_HEIGHT))
                .child(StringView::new("Agents").bold(true).height(HEAD_ROW))
                .child(StringView::new(self.agents.len().to_string()).dim(true).height(HEAD_ROW));
            let people = self.active_tree.as_deref().map(|t| self.people.in_tree(t).to_vec()).unwrap_or_default();
            if !people.is_empty() && width >= 240. {
                header = header.child(people_marks(people, olo_kit::person::MARK_ROW, style::Align::Left, Some(42.)));
            }
            col = col.child(header.child(div().flex_1()).child(Button::new("New").id("side-new").menu().enabled(can).on_click(move |_: &olo_kit::ClickEvent, wcx| {
                let b = wcx.listener_bounds();
                olo_kit::menu::popup(wcx, menu.clone(), b, olo_kit::Corner::BottomLeft, move |command, wcx| view.send(wcx, Msg::RunCommand(command.to_owned())));
            })));
        }
        let mut filter_shown = false;
        if !self.is_disconnected() && !self.connecting {
            let can_filter = self.shown_project().is_some() || !self.agents.is_empty() || self.project_file_managers().next().is_some();
            // (In a very short tile with host warnings above, fold an idle filter row away
            // so the agents' list keeps at least two rows; Edit ▸ Find… or any active query
            // / Show Stopped brings it right back.)
            let list_least = if tight_v { 2.0 * 40.0 + 4.0 + m::TIGHT } else { SIDEBAR_LIST_LEAST };
            let filter_fits = warned_h == 0.0 || self.sidebar_fixed_h(tight_v, foot, width, height, false) + nav_extra + warned_h + m::CONTROL_HEIGHT + gap + list_least <= height;
            if can_filter && (filter_in_use || fold_strip || filter_fits) {
                filter_shown = true;

                let (v_toggle, v_query, v_down) = (cx.view_ref(), cx.view_ref(), cx.view_ref());
                let show_stopped = self.sidebar_show_stopped;
                let agent_list = self.agent_list.clone();
                let has_rows = !self.side_rows.is_empty();
                col = col.child(crate::sidebar_filter::filter_row(
                    "sidebar",
                    &self.sidebar_search,
                    self.sidebar_query.clone(),
                    facets,
                    show_stopped,
                    stopped_total,
                    move |wcx| v_toggle.send(wcx, Msg::SidebarShowStopped(!show_stopped)),
                    move |next, wcx| v_query.send(wcx, Msg::SidebarFiltered(next)),
                    move |wcx| {
                        if has_rows {
                            if agent_list.state().single().is_none() {
                                agent_list.state_mut().select(0);
                                v_down.send(wcx, Msg::SelectAgentRow);
                            }
                            agent_list.focus(wcx);
                        }
                    },
                ));
            }
        }
        self.sidebar_search_drawn = filter_shown;

        let agent_cols = vec![Column::new("Agent", (width - 2.0 * m::SPACING - 18.0).max(120.0))];
        let row_count = self.side_rows.len();
        let list = ColumnListView::new(cx, "agent-tree-list", &self.agent_list, agent_cols, row_count, move |this: &Self, cell: &mut Cell, g: &mut Painter| {
            // (The row as built, as a press on it is taken: never the tree sorted again for
            // each cell, which was the whole tree cloned and sorted once a row.)
            let Some(row_meta) = this.side_rows.get(cell.row) else { return };
            let b = cell.bounds;
            this.side_list_left.set(f32::from(b.left()));
            let handle = match &row_meta.key {
                RowKey::Agent(handle) => handle,
                RowKey::Files(id) => {
                    if let Some(fm) = this.file_managers.iter().find(|f| f.id == *id) {
                        this.paint_file_manager_row(fm, cell, g);
                    }
                    return;
                }
                RowKey::Screen(id) => {
                    if let Some(screen) = this.screens_pane.project_screen(id) {
                        crate::screens_tab::paint_tree_screen(screen, row_meta.depth, row_meta.parent.as_ref().and_then(RowKey::as_agent), cell, g);
                    }
                    return;
                }
            };
            let depth = row_meta.depth;
            let Some(agent) = this.agents.iter().find(|a| &a.handle == handle) else { return };
            let p = theme::palette();
            let indent = (depth as f32) * 14.0;
            let x0 = b.left() + px(m::CELL_INSET + indent);

            if depth > 0 {
                let gx = b.left() + px(m::CELL_INSET + (depth as f32 - 0.5) * 14.0);
                let guide = style::c(olo_theme::mix(p.document_background, p.document_text, 0.22));
                style::vline(g, gx, b.top(), b.bottom(), guide);
            }

            let y1 = b.top() + px(13.0);
            // Disclosure latch only on rows with visible children; leaves keep zero gap.
            let mark_x0 = if row_meta.has_children {
                let latch_r = Bounds::centered_at(point(x0 + px(5.0), y1), size(px(10.0), px(10.0)));
                let latch_ink = if cell.selected { cell.text_color } else { style::secondary_text(&p) };
                style::latch(g, latch_r, !row_meta.folded, latch_ink);
                x0 + px(LATCH_W)
            } else {
                x0
            };

            let own_sev = agent_attention_severity(agent);
            let hoisted_sev = row_meta.fold_summary.as_ref().map(|s| s.attention).unwrap_or(AttentionSeverity::None);
            let st_mark = if hoisted_sev > own_sev {
                match hoisted_sev {
                    AttentionSeverity::Error => StatusMark::Error,
                    AttentionSeverity::Warning => StatusMark::Warning,
                    AttentionSeverity::None => agent_state_mark(agent),
                }
            } else if agent.cut_off.is_some() && agent.state.is_live() {
                StatusMark::Error
            } else {
                agent_state_mark(agent)
            };
            paint_status_mark(g, point(mark_x0 + px(4.0), y1), 8.0, st_mark, if cell.selected { p.list_selected_background } else { p.document_background });

            let text_x = mark_x0 + px(14.0);
            let right = b.right() - px(m::CELL_INSET);

            // At the row's right, quietly: which program the agent is (a terminal's says so).
            // (Where the tree's agents run different programs, or it is a terminal: the
            // same word down every row said nothing.)
            let badge_text = if this.programs_differ() || agent.role.as_deref() == Some(TERMINAL_ROLE) { program_badge(agent) } else { "" };
            let badge_ink = if cell.selected { cell.text_color } else { style::secondary_text(&p) };
            // (On the name's own line: centred itself, the smaller word stood a pixel above it.)
            let badge_bounds =
                style::label_on_baseline(g, right, style::baseline_at(g, y1, style::PLAIN_SIZE), style::Align::Right, badge_text, style::SMALL_SIZE, style::ui_font(FontWeight::NORMAL), badge_ink);

            // (A failed row's name in error ink, selected or not, as its line is: selected, it
            // went to plain ink and the row seen read as another kind of row.)
            let failed = matches!(agent.state, AgentState::AuthExpired { .. } | AgentState::ResumeMismatch { .. }) || matches!(agent.state, AgentState::Exited { code } if code != 0);
            let name_color = if failed { style::c(olo_theme::readable(p.failure, if cell.selected { p.list_selected_background } else { p.document_background }, 4.5)) } else { cell.text_color };
            // (Who else has its terminal in front of them, before the program's word: in the
            // room the name leaves, giving way before the name does.)
            let here = this.people.on_agent(&agent.tree_id, &agent.handle);
            let mut end = badge_bounds.left() - px(6.0);
            let has_grant = agent.elevation.is_some() && elevation::active(agent, (this.elevation_clock)()).is_some();
            if has_grant && end - text_x > px(54.0) {
                let at = Bounds::centered_at(point(end - px(7.0), y1), size(px(14.0), px(14.0)));
                icons::paint(g, at, "key");
                end -= px(18.0);
            }
            let mut name_end = end;
            if !here.is_empty() {
                let name_w = style::text_width(agent.handle.clone(), style::PLAIN_SIZE, style::ui_font(FontWeight::BOLD));
                let room = f32::from(end - text_x - name_w) - m::TIGHT;
                let ground = if cell.selected { p.list_selected_background } else { p.document_background };
                if let Some(shown) = olo_kit::person::stack(g, end, y1, style::Align::Right, olo_kit::person::MARK_ROW, here, room, ground) {
                    name_end = shown.left() - px(m::TIGHT);
                }
            }
            let name_max = (name_end - text_x).max(px(20.0));
            style::label_fit(g, text_x, y1, style::Align::Left, agent.handle.clone(), style::PLAIN_SIZE, style::ui_font(FontWeight::BOLD), name_color, name_max);

            let y2 = b.top() + px(28.0);
            let is_warn = matches!(
                agent.state,
                AgentState::WaitingApproval(_) | AgentState::WaitingQuestion(_) | AgentState::QueuedQuestion(_) | AgentState::ProviderCapacity { .. } | AgentState::QuotaExhausted { .. }
            ) || hoisted_sev == AttentionSeverity::Warning;
            let is_error = agent.account_hold.is_some() || failed || hoisted_sev == AttentionSeverity::Error;
            let sub_max = (right - text_x).max(px(20.0));
            // (Someone else typing to it, on its second line: what stops it, first. Folded,
            // the row says what its subtree holds, dropping whole trailing segments when tight
            // so attention counts are never cut mid-phrase; agents still get the full summary.)
            let (sub_drawn, sub_said, stands_in) = if let Some(hold) = &agent.account_hold {
                (account_hold_action(hold).to_owned(), account_hold_line(hold), true)
            } else if let Some(summary) = &row_meta.fold_summary {
                (fold_summary_fit(summary, sub_max), fold_summary_line(summary), true)
            } else {
                let typing = if is_warn || failed { None } else { people::typing_said(this.people.typing(&agent.tree_id, &agent.handle)) };
                let project_root = this.trees.iter().find(|t| t.tree_id == agent.tree_id).map(|t| t.root_cwd.as_str());
                match typing {
                    Some(typing) => (typing.clone(), typing, true),
                    None => {
                        let (line, stands) = agent_line_in(agent, project_root);
                        // Keep the deadline whole in a narrow sidebar. A menu that needs
                        // an answer still comes first. The tip and the tree keep the full line.
                        let fits = |s: &str| style::text_width(s.to_owned(), style::SMALL_SIZE, style::ui_font(FontWeight::NORMAL)) <= sub_max;
                        let drawn = if let AgentState::QuotaExhausted { reset_at: Some(at), .. } = agent.state
                            && !fits(&line)
                        {
                            if agent.state.limit_menu_stands() {
                                olo_kit::tr!("Its menu needs you: out of quota").to_owned()
                            } else {
                                let when = olo_kit::when::ahead(at.div_euclid(1000), olo_kit::when::now(), olo_kit::when::twenty_four_hour());
                                let until = olo_kit::tr!("Until {}", when);
                                if fits(&until) { until } else if fits(&when) { when } else { olo_kit::tr!("Out of quota").to_owned() }
                            }
                        } else {
                            line.clone()
                        };
                        (drawn, line, stands)
                    }
                }
            };
            let sub_color = if is_error {
                let behind = if cell.selected { p.list_selected_background } else { p.document_background };
                style::c(olo_theme::readable(p.failure, behind, 4.5))
            } else if is_warn {
                if cell.selected { warning_ink_on(p.list_selected_background, &p) } else { warning_ink_on(p.document_background, &p) }
            } else if cell.selected {
                cell.text_color.opacity(0.85)
            } else {
                style::secondary_text(&p)
            };
            let font = style::ui_font(FontWeight::NORMAL);
            let shown = style::fit_words(g, sub_drawn.into(), style::SMALL_SIZE, &font, sub_max);
            let shortened = shown.as_ref() != sub_said;
            let bounds = style::label(g, text_x, y2, style::Align::Left, shown, style::SMALL_SIZE, font, sub_color);
            if shortened {
                g.note_cut(sub_said.clone().into(), bounds);
            }

            let with = if here.is_empty() { String::new() } else { format!(" {}", olo_kit::tr!("with {}", here.iter().map(|s| s.name.as_ref()).collect::<Vec<&str>>().join(", "))) };
            let state = if stands_in { format!("{} · ", agent_state_word(agent)) } else { String::new() };
            let fold_tag = if row_meta.folded { " (folded)" } else { "" };
            let elevated = if has_grant { olo_kit::words::tr("Elevated") } else { "" };
            cell.say(format!("{} {} {elevated} {state}{}{with}{fold_tag}", agent.handle, badge_text, sub_said));
        })
        .no_header()
        .row_height(40.0)
        .empty_text(if self.connecting {
            "Connecting to host…"
        } else if self.is_disconnected() {
            "Not connected"
        } else {
            if self.shown_project().is_none() { "No projects yet." } else { "No agents in this project." }
        })
        .on_select(cx.msg(Msg::SelectAgentRow))
        // (A click on a parent's disclosure latch toggles folding without moving selection or
        // taking keyboard focus from the agent's terminal; Option-click folds or expands the
        // entire subtree below it. Any other press returns the keyboard to the terminal after
        // the list took it, leaving the row to be selected.)
        .on_press(cx.asks(|this: &mut Self, &(row, pos): &(usize, olo_kit::Point<Pixels>), cx| {
            if let Some(meta) = this.side_rows.get(row)
                && meta.has_children
                && in_latch_hit_zone(px(this.side_list_left.get()), pos.x, meta.depth)
            {
                let key = meta.key.clone();
                let recursive = cx.modifiers().alt;
                this.message(Msg::ToggleFold(key, recursive), cx);
                if this.tab == MainTab::Agent {
                    this.give_agent_keyboard(cx);
                }
                return true;
            }
            if let Some(RowKey::Screen(id)) = this.side_rows.get(row).map(|meta| &meta.key) {
                if this.agent_list.state().single() == Some(row) && !cx.modifiers().modified() {
                    let id = id.clone();
                    this.open_tree_screen(&id, cx);
                    return true;
                }
            } else {
                this.give_agent_keyboard(cx);
            }
            false
        }))
        .on_open(cx.msg_with(|_: &usize| Msg::AgentRowChosen))
        .on_context(cx.msg_with(|(row, at): &(usize, olo_kit::Point<Pixels>)| Msg::AgentRowContext(*row, *at)))
        .on_context_past_rows(cx.msg_with(|at: &olo_kit::Point<Pixels>| Msg::SideListContext(*at)));

        let under = if tight_v { (m::WINDOW_INSET - edge - foot).max(0.0) } else { 0.0 };
        if std::mem::take(&mut self.reveal_side_selection)
            && let Some(row) = self.agent_list.state().single()
        {
            self.agent_list.reveal(cx, row);
        }
        let extra = if new_fits { m::CONTROL_HEIGHT + gap } else { 0. };
        let shortcuts = full && room > extra + 2. * shell::ROW;
        let new = (hidden || tools.is_some()).then(|| {
            let mut group = div().w_full().flex().flex_col().flex_shrink_0();
            let w = width - 2. * m::SPACING;
            if hidden {
                group = group
                    .child(shell::Destination { title: "Waiting on you", icon: "requests", badge: shell::amber(pending), tip: None, selected: None, action: Msg::SidebarFiltered("state:waiting".into()) }.row(w, cx));
            }
            if shortcuts && self.conn.is_some() {
                if self.shown_project().is_some() {
                    group = group.child(shell::Destination { title: "New Terminal", icon: "terminal", badge: None, tip: None, selected: None, action: Msg::NewTerminal(None) }.row(w, cx));
                }
                group = group.child(shell::Destination { title: "New File Manager", icon: "tracker", badge: None, tip: None, selected: None, action: Msg::NewFileManager }.row(w, cx));
            }
            group.children(tools)
        });
        if self.is_disconnected() {
            let empty_sidebar = armada_empty_well("agent-armada", "Not Connected", "Open Manage Hosts… to connect.", tight_v || width < 220.0);
            return col.child(div().flex_1().min_h_0().w_full().child(empty_sidebar)).children(new).into_element();
        }
        // (The project chosen, or the host, while it is read: its own state, with the ring.)
        if let Some((title, _)) = self.reading_said().filter(|_| self.side_rows.is_empty()) {
            // (Its title and ring alone, with no icon: the Agent tab beside it says it whole.)
            let reading = armada_empty_well_with("agent-armada", title, "", true, 300.0, vec![olo_kit::widgets::turning_of(READING_RING)]);
            return col.child(div().flex_1().min_h_0().w_full().child(reading)).children(new).into_element();
        }
        if self.project_unread.is_some() && self.side_rows.is_empty() {
            let unread = armada_empty_well("agent-armada", "Couldn’t Read Project", "", true);
            return col.child(div().flex_1().min_h_0().w_full().child(unread)).children(new).into_element();
        }
        // Empty states when search or stopped-hiding leaves no rows in the tree.
        if self.side_rows.is_empty() && query_active {
            let typed = self.sidebar_query.trim();
            let detail = olo_kit::tr!("Nothing matches “{}”.", typed);
            let mut acts = vec![Button::new("Clear Filter").small().on_click(cx.msg(Msg::SidebarFiltered(String::new()))).into_element()];
            if self.side_hidden_stopped > 0 {
                acts.push(Button::new("Show Stopped").small().on_click(cx.msg(Msg::SidebarShowStopped(true))).into_element());
            }
            let empty = armada_empty_well_with("agent-armada", "No Agent Matches", detail, width < 220.0 || tight_v, (width - 2.0 * m::SPACING - 16.0).max(120.0), acts);
            return col.child(div().flex_1().min_h_0().w_full().child(empty)).children(new).into_element();
        }
        if self.side_rows.is_empty() && self.side_hidden_stopped > 0 {
            let detail = olo_kit::words::count(self.side_hidden_stopped as u64, "1 stopped, hidden.", "{n} stopped, hidden.");
            let acts = vec![Button::new("Show Stopped").small().on_click(cx.msg(Msg::SidebarShowStopped(true))).into_element()];
            let empty = armada_empty_well_with("agent-armada", "All Agents Are Stopped", detail, width < 220.0 || tight_v, (width - 2.0 * m::SPACING - 16.0).max(120.0), acts);
            return col.child(div().flex_1().min_h_0().w_full().child(empty)).children(new).into_element();
        }

        let tree_view = cx.view_ref();
        let list_wrap = div()
            .flex_1()
            .min_h_0()
            .w_full()
            .on_key_down(move |e: &olo_kit::KeyDownEvent, wcx| {
                if !e.keystroke.modifiers.modified() {
                    match e.keystroke.key.as_str() {
                        "right" => {
                            tree_view.send(wcx, Msg::TreeStep(true));
                            wcx.stop_propagation();
                        }
                        "left" => {
                            tree_view.send(wcx, Msg::TreeStep(false));
                            wcx.stop_propagation();
                        }
                        _ => {}
                    }
                }
            })
            .child(list);

        let strip_under = if new.is_none() { under } else { 0.0 };
        let hidden_strip = (self.side_hidden_stopped > 0 && !(fold_strip && filter_shown)).then(|| {
            let strip = crate::sidebar_filter::stopped_hidden_strip(self.side_hidden_stopped, cx.msg(Msg::SidebarShowStopped(true)));
            if strip_under > 0.0 {
                div().w_full().flex_shrink_0().pb(px(strip_under)).child(strip).into_element()
            } else {
                strip
            }
        });
        col.child(list_wrap).children(hidden_strip).children(new).into_element()
    }

    /// What the sidebar says of the passwordless sudo an earlier Set Up gave the agents'
    /// account on the host shown, as this app's Set Up of it found it: none once the person
    /// kept it, or where nothing was found.
    fn agents_sudo_said(&self) -> Option<&'static str> {
        let host = self.config.active_host_id.as_deref().and_then(|id| self.config.hosts.iter().find(|h| h.id == id))?;
        (host.agents_sudo.set_ups() && !host.agents_sudo_kept).then(|| host.agents_sudo.said()).flatten()
    }

    /// What a host's daemon older than `bridge` shows every account there, said under its
    /// line ([`Self::notice_lines`] of them, none cut).
    fn command_line_notice() -> StringView {
        StringView::new(olo_kit::tr!("Every account on this host can read your name, email and key fingerprint on its command line.")).small(true).dim(true)
    }

    /// The lines [`Self::command_line_notice`] takes in a sidebar `width` wide: as many as its
    /// words take there, in whatever language. (Three were drawn, and the sidebar counted
    /// three, which cut eight languages' words to "…", their end in a tip: German's takes four
    /// lines at the sidebar's own width, and Dutch, French, Italian, Japanese, Portuguese,
    /// Russian and Spanish four at its least; and Chinese and Korean, in two, were counted
    /// three, found-1 r1.)
    fn notice_lines(width: f32) -> usize {
        Self::command_line_notice().lines_at(width - 2.0 * m::SPACING)
    }

    /// What the sidebar's column takes but its list, the host's warnings and New ▾ at its
    /// foot: its edges, the host's bar and what is set under it, each with its gap.
    fn sidebar_fixed_h(&self, tight_v: bool, foot: f32, width: f32, height: f32, with_filter: bool) -> f32 {
        let (edge, gap) = Self::sidebar_spacing(tight_v, height);
        let mut h = 2.0 * edge + foot + m::CONTROL_HEIGHT + gap;
        h += m::CONTROL_HEIGHT + gap;
        // (The sudo line's two buttons, under the host's warnings.)
        if self.conn.is_some() && self.status.is_some() && self.agents_sudo_said().is_some() {
            h += olo_kit::widgets::SMALL_BUTTON_HEIGHT + gap;
        }
        if let Some(update) = self.update_said_h(width) {
            h += update + gap;
        }
        if self.conn.is_some() && self.status.as_ref().is_some_and(|s| !s.path_limits_unkept.is_empty()) {
            h += 2.0 * style::SMALL_SIZE * style::LINE_HEIGHT + gap;
        }
        // (The project picker, shown with no project too, plus the filter row and stopped-hidden strip.)
        if !self.is_disconnected() && !self.connecting {
            if with_filter && (self.shown_project().is_some() || !self.agents.is_empty() || self.project_file_managers().next().is_some()) {
                h += m::CONTROL_HEIGHT + gap;
            }
            if !self.side_rows.is_empty() && self.side_hidden_stopped > 0 {
                h += m::CONTROL_HEIGHT + gap;
            }
        }
        h
    }

    /// The height of what the sidebar says of a host's daemon that wants updating, in a
    /// sidebar `width` wide, as drawn: its line and Update… ([`Self::update_row_h`]), and
    /// under "Daemon out of date" every line of its notice. None where nothing is said.
    fn update_said_h(&self, width: f32) -> Option<f32> {
        if self.person_on_command_line && self.conn.is_some() {
            Some(Self::update_row_h(olo_kit::tr!("Daemon out of date"), width) + m::TIGHT + (Self::notice_lines(width) as f32 * style::SMALL_SIZE * style::LINE_HEIGHT).ceil())
        } else {
            None
        }
    }

    /// Whether the sidebar's line that the host's daemon wants updating, `said`, stands beside
    /// its Update… in a sidebar `width` wide, each in the language shown; else the button is
    /// under it and the line whole. (German's "Daemon veraltet" and Spanish's "Daemon
    /// desactualizado" were cut beside "Aktualisieren…" and "Actualizar…" at the sidebar's
    /// least width, found-1 r1.)
    fn update_beside(said: &str, width: f32) -> bool {
        let room = width - 2.0 * m::SPACING - olo_kit::widgets::button_width("Update…", true) - m::TIGHT;
        StringView::new(said.to_owned()).small(true).lines_at(room) == 1
    }

    /// The height of [`Self::update_row`], for the sidebar's count of what is set in it.
    fn update_row_h(said: &str, width: f32) -> f32 {
        let row = olo_kit::widgets::SMALL_BUTTON_HEIGHT;
        if Self::update_beside(said, width) { row } else { row + m::TIGHT + row }
    }

    /// The sidebar's line that the host's daemon wants updating, `said`, and its Update…: on
    /// one line where both fit in a sidebar `width` wide ([`Self::update_beside`]), else the
    /// button under the line, at the right, where it stands beside it.
    fn update_row(said: impl Into<SharedString>, ink: Option<Hsla>, width: f32, cx: &mut Cx<Self>) -> Element {
        let said: SharedString = said.into();
        let beside = Self::update_beside(&said, width);
        let line = StringView::new(said).small(true).cut(true).height(olo_kit::widgets::SMALL_BUTTON_HEIGHT);
        let line = match ink {
            Some(ink) => line.color(ink),
            None => line,
        };
        // (Its label on the small line's baseline: a small button's words are larger than a
        // small line's and raised over its middle, and centred they stood a pixel above it at
        // 1× and 1.5×, the layout review's "near-level".)
        let button = Button::new("Update…")
            .small()
            .beside(style::SMALL_SIZE)
            .tip("Runs set-up again for this host: its daemon is updated in place and its agents keep running.")
            .on_click(cx.msg(Msg::UpdateHost));
        if !beside {
            return div().flex().flex_col().gap(px(m::TIGHT)).w_full().child(line).child(div().flex().flex_row().justify_end().w_full().child(button)).into_element();
        }
        div()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(m::TIGHT))
            .w_full()
            // (As tall as the button: centred in the row in a box of its own height,
            // each top rounded to the pixels on its own, the line's middle and the
            // button's stood apart, and the words a device pixel off its label, B4.)
            .child(div().flex_1().min_w_0().child(line))
            .child(button)
            .into_element()
    }

    /// The order to show the window's table `id` in, of its `rows` rows (the app's, by
    /// index), as the person sorted it ([`sorts`]): `model`'s sort set to the one kept for
    /// it, its column found by its English title among `titles` (the table's columns now,
    /// left to right as given), and each row's place from `key`, what row `row` has in the
    /// column of title `title`. The view draws row `model.app_row(shown)` at each place.
    pub(crate) fn sorted(&self, cx: &mut olo_kit::WindowCx, id: &str, model: &ListModel, titles: &[&'static str], rows: usize, key: impl Fn(usize, &str) -> olo_kit::widgets::SortKey) -> Rc<[usize]> {
        model.state_mut().sort = self.table_sorts.get(id).and_then(|(title, up)| titles.iter().position(|t| t == title).map(|column| (column, *up)));
        model.sort_rows(cx, rows, |row, column| titles.get(column).map_or(olo_kit::widgets::SortKey::None, |title| key(row, title)))
    }

    /// The sidebar column's edges above and below, and the gap between its rows: closer in
    /// a short window.
    fn sidebar_spacing(tight_v: bool, height: f32) -> (f32, f32) {
        if tight_v { (4.0, m::TIGHT) } else if height < 460. { (m::SPACING, m::TIGHT) } else { (m::SPACING, m::STACK) }
    }

    // ---- Tab 0: Agent Workspace -------------------------------------------

    /// The card over a box Claude Code draws taller than its terminal shows
    /// (`ApprovalBox::unread`, ARMADA-HOST-4 B4): what it asks, in its hook's words whole,
    /// in a quoted detail's view to read, select and copy (scrolled where it is longer than
    /// the card has room for, never cut), Auto Approve's countdown where it holds it, and
    /// where it is answered: in its terminal, under the card, which its one button gives
    /// the keyboard. Nothing in it answers the box: nothing is typed into a box the daemon
    /// can't read, by anyone. `compact`: the tab is short (a tiled third), the card one row.
    fn unread_box_card(&mut self, agent: &AgentView, which: Arc<agent_request::Standing>, avail_w: f32, compact: bool, single: bool, cx: &mut Cx<Self>) -> Element {
        use olo_kit::widgets::TextView;
        let box_info = &which.request;
        let p = theme::palette();
        let shell = matches!(box_info.tool.as_deref(), Some("Bash" | "bash"));
        // (Every line of its words, blank ones too, as a copy of them should be: tabs as four
        // spaces, nothing that isn't text; a shell's first after "$ ".)
        let rows: Vec<String> = box_info
            .command
            .as_deref()
            .unwrap_or_default()
            .lines()
            .enumerate()
            .map(|(i, l)| {
                let l: String = l.replace('\t', "    ").chars().filter(|ch| !ch.is_control()).collect();
                if shell && i == 0 { format!("$ {l}") } else { l }
            })
            .collect();
        let view = match &self.unread_call {
            Some((id, view)) if *id == box_info.approval_id => view.element(),
            _ => {
                // (Its margins kept clear, as it is a whole number of lines tall: its words
                // end on a whole line, not the tops of the next under them, the lead's
                // look at B4's 1.5× and 2×.)
                let view = olo_kit::widgets::text_view(cx, |t| t.panel_well(true).mono(true).auto_hide(true).clear_top(true).clear_foot(true).with_text(rows.join("\n"), None));
                let shown = view.element();
                self.unread_call = Some((box_info.approval_id.clone(), view));
                shown
            }
        };
        let line = TextView::line_height_at(style::MONO_SIZE);
        // (Its frame's two lines a side, as a view of whole lines is made tall (`TextView::
        // line_height_at`): left out, one line that fit scrolled by the frame, its arrows a
        // point apart in a short tab's row at 2×, B4's pictures.)
        let frame = 4.0 * style::line_pixels(cx.scale_factor()) / cx.scale_factor();
        let title = match box_info.tool.as_deref() {
            Some("Bash" | "bash") => olo_kit::tr!("{} asks to run a command", agent.handle),
            Some(tool) => olo_kit::tr!("{} asks to use {}", agent.handle, tool),
            None => olo_kit::tr!("{} asks for an approval", agent.handle),
        };
        let mut button = Button::new(olo_kit::tr!("Answer in Terminal")).id("answer-in-terminal").on_click(cx.msg(Msg::AnswerInTerminal(which.clone())));
        if compact {
            button = button.small();
            // (The title as wide as it is, to two fifths of the row, cut past that, never less
            // than 80 points: left to the row's flex, the words' view beside it took the row
            // and the title stood as "‥", B4's pictures.)
            let title_w = f32::from(style::text_width(SharedString::from(title.clone()), style::PLAIN_SIZE, style::ui_font(FontWeight::BOLD))) + 1.0;
            let title_w = title_w.min((avail_w * 0.4).max(80.0));
            // (Give a longer command two rows to read and scroll. The well:
            // the row less the card's insets, the mark, the title, the button, the gaps and the
            // view's margins and scroll bar.)
            let button_w = (f32::from(style::text_width(SharedString::from(olo_kit::tr!("Answer in Terminal")), style::DETAIL_SIZE, style::ui_font(FontWeight::NORMAL))) + 2.0 * m::CONTROL_PAD * 0.6).max(48.0);
            let well_w = (avail_w - 2.0 * m::CARD_INSET - 2.0 - 8.0 - title_w - button_w - 3.0 * m::TIGHT - 2.0 * TextView::MARGINS.0 - frame - 16.0).max(1.0);
            let advance = f32::from(style::text_width("0", style::MONO_SIZE, style::mono_font(FontWeight::NORMAL))).max(1.0);
            let one_row = rows.len() <= 1 && rows.first().is_none_or(|r| r.chars().count() as f32 * advance <= well_w);
            let shown = if single || one_row { 1.0 } else { 2.0 };
            let row = div()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(m::TIGHT))
                .w_full()
                .child(status_mark_el(StatusMark::Warning, p.panel_background))
                .child(div().flex_shrink_0().w(px(title_w)).child(StringView::new(title).bold(true).cut(true).height(m::LABEL_ROW)))
                .child(div().flex_1().min_w_0().h(px(shown * line + 2.0 * TextView::MARGINS.1 + frame)).child(view))
                .child(div().flex_shrink_0().child(button));
            if single {
                return olo_card_compact("approval-box-card", Some(WARNING_AMBER), None, row);
            }
            return olo_card_alert_compact("approval-box-card", None, Some(WARNING_AMBER), row);
        }
        // (As many lines tall as its rows wrap to in the well's width, four at most: what is
        // longer scrolls in it. The well: the card's width less its icon, gaps and margins.)
        let well_w = avail_w - 2.0 * m::SPACING - 32.0 - 4.0 * m::SPACING - 2.0 * TextView::MARGINS.0 - 16.0;
        let advance = f32::from(style::text_width("0", style::MONO_SIZE, style::mono_font(FontWeight::NORMAL))).max(1.0);
        let cols = ((well_w / advance).floor() as usize).max(16);
        let wrapped = rows.iter().map(|r| r.chars().count().max(1).div_ceil(cols)).sum::<usize>().clamp(1, 4);
        let mut body = Vec::new();
        if box_info.unread {
            body.push(StringView::new(olo_kit::tr!("Its box is taller than its terminal, so it can’t be answered here: answer it in the terminal below.")).small(true).wrap(true).into_element());
        }
        if let Some((left, told)) = self.counting(agent).filter(|(_, told)| told.approval_id == box_info.approval_id) {
            body.push(StringView::new(olo_kit::widgets::agent_marks::auto_answer_said(left, told.yes, false)).small(true).height(m::LABEL_ROW).into_element());
        }
        body.push(div().w_full().h(px(wrapped as f32 * line + 2.0 * TextView::MARGINS.1 + frame)).flex_shrink_0().child(view).into_element());
        beos_alert_card("approval-box-card", "warning", WARNING_AMBER, title, body, button_row().child(button))
    }

    fn build_agent_tab(&mut self, cx: &mut Cx<Self>, avail_w: f32, avail_h: f32) -> Element {
        if let Some(id) = self.shown_file_manager().map(|f| f.id) {
            self.elevation_timer(None, cx);
            return self.build_file_manager_pane(id, cx, avail_w, avail_h);
        }
        let p = theme::palette();
        let Some(agent) = self.current_agent() else {
            self.elevation_timer(None, cx);
            // (By the page's own width: by the width it is told, folded, it came 16 points of
            // page later than unfolded, found-6.)
            let compact = avail_w - self.page_insets() < 444.0 || avail_h < 280.0;
            let footer = div().flex().flex_row().items_center().justify_end().gap(px(m::SPACING)).w_full().flex_shrink_0();
            // (A project chosen and not read yet, or a host being reached: said so, never the
            // last project's agent, nor "No Projects Yet" before the host has said its
            // projects. A lead isn't launched where it isn't known whether one is there.)
            if let Some((title, detail)) = self.reading_said() {
                let empty_well = armada_empty_well_with("agent-armada", title, detail, compact, 300.0, vec![olo_kit::widgets::turning_of(READING_RING)]);
                let footer = footer
                    .child(Button::new("New Terminal").enabled(!self.connecting).on_click(cx.msg(Msg::NewTerminal(None))))
                    .child(Button::new("Launch Lead Agent…").enabled(false));
                return div().flex().flex_col().gap(px(m::STACK)).size_full().child(empty_well).child(footer).into_element();
            }
            if let Some(why) = self.project_unread.as_deref() {
                let again = Button::new("Try Again").default(self.page_default()).on_click(cx.msg(Msg::ReadProjectAgain));
                let said = self.connection_name().trouble(why);
                let empty_well = armada_empty_well_with("agent-armada", "Couldn’t Read Project", said, compact, 300.0, vec![again.into_element()]);
                let footer = footer
                    .child(Button::new("New Terminal").on_click(cx.msg(Msg::NewTerminal(None))))
                    .child(Button::new("Launch Lead Agent…").enabled(false));
                return div().flex().flex_col().gap(px(m::STACK)).size_full().child(empty_well).child(footer).into_element();
            }
            // (With no project, the one thing to do: every agent and terminal is in one.)
            if self.conn.is_some() && self.shown_project().is_none() {
                let empty_well = armada_empty_well(
                    "agent-armada",
                    olo_kit::words::tr("No Projects Yet"),
                    olo_kit::words::tr("Every agent and terminal is in a project. Make one, with its folder on the host, to launch its lead or open a terminal there."),
                    compact,
                );
                let footer = footer.child(Button::new("New Project…").default(self.page_default()).on_click(cx.msg(Msg::OpenNewProject)));
                return div().flex().flex_col().gap(px(m::STACK)).size_full().child(empty_well).child(footer).into_element();
            }
            let empty_well = armada_empty_well(
                "agent-armada",
                olo_kit::words::tr("No Agent Selected"),
                olo_kit::words::tr("Choose an agent from the list on the left, or launch the project’s lead to get started."),
                compact,
            );
            // (One lead a project: where it has one, the way to it, never a second.)
            let lead = match self.project_lead() {
                Some(lead) => Button::new("Show Lead").default(self.page_default()).on_click(cx.msg(Msg::ShowAgent(lead.handle.clone()))),
                None => Button::new("Launch Lead Agent…").default(self.page_default()).on_click(cx.msg(Msg::OpenLaunchLeadDialog(None))),
            };
            let footer = footer.child(Button::new("New Terminal").on_click(cx.msg(Msg::NewTerminal(None)))).child(lead);
            return div().flex().flex_col().gap(px(m::STACK)).size_full().child(empty_well).child(footer).into_element();
        };

        let is_shell = agent.cli == CliKind::Command;
        // (Its provider busy, said on a strip of its own while it retries: an alert as the
        // others are, its room counted with theirs. Uncounted, a short tab with it and a
        // refusal ran Send past the page's foot, the lead's look at B4.)
        let busy = matches!(agent.state, AgentState::ProviderCapacity { .. });
        let now = (self.elevation_clock)();
        let countdown = elevation::active(&agent, now).map(|active| active.until_epoch_secs);
        self.elevation_timer(countdown.map(|until| (until, now)), cx);
        let access = agent.lineage.read_only_fork || countdown.is_some();
        let alerts = usize::from(access) + usize::from(matches!(agent.state, AgentState::WaitingApproval(_))) + usize::from(agent.refused.is_some()) + usize::from(busy);
        let has_alert = alerts > 0;
        // Leave room for the heading above a full request and a refusal.
        // The sweep of every height checks the message bar at both folds.
        let cards_compact = avail_h
            < match alerts {
                0 | 1 => 280.0,
                2 => 465.0 + m::TIGHT,
                _ => 556.0,
            };
        // Fold header by HEIGHT as well as WIDTH so horizontal-third and short horizontal-half tiles
        // always keep ample readable terminal rows (even when an approval or fork alert is open).
        let compact_h = cards_compact || (has_alert && avail_h < 350.0);

        let page = avail_w - self.page_insets();
        let box_standing = matches!(agent.state, AgentState::WaitingApproval(_));
        let stack_gap = if compact_h { m::TIGHT } else { m::STACK };
        // Each row includes the gap to the next. Allow for the terminal
        // and message bar, two lines of a scrollable request, and either
        // banner. The height sweep checks the rounding at each fold.
        const FOOT: f32 = 68.0;
        const CALL: f32 = 68.0;
        const NAME: f32 = HEAD_ROW + m::TIGHT;
        const BANNER: f32 = NAME + 6.0;
        let single = avail_h < FOOT + CALL + BANNER;
        let inline = alerts > 1 && avail_h < FOOT + CALL + BANNER + 2.0 * NAME;
        let mut col = div().flex().flex_col().gap(px(stack_gap)).size_full();
        if inline {
            col = col.child(self.short_head(&agent, page, now, cx));
        } else {
            col = col.child(self.agent_head(&agent, page, compact_h, cx));
            if let Some(until) = countdown {
                col = col.child(self.access_banner(until, now, page, cx));
            }
            if agent.lineage.read_only_fork {
                col = col.child(self.fork_banner(&agent, page, cx));
            }
            if let Some(refused) = &agent.refused {
                if box_standing || busy || cards_compact {
                    let button = agent_head::refusals(refused, cx);
                    let call = refused.last().map(olo_armada_proto::RefusedCall::first_line).unwrap_or_default();
                    // Line up with Section when the agent tree folds away.
                    let inset = if self.tabs_folded { m::WINDOW_INSET - m::SPACING } else { 0. };
                    col = col.child(div().flex().flex_row().gap(px(m::SPACING)).items_center().w_full().pl(px(inset)).child(button)
                        .child(div().flex_1().min_w_0().child(StringView::new(call).mono(true).small(true).dim(true).cut(true).beside(style::PLAIN_SIZE).height(HEAD_ROW))));
                } else if let Some(refusal) = self.refusal(&agent) {
                    col = col.child(refusal.card());
                }
            }
        }

        if let AgentState::WaitingApproval(ref b) = agent.state {
            col = col.child(self.show_request(&agent, b, page, cards_compact, single, cx));
        } else if let AgentState::ProviderCapacity { ref provider, retry_after_secs, ref detail } = agent.state
        {
            let accent = warning_ink_on(p.panel_background, &p);
            let msg = match retry_after_secs {
                Some(s) => olo_kit::tr!("Transient {} capacity (retrying in {}s) — {}", provider, s, detail),
                None => olo_kit::tr!("Transient {} capacity (retrying) — {}", provider, detail),
            };
            let words = StringView::new(msg).small(true).color(accent).cut_words(true).height(m::LABEL_ROW);
            // (A line as the other strips fold to, in a short tab.)
            col = col.child(if cards_compact { olo_card_compact("cap-notice-card", Some(WARNING_AMBER), None, words) } else { olo_card("cap-notice-card", Some(WARNING_AMBER), None, words) });
        }
        let term_min_h = if has_alert && compact_h { 36.0 } else { 44.0 };
        // (Auto Approve counting down over its box, at the screen's top right with Stop, as
        // Rex Terminal has it: its own view.)
        // (Over a request its hook holds that no box is tied to, what it answers under it,
        // in its hook's words: nothing on the screen says it.)
        // (On the screen's rows: set on its first row's top and whole rows tall, so no row
        // shows cut at its edges; letters' tops showed above it at 1.5× and 2×. Its rows as
        // this frame draws them, at this scale and the text's size now: the terminal
        // measures in its own body, after this one, and says its rows moved
        // (`RowsChanged`) once this frame is drawn, so its rows as last measured cut the
        // band's first frame and the one after the text's size or the scale changes.)
        let countdown = self.counting(&agent).and_then(|(left, told)| {
            let run = agent_head::Run::new(self, &agent)?;
            let scale = cx.scale_factor();
            let (top, row) = self.terminal.read(cx).row_grid(scale);
            let about = (told.approval_id.is_empty() && !told.words.is_empty()).then(|| (SharedString::from(told.words.clone()), (avail_w - 2.0 * m::SPACING - COUNTDOWN_BESIDES).clamp(120.0, 320.0)));
            let id = match told.request.filter(|_| told.approval_id.is_empty()) {
                Some(request) => format!("auto-answer-stop-request-{request}"),
                None => format!("auto-answer-stop-{}", told.approval_id),
            };
            Some(div().absolute().right(px(m::SPACING)).top(px(top)).child(olo_kit::widgets::agent_marks::auto_answer_countdown(
                left,
                told.yes,
                avail_w < COUNTDOWN_SHORT,
                about,
                Some(row),
                id,
                cx.msg(Msg::StopAutoAnswer(run, told.approval_id, told.request)),
            )))
        });
        let terminal = div().relative().flex_1().min_h(px(term_min_h)).w_full().child(self.terminal.element()).children(countdown);
        col = col.child(self.quick_terminal(terminal, &agent, cx));
        if let Some(strip) = self.upload_strip(compact_h, cx) {
            col = col.child(strip);
        }
        // (Someone else typing to this agent, said with their mark by where they type: two
        // people writing to one agent at once see each other first. In a short tile, at the
        // head instead: above.)
        let typing = self.people.typing(&agent.tree_id, &agent.handle);
        if let Some(said) = people::typing_here(typing).filter(|_| !compact_h) {
            let who: Vec<olo_kit::person::Someone> = typing.iter().map(|(s, _)| s.clone()).collect();
            let w = olo_kit::person::stack_width(olo_kit::person::stack_fit(who.len(), olo_kit::person::MARK_ROW, f32::MAX), olo_kit::person::MARK_ROW);
            col = col.child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(m::TIGHT))
                    .w_full()
                    .flex_shrink_0()
                    .child(people_marks(who, olo_kit::person::MARK_ROW, style::Align::Left, Some(w)))
                    .child(div().flex_1().min_w_0().child(StringView::new(said).small(true).dim(true).cut_words(true).height(m::LABEL_ROW))),
            );
        }
        // The message bar, under every agent's terminal, always (Ben, 2026-12-08: "let's
        // just always show the send message bar"); a shell is a person's terminal, and
        // takes no messages.
        if is_shell {
            self.terminal.update(cx, |t, _| t.set_lent(has_alert, 0.0));
            return col.into_element();
        }
        // (Two-fifths of the tab at most, so the terminal stays the larger: five lines in a
        // horizontal third ran Send past the tab's foot. Short, as the cards fold to a line,
        // it says nothing over itself: what auto mode refused is said on the card's line.)
        let (bar, height) = self.build_message_row(cx, message_row::MessageFrom::Agent, avail_w - self.page_insets(), avail_h * 0.4, avail_h < 280.0);
        // A draft borrows the space above the first line from this pane.
        // Resizing the PTY for it would redraw every window watching it.
        let extra = (height - m::CONTROL_HEIGHT).max(0.0);
        self.terminal.update(cx, |t, _| t.set_lent(has_alert, extra));
        col.child(bar).into_element()
    }

    // ---- Tab 1: Status (the board, the fleet, the jobs) ----------------------

    // ---- Tab 2: A project's Vault, every agent's of it ----------------------

    /// Whether `scr` is an agent's of the selected tree, or may be (a daemon from before
    /// screens said their tree): its vault is the one shown.
    pub(crate) fn screen_in_active_tree(&self, scr: &RemoteScreenInfo) -> bool {
        scr.tree_id.as_deref().is_none_or(|tree| Some(tree) == self.active_tree.as_deref())
    }

    /// What can be typed into screen `scr`: its agent's project's Vault, as the daemon said
    /// when its sheet opened, or, before that, the selected project's where the screen is
    /// that project's agent's (none known of another's); never an SSH key (a key signs, and
    /// was offered as the first thing to type, its fingerprint).
    fn vault_items_for_screen(&self, scr: &RemoteScreenInfo) -> std::borrow::Cow<'_, [VaultItemSummary]> {
        self.fill_items_for(scr, self.sheet == InlineSheet::FillScreenVault)
    }

    /// [`Self::vault_items_for_screen`], the sheet's answer counted where `sheet_open`: as
    /// Type It puts the sheet away, what it showed. (Asked as the sheet was put away, a
    /// screen of another tree had nothing, and what was shown chosen was refused.)
    fn fill_items_for(&self, scr: &RemoteScreenInfo, sheet_open: bool) -> std::borrow::Cow<'_, [VaultItemSummary]> {
        // (The sheet's answer only while the sheet is open: kept after it was put away by
        // leaving the tab, an empty one kept Fill off after a password was shared.)
        // (Nothing before its answer: the selected tree's vault filtered at each redraw meanwhile,
        // for menus that wait for the answer.)
        if let Some((id, answer)) = &self.screen_fill
            && *id == scr.screen_id
            && sheet_open
        {
            return std::borrow::Cow::Borrowed(if answer.is_some() { &self.fill_offered[..] } else { &[] });
        }
        let mut items = if self.screen_in_active_tree(scr) && scr.assigned_agent.is_some() { self.vault.items.clone() } else { Vec::new() };
        items.retain(|i| !crate::vault_tab::is_ssh_key(i));
        std::borrow::Cow::Owned(items)
    }

    /// Asks the daemon what the selected screen's agent may type, for the fill sheet: as it
    /// opens (`fresh`: nothing offered till it answers, nothing chosen), and again as the
    /// vault changes under it (what it offered, and what was chosen, kept till then).
    fn ask_fill_items(&mut self, fresh: bool, cx: &mut Cx<Self>) {
        let (Some(scr), Some(conn)) = (self.current_screen(), self.conn.clone()) else { return };
        let id = scr.screen_id.clone();
        if fresh {
            self.fill_scroll = Default::default();
            self.screen_fill = Some((id.clone(), None));
            self.fill_offered.clear();
            self.fill_choice = None;
            self.fill_again = false;
            self.fill_target = FillTargetState::Unchecked;
            self.fill_target_ticket += 1;
        } else if self.screen_fill.as_ref().is_none_or(|(asked, _)| *asked != id) {
            // (Asked again for the screen it was opened for, never another: moved to the one
            // shown now, it typed into the screen that took the first's place.)
            self.close_fill_sheet();
            return;
        } else if self.fill_out.is_some() {
            self.fill_again = true;
            return;
        }
        self.fill_asked += 1;
        let asked = self.fill_asked;
        self.fill_out = Some(asked);
        let host = self.connection_name();
        let messenger = cx.messenger();
        let from_conn = Arc::downgrade(&conn);
        cx.work(
            move || match conn.call_reply(Request::ScreenVaultList { screen_id: id.clone() }) {
                Ok(reply) if reply.ok => match reply.data {
                    Some(ResponseData::VaultSnapshot(snap)) => Ok((id, snap)),
                    _ => Err(olo_kit::words::tr("the daemon answered something else").to_owned()),
                },
                Ok(reply) => Err(reply.error.unwrap_or_else(|| olo_kit::words::tr("daemon error").into())),
                Err(trouble) => {
                    let said = host.trouble(&trouble);
                    messenger.send(Msg::CallTrouble(from_conn, trouble));
                    Err(said)
                }
            },
            move |got| Msg::ScreenFillItems(asked, got),
        );
    }

    /// Puts Fill Password…'s sheet away and lets go of what it asked: its screen is no longer
    /// the one shown, or the connection it asked on was replaced.
    pub(crate) fn close_fill_sheet(&mut self) {
        if self.sheet == InlineSheet::FillScreenVault {
            self.sheet = InlineSheet::None;
        }
        self.screen_fill = None;
        self.fill_offered.clear();
        self.fill_choice = None;
        self.fill_asked += 1;
        self.fill_out = None;
        self.fill_again = false;
        self.fill_target = FillTargetState::Unchecked;
        self.fill_target_ticket += 1;
    }

    fn check_fill_target(&mut self, cx: &mut Cx<Self>) {
        if self.sheet != InlineSheet::FillScreenVault || matches!(self.fill_target, FillTargetState::Checking | FillTargetState::Typing) {
            return;
        }
        let (Some(screen), Some(conn)) = (self.current_screen(), self.conn.clone()) else { return };
        if self.screen_fill.as_ref().is_none_or(|(id, _)| *id != screen.screen_id) {
            return;
        }
        self.fill_target_ticket += 1;
        let ticket = self.fill_target_ticket;
        self.fill_target = FillTargetState::Checking;
        cx.work(
            move || match conn.call_reply(Request::ScreenFillTarget { screen_id: screen.screen_id }).ok().and_then(|reply| reply.data) {
                Some(ResponseData::ScreenFillTarget(target)) => Ok(target),
                Some(ResponseData::ScreenFillReport(report)) => Err(report),
                _ => Err(olo_screen_fill_wire::Report::refused(olo_screen_fill_wire::Refusal::Unsupported)),
            },
            move |result| Msg::FillTargetChecked(ticket, result),
        );
        cx.invalidate();
    }

    fn submit_screen_fill(&mut self, cx: &mut Cx<Self>) {
        let FillTargetState::Ready(target) = &self.fill_target else { return };
        let (Some(screen), Some(conn)) = (self.current_screen(), self.conn.clone()) else { return };
        if self.screen_fill.as_ref().is_none_or(|(id, _)| *id != screen.screen_id) {
            self.close_fill_sheet();
            cx.invalidate();
            return;
        }
        let Some((item_id, field)) = self.fill_choice.clone() else { return };
        if !self.fill_items_for(&screen, true).iter().any(|item| item.item_id == item_id && fill_fields(item).contains(&field)) {
            self.say(olo_kit::tr!("What was chosen is no longer in the Vault: nothing was typed.").into(), true, cx);
            cx.invalidate();
            return;
        }
        let request = Request::ScreenGuardedVaultFill { screen_id: screen.screen_id, item_id, field, destination: olo_armada_proto::ScreenFillDestination::Confirmed(target.guard.clone()) };
        self.fill_target = FillTargetState::Typing;
        let ticket = self.fill_target_ticket;
        cx.work(
            move || match conn.call_reply(request).ok().and_then(|reply| reply.data) {
                Some(ResponseData::ScreenFillReport(report)) => report,
                _ => olo_screen_fill_wire::Report::refused(olo_screen_fill_wire::Refusal::DeliveryUnknown),
            },
            move |report| Msg::ScreenFillDone(ticket, report),
        );
        cx.invalidate();
    }

    fn fill_target_words(&self) -> (String, bool) {
        match &self.fill_target {
            FillTargetState::Unchecked => (olo_kit::tr!("Focus the field on the screen, then check it here.").to_owned(), false),
            FillTargetState::Checking => (olo_kit::tr!("Checking the focused field…").to_owned(), false),
            FillTargetState::Ready(target) if target.name.is_empty() => (olo_kit::tr!("An unnamed field in “{}” (window {}).", target.title, target.window), false),
            FillTargetState::Ready(target) => (olo_kit::tr!("The field “{}” in “{}” (window {}).", target.name, target.title, target.window), false),
            FillTargetState::Typing => (olo_kit::tr!("Typing into the checked field…").to_owned(), false),
            FillTargetState::Refused(report) => {
                use olo_screen_fill_wire::Refusal;
                let detail;
                let why = match (report.reason, &report.focused_name) {
                    (Some(Refusal::NoMatch), Some(name)) => {
                        detail = olo_kit::tr!("No shown editable field matches. The focused field is named “{}”.", name);
                        detail.as_str()
                    }
                    (Some(Refusal::Unsupported), _) => olo_kit::tr!("Update Olo on the host to use guarded fills."),
                    (Some(Refusal::NoTextInput), _) => olo_kit::tr!("This field cannot receive guarded text."),
                    (Some(reason), _) => olo_kit::words::tr(reason.words()),
                    (None, _) => olo_kit::tr!("Check the focused field again."),
                };
                (olo_kit::tr!("{} Confirmed characters: {}.", why, report.confirmed), true)
            }
        }
    }

    /// What Fill Password…'s sheet for `scr` says under its title, and whether it says what
    /// went wrong: the item or field chosen gone, and what to do (the menus went blank, and
    /// nothing said why).
    fn fill_sheet_says(&self, scr: &RemoteScreenInfo) -> (String, bool) {
        let known = self.screen_fill.as_ref().filter(|(id, _)| *id == scr.screen_id).and_then(|(_, snap)| snap.as_ref());
        let items = self.vault_items_for_screen(scr);
        if let (Some(_), Some((id, field))) = (known, &self.fill_choice) {
            // (Named as it was chosen: with the menu empty, nothing else said which had gone.)
            let gone = &self.fill_chosen_title;
            match items.iter().find(|i| &i.item_id == id) {
                // ("Choose another" over empty menus asked for what wasn't there.)
                None if items.is_empty() => return (olo_kit::tr!("“{}” is no longer in the Vault, and there is nothing else to type.", gone), true),
                None => return (olo_kit::tr!("“{}” is no longer in the Vault: choose another.", gone), true),
                Some(i) if !fill_fields(i).contains(field) => return (olo_kit::tr!("“{}” no longer has a “{}” field: choose another field.", i.title, field), true),
                Some(_) => {}
            }
        }
        // (Whole sentences, each through the words layer. Where there is nothing to type,
        // how it is typed goes unsaid.)
        // (Whose the Vault is, as the screen's project's own word on it says: an older host's
        // gives each agent what its lead shares.)
        let said = match known {
            None => olo_kit::tr!("Finding what its agent may type…").to_owned(),
            Some(_) if items.is_empty() => olo_kit::tr!("This project’s Vault has no password to type yet.").to_owned(),
            Some(snap) => crate::vault_tab::VaultReach::of(snap).filling().to_owned(),
        };
        (said, false)
    }

    fn fill_sheet_title(scr: &RemoteScreenInfo) -> StringView {
        StringView::new(olo_kit::tr!("Type a Password into “{}”", scr.name)).bold(true).lines(2)
    }

    /// With the menus stacked beside the screen, the sheet needs one more row.
    pub(crate) fn fill_sheet_height(&self, scr: &RemoteScreenInfo, width: f32, narrow: bool) -> f32 {
        let (said, _) = self.fill_sheet_says(scr);
        // (Inside the card: its padding, as `olo_card_inner` has it.)
        let inner = width - (m::CARD_INSET + 2.0) - m::CARD_INSET;
        let title_lines = Self::fill_sheet_title(scr).lines_at(inner).min(2);
        let title = (title_lines as f32 * style::PLAIN_SIZE * style::LINE_HEIGHT).ceil();
        let mut wrapper = olo_kit::text_system().line_wrapper(style::ui_font(FontWeight::NORMAL), px(style::SMALL_SIZE));
        let lines = 1 + wrapper.wrap_line(&[olo_kit::LineFragment::text(&said)], px(inner)).count();
        let target = self.fill_target_words().0;
        let target_lines = 1 + wrapper.wrap_line(&[olo_kit::LineFragment::text(&target)], px(inner)).count();
        let text = ((lines + target_lines) as f32 * style::SMALL_SIZE * style::LINE_HEIGHT).ceil();
        let footer = m::CONTROL_HEIGHT + if fill_footer(width, self.page_default()).stacked { m::STACK + m::CONTROL_HEIGHT } else { 0.0 };
        let menus = m::CONTROL_HEIGHT + if narrow { m::TIGHT + m::CONTROL_HEIGHT } else { 0.0 };
        2.0 * m::STACK + title + text + menus + footer + 4.0 * m::TIGHT
    }

    /// The Vault sheet replaces the screen list. Its menus stack in a narrow column.
    fn build_fill_screen_vault_sheet(&self, cx: &mut Cx<Self>, p: &olo_theme::Palette, scr: &RemoteScreenInfo, narrow: bool, width: f32, height: f32) -> Element {
        let asked = self.screen_fill.as_ref().filter(|(id, _)| *id == scr.screen_id);
        let known = asked.and_then(|(_, snap)| snap.as_ref());
        let items = self.vault_items_for_screen(scr);
        let item_labels: Vec<SharedString> = items.iter().map(|i| SharedString::from(i.title.clone())).collect();
        // (What is chosen, as it will be typed; the first and its usual field before that.
        // One chosen that is no longer there shows nothing chosen, and nothing is typed until
        // another is: shown, the first in its place looked chosen, and was refused. Where only
        // its field has gone, the item stays chosen, and a field is to be.)
        let (at, field_key) = match &self.fill_choice {
            Some((id, field)) => match items.iter().position(|i| &i.item_id == id) {
                Some(at) if fill_fields(&items[at]).contains(field) => (Some(at), field.clone()),
                Some(at) => (Some(at), String::new()),
                None => (None, String::new()),
            },
            None => (items.first().map(|_| 0), items.first().map(fill_default_field).unwrap_or_default()),
        };
        let drawn = at.and_then(|at| items.get(at));
        let field_keys: Vec<String> = drawn.map(fill_fields).unwrap_or_default();
        let fields: Vec<SharedString> = field_keys.iter().cloned().map(SharedString::from).collect();
        let f_idx = field_keys.iter().position(|f| *f == field_key).unwrap_or(olo_kit::widgets::NONE_CHOSEN);
        let (from, wrong) = self.fill_sheet_says(scr);
        let mut said = StringView::new(from).small(true).wrap(true);
        // (Readable on the sheet's own fill, lifted from the panel: judged on the panel's, it
        // was 4.36:1 on the sheet in dark.)
        said = if wrong { said.color(style::c(olo_theme::readable(p.failure, sheet_fill(p), 4.5))) } else { said.dim(true) };
        let ready = known.is_some() && drawn.is_some() && f_idx != olo_kit::widgets::NONE_CHOSEN && matches!(self.fill_target, FillTargetState::Ready(_));
        let checking = matches!(self.fill_target, FillTargetState::Checking | FillTargetState::Typing);
        let (target, wrong) = self.fill_target_words();
        let target = StringView::new(target).small(true).wrap(true);
        let target = if wrong { target.color(style::c(olo_theme::readable(p.failure, sheet_fill(p), 4.5))) } else { target };
        // (Each row's choice is what it showed, by id: by its place, a share that ended under
        // the open menu had the next item chosen in its place.)
        let ids: Vec<String> = items.iter().map(|i| i.item_id.clone()).collect();
        let item = MenuField::new("screen-fill-item", item_labels, at.unwrap_or(olo_kit::widgets::NONE_CHOSEN))
            .label("Item:")
            .on_change(cx.msg_with(move |i: &usize| Msg::SelectFillVaultItem(ids.get(*i).cloned())));
        let drawn_id = drawn.map(|i| i.item_id.clone());
        // (As wide as any field it may come to show: with no item chosen, it shrank to its
        // arrow beside the item's menu, and looked broken.)
        let every_field: Vec<SharedString> = items.iter().flat_map(fill_fields).map(SharedString::from).collect();
        let field = MenuField::new("screen-fill-field", fields, f_idx)
            .room_for(every_field)
            .label("Field:")
            .enabled(drawn.is_some())
            .on_change(cx.msg_with(move |i: &usize| Msg::SelectFillVaultField(drawn_id.clone().zip(field_keys.get(*i).cloned()))));
        let controls = if narrow {
            let at = divider_for(&["Item:", "Field:"]);
            div().flex().flex_col().gap(px(m::TIGHT)).w_full().child(item.divider(at)).child(field.divider(at)).into_element()
        } else {
            div().flex().flex_row().items_center().gap(px(m::SPACING)).w_full().child(item).child(field).into_element()
        };
        let sizes = fill_footer(width, self.page_default());
        let check = Button::new("Check Focused Field").min_width(sizes.check).enabled(!checking && drawn.is_some()).on_click(cx.msg(Msg::CheckFillTarget));
        let done = div()
            .flex()
            .flex_row()
            .items_center()
            .justify_end()
            .gap(px(m::TIGHT))
            .child(Button::new("Cancel").min_width(sizes.cancel).on_click(cx.msg(Msg::CloseSheet)))
            .child(Button::new("Type It").default(self.page_default()).enabled(ready).on_click(cx.msg(Msg::SubmitSheet)));
        let footer = if sizes.stacked {
            div().flex().flex_col().gap(px(m::STACK)).w_full().child(div().flex().flex_row().justify_end().child(check)).child(done.w_full())
        } else {
            div().flex().flex_row().items_center().justify_between().gap(px(m::TIGHT)).w_full().child(check).child(done)
        };
        // The result can wrap over several lines. Keep the actions in place
        // when the menus and the result have to scroll.
        let body = div().flex().flex_col().gap(px(m::TIGHT)).w_full().child(said).child(controls).child(target);
        let scroll = olo_kit::widgets::ScrollView::new(&self.fill_scroll).border(false).auto_hide(true).child(body);
        let inner = div()
            .flex()
            .flex_col()
            .gap(px(m::TIGHT))
            .w_full()
            .h(px((height - 2.0 * m::STACK).max(0.0)))
            .child(div().w_full().flex_shrink_0().child(Self::fill_sheet_title(scr)))
            .child(div().flex_1().min_h_0().w_full().child(scroll))
            .child(footer.flex_shrink_0());
        olo_card("screen-fill-vault-sheet", Some(p.keyboard_navigation), Some(p.keyboard_navigation), inner)
    }

    // ---- Tab 3: Remote Host Token Pool (All Platforms) ---------------------
}

fn agent_reference(agent: &AgentView, project: &str, host: Option<&str>) -> String {
    let one_line = |label: &str| {
        label.split_whitespace().collect::<Vec<_>>().join(" ").chars().filter(|c| !c.is_control()).collect::<String>()
    };
    let address = format!("{}/{}", agent.tree_id, agent.handle);
    let kind = if agent.cli == CliKind::Command { "Terminal" } else { agent.cli.display_name() };
    let host = host.map(|label| format!(", host “{}”", one_line(label))).unwrap_or_default();
    format!("{address} (project “{}”, {kind}, ID {}{host}). oa agent show {address}", one_line(project), agent.agent_id)
}

struct FillFooter {
    stacked: bool,
    check: f32,
    cancel: f32,
}

fn fill_footer(width: f32, default: bool) -> FillFooter {
    use olo_kit::widgets::{DEFAULT_RING, button_width};

    let check = button_width("Check Focused Field", false);
    let cancel = button_width("Cancel", false);
    let ring = if default { 2.0 * DEFAULT_RING } else { 0.0 };
    let done = cancel + m::TIGHT + button_width("Type It", false) + ring;
    if 2.0 * m::CARD_INSET + 2.0 + check + m::TIGHT + done <= width {
        return FillFooter { stacked: false, check, cancel };
    }
    // Give both rows the same left edge. Keep Type It against the right edge.
    FillFooter { stacked: true, check: check.max(done), cancel: cancel + (check - done).max(0.0) }
}

impl View for ArmadaApp {
    type Message = Msg;

    fn takes_drops(&self) -> bool {
        self.file_drop_view().is_some()
    }

    fn drop_over(&mut self, offer: Option<&olo_kit::DropOffer>, at: olo_kit::Point<Pixels>, cx: &mut Cx<Self>) -> Option<olo_kit::DropAccept> {
        // The display asks the window's view. The embedded folder view
        // owns the row and column hit tests.
        self.file_drop_view()?.update(cx, |folder, cx| {
            folder.drop_over(offer, at, cx).or_else(|| folder.window_file_drop(offer?))
        })
    }

    fn dropped(&mut self, dropped: olo_kit::Dropped, cx: &mut Cx<Self>) {
        if let Some(folder) = self.file_drop_view() {
            folder.update(cx, |view, cx| view.dropped(dropped, cx));
        }
    }

    fn window_activated(&mut self, active: bool, cx: &mut Cx<Self>) {
        // (Activity or Agent Pins in front in the window the person comes to: what it
        // shows is seen.)
        if active && !self.helm.active {
            self.activity_looked(cx);
            self.pins_looked(cx);
        }
    }

    fn save_state(&mut self, cx: &mut Cx<Self>) -> Option<String> {
        self.note_place(cx, true);
        let saved = SavedWindowState {
            manage_hosts: None,
            navigation: if self.settings_unread.is_none() { self.navigation.saved() } else { None },
            host_id: self.config.active_host_id.clone(),
            // (The project shown, of the host it was shown on: none while another is being
            // connected to, whose projects aren't that one's.)
            tree_id: self.active_tree.clone().filter(|_| self.connected_host_id.is_some() && self.connected_host_id == self.config.active_host_id),
            agent_handle: self.selected_agent.clone(),
            tab: self.tab,
            sidebar_width: Some(self.side_pane.width()),
            sidebar_collapsed: self.side_pane.collapsed(),
            board_view: self.board_pane.view.index(),
            integrations: self.integrations.places.clone(),
            table_sorts: self.table_sorts.iter().chain(&self.pins_pane.sorts).map(|(id, sort)| (id.clone(), sort.clone())).collect(),
            jobs: Some(self.jobs_pane.kept()),
            activity_sort: self.activity.sort,
            activity_split: Some((self.activity.split.height(), self.activity.split.collapsed())),
            message_drafts: self.agent_message.drafts(cx),
            status_drafts: self.status_message.drafts(cx),
            pins_drafts: self.pins_message.drafts(cx),
            status_split: Some((self.status_split.height(), self.status_split.collapsed())),
            unlocked_terminals: self.unlocked_terminals.iter().cloned().collect(),
            file_managers: self.file_managers.iter().filter_map(crate::file_manager::FileManager::kept).collect(),
            file_manager_shown: self.selected_files.and_then(|id| self.file_managers.iter().filter(|f| f.kept().is_some()).position(|f| f.id == id)),
            hidden_files: self.hidden_files,
            sidebar_query: self.sidebar_query.clone(),
            sidebar_show_stopped: self.sidebar_show_stopped,
            sidebar_folds: self
                .sidebar_folds
                .iter()
                .filter_map(|((host, tree), set)| {
                    let handles: Vec<String> = set.iter().filter_map(|k| k.as_agent().map(str::to_owned)).collect();
                    (!handles.is_empty()).then(|| (format!("{host}\0{tree}"), handles))
                })
                .collect(),
            screens_query: self.screens_pane.query().to_owned(),
            screens_show_stopped: self.screens_pane.show_stopped(),
            screen: self.saved_screen(),
        };
        serde_json::to_string(&saved).ok()
    }

    fn command(&mut self, command: &str, cx: &mut Cx<Self>) -> bool {
        if olo_kit::app_menu::run(command, cx) {
            return true;
        }
        match command {
            "helm" => self.message(Msg::Helm(helm::Message::Switch(true)), cx),
            "project" => self.message(Msg::Helm(helm::Message::Switch(false)), cx),
            "back" => self.message(Msg::Go(-1), cx),
            "forward" => self.message(Msg::Go(1), cx),
            "host.manage" | "host.edit" => self.message(Msg::OpenManageHosts, cx),
            "host.setup" | "host.add" => self.message(Msg::OpenSetupWizard(false), cx),
            "host.update" => self.message(Msg::UpdateHost, cx),
            "host.deprovision" => self.message(Msg::OpenDeprovisionWizard, cx),
            "pool.manage" => self.message(Msg::Providers(ProvidersMsg::Manage), cx),
            "vault.add" => self.message(Msg::OpenVaultAddDialog, cx),
            "vault.import" => self.message(Msg::OpenVaultImportDialog, cx),
            "lead.launch" => self.message(Msg::OpenLaunchLeadDialog(None), cx),
            "project.new" => self.message(Msg::OpenNewProject, cx),
            "project.rename" => self.message(Msg::OpenRenameProject, cx),
            "project.folder" => self.message(Msg::ChooseProjectFolder, cx),
            "terminal.new" => self.message(Msg::NewTerminal(None), cx),
            "files.new" => self.message(Msg::NewFileManager, cx),
            "files.upload" => self.choose_home_upload(cx),
            "files.close" => {
                if let Some(id) = self.selected_files {
                    self.close_file_manager(id, cx);
                }
            }
            // (The Files menu's: the shown file manager's own commands, and Edit's while it is
            // shown, its Navigator's field taking Copy and Paste while its location is edited.)
            forwarded if forwarded.starts_with("files:") => {
                let command = forwarded.trim_start_matches("files:").to_owned();
                if let Some(fm) = self.shown_file_manager() {
                    fm.view.update(cx, |v, cx| v.run(&command, cx));
                }
            }
            edit @ ("terminal.copy" | "terminal.paste" | "terminal.select_all") if self.edit_field(cx).is_none() && self.tab == MainTab::Agent && self.shown_file_manager().is_some() => {
                let command = match edit {
                    "terminal.copy" => "copy",
                    "terminal.paste" => "paste",
                    _ => "select-all",
                };
                if let Some(fm) = self.shown_file_manager() {
                    fm.view.update(cx, |v, cx| v.run(command, cx));
                }
            }
            "terminal.new_in" => self.message(Msg::ChooseTerminalFolder, cx),
            "agent.copy_reference" => {
                if let Some(agent) = self.current_agent() {
                    self.copy_agent_reference(self.reference_text(&agent), &agent.handle, cx);
                }
            }
            "terminal.copy" if let Some(agent) = self.focused_reference_agent(cx) => {
                let handle = agent.handle.clone();
                self.copy_agent_reference(self.reference_text(agent), &handle, cx);
            }
            "terminal.copy" if let Some(target) = self.edit_field(cx) => target.copy(cx),
            "terminal.copy" if let Some(reader) = self.focused_reader(cx) => {
                let text = reader.read(cx).selected_text().to_owned();
                if !text.is_empty() {
                    olo_kit::clipboard::write(olo_kit::ClipboardItem::new_string(text));
                }
            }
            "terminal.paste" if let Some(target) = self.edit_field(cx) => target.paste(cx),
            "terminal.paste"
                if self.tab == MainTab::Pins
                    && let Some(slot) = self.pins_pane.attach_keyboard.clone() =>
            {
                self.attach_message(crate::attachments::AttachMsg::Paste(crate::attachments::AttachFor::Pin(slot)), cx);
            }
            "terminal.select_all" if let Some(target) = self.edit_field(cx) => target.select_all(cx),
            "terminal.select_all" if let Some(reader) = self.focused_reader(cx) => reader.update(cx, |v, cx| v.select_all(cx)),
            "terminal.select_all" if self.tab == MainTab::Activity => self.activity_select_all(cx),
            "terminal.select_all" if self.tab == MainTab::Board && self.board_pane.view == crate::board::BoardView::Jobs => self.message(Msg::Jobs(crate::jobs_view::JobsMsg::SelectAll), cx),
            "terminal.select_all" if self.tab == MainTab::Screens => self.message(Msg::Screens(crate::screens_tab::ScreensMsg::SelectAll), cx),
            "terminal.copy" => self.terminal.update(cx, |t, cx| t.copy(cx)),
            "terminal.paste" => self.terminal.update(cx, |t, cx| t.paste(cx)),
            "terminal.select_all" => self.terminal.update(cx, |t, cx| t.select_all(cx)),
            "edit.find" if self.picker.open => self.picker.search.update(cx, |s, cx| s.focus(cx)),
            "edit.find" if self.helm.active => {
                self.helm_message(helm::Message::Sidebar(true), cx);
                self.helm.search.update(cx, |s, cx| s.focus(cx));
            }
            "edit.find" => {
                if self.is_disconnected() || self.connecting {
                    return true;
                }
                if self.tab == MainTab::Board && self.board_pane.view == crate::board::BoardView::Jobs && !self.jobs.is_empty() {
                    self.jobs_pane.focus_search(cx);
                } else if self.tab == MainTab::Screens && self.screens_ready() && self.screens_pane.has_any_screens() {
                    self.screens_pane.focus_search(cx);
                } else {
                    if self.side_pane.collapsed() {
                        self.side_pane.toggle();
                    }
                    self.side_pane.show_pane();
                    self.sidebar_find_requested = true;
                    self.sidebar_search.update(cx, |s, cx| s.focus(cx));
                    cx.invalidate();
                }
            }
            "tree.fold-all" => self.message(Msg::FoldAll(true), cx),
            "tree.open-all" => self.message(Msg::FoldAll(false), cx),
            "message.earlier" => {
                if let Some(from) = self.active_message_bar(cx) {
                    self.message(Msg::Message(message_row::MessageMsg::StepHistory(from, -1)), cx);
                }
            }
            "message.later" => {
                if let Some(from) = self.active_message_bar(cx) {
                    self.message(Msg::Message(message_row::MessageMsg::StepHistory(from, 1)), cx);
                }
            }
            "refresh" if self.tab == MainTab::Integrations => self.message(Msg::Integrations(integrations_tab::Action::Refresh), cx),
            "refresh" => {
                self.refresh_live(cx);
                if self.tab == MainTab::Agent
                    && let Some(fm) = self.shown_file_manager()
                {
                    fm.view.update(cx, |v, cx| v.run("reload", cx));
                }
            }
            "close" | "quit" => cx.close_window(),
            "sidebar" => {
                self.side_pane.toggle();
                self.persist_profile();
                cx.invalidate();
            }
            "preview" => {
                if let Some(split) = self.active_split()
                    && !split.gave_way()
                {
                    split.toggle();
                    cx.invalidate();
                }
            }
            "tab.agent" => self.message(Msg::SelectTab(0), cx),
            "tab.board" => self.message(Msg::SelectTab(MainTab::Board.index()), cx),
            "tab.pins" => self.message(Msg::SelectTab(MainTab::Pins.index()), cx),
            "pins.fold-all" => self.message(Msg::Pins(crate::pins::PinsMsg::Fold(Vec::new(), Some(true))), cx),
            "pins.open-all" => self.message(Msg::Pins(crate::pins::PinsMsg::Fold(Vec::new(), Some(false))), cx),
            "tab.vault" => self.message(Msg::SelectTab(MainTab::Vault.index()), cx),
            "tab.integrations" => self.message(Msg::SelectTab(MainTab::Integrations.index()), cx),
            "integrations.servers" | "integrations.skills" => self.message(Msg::Integrations(integrations_tab::Action::View(command == "integrations.skills")), cx),
            "tab.pool" => self.message(Msg::SelectTab(MainTab::TokenPool.index()), cx),
            "tab.screens" => self.message(Msg::SelectTab(MainTab::Screens.index()), cx),
            "screens.stop" | "screens.delete" | "screens.take-control" => self.screens_menu_command(command, cx),
            "tab.activity" => self.message(Msg::SelectTab(MainTab::Activity.index()), cx),
            "term.bigger" => self.message(Msg::TerminalLook(TerminalLook::Bigger), cx),
            "term.smaller" => self.message(Msg::TerminalLook(TerminalLook::Smaller), cx),
            "term.default-size" => self.message(Msg::TerminalLook(TerminalLook::DefaultSize), cx),
            "term.scheme:auto" => self.message(Msg::TerminalLook(TerminalLook::Scheme(olo_rex_term::settings::SchemeChoice::Auto)), cx),
            "term.scheme:light" => self.message(Msg::TerminalLook(TerminalLook::Scheme(olo_rex_term::settings::SchemeChoice::Light)), cx),
            "term.scheme:dark" => self.message(Msg::TerminalLook(TerminalLook::Scheme(olo_rex_term::settings::SchemeChoice::Dark)), cx),
            colors if colors.starts_with("term.colors:") => {
                let id = colors.trim_start_matches("term.colors:");
                self.message(Msg::TerminalLook(TerminalLook::Colors((!id.is_empty()).then(|| id.to_owned()))), cx);
            }
            "theme.light" => self.message(Msg::ToggleStandaloneTheme(ThemeMode::Light), cx),
            "theme.dark" => self.message(Msg::ToggleStandaloneTheme(ThemeMode::Dark), cx),
            "tree.up" => self.ask_start_project(cx),
            "tree.pause" => {
                if let Some(tid) = self.active_tree.clone() {
                    let selector = TargetSelector { tree_id: tid, ..Default::default() };
                    self.run_daemon_action(Request::TreeDrain { selector, pause_only: true, timeout_secs: 60, message: None }, olo_kit::words::tr("Project paused."), cx);
                }
            }
            "tree.drain" => {
                if let Some(tid) = self.active_tree.clone() {
                    let selector = TargetSelector { tree_id: tid, ..Default::default() };
                    self.run_daemon_action(Request::TreeDrain { selector, pause_only: false, timeout_secs: 60, message: None }, olo_kit::words::tr("Project draining."), cx);
                }
            }
            "tree.restore" => {
                if let Some(tree) = self.shown_project()
                    && self.conn.is_some()
                    && !self.leaving_host()
                {
                    // An empty selector means everyone. Older hosts also start
                    // stopped agents, so name only the runs the person can resume.
                    let handles: Vec<_> = self.held_agents().map(|a| a.handle.clone()).collect();
                    if !handles.is_empty() {
                        let selector = TargetSelector { tree_id: tree.tree_id.clone(), handles, ..Default::default() };
                        self.run_daemon_action(Request::TreeRestore { selector, swap_account: BTreeMap::new(), stagger_ms: Some(2_000), message: None }, olo_kit::words::tr("Project resumed."), cx);
                    }
                }
            }
            "board.dismiss" => self.message(Msg::DismissSelectedBoardEntries, cx),
            "tree.adopt" => self.message(Msg::AdoptFork, cx),
            "agent.start" => self.message(Msg::StartAgent, cx),
            "agent.stop" => self.message(Msg::StopAgent, cx),
            "agent.fork" => self.message(Msg::ForkAgent, cx),
            "agent.goal" => {
                if let (Some(agent), Some(conn)) = (self.current_agent().filter(|a| self.can_set_goal(a)), self.conn.clone()) {
                    goal_dialog::GoalDialog::open(conn, agent);
                }
            }
            "agent.compact" => self.message(Msg::CompactAgent, cx),
            "agent.remove_pasted" => self.message(Msg::Files(crate::transfers::FilesMsg::RemovePasted), cx),
            "agent.remove" => self.message(Msg::Remove(crate::remove_agent::RemoveMsg::Asked), cx),
            "agent.interrupt" => {
                // (Escape stops a harness's turn; a plain program's is Control+C.)
                let key = if self.current_agent().is_some_and(|a| a.cli == CliKind::Command) { "ctrl-c" } else { "esc" };
                self.message(Msg::SendKey(key.to_owned(), olo_kit::tr!("Interrupt").to_owned()), cx);
            }
            sent if sent.starts_with("key:") => {
                let key = sent.trim_start_matches("key:").to_owned();
                let said = send_keys(self.current_agent().map(|a| a.cli)).into_iter().find(|(_, k)| *k == key).map_or_else(|| key.clone(), |(label, _)| olo_kit::words::tr(label).to_owned());
                self.message(Msg::SendKey(key, said), cx);
            }
            "agent.toggle_lock" => self.message(Msg::ToggleTerminalLock, cx),
            "agent.elevation_end" => self.message(Msg::ElevationEnd, cx),
            command if command.starts_with("agent.elevate.") => {
                if let Ok(minutes) = command["agent.elevate.".len()..].parse() {
                    self.message(Msg::ElevationChoose(minutes), cx);
                }
            }
            "agent.focus_request" => self.focus_request(cx),
            "agent.details" => self.open_details(),
            "agent.advanced" => self.message(Msg::OpenAdvanced, cx),
            "agent.harness" => {
                if let (Some(agent), Some(conn)) = (self.current_agent(), self.conn.clone())
                    && agent.cli != CliKind::Command
                    && !agent.lineage.read_only_fork
                    && self.status.as_ref().is_some_and(|status| status.change_harness)
                {
                    change_harness_dialog::HarnessDialog::open(conn, agent, &self.providers);
                }
            }
            "agent.keep_going" => {
                let next = !self.current_agent().is_some_and(|a| a.keep_going);
                self.message(Msg::ToggleAgentKeepGoing(next), cx);
            }
            "agent.auto_approve" => {
                let next = !self.current_agent().is_some_and(|a| a.auto_approve);
                self.message(Msg::ToggleAgentAutoApprove(next), cx);
            }
            "agent.full_permissions" => self.ask_change(false, cx),
            "effort.low" => self.message(Msg::SetEffort(Effort::Low), cx),
            "effort.medium" => self.message(Msg::SetEffort(Effort::Medium), cx),
            "effort.high" => self.message(Msg::SetEffort(Effort::High), cx),
            "effort.xhigh" => self.message(Msg::SetEffort(Effort::XHigh), cx),
            "effort.persistent" => self.message(Msg::SetEffort(Effort::Persistent), cx),
            "effort.ultra" => self.message(Msg::SetEffort(Effort::Ultra), cx),
            "effort.max" => self.message(Msg::SetEffort(Effort::Max), cx),
            _ => return false,
        }
        true
    }

    fn body(&mut self, cx: &mut Cx<Self>) -> Element {
        self.note_place(cx, false);
        if self.helm.active {
            return self.helm_body(cx);
        }
        self.helm.deck.hide(cx);
        self.refresh_details();
        let win_w = f32::from(cx.viewport_size().width).max(MIN_WIDTH);
        let win_h = f32::from(cx.viewport_size().height).max(MIN_HEIGHT);
        // (Its keys as a terminal's window gets them: Olo Agent Armada is one of Olo's
        // terminals to the keyboard, `app_keys::OLO_TERMINALS`.)
        let menus = self.menus(cx);
        // (Each tab's count, and what it counts in words: `badges`, one rule for all.)

        let panes = self.side_pane.panes(win_w, REST_MIN);
        let side = if let Panes::Both(sw) = panes { sw } else { 0. };
        // Preserve the same usable page width when the sidebar gives way.
        let gutter = if self.tab == MainTab::Agent { m::SPACING } else { m::WINDOW_INSET };
        let page_width = win_w - side - 2. * gutter;

        let sidebar = !matches!(panes, Panes::Rest);
        let folded = !sidebar;
        self.tabs_folded = folded;
        let room = page_width;
        let titles_end = crate::settings_notice::titles_end(&menus);
        let raw_h = f32::from(cx.viewport_size().height);
        let arrows_x = titles_end + m::SPACING;
        let arrows_w = 2. * m::CONTROL_HEIGHT;
        let in_bar = !sidebar && self.host_update_banner().is_none() && self.settings_unread.is_none() && arrows_x + arrows_w <= win_w - m::WINDOW_INSET;
        let titles_end = if in_bar { arrows_x + arrows_w } else { titles_end };
        let notice = self.settings_notice(win_w, raw_h, titles_end, cx);
        let (notice_under, notice_line, notice_whole) = match notice {
            Some(crate::settings_notice::Notice::Under(under, h)) => (Some((under, h)), None, None),
            Some(crate::settings_notice::Notice::Line { line, x, width, whole }) => (None, Some((line, x, width)), whole.map(|whole| *whole)),
            None => (None, None, None),
        };
        let update_slot = self.build_update_bar(win_w, raw_h, titles_end, notice_line.is_none(), cx);
        let (update_under, update_line) = match update_slot {
            Some(crate::update_bar::UpdateBarSlot::Under(under, h)) => (Some((under, h)), None),
            Some(crate::update_bar::UpdateBarSlot::Line { line, x, width }) => (None, Some((line, x, width))),
            None => (None, None),
        };
        let win_h = win_h - notice_under.as_ref().map_or(0.0, |(_, h)| *h) - update_under.as_ref().map_or(0.0, |(_, h)| *h);
        let tool_menus = menus.clone();
        let menu_bar = MenuBar::said(cx, menus, Self::menus, olo_kit::menu::on_command, true);

        let show_status_bar = win_h >= 270.0;
        let tight_v = win_h < TIGHT_WINDOW_H;

        // (Folded, no panel is round the page; in one, the panel's foot puts the page's
        // last row (a footer's buttons, the Activity tab's Save) a section and more above
        // the status line. So folded, the page keeps a section's room under it, and the
        // agent tree beside it too, their feet level. Without it Activity's footer was
        // 19 pt over the status line in a vertical third, where the layout lint asks a
        // section under a Save.)
        // (And folded with no status line, at the window's least heights, the window's inset
        // under it: its room round the tabs alone left the Providers tab's controls 4 points
        // over the window's foot at 346 × 230, 2026-12-09.)
        let foot = if folded {
            if show_status_bar { m::SECTION - m::SPACING } else { m::WINDOW_INSET - 4. }
        } else if self.tab == MainTab::Agent {
            if tight_v { m::WINDOW_INSET - 4. } else { 0. }
        } else {
            m::WINDOW_INSET
        };
        // (Over the page: the menu bar, the status line, the room round the tabs, and the
        // tabs' strip with their panel's insets; folded, the pop-up's row in their place.)
        let chrome_h =
            olo_kit::menu::BAR_HEIGHT + if show_status_bar { 22.0 } else { 0.0 } + 2.0 * if tight_v { 4.0 } else { m::SPACING } + if folded { m::CONTROL_HEIGHT + m::STACK } else { 0. } + foot;
        // When the settings notice takes the menu bar, Update needs a row of its
        // own. A horizontal third then leaves the page less than 120 points.
        let tab_h = (win_h - chrome_h).max(0.0);
        // (A page is told its tab view's width, of which the panel's insets take
        // [`PAGE_INSETS`]; with no panel it has those too.)
        let rest_w = page_width + self.page_insets();
        // (A job's output is read while it is shown, and no longer: Status ▸ Jobs lets it go
        // as another of its views is shown, here as another tab is, or none.)
        if self.tab != MainTab::Board || self.is_disconnected() {
            self.jobs_pane.let_go();
        }
        let active_page = if self.is_disconnected() {
            self.build_disconnected_alert(cx, rest_w - self.page_insets(), tab_h)
        } else {
            match self.tab {
                MainTab::Agent => self.build_agent_tab(cx, rest_w, tab_h),
                MainTab::Board => self.build_board_tab(cx, rest_w, tab_h),
                MainTab::Pins => self.build_pins_page(cx, rest_w, tab_h),
                MainTab::Vault => self.build_vault_tab(cx, rest_w, tab_h),
                MainTab::Integrations => self.build_integrations_tab(cx, rest_w, tab_h),
                MainTab::TokenPool => self.build_providers_tab(cx, rest_w, tab_h),
                MainTab::Screens => self.build_screens_tab(cx, rest_w, tab_h),
                MainTab::Activity => self.build_activity_tab(cx, rest_w, tab_h),
            }
        };

        let edge = if tight_v { 4.0 } else { m::SPACING };
        let right_workspace = div().flex_1().min_w_0().h_full().px(px(gutter)).pt(px(edge)).pb(px(edge + foot));
        let right_workspace = if sidebar {
            right_workspace.child(active_page)
        } else {
            let (tab_badges, _) = self.tab_badges();
            let names: Vec<SharedString> = LONG_TABS
                .iter()
                .zip(&tab_badges)
                .map(|(name, badge)| match badge {
                    Some((count, _)) => SharedString::from(format!("{} ({count})", olo_kit::words::tr(name))),
                    None => SharedString::from(*name),
                })
                .collect();
            let section = MenuField::new("armada-section", names, self.tab.index()).name("Section").on_change(cx.msg_with(|i: &usize| Msg::SelectTab(*i)));
            // Keep Section on the left, clear of a dialog over the project.
            let in_head = !in_bar && self.settings_unread.is_none();
            let inset = m::WINDOW_INSET - gutter;
            let space = room - 2. * inset - section.natural_width() - if in_head { arrows_w + m::TIGHT } else { 0.0 };
            let mut head = div().flex().flex_row().items_center().gap(px(m::TIGHT)).w_full().px(px(inset)).flex_shrink_0().child(section);
            if in_head {
                head = head.child(self.arrows(cx));
            }
            if self.side_pane.alone() {
                let end = div().flex_1().min_w(px(m::CONTROL_HEIGHT)).flex().justify_end();
                let (label, action) = if self.tab == MainTab::Screens && self.screens_pane.compact_back_in_section {
                    ("Show Screens", Msg::Screens(crate::screens_tab::ScreensMsg::ShowList))
                } else {
                    ("Show Agents", Msg::ShowSidebar)
                };
                let mut button = Button::new(label);
                if self.tab == MainTab::Agent {
                    // Leave a gap past the terminal lock to the left of Actions.
                    use olo_kit::widgets::{LOCK_BUTTON_WIDTH, MENU_MARK_ROOM, button_width};
                    button = button.min_width(button_width("Agent", true) + MENU_MARK_ROOM + LOCK_BUTTON_WIDTH + 2.0 * m::TIGHT);
                }
                let show = if button.natural_width() + m::TIGHT <= space {
                    button.on_click(cx.msg(action)).into_element()
                } else {
                    ArrowButton::back(label).on_click(cx.msg(action)).into_element()
                };
                head = head.child(end.child(show));
            }
            right_workspace.flex().flex_col().gap(px(m::STACK)).child(head).child(div().flex_1().min_h_0().w_full().child(active_page))
        };

        let main_h = win_h - olo_kit::menu::BAR_HEIGHT - if show_status_bar { 22.0 } else { 0.0 };
        self.sidebar_search_drawn = false;
        let main_row: Element = match panes {
            Panes::Both(sw) => {
                let sidebar = div().w(px(sw)).flex_shrink_0().h_full().child(self.build_sidebar(
                    cx,
                    sw,
                    main_h,
                    tight_v,
                    if tight_v && self.conn.is_some() && !self.is_disconnected() {
                        0.
                    } else if tight_v {
                        m::WINDOW_INSET - 4.
                    } else {
                        0.
                    },
                    &tool_menus,
                ));
                let divider = side_divider_within(&self.side_pane, sw, "Agents Sidebar", cx.msg(Msg::PaneMoved));
                div().relative().flex_1().min_h_0().w_full().flex().flex_row().child(sidebar).child(right_workspace).child(divider).into_element()
            }
            Panes::Pane => div()
                .flex_1()
                .min_h_0()
                .w_full()
                .child(self.build_sidebar(
                    cx,
                    win_w,
                    main_h,
                    tight_v,
                    if tight_v && self.conn.is_some() && !self.is_disconnected() {
                        0.
                    } else if tight_v {
                        m::WINDOW_INSET - 4.
                    } else {
                        0.
                    },
                    &tool_menus,
                ))
                .into_element(),
            Panes::Rest => div().flex_1().min_h_0().w_full().flex().flex_row().child(right_workspace).into_element(),
        };

        // Full-width compact BeOS status strip (22pt); omitted on ultra-short horizontal thirds (<270pt)
        // so 1280×800 horizontal-third tiles keep full readable terminal rows even with alerts open.
        // (Its words on the page's own edge where nothing is beside the page: the page's text,
        // an upload's above it, and the status line's start at one place.)
        let status_inset = if matches!(panes, Panes::Rest) { m::SPACING } else { m::WINDOW_INSET };
        let status_bar = show_status_bar.then(|| self.build_bottom_status_bar(win_w, status_inset, cx));

        let mut root = div().relative().flex().flex_col().size_full();
        if self.standalone_csd {
            root = root.child(build_standalone_csd_bar_titled("Olo Agent Armada", cx));
        }
        let bar_line = div()
            .relative()
            .w_full()
            .flex_shrink_0()
            .child(menu_bar)
            .children(in_bar.then(|| {
                let top = (olo_kit::menu::BAR_HEIGHT - m::CONTROL_HEIGHT) / 2.0;
                div().absolute().left(px(arrows_x)).top(px(top)).child(self.arrows(cx))
            }))
            .children(notice_line.map(|(line, x, width)| div().absolute().top(px(0.0)).left(px(x)).w(px(width)).h(px(olo_kit::menu::BAR_HEIGHT)).child(line)))
            .children(update_line.map(|(line, x, width)| div().absolute().top(px(0.0)).left(px(x)).w(px(width)).h(px(olo_kit::menu::BAR_HEIGHT)).child(line)));
        root = root
            .child(bar_line)
            .children(notice_under.map(|(notice, _)| notice))
            .children(update_under.map(|(bar, _)| bar))
            .child(main_row)
            .children(status_bar);
        if self.standalone_csd {
            root = root.child(
                canvas(|g, b| {
                    let p = theme::palette();
                    let border = style::c(olo_theme::mix(p.panel_background, p.panel_text, 0.24));
                    style::frame_rect(g, style::snap(g, b), border);
                })
                .paint_key(style::key("standalone-csd-frame"))
                .absolute()
                .inset_0(),
            );
        }
        // (Last, so over the page: the notice's whole, shown from its line in the menu bar,
        // hung from the bar's edge as a menu is, with the shadow of a panel floating over
        // everything: apart from the bar, the tabs' tops showed above it.)
        let below_bar = if self.standalone_csd { CSD_BAR_HEIGHT } else { 0.0 } + olo_kit::menu::BAR_HEIGHT;
        root = root.children(notice_whole.map(|whole| {
            let shadow = canvas(|g, b| style::soft_shadow(g, b, &theme::palette())).paint_key(style::key("settings-notice-shadow")).absolute().inset_0();
            div().absolute().top(px(below_bar)).left(px(m::SPACING)).right(px(m::SPACING)).child(shadow).child(whole)
        }));
        root.children(self.project_popup(cx))
            .track_focus(&self.navigation.fallback)
            .capture_key_down(cx.listener(Self::capture_navigation))
            .on_mouse_down(MouseButton::Navigate(olo_kit::NavigationDirection::Back), cx.listener(Self::navigate_mouse))
            .on_mouse_down(MouseButton::Navigate(olo_kit::NavigationDirection::Forward), cx.listener(Self::navigate_mouse))
            .into_element()
    }

    fn window_shown(&mut self, shown: bool, cx: &mut Cx<Self>) {
        if !shown {
            self.helm.deck.hide(cx);
        } else if self.helm.active {
            cx.invalidate();
        }
    }

    fn window_closing(&mut self, cx: &mut Cx<Self>) {
        self.helm.deck.hide(cx);
        self.close_hosts(cx);
    }

    fn message(&mut self, msg: Msg, cx: &mut Cx<Self>) {
        if let Msg::Helm(action) = msg {
            self.helm_message(action, cx);
            return;
        }
        if let Msg::HostPush(id, generation, push) = msg {
            self.host_push(&id, generation, push, cx);
            return;
        }
        if matches!(msg, Msg::SelectHost(_) | Msg::SelectTree(_) | Msg::SelectAgentRow | Msg::ShowAgent(_) | Msg::SelectTab(_) | Msg::Board(board::BoardMsg::View(_)) | Msg::Activity(activity_tab::ActivityMsg::Picked | activity_tab::ActivityMsg::Opened(_)) | Msg::Jobs(jobs_view::JobsMsg::Selected)) {
            self.navigation.cancel_visit();
            self.note_place(cx, true);
        }
        let asked = self.asking_in_page();
        self.handle(msg, cx);
        self.sync_integrations(cx);
        self.check_question(cx);
        if self.program_editor.as_ref().is_some_and(|(from, _)| !self.still_connected_by(from))
            && let Some((_, window)) = self.program_editor.take()
        {
            window.close();
        }
        if self.starting_project.as_ref().is_some_and(|(q, _)| !self.still_connected_by(&q.from))
            && let Some((_, alert)) = self.starting_project.take()
        {
            alert.close(cx);
        }
        self.retire_request(cx);
        self.keyboard_after(asked, cx);
        self.tell_hosts_dialog();
        self.say_where(cx);
        self.quick_review_status();
    }
}

impl ArmadaApp {
    fn show_connected(&mut self, payload: ConnectedPayload, heard: Vec<ServerPush>, cx: &mut Cx<Self>) {
        self.connecting = false;
        self.connect_generation += 1;
        self.board_pane.fleet.new_connection();
        self.activity.asking = false;
        self.activity.again = false;
        self.people = people::People::default();
        self.connected_host_id = Some(payload.host_id);
        // (An address of the host's own opens here where the host is this
        // computer, and nowhere else: `terminal_view::links`.)
        let here = payload.host.is_local();
        self.terminal.update(cx, |t, _| t.set_host_here(here));
        self.jobs_pane.output.update(cx, |t, _| t.set_host_here(here));
        self.connected_host = Some(payload.host);
        self.remove_alert_left_with_host(cx);
        // (Its snapshot has the counts; an ask of the last connection's
        // is no reason to wait.)
        self.status_asking = false;
        self.status_ask_again = false;
        // (The host's screens are asked for again, over this connection.)
        self.screens_pane.reconnected();
        self.status = Some(payload.status);
        self.daemon_behind = payload.daemon_behind;
        self.person_on_command_line = payload.conn.person_on_command_line();
        self.profile = Some(payload.profile);
        self.place_said = None;
        self.reconnect_try = 0;
        self.jobs_pane.reconnected();
        // (A question open was of the last connection's host: confirmed, it
        // removed the item of the same id from this one's. So was a fill
        // sheet, and what it asked still out.)
        self.pending_confirm = None;
        self.close_fill_sheet();
        self.forget_accounts(cx);
        self.ports = Default::default();
        self.conn = Some(payload.conn);
        self.pins_pane.link += 1;
        self.activity.preview.retry_link_failures();
        self.typing_through_conn();
        self.connection_error = None;
        self.call_trouble = None;
        // (Nothing asked or told of the terminal shown over the last connection
        // holds: asked for again over this one, what it pushes meanwhile kept.
        // Record this connection's presence channel from `heard` before
        // `apply_snapshot` attaches the first agent so `PtyAttach` names it.)
        self.attached_agent = None;
        self.people.gone();
        if let Some(conn) = heard.iter().find_map(|p| match p {
            ServerPush::Present { conn } => Some(*conn),
            _ => None,
        }) {
            self.people.present(conn);
        }
        self.term_sync.connected_again();
        (self.resizing, self.resize_wanted) = (None, None);
        self.apply_snapshot(payload.snapshot, true, cx);
        self.restore_saved_visit(cx);
        if std::mem::replace(&mut self.connect_gives_keyboard, false) || !self.ever_connected {
            self.keyboard_on_connect(cx);
        }
        self.ever_connected = true;
        // (Opened on the Providers tab: what its badge counts is shown first,
        // unless the person chose a row already.)
        if self.tab == MainTab::TokenPool && self.program_list.state().single().is_none() && self.pool_account_list.state().single().is_none() {
            self.show_first_fault(cx);
        }
        self.pool_pane = PoolPane::default();
        self.skills_pane = crate::providers::SkillsPane::default();
        // (With the connection's own listing: `providers::Asked`.)
        self.probe_pool(crate::providers::Asked::WithListing, cx);
        // (What was pushed while the host was listed, over the listing, as each
        // push is: an agent's news older than the listing's is passed over, as
        // ever; the rest, whole states told in the host's order, ends at the
        // latest. Before anything is drawn.)
        for push in heard {
            self.message(Msg::Push(Box::new(push)), cx);
        }
        if std::mem::take(&mut self.retry_host_sync_after_connect)
            && let Some(conn) = self.conn.clone()
        {
            cx.work(
                move || {
                    let _ = conn.call(Request::HostSyncRetry);
                },
                |()| Msg::HostSyncRetried,
            );
        }
    }

    fn connection_said(&self) -> crate::host_dialog::HostsConnection {
        crate::host_dialog::HostsConnection {
            active_host_id: self.config.active_host_id.clone(),
            connected_host_id: if self.conn.is_some() { self.connected_host_id.clone() } else { None },
            states: self.connections.states(),
            // (Agents there can't run containers: the account's podman service isn't on, as
            // its daemon says; a daemon from before says nothing.)
            containers: self.status.as_ref().and_then(|st| st.containers.as_ref()).map(|c| c.on),
            settings_held: self.settings_unread.is_some(),
        }
    }

    /// Tells Manage Hosts, while it is open, when the connection is another than it was
    /// last told: after every message, since a dozen of them change it.
    fn tell_hosts_dialog(&mut self) {
        let Some(dialog) = &self.hosts_dialog else { return };
        if !dialog.is_open() {
            self.hosts_dialog = None;
            return;
        }
        let now = self.connection_said();
        if now != self.hosts_dialog_told {
            self.hosts_dialog_told = now.clone();
            dialog.update(move |dialog, cx| dialog.connection_changed(now, cx));
        }
    }

    fn handle(&mut self, msg: Msg, cx: &mut Cx<Self>) {
        // (The host telling news is there.)
        if matches!(&msg, Msg::Push(_)) && self.call_trouble.take().is_some() {
            cx.invalidate();
        }
        if let Msg::Push(push) = &msg {
            self.pushed.heard(push, self.active_tree.as_deref());
        }
        match msg {
            Msg::Helm(action) => self.helm_message(action, cx),
            Msg::Go(by) => self.go(by, cx),
            Msg::ResumeVisit(serial, ok) => self.resume_visit(serial, ok, cx),
            Msg::VisitReady(serial, from, r) => self.visit_ready(serial, from, r, cx),
            Msg::SelectHost(i) => {
                if let Some(h) = self.config.hosts.get(i).cloned() {
                    self.connect_host(&h.id, cx);
                }
            }
            Msg::SelectTree(i) => {
                let chosen = self.shown_projects().nth(i).map(|t| t.tree_id.clone());
                if let Some(tree_id) = chosen {
                    self.selected_files = None;
                    self.set_active_tree(Some(tree_id), cx);
                    self.persist_profile();
                    self.refresh_project(cx);
                }
            }
            Msg::SelectAgentRow => {
                // (The row pressed, of the rows drawn: an order news has made since isn't
                // what the person saw.)
                let picked = self.agent_list.state().single().and_then(|idx| self.side_rows.get(idx)).map(|r| r.key.clone());
                use crate::sidebar_filter::RowKey;
                match picked {
                    Some(RowKey::Screen(id)) => self.open_tree_screen(&id, cx),
                    Some(RowKey::Files(id)) => self.show_file_manager(id, cx),
                    Some(RowKey::Agent(handle)) => {
                        if self.tab != MainTab::Agent {
                            self.handle(Msg::SelectTab(MainTab::Agent.index()), cx);
                        }
                        self.selected_files = None;
                        self.selected_agent = Some(handle);
                        self.side_pane.show_rest();
                        self.sync_terminal_for_selected(cx);
                        // (The arrow keys keep the keyboard in the tree; where the window shows
                        // one pane at a time the tree gives way to the terminal, which takes it.)
                        self.terminal.update(cx, |t, cx| t.take_keyboard_if_none(cx));
                        cx.invalidate();
                    }
                    None => {}
                }
            }
            Msg::SidebarSearched => {
                let text = self.sidebar_search.read(cx).text(cx).to_owned();
                if self.sidebar_query != text {
                    self.reveal_side_selection = true;
                    self.sidebar_query = text;
                    cx.invalidate();
                }
            }
            Msg::SidebarFiltered(text) => {
                self.reveal_side_selection |= self.sidebar_query != text;
                self.sidebar_query = text.clone();
                self.sidebar_search.update(cx, |s, cx| s.set_text(text, cx));
                cx.invalidate();
            }
            Msg::SidebarShowStopped(on) => {
                if self.sidebar_show_stopped != on {
                    self.reveal_side_selection = true;
                    self.sidebar_show_stopped = on;
                    cx.invalidate();
                }
            }
            Msg::ToggleFold(key, recursive) => {
                let fold_key = self.active_fold_key();
                let set = self.sidebar_folds.entry(fold_key).or_default();
                let fold_now = !set.contains(&key);
                if recursive {
                    let keys = crate::sidebar_filter::foldable_subtree(&self.side_inputs, &key);
                    for k in keys {
                        if fold_now {
                            set.insert(k);
                        } else {
                            set.remove(&k);
                        }
                    }
                } else if fold_now {
                    set.insert(key);
                } else {
                    set.remove(&key);
                }
                cx.invalidate();
            }
            Msg::FoldAll(fold) => {
                let fold_key = self.active_fold_key();
                if fold {
                    let keys = crate::sidebar_filter::all_foldable_keys(&self.side_inputs);
                    let set = self.sidebar_folds.entry(fold_key).or_default();
                    for k in keys {
                        set.insert(k);
                    }
                } else if let Some(set) = self.sidebar_folds.get_mut(&fold_key) {
                    set.clear();
                }
                cx.invalidate();
            }
            Msg::TreeStep(right) => {
                let Some(idx) = self.agent_list.state().single() else { return };
                let Some(row) = self.side_rows.get(idx).cloned() else { return };
                if right {
                    if row.has_children {
                        if row.folded {
                            self.handle(Msg::ToggleFold(row.key, false), cx);
                        } else if idx + 1 < self.side_rows.len() {
                            self.agent_list.state_mut().select(idx + 1);
                            self.handle(Msg::SelectAgentRow, cx);
                        }
                    }
                } else if row.has_children && !row.folded {
                    self.handle(Msg::ToggleFold(row.key, false), cx);
                } else if let Some(parent_key) = row.parent
                    && let Some(p_idx) = self.side_rows.iter().position(|r| r.key == parent_key)
                {
                    self.agent_list.state_mut().select(p_idx);
                    self.handle(Msg::SelectAgentRow, cx);
                }
            }
            Msg::WhosHere(anchor) => {
                // (Everyone connected: this app's person first, then each other with what they
                // have in front of them; chosen, what they have in front of them then.)
                let mut menu = Menu::new(olo_kit::words::tr("Who’s Here")).item(olo_kit::words::tr("You"), "who.you").enabled(false);
                for other in self.people.others() {
                    menu = menu.item(other.someone.name.clone(), format!("who.go:{}", other.someone.handle)).enabled(other.at.is_some());
                    if !other.where_said.is_empty() {
                        menu = menu.detail(other.where_said.clone());
                    }
                }
                let view = cx.view_ref();
                olo_kit::menu::popup(cx, menu, anchor, olo_kit::Corner::BottomLeft, move |command, wcx| {
                    if let Some(handle) = command.strip_prefix("who.go:") {
                        view.send(wcx, Msg::GoToPerson(handle.to_owned()));
                    }
                });
            }
            Msg::GoToPerson(handle) => {
                use olo_armada_proto::presence::PlaceTab;
                // (Where they are now: they may have moved while the menu was open.)
                let Some(place) = self.people.other(&handle).and_then(|o| o.at.clone()) else { return };
                let Some(tree) = place.tree_id else { return };
                let tab = match (place.tab, &place.agent) {
                    (_, Some(_)) | (Some(PlaceTab::Agent), None) => Some(MainTab::Agent),
                    (Some(PlaceTab::Board), _) => Some(MainTab::Board),
                    (Some(PlaceTab::Pins), _) => Some(MainTab::Pins),
                    (Some(PlaceTab::Vault), _) => Some(MainTab::Vault),
                    (Some(PlaceTab::TokenPool), _) => Some(MainTab::TokenPool),
                    (Some(PlaceTab::Screens), _) => Some(MainTab::Screens),
                    (Some(PlaceTab::Activity), _) => Some(MainTab::Activity),
                    // (A tab this app hasn't: their tree, on the tab shown.)
                    (Some(PlaceTab::Other), _) | (None, None) => None,
                };
                // (Their project first, then their agent in it: chosen before the project, the
                // agent would be kept as the last project's.)
                if self.active_tree.as_deref() != Some(tree.as_str()) {
                    self.set_active_tree(Some(tree), cx);
                    self.persist_profile();
                    self.refresh_project(cx);
                }
                if let Some(agent) = place.agent {
                    self.choose_agent(agent);
                }
                if let Some(tab) = tab.filter(|t| *t != self.tab) {
                    self.handle(Msg::SelectTab(tab.index()), cx);
                }
                self.keep_agent_row();
                self.sync_terminal_for_selected(cx);
                self.side_pane.show_rest();
                cx.invalidate();
            }
            Msg::SelectTab(i) => {
                self.side_pane.show_rest();
                let was = std::mem::replace(&mut self.tab, MainTab::from_index(i));
                if was == MainTab::Activity && self.tab != MainTab::Activity {
                    self.activity_left();
                }
                if was == MainTab::Pins && self.tab != MainTab::Pins {
                    self.navigation.mark_pin(None);
                    self.pins_left();
                }
                if was == MainTab::Screens && self.tab != MainTab::Screens {
                    self.screens_left(cx);
                }
                self.activity_looked(cx);
                self.pins_looked(cx);
                self.close_fill_sheet();
                self.sheet = InlineSheet::None;
                self.pending_confirm = None;
                self.give_tab_keyboard(cx);
                if self.tab == MainTab::TokenPool {
                    if !self.accounts_loaded() { self.list_accounts(cx); }
                    self.show_first_fault(cx);
                }
                if self.tab != MainTab::Agent {
                    self.elevation_timer(None, cx);
                }
                cx.invalidate();
            }
            Msg::ShowAgent(handle) => {
                self.choose_agent(handle);
                self.tab = MainTab::Agent;
                self.side_pane.show_rest();
                self.sync_terminal_for_selected(cx);
                self.give_agent_keyboard(cx);
                cx.invalidate();
            }
            Msg::AgentRowChosen => {
                // (Return or a double click: the row chosen, as a press chose it.)
                self.handle(Msg::SelectAgentRow, cx);
                if self.tab == MainTab::Agent {
                    self.give_agent_keyboard(cx);
                }
            }
            Msg::PaneMoved => {
                self.persist_profile();
                cx.invalidate();
            }
            Msg::ShowSidebar => {
                self.side_pane.show_pane();
                cx.invalidate();
            }
            Msg::StartFresh => {
                // (The question takes the keyboard while it asks: its Return and Escape are
                // heard only where nothing has it, and an agent's terminal takes every key,
                // Return too. Answered, the tab's control has it again, `keyboard_after`.)
                cx.blur();
                self.settings_notice = SettingsNotice::Asking;
                cx.invalidate();
            }
            Msg::KeepUnread => {
                self.settings_notice = SettingsNotice::Unread;
                cx.invalidate();
            }
            Msg::PutAside => {
                let Some(unread) = self.settings_unread.clone() else { return };
                match crate::config::put_aside(&self.files.hosts, &unread) {
                    crate::config::Fresh::Aside(aside) => {
                        self.settings_unread = None;
                        self.settings_notice = SettingsNotice::Unread;
                        self.settings_aside = Some(aside);
                        self.keep_settings(cx);
                    }
                    crate::config::Fresh::Changed => self.settings_notice = SettingsNotice::Changed,
                    crate::config::Fresh::NotMoved(kind) => self.settings_notice = SettingsNotice::NotMoved(kind),
                }
                cx.invalidate();
            }
            Msg::CloseFreshNotice => {
                self.settings_aside = None;
                self.settings_notice_shown = false;
                cx.invalidate();
            }
            Msg::ShowSettingsNotice => {
                self.settings_notice_shown = !self.settings_notice_shown;
                cx.invalidate();
            }
            Msg::HideSettingsNotice => {
                self.settings_notice_shown = false;
                cx.invalidate();
            }
            Msg::OpenManageHosts => {
                let hosts = self.config.hosts.clone();
                let user = self.config.user.clone();
                let messenger = cx.messenger();
                self.hosts_dialog_told = self.connection_said();
                self.hosts_dialog = Some(ManageHostsDialog::open(
                    hosts,
                    self.hosts_dialog_told.clone(),
                    user,
                    Arc::new(move |hosts, active, u, reconnect| {
                        messenger.send(Msg::HostsUpdated(hosts, active, u, reconnect));
                    }),
                ));
            }
            Msg::OpenSetupWizard(default_local) => {
                let user = self.config.user.clone();
                let messenger = cx.messenger();
                HostSetupWizard::open(
                    user,
                    default_local,
                    self.settings_unread.is_some(),
                    Arc::new(move |h, u| {
                        messenger.send(Msg::HostSaved(h, u));
                    }),
                );
            }
            Msg::OpenSetupConfirmPreview(older_daemon) => {
                let user = self.config.user.clone();
                let messenger = cx.messenger();
                HostSetupWizard::open_confirm_preview(
                    user,
                    older_daemon,
                    self.settings_unread.is_some(),
                    Arc::new(move |h, u| {
                        messenger.send(Msg::HostSaved(h, u));
                    }),
                );
            }
            Msg::RemovePathLimits => self.run_daemon_action(Request::PathLimitsRemove, olo_kit::words::tr("Folder limits taken out."), cx),
            Msg::KeepAgentsSudo => {
                if let Some(host) = self.config.active_host_id.clone().and_then(|id| self.config.hosts.iter_mut().find(|h| h.id == id)) {
                    host.agents_sudo_kept = true;
                    self.keep_settings(cx);
                }
                cx.invalidate();
            }
            Msg::TakeBackAgentsSudo => {
                let Some(host) = self.config.active_host_id.as_deref().and_then(|id| self.config.hosts.iter().find(|h| h.id == id)).cloned() else { return };
                let messenger = cx.messenger();
                HostSetupWizard::open_to_take_back(
                    host,
                    self.config.user.clone(),
                    self.settings_unread.is_some(),
                    Arc::new(move |h, u| {
                        messenger.send(Msg::HostSaved(h, u));
                    }),
                );
            }
            Msg::UpdateHost => {
                let Some(host) = self.config.active_host_id.as_deref().and_then(|id| self.config.hosts.iter().find(|h| h.id == id)).cloned() else { return };
                let messenger = cx.messenger();
                HostSetupWizard::open_for(
                    host,
                    self.config.user.clone(),
                    self.settings_unread.is_some(),
                    Arc::new(move |h, u| {
                        messenger.send(Msg::HostSaved(h, u));
                    }),
                );
            }
            Msg::OpenDeprovisionPreview(warning) => HostDeprovisionWizard::open_confirm_preview(warning),
            Msg::OpenDeprovisionWizard => {
                let host = self.config.active_host_id.as_deref().and_then(|id| self.config.hosts.iter().find(|h| h.id == id)).or_else(|| self.config.hosts.first()).cloned();
                if let Some(h) = host {
                    let can_remove_entry = !h.is_local() && self.config.hosts.len() > 1;
                    let messenger = cx.messenger();
                    HostDeprovisionWizard::open(
                        h,
                        can_remove_entry,
                        Arc::new(move |id| {
                            messenger.send(Msg::HostDeprovisioned(id));
                        }),
                    );
                }
            }
            Msg::HostsUpdated(hosts, active_id, user, change) => {
                use host_dialog::Change;
                if let Change::Disconnect(id) = change {
                    self.disconnect_host(&id, cx);
                    return;
                }
                if let Change::Deprovisioned(ref id) = change {
                    self.disconnect_host(id, cx);
                }
                self.config.hosts = hosts;
                self.config.user = user;
                self.keys_channel_still_allowed();
                self.reconcile_hosts(cx);
                if let Some(id) = active_id {
                    if matches!(change, Change::Connect) {
                        self.reconnect_host(&id, cx);
                    } else {
                        self.connect_host(&id, cx);
                    }
                } else {
                    self.config.active_host_id = None;
                }
                self.keep_settings(cx);
                cx.invalidate();
            }
            Msg::HostSaved(host, user) => {
                self.select_host(&host.id, cx);
                self.config.user = user;
                if let Some(existing) = self.config.hosts.iter_mut().find(|h| h.id == host.id || (host.is_local() && h.is_local())) {
                    *existing = host.clone();
                } else {
                    self.config.hosts.push(host.clone());
                }
                self.keys_channel_still_allowed();
                self.reconcile_hosts(cx);
                self.retry_host_sync_after_connect = true;
                self.reconnect_host(&host.id, cx);
                self.keep_settings(cx);
                cx.invalidate();
            }
            Msg::HostDeprovisioned(host_id) => {
                self.disconnect_host(&host_id, cx);
                let is_local = self.config.hosts.iter().find(|h| h.id == host_id).is_some_and(HostEntry::is_local);
                if !is_local && self.config.hosts.len() > 1 {
                    self.config.hosts.retain(|h| h.id != host_id);
                    self.reconcile_hosts(cx);
                    if self.config.active_host_id.as_ref() == Some(&host_id) {
                        self.connect_host(&self.config.hosts[0].id.clone(), cx);
                    }
                }
                self.keep_settings(cx);
                self.say(olo_kit::words::tr("Host deprovisioned and restored cleanly.").into(), false, cx);
                cx.invalidate();
            }
            Msg::OpenProviderLoginDialog(cli) => {
                if self.uses_account_page(cli) { return }
                let Some(conn) = self.conn.clone() else {
                    self.say(olo_kit::words::tr("Connect to a host before signing in to a provider.").into(), true, cx);
                    cx.invalidate();
                    return;
                };
                let current = self
                    .providers
                    .iter()
                    .find(|p| p.cli == cli)
                    .map(|p| AgyAuthStatus {
                        cli_available: p.cli_available,
                        signed_in: p.direct_signed_in,
                        email: p.direct_email.clone(),
                        auth_method: None,
                        expires_at: None,
                        detail: p.direct_detail.clone(),
                    })
                    .unwrap_or_else(|| self.agy_auth.clone());
                let active_host = self.config.active_host_id.as_deref().and_then(|id| self.config.hosts.iter().find(|h| h.id == id)).or_else(|| self.config.hosts.first());
                let host_label = active_host.map(HostEntry::shown_label).unwrap_or_else(|| olo_kit::words::tr("this host").into());
                let is_local = active_host.is_none_or(|h| h.address.trim().eq_ignore_ascii_case("local"));
                let messenger = cx.messenger();
                let visit = self.connect_generation;
                ProviderLoginDialog::open_for_provider(
                    cli,
                    host_label,
                    is_local,
                    conn,
                    current,
                    Arc::new(move |c, status| {
                        messenger.send(Msg::ProviderAuthUpdated(visit, c, status));
                    }),
                );
            }
            Msg::ProviderAuthUpdated(visit, cli, status) => {
                if visit != self.connect_generation {
                    return;
                }
                let email = status.email.clone().unwrap_or_else(|| "authenticated".into());
                if cli == CliKind::Antigravity {
                    self.agy_auth = status.clone();
                }
                if let Some(p) = self.providers.iter_mut().find(|p| p.cli == cli) {
                    p.direct_signed_in = status.signed_in;
                    p.direct_email = status.email;
                    p.direct_detail = status.detail;
                }
                self.say(olo_kit::tr!("{} host account updated ({}) — live agents restarting with verified resume.", cli_short(cli), email), false, cx);
                {
                    self.refresh_live(cx);
                }
            }
            Msg::SetProviderPool(cli, enabled) => {
                if self.uses_account_page(cli) { return }
                // (The pool's own switch for that program: from its next request, nothing restarted.)
                let said = if enabled {
                    olo_kit::tr!("{} uses the Token Pool from its next request.", cli.display_name())
                } else {
                    olo_kit::tr!("{} is back on its own sign-in from its next request.", cli.display_name())
                };
                self.run_daemon_action(Request::ProviderSetPoolEnabled { cli, enabled }, said, cx);
            }
            Msg::OpenLaunchLeadDialog(chosen) => {
                let Some(conn) = self.conn.clone() else {
                    self.say(olo_kit::words::tr("Connect to a host before launching a lead agent.").into(), true, cx);
                    cx.invalidate();
                    return;
                };
                // (In the project shown, in its folder: none is launched with no project.)
                let Some(project) = self.shown_project().cloned() else {
                    self.say(projects::no_project(), true, cx);
                    return;
                };
                // (One lead a project: the one there shown, as the daemon would refuse another.)
                if let Some(lead) = self.project_lead().map(|a| a.handle.clone()) {
                    self.handle(Msg::ShowAgent(lead.clone()), cx);
                    self.say(olo_kit::tr!("“{}” already has a lead, {}: a project has one. For another lead, make another project.", projects::name(&project), lead), false, cx);
                    return;
                }
                let messenger = cx.messenger();
                let from = Arc::downgrade(&conn);
                LaunchLeadDialog::open(
                    self.providers.iter().filter_map(|p| p.program.as_ref().map(|s| s.target.clone())).collect(),
                    conn,
                    self.connection_name(),
                    project,
                    self.host_home(),
                    self.status.as_ref().map_or(0, |s| s.wire),
                    chosen,
                    Arc::new(move |view| {
                        messenger.send(Msg::LeadLaunched(from.clone(), Box::new(view)));
                    }),
                );
            }
            // (A launch answered after the app connected to another host, or the same one
            // again: let go before it showed its tree, which was then saved as this host's.)
            Msg::LeadLaunched(from, _) | Msg::TerminalOpened(from, _) if !self.still_connected_by(&from) => {}
            Msg::LeadLaunched(_, view) => {
                if !self.select_launch(&view, cx) {
                    return;
                }
                let handle = &view.handle;
                let said = if view.full_permissions { olo_kit::tr!("Launched lead agent {} (full permissions).", handle) } else { olo_kit::tr!("Launched lead agent {}.", handle) };
                self.say(said, false, cx);
                self.show_launched(*view);
                self.refresh_live(cx);
            }
            Msg::NewTerminalIn(from, tree, folder) => {
                // (On the host and in the project it was chosen in, as they are now: in
                // another, its names were those of a project not read, and "term-1" taken
                // there had its folder changed.)
                if !self.still_connected_by(&from) || self.active_tree.as_deref() != Some(tree.as_str()) {
                    // (Outcome first, and true after a reconnect to the same host too: "another
                    // host was shown" was not, there.)
                    self.say(olo_kit::words::tr("No terminal was opened: the connection or the project changed while the folder was chosen. Choose it again.").to_owned(), true, cx);
                    cx.invalidate();
                    return;
                }
                self.open_terminal(Some(folder), cx);
            }
            Msg::NewTerminal(folder) => self.open_terminal(folder, cx),
            Msg::OpenNewProject => self.open_project_dialog(true, cx),
            Msg::OpenRenameProject => self.open_project_dialog(false, cx),
            Msg::ChooseProjectFolder => {
                let (Some(conn), Some(project)) = (self.conn.clone(), self.shown_project().cloned()) else { return };
                let messenger = cx.messenger();
                let from = Arc::downgrade(&conn);
                let tree = project.tree_id.clone();
                RemoteFolderDialog::open(
                    conn,
                    self.connection_name(),
                    project.root_cwd,
                    Arc::new(move |folder| {
                        messenger.send(Msg::ProjectFolderChosen(from.clone(), tree.clone(), folder));
                    }),
                );
            }
            Msg::ProjectFolderChosen(from, tree_id, folder) => {
                let Some(conn) = self.conn.clone().filter(|_| self.still_connected_by(&from)) else { return };
                let messenger = cx.messenger();
                let from_conn = Arc::downgrade(&conn);
                let tree = tree_id.clone();
                cx.work(
                    move || match conn.call_reply(Request::ProjectEdit { tree_id: tree, name: None, root_cwd: Some(folder), make_folder: false }) {
                        Ok(reply) if reply.ok => match reply.data {
                            Some(ResponseData::Project { trees, .. }) => Ok(trees),
                            _ => Err(olo_kit::words::tr("The host answered something else than the project.").to_owned()),
                        },
                        Ok(reply) => Err(reply.error.unwrap_or_else(|| olo_kit::words::tr("daemon error").into())),
                        Err(trouble) => {
                            messenger.send(Msg::CallTrouble(from_conn, trouble.clone()));
                            Err(trouble)
                        }
                    },
                    move |moved| Msg::ProjectMoved(from, tree_id, moved),
                );
            }
            Msg::ProjectMade(from, ..) | Msg::ProjectMoved(from, ..) if !self.still_connected_by(&from) => {}
            Msg::ProjectMade(_, tree_id, trees, select_at) => {
                let shown_before = self.active_tree.clone();
                if select_at == Some(self.project_generation) {
                    self.set_active_tree(Some(tree_id.clone()), cx);
                    self.selected_agent = None;
                    self.selected_files = None;
                    self.tab = MainTab::Agent;
                }
                let chosen = self.active_tree.clone();
                self.project_list_reply(trees, cx);
                // (Read again here only where the projects told didn't change it, and read it.)
                if self.active_tree == chosen && chosen != shown_before {
                    self.persist_profile();
                    self.refresh_project(cx);
                }
                let said = self.shown_projects().find(|t| t.tree_id == tree_id).map(|t| (projects::name(t).to_owned(), t.root_cwd.clone()));
                let (name, folder) = said.unwrap_or((tree_id.clone(), String::new()));
                let text = if select_at.is_some() { olo_kit::tr!("Made the project “{}”, in {}. Its id, for oa: {}", name, folder, tree_id) } else { olo_kit::tr!("Renamed the project “{}”.", name) };
                self.say(text, false, cx);
            }
            Msg::ProjectMoved(_, tree_id, Ok(trees)) => {
                self.project_list_reply(trees, cx);
                let said = self.shown_projects()
                    .find(|t| t.tree_id == tree_id)
                    .map(|project| olo_kit::tr!("“{}”’s folder is now {}. Agents already running stay where they are.", projects::name(project), projects::shown_path(&project.root_cwd, self.host_home_ref())));
                if let Some(text) = said {
                    self.say(text, false, cx);
                }
            }
            Msg::ProjectMoved(_, _, Err(e)) => self.say(olo_kit::tr!("The project’s folder wasn’t changed: {}", e), true, cx),
            Msg::ChooseTerminalFolder => {
                let Some(conn) = self.conn.clone() else {
                    self.say(olo_kit::words::tr("Connect to a host before opening a terminal.").into(), true, cx);
                    cx.invalidate();
                    return;
                };
                let Some((tree, start)) = self.shown_project().map(|t| (t.tree_id.clone(), t.root_cwd.clone())) else {
                    self.say(projects::no_project(), true, cx);
                    return;
                };
                let start = Some(start).filter(|s| !s.is_empty()).unwrap_or_else(|| self.host_home());
                let messenger = cx.messenger();
                let from = Arc::downgrade(&conn);
                RemoteFolderDialog::open(
                    conn,
                    self.connection_name(),
                    start,
                    Arc::new(move |folder| {
                        messenger.send(Msg::NewTerminalIn(from.clone(), tree.clone(), folder));
                    }),
                );
            }
            Msg::TerminalOpened(_, Ok(view)) => {
                if !self.select_launch(&view, cx) {
                    return;
                }
                // (The Screens tab left: its fill sheet, and what it asked, with it.)
                self.close_fill_sheet();
                self.tab = MainTab::Agent;
                self.show_launched(*view);
                self.refresh_live(cx);
            }
            Msg::TerminalOpened(_, Err(e)) => {
                self.say(olo_kit::tr!("The terminal didn’t open: {}", e), true, cx);
                cx.invalidate();
            }
            Msg::ToggleAgentAutoApprove(val) => {
                let Some(agent) = self.current_agent().filter(|a| agent_head::settings(a) && a.cli.auto_approve_answers()) else { return };
                {
                    self.run_daemon_action(
                        Request::AgentSetAssist {
                            tree_id: agent.tree_id,
                            handle: agent.handle,
                            auto_approve: Some(val),
                            keep_going: None,
                            full_permissions: None,
                            keep_going_message: None,
                            account_mcp: None,
                        },
                        if val { olo_kit::words::tr("Auto Approve enabled.") } else { olo_kit::words::tr("Auto Approve disabled.") },
                        cx,
                    );
                }
            }
            Msg::ToggleAgentKeepGoing(val) => {
                let Some(agent) = self.current_agent().filter(agent_head::settings) else { return };
                {
                    self.run_daemon_action(
                        Request::AgentSetAssist {
                            tree_id: agent.tree_id,
                            handle: agent.handle,
                            auto_approve: None,
                            keep_going: Some(val),
                            full_permissions: None,
                            keep_going_message: None,
                            account_mcp: None,
                        },
                        if val { olo_kit::words::tr("Keep It Going enabled.") } else { olo_kit::words::tr("Keep It Going disabled.") },
                        cx,
                    );
                }
            }
            Msg::ChangeAnswered(question, yes) => self.answer_change(question, yes, cx),
            Msg::ProjectStartAnswered(question, yes) => self.answer_start_project(question, yes, cx),
            which @ (Msg::OpenVaultImportDialog | Msg::OpenVaultAddDialog) => {
                let Some(conn) = self.conn.clone() else {
                    self.say(olo_kit::words::tr("Connect to a host before adding to its Vault.").into(), true, cx);
                    cx.invalidate();
                    return;
                };
                // (A Vault is a project's: with none on the host there is nowhere to put an item.)
                let Some(tree_id) = self.active_tree.clone() else {
                    self.say(olo_kit::words::tr("A Vault is a project’s. Launch a lead agent to make this host’s first project.").into(), true, cx);
                    cx.invalidate();
                    return;
                };
                let messenger = cx.messenger();
                let imported = matches!(which, Msg::OpenVaultImportDialog);
                let project = self.project_generation;
                let landed = Arc::new(move |item| {
                    messenger.send(Msg::VaultItemLanded(project, item, imported));
                });
                if imported {
                    VaultImportDialog::open(conn, tree_id, crate::vault_tab::VaultReach::of(&self.vault), landed);
                } else {
                    crate::vault_add_dialog::VaultAddDialog::open(Arc::new(move |request| conn.call(request)), tree_id, crate::vault_tab::VaultReach::of(&self.vault), landed);
                }
            }
            Msg::CloseVaultNotice => {
                if let Some(key) = self.vault_notice_key().filter(|key| !self.config.vault_notices_closed.contains(key)) {
                    self.config.vault_notices_closed.push(key);
                    self.keep_settings(cx);
                }
                cx.invalidate();
            }
            Msg::VaultItemLanded(project, item, imported) => {
                if project != self.project_generation {
                    return;
                }
                // (One of many, maybe: each is shown as it lands; the daemon's own word on the
                // Vault follows as a push, so nothing is asked again a time an item.)
                if self.active_tree.as_deref() != Some(item.tree_id.as_str()) {
                    return;
                }
                let said = crate::vault_tab::VaultReach::of(&self.vault).landed(&item, imported);
                self.say(said, false, cx);
                self.selected_vault_items = vec![item.item_id.clone()];
                self.vault.items.retain(|i| i.item_id != item.item_id);
                self.vault.items.push(item);
                self.vault_changed();
                // (Selected where it now stands by name, which may be out of sight in a
                // long vault: it was at the top, where it was seen.)
                self.vault_pane.show_selected();
                cx.invalidate();
            }
            Msg::RemoveSelectedVaultItem => {
                if self.pending_confirm.is_some() || self.sheet != InlineSheet::None {
                    return;
                }
                let Some(tree_id) = self.active_tree.clone() else { return };
                match self.selected_vault_items.as_slice() {
                    [] => return,
                    [item_id] => {
                        let Some(it) = self.vault.items.iter().find(|i| i.item_id == *item_id) else { return };
                        let said = crate::vault_tab::removal_said(it);
                        self.pending_confirm = Some(ConfirmAction::RemoveVaultItem { item_id: it.item_id.clone(), title: it.title.clone(), said });
                    }
                    many => self.pending_confirm = Some(ConfirmAction::RemoveVaultItems { tree_id, item_ids: many.to_vec() }),
                }
                cx.invalidate();
            }
            Msg::ScreenFillItems(asked, got) => {
                if self.fill_out == Some(asked) {
                    self.fill_out = None;
                }
                // (This sheet's asking, while it is open: none other's.)
                if asked != self.fill_asked || self.sheet != InlineSheet::FillScreenVault {
                    return;
                }
                match got {
                    Ok((id, snap)) => {
                        if self.screen_fill.as_ref().is_some_and(|(asked, _)| *asked == id) {
                            let mut offered = if snap.tree_id.is_empty() { Vec::new() } else { snap.items.clone() };
                            offered.retain(|i| !crate::vault_tab::is_ssh_key(i));
                            self.fill_offered = offered;
                            self.screen_fill = Some((id, Some(snap)));
                            // (The first and its usual field, where nothing was chosen yet: asked
                            // again, what was chosen stays, and the sheet says if it has gone.)
                            if self.fill_choice.is_none()
                                && let Some(first) = self.current_screen().and_then(|scr| self.vault_items_for_screen(&scr).first().cloned())
                            {
                                self.fill_choice = Some((first.item_id.clone(), fill_default_field(&first)));
                                self.fill_chosen_title = first.title;
                            }
                        }
                    }
                    // (Asked again as the vault changed, what it had stays: the daemon checks
                    // again what is typed. Closed, a sheet in use went with a passing error.)
                    Err(_) if self.screen_fill.as_ref().is_some_and(|(_, snap)| snap.is_some()) => {}
                    // (The vault changed while it was first asked: asked again below, before
                    // the sheet is put away for a failure that may have passed.)
                    Err(_) if self.fill_again => {}
                    Err(why) => {
                        self.close_fill_sheet();
                        self.say(olo_kit::tr!("What may be typed into the screen couldn’t be found: {}", why), true, cx);
                    }
                }
                // (The vault changed again while it was asked: once more, for all of it.)
                if self.sheet == InlineSheet::FillScreenVault && std::mem::take(&mut self.fill_again) {
                    self.ask_fill_items(false, cx);
                }
                cx.invalidate();
            }
            Msg::CheckFillTarget => self.check_fill_target(cx),
            Msg::FillTargetChecked(ticket, result) if ticket == self.fill_target_ticket && self.sheet == InlineSheet::FillScreenVault => {
                self.fill_target = match result {
                    Ok(target) => FillTargetState::Ready(target),
                    Err(report) => FillTargetState::Refused(report),
                };
                self.fill_scroll.scroll_to_bottom(cx);
                cx.invalidate();
            }
            Msg::ScreenFillDone(ticket, report) if ticket == self.fill_target_ticket && self.sheet == InlineSheet::FillScreenVault => {
                if report.reason.is_some() {
                    self.fill_target = FillTargetState::Refused(report);
                    self.fill_scroll.scroll_to_bottom(cx);
                } else {
                    self.close_fill_sheet();
                    self.say(olo_kit::tr!("Sent {} characters to the checked window.", report.confirmed), false, cx);
                }
                cx.invalidate();
            }
            Msg::FillTargetChecked(..) | Msg::ScreenFillDone(..) => {}
            Msg::QuickPanel(cmd) => self.quick_control(cmd, cx),
            Msg::QuickAction(action) => {
                self.quick_activate(action, cx);
                cx.invalidate();
            }
            Msg::QuickReply(from, number, status) => {
                let current = self.still_connected_by(&from);
                self.quick.finished(number, current, status);
                cx.invalidate();
            }
            Msg::Attached(from, n, _, _, _) if !self.still_connected_by(&from) || !self.term_sync.asking(n) => {}
            Msg::Attached(_, n, tree, handle, answer) => {
                let answer = match answer {
                    AttachAnswer::Snapshot { pty_id, seq, bytes } => term_sync::Answer::Snapshot { pty_id, seq, bytes },
                    AttachAnswer::Denied(why) => {
                        self.term_sync.deny();
                        self.detach_agent_pty();
                        self.resizing = None;
                        self.resize_wanted = None;
                        self.unlocked_terminals.remove(&self.agent_key(&tree, &handle));
                        self.say(why.clone(), true, cx);
                        self.terminal.update(cx, |t, cx| {
                            t.set_lock(Lock::Ended { why, was_live: true }, cx);
                            t.set_waiting(None, cx);
                            t.empty(cx);
                        });
                        cx.invalidate();
                        return;
                    }
                    AttachAnswer::Refused => term_sync::Answer::Refused,
                    AttachAnswer::Said(words) => {
                        self.term_sync.notice();
                        self.terminal.update(cx, |t, cx| t.load_content(words.as_bytes(), cx));
                        term_sync::Answer::Failed
                    }
                    AttachAnswer::Failed => term_sync::Answer::Failed,
                };
                let numbered = matches!(answer, term_sync::Answer::Snapshot { seq: Some(_), .. });
                let denied = self.term_sync.denied();
                let dos = self.term_sync.answered(n, answer);
                if denied && !self.term_sync.denied() && let Some(agent) = self.current_agent_ref() {
                    let lock = self.terminal_lock(agent);
                    self.terminal.update(cx, |t, cx| t.set_lock(lock, cx));
                }
                // Only a complete copy can change the target of typed input.
                if matches!(dos.first(), Some(term_sync::Do::Load { .. }))
                    && let Some(pty) = self.term_sync.attached_pty()
                    && let Some(agent) = self.agents.iter_mut().find(|a| a.tree_id == tree && a.handle == handle)
                    && agent.pty_id.as_deref() != Some(pty)
                {
                    agent.pty_id = Some(pty.to_owned());
                    cx.invalidate();
                }
                if numbered && self.term_sync.numbered_pty().is_some() {
                    self.quick.numbered(n);
                }
                self.apply_term(dos, cx);
            }
            // (Set, the copy is made that size by the host's push, in its place among what was
            // written; not set, the size the copy has is the host's from here.)
            Msg::PtyResizeAnswered(n, set) if self.resizing == Some(n) => {
                self.resizing = None;
                match self.resize_wanted.take() {
                    Some((cols, rows)) => self.ask_resize(cols, rows, cx),
                    None if !set => self.terminal.update(cx, |t, cx| t.resize_answered(cx)),
                    None => {}
                }
            }
            Msg::PtyResizeAnswered(..) => {}
            Msg::SelectFillVaultItem(id) => {
                let item = self.current_screen().and_then(|scr| id.and_then(|id| self.vault_items_for_screen(&scr).iter().find(|i| i.item_id == id).cloned()));
                if let Some(item) = item {
                    self.fill_choice = Some((item.item_id.clone(), fill_default_field(&item)));
                    self.fill_chosen_title = item.title;
                }
                cx.invalidate();
            }
            Msg::SelectFillVaultField(pick) => {
                let offered = |id: &str, field: &String| self.current_screen().is_some_and(|scr| self.vault_items_for_screen(&scr).iter().any(|i| i.item_id == id && fill_fields(i).contains(field)));
                if let Some((id, field)) = pick.filter(|(id, field)| offered(id, field)) {
                    self.fill_choice = Some((id, field));
                }
                cx.invalidate();
            }
            Msg::Connected(id, generation, result) => self.dialed(id, generation, result, cx),
            Msg::HostPush(..) => unreachable!(),
            Msg::KeysChannelEnded(number, again) => {
                // (Another connection's, or one let go of: nothing to do.)
                if number != self.keys_conn {
                    return;
                }
                self.keys_channel = None;
                // (Opened again a few times, waiting longer each: a daemon that keeps closing
                // it is let be till the next connection. One that lasted a minute is counted
                // afresh: five updates of the daemon on one connection left it closed.)
                if self.keys_opened.take().is_some_and(|at| at.elapsed() > std::time::Duration::from_secs(60)) {
                    self.keys_tries = 0;
                }
                if again && self.keys_tries < 5 {
                    self.keys_tries += 1;
                    cx.after(std::time::Duration::from_secs(1 << self.keys_tries), Msg::ReopenKeysChannel(number));
                }
            }
            Msg::ReopenKeysChannel(number) => {
                if number == self.keys_conn && self.keys_channel.is_none() {
                    self.open_keys_channel();
                }
            }
            Msg::Typing(TypingTold::Gone(host, ..) | TypingTold::Went(host, ..) | TypingTold::Answered(host, ..)) if host != self.host_key() => {}
            Msg::Typing(TypingTold::Lost(host)) => {
                let entry = self.config.hosts.iter().find(|entry| host.split_once('\n') == Some((entry.id.as_str(), entry.address.as_str())));
                let why = match HostName::of(entry) {
                    HostName::Here => olo_kit::tr!("What you typed didn’t reach the agent on this computer.").to_owned(),
                    HostName::Named(name) => olo_kit::tr!("What you typed didn’t reach {}.", name),
                    HostName::Unknown => olo_kit::tr!("What you typed didn’t reach {}.", olo_kit::tr!("this host")),
                };
                self.say(why, true, cx);
                cx.invalidate();
            }
            // (The terminal shown again as it is now: the one typed in had ended.)
            Msg::Typing(TypingTold::Gone(_, tree, handle)) => {
                if self.current_agent().is_some_and(|a| a.tree_id == tree && a.handle == handle) {
                    self.say(olo_kit::words::tr("The terminal you typed in had ended, so what you typed wasn’t sent to it.").into(), true, cx);
                    self.sync_terminal_for_selected(cx);
                    cx.invalidate();
                }
            }
            // (Of the terminal shown: one left for another has nothing waiting on it. A job's,
            // the Jobs view's.)
            Msg::Typing(TypingTold::Went(_, tree, handle, typed)) if olo_armada_proto::job_of(&handle).is_some() => {
                self.jobs_pane.job_typing(&tree, olo_armada_proto::job_of(&handle).unwrap_or_default(), true, typed, cx);
            }
            Msg::Typing(TypingTold::Answered(_, tree, handle, typed)) if olo_armada_proto::job_of(&handle).is_some() => {
                self.jobs_pane.job_typing(&tree, olo_armada_proto::job_of(&handle).unwrap_or_default(), false, typed, cx);
            }
            Msg::Typing(TypingTold::Went(_, tree, handle, typed)) => {
                if self.current_agent().is_some_and(|a| a.tree_id == tree && a.handle == handle) {
                    self.terminal.update(cx, |t, cx| t.typing_went(typed, cx));
                }
            }
            Msg::Typing(TypingTold::Answered(_, tree, handle, typed)) => {
                if self.current_agent().is_some_and(|a| a.tree_id == tree && a.handle == handle) {
                    self.terminal.update(cx, |t, cx| t.typing_answered(typed, cx));
                }
            }
            Msg::TerminalLook(change) => {
                use olo_rex_term::settings::{SchemeChoice, TEXT_SIZE, TEXT_SIZES};
                let look = &mut self.config.terminal;
                match change {
                    TerminalLook::Bigger => look.font_size = (look.font_size + 1.0).min(TEXT_SIZES.1),
                    TerminalLook::Smaller => look.font_size = (look.font_size - 1.0).max(TEXT_SIZES.0),
                    TerminalLook::DefaultSize => look.font_size = TEXT_SIZE,
                    TerminalLook::Scheme(scheme) => look.scheme_choice = scheme,
                    // (For the mode the terminals are in now: light and dark each keep theirs.)
                    TerminalLook::Colors(id) => {
                        let dark = match look.scheme_choice {
                            SchemeChoice::Auto => theme::palette().mode == ThemeMode::Dark,
                            SchemeChoice::Light => false,
                            SchemeChoice::Dark => true,
                        };
                        if dark { look.dark_theme_id = id } else { look.light_theme_id = id }
                    }
                }
                let look = look.clone();
                self.keep_settings(cx);
                self.terminal.update(cx, |t, cx| t.set_look(look.clone(), cx));
                self.jobs_pane.output.update(cx, |t, cx| t.set_look(look, cx));
                cx.invalidate();
            }
            #[cfg(test)]
            Msg::PushEnded(which) => {
                if self.still_connected_by(&which) {
                    if let Some(id) = self.connected_host_id.clone() {
                        if let Some(n) = self.connections.generation(&id) {
                            self.lost(&id, n, cx);
                            return;
                        }
                        self.file_managers_reconnecting(&id, cx);
                    }
                    self.connection_gone(1, None, cx);
                }
            }
            Msg::HostLost(id, n) => self.lost(&id, n, cx),
            Msg::AutoReconnect(id, n) => self.retry_host(&id, n, cx),
            Msg::NetworkChanged(online) => self.network_changed(online, cx),
            // (Of the connection now: a reply slower than a switch to another host put that
            // one's trees in this one's picker. Its ask was let go as the app connected.)
            Msg::StatusLoaded(from, _) if !self.still_connected_by(&from) => {}
            Msg::StatusLoaded(_, loaded) => {
                self.status_asking = false;
                if let Some((status, trees)) = loaded.map(|b| *b) {
                    self.call_trouble = None;
                    let capable = self.account_capable();
                    self.status = Some(status);
                    if self.account_capable() != capable { self.list_accounts(cx); }
                    self.project_list_reply(trees, cx);
                }
                if std::mem::take(&mut self.status_ask_again) {
                    self.ask_status(cx);
                }
            }
            Msg::Refreshed(from, _) if !self.still_connected_by(&from) => {}
            // (Of a project no longer shown, another chosen since it was asked: applied, it
            // put the window back on that project, an action's or a listing's that came late.)
            Msg::Refreshed(_, Ok(snap)) if snap.asked_for != self.active_tree => {}
            Msg::Refreshed(_, res) => match res {
                Ok(mut snap) => {
                    self.call_trouble = None;
                    if snap.asked.is_none_or(|asked| self.as_pushed_since(&mut snap, asked)) {
                        self.apply_snapshot(*snap, false, cx);
                    }
                }
                // (Of the connection, not of anything the person did: said while it is so.)
                // (A read of the project shown, while it had nothing of it: that read is
                // said to have failed, its ring stopped. Whichever read failed, the next
                // that lands says the project.)
                Err(e) => {
                    if std::mem::take(&mut self.reading_project) {
                        self.project_unread = Some(e.clone());
                    }
                    self.call_trouble = Some(e);
                    cx.invalidate();
                }
            },
            Msg::ReadProjectAgain => {
                self.project_unread = None;
                self.reading_project = self.active_tree.is_some();
                self.refresh_project(cx);
                cx.invalidate();
            }
            Msg::ActionDone(visit, project, res) => {
                if visit != self.connect_generation {
                    return;
                }
                self.actions_out = self.actions_out.saturating_sub(1);
                if self.actions_out == 0 {
                    if let Some(timer) = self.waiting_timer.take() {
                        cx.cancel(timer);
                    }
                    self.waiting_said = false;
                }
                self.message(Msg::ActionResult(visit, project, res), cx);
                cx.invalidate();
            }
            // (Of the app's connection now: one let go says nothing of the host shown.)
            Msg::CallTrouble(from, trouble) => {
                if self.still_connected_by(&from) {
                    self.call_trouble = Some(trouble);
                    cx.invalidate();
                }
            }
            Msg::ActionResult(visit, project, _) if visit != self.connect_generation || project != self.project_generation => {}
            Msg::ActionResult(_, _, res) => match res {
                // (The host's answer, said. One with nothing to say may be the app's own, after
                // a call that failed: it says nothing of the host.)
                Ok(text) => {
                    if !text.is_empty() {
                        self.call_trouble = None;
                        self.say(text, false, cx);
                    }
                    cx.invalidate();
                }
                Err(e) => {
                    self.say(e, true, cx);
                    cx.invalidate();
                }
            },
            Msg::Heard(from, _) if !self.still_connected_by(&from) => {}
            Msg::Heard(_, push) => self.handle(Msg::Push(push), cx),
            Msg::Push(push) => match *push {
                // (A job's terminal's comes to the window that attached it alone: shown where
                // it is the job shown.)
                // (In its order among the host's changes of the screen, as an agent's.)
                ServerPush::PtyOutput { tree_id, handle, bytes, pty_id, seq } if olo_armada_proto::job_of(&handle).is_some() => {
                    let job_id = olo_armada_proto::job_of(&handle).unwrap_or_default().to_owned();
                    self.jobs_pane.job_changed(&tree_id, &job_id, pty_id.as_deref(), seq, term_sync::Change::Out(bytes), cx);
                }
                ServerPush::PtyResized { tree_id, handle, pty_id, seq, cols, rows } if olo_armada_proto::job_of(&handle).is_some() => {
                    let job_id = olo_armada_proto::job_of(&handle).unwrap_or_default().to_owned();
                    self.jobs_pane.job_changed(&tree_id, &job_id, Some(&pty_id), Some(seq), term_sync::Change::Size(cols, rows), cx);
                }
                // (Of the agent shown, by its tree too: two trees may each have a "lead".)
                // (In its order among the host's changes of the screen, from the one after
                // the copy's: `term_sync`.)
                ServerPush::PtyOutput { tree_id, handle, bytes, pty_id, seq } => {
                    if self.selected_agent.as_deref() == Some(handle.as_str()) && self.active_tree.as_deref() == Some(tree_id.as_str()) {
                        let dos = self.term_sync.pushed(pty_id.as_deref(), seq, term_sync::Change::Out(bytes));
                        self.apply_term(dos, cx);
                    }
                }
                // (Never pushed: the attach answers with the snapshot.)
                ServerPush::PtySnapshot { .. } => {}
                ServerPush::PtyResized { tree_id, handle, pty_id, seq, cols, rows } => {
                    if self.selected_agent.as_deref() == Some(handle.as_str()) && self.active_tree.as_deref() == Some(tree_id.as_str()) {
                        let dos = self.term_sync.pushed(Some(&pty_id), Some(seq), term_sync::Change::Size(cols, rows));
                        self.apply_term(dos, cx);
                    }
                }
                ServerPush::AgentUpdated(view) => {
                    self.tell_advanced(&view.tree_id, &view.handle, advanced::AdvancedMsg::Agent(Box::new(view.clone())));
                    // (Older than what is shown of it, it is news already passed: a push
                    // that waited behind a list read after it, or one the daemon sent late,
                    // put a working terminal back to "Starting".)
                    if self.shown_newer(&view) {
                        return;
                    }
                    if let Some(status) = self.status.as_mut() {
                        if view.elevation.is_some() {
                            status.elevation_holder = Some(olo_armada_proto::ElevationHolder { tree_id: view.tree_id.clone(), handle: view.handle.clone() });
                        } else if status.elevation_holder.as_ref().is_some_and(|holder| holder.tree_id == view.tree_id && holder.handle == view.handle) {
                            status.elevation_holder = None;
                        }
                    }
                    self.note_countdown(&view);
                    self.keep_counting(cx);
                    // (An agent no longer asking, or a top-level one no longer waiting for
                    // the person: its item, as it stands.)
                    if let Some(was) = self.agents.iter().find(|a| a.agent_id == view.agent_id)
                        && self.activity_agent_changed(was, &view)
                    {
                        self.activity_poke(&view.tree_id, cx);
                    }
                    // (One that started or ended changes how many are live on the host and
                    // in its tree, which the status line and the tree picker say; one cut off
                    // from the daemon, or no longer, how many the sidebar says are, though it
                    // runs on: the daemon is asked again.)
                    let shown = self.agents.iter().find(|a| a.agent_id == view.agent_id).map(|a| (a.state.is_live(), a.cut_off.is_some()));
                    let was_live = shown.map(|(live, _)| live).or_else(|| self.other_live.get(&view.agent_id).copied());
                    let was_cut_off = shown.is_some_and(|(_, cut_off)| cut_off);
                    if was_live != Some(view.state.is_live()) || was_cut_off != view.cut_off.is_some() {
                        self.ask_status(cx);
                    }
                    if shown.is_none() && self.active_tree.as_deref() != Some(view.tree_id.as_str()) {
                        self.other_live.insert(view.agent_id.clone(), view.state.is_live());
                    }
                    // (A terminal whose shell has ended is gone from its tree, on the host
                    // and here: what is shown moves on to the first of its tree left. But
                    // one that failed as it started keeps its screen there, saying why, and
                    // stays here to show it.)
                    let failed_at_once = view.has_pty && matches!(view.state, AgentState::Exited { code } if code != 0);
                    // (The terminal shown failed as it started: the status line says so too.)
                    if let AgentState::Exited { code } = view.state
                        && failed_at_once
                        && view.role.as_deref() == Some(TERMINAL_ROLE)
                        && self.selected_agent.as_deref() == Some(view.handle.as_str())
                        && self.active_tree.as_deref() == Some(view.tree_id.as_str())
                    {
                        self.say(olo_kit::tr!("{} failed as it started (exit {}).", view.handle, code), true, cx);
                    }
                    if view.role.as_deref() == Some(TERMINAL_ROLE) && !view.state.is_live() && !failed_at_once {
                        // (By its tree too: every tree's first terminal is "term-1", and one
                        // ending in another tree put "No agent selected." in place of this one.)
                        let was_shown = self.selected_agent.as_deref() == Some(view.handle.as_str()) && self.active_tree.as_deref() == Some(view.tree_id.as_str());
                        self.agents.retain(|a| a.agent_id != view.agent_id);
                        if was_shown {
                            self.selected_agent = self
                                .agents
                                .iter()
                                .find(|a| a.tree_id == view.tree_id && (self.sidebar_show_stopped || !crate::sidebar_filter::agent_is_stopped(a)))
                                .map(|a| a.handle.clone());
                            self.sync_terminal_for_selected(cx);
                        }
                    } else if let Some(existing) = self.agents.iter_mut().find(|a| a.agent_id == view.agent_id) {
                        // (The one shown started from elsewhere, by `oa`, its lead or another
                        // desktop: its terminal is attached, where it said it wasn't running.)
                        // (So is one whose start waited for Codex, as it runs: live all along.)
                        let waited = existing.start_waits.is_some();
                        let ran = waited && view.start_waits.is_none() && view.state.is_live();
                        let new_pty = view.pty_id.is_some() && existing.pty_id != view.pty_id;
                        let started_shown = (was_live == Some(false) || ran || new_pty)
                            && view.state.is_live()
                            && self.selected_agent.as_deref() == Some(view.handle.as_str())
                            && self.active_tree.as_deref() == Some(view.tree_id.as_str());
                        let ended_shown = was_live == Some(true)
                            && !view.state.is_live()
                            && self.selected_agent.as_deref() == Some(view.handle.as_str())
                            && self.active_tree.as_deref() == Some(view.tree_id.as_str());
                        *existing = view;
                        // (One stopped while its start waited had no terminal: said so again.)
                        if started_shown || (ended_shown && waited) {
                            // An older host may give no PTY ID for the new run.
                            if started_shown {
                                self.term_sync.show(None);
                            }
                            self.sync_terminal_for_selected(cx);
                        } else if ended_shown {
                            self.terminal.update(cx, |t, cx| t.write_vt(b"\x1b[?25l", cx));
                        }
                    } else if self.active_tree.as_deref() == Some(view.tree_id.as_str()) {
                        self.agents.push(view);
                    } else {
                        // (One of a tree this window doesn't list yet: the trees are asked
                        // for again. An agent of another tree was put in the list shown:
                        // agents started elsewhere sailed in this tree's fleet.)
                        if !self.trees.iter().any(|t| t.tree_id == view.tree_id) {
                            self.refresh_live(cx);
                        }
                        // (Nothing drawn is another tree's: its counts come with the status,
                        // which redraws. Drawn again, the window was built anew each look of
                        // the daemon's watch for each agent at work in another tree.)
                        return;
                    }
                    self.keep_agent_row();
                    cx.invalidate();
                }
                ServerPush::BoardUpdated { tree_id, entries } => {
                    // (A decision moved off the board is answered.)
                    if self.activity_board_changed(&entries) {
                        self.activity_poke(&tree_id, cx);
                    }
                    if self.active_tree.as_deref() == Some(tree_id.as_str()) {
                        self.board = entries;
                        cx.invalidate();
                    }
                }
                ServerPush::Quick(notice) => {
                    self.quick_notice(notice);
                    cx.invalidate();
                }
                ServerPush::Ports { ticket, forwards } => self.ports_changed(ticket, forwards, cx),
                ServerPush::Present { conn } => {
                    self.people.present(conn);
                    // (A job's terminal shown live is attached again on this channel.)
                    self.jobs_pane.channel_changed();
                    // (If the shown agent attached before `Present` arrived, e.g. in a test or
                    // a late channel open, re-attach on this channel so scoped PTY pushes flow.)
                    if let Some(agent) = self.current_agent()
                        && agent.state.is_live()
                        && self.attached_agent.as_ref().is_none_or(|(t, h, c, _)| *t != agent.tree_id || *h != agent.handle || *c != conn)
                    {
                        self.term_sync.connected_again();
                        self.sync_terminal_for_selected(cx);
                    }
                    self.people_changed();
                    cx.invalidate();
                }
                ServerPush::PresenceUpdated(p) => {
                    self.people.told(p.clone());
                    self.presence = p;
                    self.people_changed();
                    cx.invalidate();
                }
                ServerPush::PoolUpdated(pool) => {
                    self.pool = pool;
                    self.pool_told();
                    cx.invalidate();
                }
                ServerPush::ProvidersUpdated(providers) => {
                    self.providers = providers;
                    self.list_accounts(cx);
                    self.pool_told();
                    cx.invalidate();
                }
                ServerPush::ScreensUpdated(screens) => {
                    self.screens = screens;
                    self.screens_listed(cx);
                }
                ServerPush::VaultUpdated(vault) => {
                    let tree = vault.tree_id.clone();
                    if self.active_tree.as_deref().unwrap_or_default() == tree {
                        self.vault = vault;
                        self.vault_changed();
                        cx.invalidate();
                    }
                    // (The fill sheet's list is the daemon's answer for its screen: asked again
                    // as the vault changes under it. Asked only as it opened, a login removed
                    // or unshared on the host stayed offered, and Type It was refused.)
                    if self.sheet == InlineSheet::FillScreenVault && self.current_screen().is_some_and(|s| s.tree_id.as_deref().is_none_or(|t| t == tree)) {
                        self.ask_fill_items(false, cx);
                    }
                }
                ServerPush::Notification(n) => self.notified(n, cx),
                ServerPush::Event(ev) => {
                    if self.activity_concerns(&ev) {
                        self.activity_poke(&ev.tree_id, cx);
                    }
                    self.pin_asked_elsewhere(&ev, cx);
                    self.fleet_event(&ev, cx);
                }
                ServerPush::PinsUpdated { tree_id, pins } => {
                    if self.active_tree.as_deref() == Some(tree_id.as_str()) {
                        self.pins_came(pins, cx);
                        cx.invalidate();
                    }
                }
                ServerPush::RemindersChanged { tree_id, handle } => self.tell_advanced(&tree_id, &handle, advanced::AdvancedMsg::RemindersChanged),
                // (Pruned, by whoever did it: gone from the list here as from the host.)
                ServerPush::AgentRemoved { tree_id, agent_id, handle } => self.told_removed(&tree_id, &agent_id, &handle, cx),
                ServerPush::PtyExited { .. } => {}
                // (A project made, renamed, given another folder or a lead, or taken away:
                // by whoever did it, on any computer.)
                ServerPush::TreesUpdated(trees) => self.trees_told(trees, cx),
                ServerPush::PtyCopied { tree_id, handle, pty_id, id, bytes, too_long, typist } => self.copy_offered(tree_id, handle, pty_id, id, bytes, too_long, typist, cx),
                // (A file sent or removed: its item, as it stands.)
                ServerPush::DeliveriesUpdated { tree_id, .. } => self.activity_poke(&tree_id, cx),
                ServerPush::PinNews { tree_id, name } => self.activity_pin_news(&tree_id, &name, cx),
                ServerPush::PinDraw { ask, pin } => self.pin_draw_asked(ask, pin, cx),
                ServerPush::ActivityRead { read, of } => self.activity_read(read, of, cx),
                // (A place or a lock taken or given back, a hold's as well as a job's, which
                // writes no event: the Slots table asked for again.)
                ServerPush::SlotsChanged => self.reload_jobs(cx),
                ServerPush::HostPiecesUpdated(hp) => {
                    if let Some(st) = &mut self.status {
                        st.host_pieces = Some(hp);
                    }
                    cx.invalidate();
                }
            },
            Msg::PtyBytes(..) | Msg::PtyKey(..) | Msg::PtyResized(..) | Msg::PtyColors { .. } | Msg::Terminal(_) if self.term_sync.denied() => {}
            Msg::PtyBytes(bytes, typed) => {
                // (Keys typed, which are numbered: a mouse's report or the wheel's arrows,
                // numbered 0, are no one typing.)
                if typed != 0 {
                    self.typed(olo_armada_proto::presence::TypingInto::Terminal, cx);
                }
                if let Some(agent) = self.current_agent() {
                    let _ = self.pty_tx.send(PtyWrite { tree_id: agent.tree_id, handle: agent.handle, bytes, typed, pty_id: agent.pty_id, host: self.host_key(), revoked: Some(self.term_sync.input()), keys: Vec::new() });
                }
            }
            // (In order with what is typed, by the one writer: its key named beside its
            // bytes, for the host's terminal to put as its program asked.)
            Msg::PtyKey(bytes, key, typed) => {
                if let Some(agent) = self.current_agent() {
                    let _ = self.pty_tx.send(PtyWrite { tree_id: agent.tree_id, handle: agent.handle, bytes, typed, pty_id: agent.pty_id, host: self.host_key(), revoked: Some(self.term_sync.input()), keys: vec![key] });
                }
            }
            Msg::PtyCopied { tree_id, handle, pty_id, text } => self.program_copied(&tree_id, &handle, &pty_id, text, cx),
            // (One at a time: asked meanwhile, the latest is asked when it is answered.)
            Msg::PtyResized(cols, rows) if self.resizing.is_some() => self.resize_wanted = Some((cols, rows)),
            Msg::PtyResized(cols, rows) => self.ask_resize(cols, rows, cx),
            Msg::PtyColors { foreground, background, cursor, palette } => {
                if let Some(agent) = self.current_agent()
                    && let Some(conn) = self.conn.clone()
                {
                    let (tree_id, handle) = (agent.tree_id, agent.handle);
                    // (A daemon from before it knew the request refuses it: no harm.)
                    olo_kit::app_kit::pool::run(move || {
                        let _ = conn.call(Request::PtyColors { tree_id, handle, foreground, background, cursor, palette });
                    })
                    .detach();
                }
            }
            Msg::Message(msg) => self.message_msg(msg, cx),
            Msg::ApproveChoice(question, index) => self.answer(question, index, cx),
            Msg::ShowRefusal => self.open_details(),
            Msg::ReviewRequest(question) => self.open_review(question, cx),
            Msg::AnswerInTerminal(question) => {
                if self.request_here(&question) {
                    self.terminal.update(cx, |t, cx| t.take_keyboard(cx));
                }
            }
            Msg::StopAutoAnswer(run, approval_id, request) => {
                if let Some(a) = self.current_agent()
                    && run.matches(self, &a)
                    && a.auto_answer.as_ref().is_some_and(|t| t.approval_id == approval_id && t.request == request)
                {
                    self.run_daemon_action(Request::AgentAutoAnswerHold { tree_id: a.tree_id, handle: a.handle, approval_id, request }, "", cx);
                }
            }
            // (A key pressed over its terminal while Auto Approve counts stops it, as in Rex
            // Terminal, locked or not: unlocked, the host sees the key; locked, the key is
            // kept from the program, and the host is asked to stop by the countdown's name.)
            Msg::Terminal(TerminalEvent::Refused) => {
                if let Some(agent) = self.current_agent()
                    && let Some((_, told)) = self.counting(&agent)
                    && let Some(run) = agent_head::Run::new(self, &agent)
                {
                    self.message(Msg::StopAutoAnswer(run, told.approval_id, told.request), cx);
                }
            }
            Msg::CountdownTick => {
                self.keep_counting(cx);
                cx.invalidate();
            }
            Msg::StartAgent => {
                if let Some(a) = self.current_agent() {
                    // (A terminal's row and screen say how its start went: "Agent started."
                    // stood beside one that had failed as it started.)
                    let said = if a.role.as_deref() == Some(TERMINAL_ROLE) { "" } else { olo_kit::words::tr("Agent started.") };
                    self.run_daemon_action(Request::AgentStart { tree_id: a.tree_id, handle: a.handle }, said, cx);
                }
            }
            Msg::StopAgent => {
                if let Some(a) = self.current_agent() {
                    self.run_daemon_action(Request::AgentStop { tree_id: a.tree_id, handle: a.handle, tree_subtree: false }, ActionSaid::Daemons { otherwise: olo_kit::words::tr("Agent stopped.").into() }, cx);
                }
            }
            Msg::ForkAgent => {
                if let Some(a) = self.current_agent() {
                    self.run_daemon_action(Request::AgentFork { tree_id: a.tree_id, handle: a.handle, new_handle: None }, ActionSaid::Daemons { otherwise: olo_kit::words::tr("Fork created in new read-only pane.").into() }, cx);
                }
            }
            Msg::Terminal(TerminalEvent::Redirected(text)) => {
                // (Typed or pasted in a locked terminal: into the bar, where it can't be cut
                // into, with the keyboard. Its draft is the agent shown's, as the terminal's.)
                self.agent_message.field.focus(cx);
                self.agent_message.field.update(cx, move |f, cx| f.insert(&text, cx));
            }
            // (Auto Approve's countdown is set on the terminal's rows: placed again where they
            // are now.)
            Msg::Terminal(TerminalEvent::RowsChanged) => cx.invalidate(),
            Msg::Terminal(TerminalEvent::LookPath(ask)) => {
                let folder = self.current_agent().map(|a| a.cwd.clone());
                self.look_path(crate::file_manager_pane::PathsOf::Agent, ask, folder, cx);
            }
            Msg::Terminal(TerminalEvent::OpenPath(found)) => self.show_path(found, cx),
            Msg::PathLooked(of, written, look, host) => self.path_looked(of, written, look, host, cx),
            Msg::Terminal(TerminalEvent::AskUnlock) => self.ask_unlock(cx),
            Msg::Terminal(TerminalEvent::LockChanged { locked }) => {
                if let Some(agent) = self.current_agent() {
                    let key = self.agent_key(&agent.tree_id, &agent.handle);
                    if locked {
                        self.unlocked_terminals.remove(&key);
                        self.give_agent_keyboard(cx);
                    } else {
                        self.unlocked_terminals.insert(key);
                    }
                }
                cx.invalidate();
            }
            Msg::ElevationChoose(minutes) => {
                if let (Some(agent), Some(host)) = (self.current_agent(), self.elevation_host().cloned())
                    && elevation::reason(self.status.as_ref(), Some(&agent), Some(&host)).is_none()
                {
                    let target = elevation::Target { host: host.id.clone(), tree: agent.tree_id, handle: agent.handle, minutes };
                    if let Some(keys) = elevation::Credentials::from_host(&host) {
                        self.message(Msg::ElevationStart(target, keys), cx);
                    } else {
                        self.message(Msg::ElevationResult(target, Err(elevation::Failure::Admin(olo_kit::words::tr("No admin SSH account has been chosen.").into()))), cx);
                    }
                }
            }
            Msg::ElevationStart(target, keys) => {
                if let (Some(conn), Some(host), Some(payload)) = (self.conn.clone(), self.elevation_host().filter(|host| host.id == target.host).cloned(), elevation::PAYLOAD) {
                    let asked = target.clone();
                    cx.work(
                        move || {
                            let admin = crate::host_setup::elevation_admin(&host, &keys.admin, &keys.auth, payload)?;
                            let request = Request::ElevationPrepare { tree_id: asked.tree, handle: asked.handle, minutes: asked.minutes };
                            let reply = conn.call(request).map_err(elevation::Failure::Host)?;
                            let ResponseData::ElevationRun(run) = reply else {
                                return Err(elevation::Failure::Host("The host did not return a live run for elevation.".into()));
                            };
                            let result = admin.grant(&run);
                            let confirmed = conn.call(Request::ElevationFinish { generation: run.generation, completed: result.is_ok() }).map(|_| ()).map_err(elevation::Failure::Host);
                            result.and(confirmed)
                        },
                        move |result| Msg::ElevationResult(target, result),
                    );
                }
            }
            Msg::ElevationResult(target, result) => {
                if self.elevation_host().is_some_and(|host| host.id == target.host) {
                    match result {
                        Ok(()) => self.say(olo_kit::words::tr("Elevation confirmed").into(), false, cx),
                        Err(elevation::Failure::Admin(why)) => {
                            let guidance = match self.connection_name().in_sentence() {
                                Some(host) => olo_kit::tr!(
                                    "Use an SSH key from your SSH agent or Olo Passwords for an admin account on {}. Use the key from Set Up, or ask the host admin to authorize your key and verify sudo -n true.",
                                    host
                                ),
                                None => olo_kit::tr!(
                                    "Use an SSH key from your SSH agent or Olo Passwords for an admin account on this computer. Use the key from Set Up, or ask the host admin to authorize your key and verify sudo -n true."
                                ).to_owned(),
                            };
                            let detail = format!("{why}\n\n{guidance}");
                            let tell = cx.messenger();
                            olo_kit::widgets::alert::open_app_alert(olo_kit::words::tr("An admin SSH key is needed"), "stop", &detail, &["Cancel", "Choose SSH Key…"], move |button| {
                                if button == Some(1) {
                                    tell.send(Msg::ElevationPick(target.clone()));
                                }
                            });
                        }
                        Err(elevation::Failure::Host(why)) => {
                            olo_kit::widgets::alert::open_app_alert(olo_kit::words::tr("Couldn’t confirm elevation"), "stop", &olo_kit::words::of_said(&why), &["OK"], |_| {});
                        }
                    }
                }
            }
            Msg::ElevationPick(target) => self.open_elevation_admin(target, cx),
            Msg::ElevationEnd => {
                if let (Some(agent), Some(conn)) = (self.current_agent(), self.conn.clone())
                    && let Some(active) = elevation::active(&agent, (self.elevation_clock)()).cloned()
                {
                    let host = self.host_key();
                    cx.work(
                        move || conn.call(Request::ElevationEnd { tree_id: agent.tree_id, handle: agent.handle, generation: active.generation }).map(|_| ()),
                        move |result| Msg::ElevationEnded(host, result),
                    );
                }
            }
            Msg::ElevationEnded(host, result) => {
                if host == self.host_key()
                    && let Err(why) = result
                {
                    olo_kit::widgets::alert::open_app_alert(olo_kit::words::tr("Couldn’t confirm that elevation ended"), "stop", &olo_kit::words::of_said(&why), &["OK"], |_| {});
                }
            }
            Msg::ToggleTerminalLock => self.terminal.update(cx, |t, cx| t.toggle_lock(cx)),
            Msg::SendKey(key, said) => {
                if let Some(a) = self.current_agent() {
                    let done = olo_kit::tr!("{} sent to {}.", said, a.handle).to_owned();
                    self.run_daemon_action(Request::SendKey { tree_id: a.tree_id, handle: a.handle, key }, done, cx);
                }
            }
            Msg::OpenAdvanced => self.open_advanced(cx),
            Msg::StartupShown(key) => {
                self.startup_shown = key;
                cx.invalidate();
            }
            Msg::TableSorted(id, sort) => {
                match sort {
                    Some(sort) => self.table_sorts.insert(id.to_owned(), sort),
                    None => self.table_sorts.remove(id),
                };
                cx.invalidate();
            }
            Msg::AgentRowContext(row, at) => {
                if let Some(crate::sidebar_filter::RowKey::Screen(id)) = self.side_rows.get(row).map(|r| r.key.clone()) {
                    self.tree_screen_context(&id, at, cx);
                    return;
                }
                // (The row pressed is selected by then: its agent, or its file manager, is the
                // one shown.)
                self.handle(Msg::SelectAgentRow, cx);
                let menu = if self.selected_files.is_some() { Menu::new("").item("Close File Manager", "files.close") } else { self.agent_menu() };
                let reference = self.current_agent().map(|a| (self.reference_text(&a), a.handle));
                let view = cx.view_ref();
                olo_kit::menu::context_menu(cx, menu, at, move |command, wcx| {
                    if command == "agent.copy_reference" && let Some((text, handle)) = &reference {
                        view.send(wcx, Msg::CopyAgentReference { text: text.clone(), handle: handle.clone() });
                    } else {
                        view.send(wcx, Msg::RunCommand(command.to_owned()));
                    }
                });
            }
            Msg::SideListContext(at) => {
                let menu = side_new_menu(&self.menus(cx));
                let view = cx.view_ref();
                olo_kit::menu::context_menu(cx, menu, at, move |command, wcx| view.send(wcx, Msg::RunCommand(command.to_owned())));
            }
            Msg::RunCommand(command) => {
                self.command(&command, cx);
            }
            Msg::CopyAgentReference { text, handle } => self.copy_agent_reference(text, &handle, cx),
            Msg::HomeUpload(told) => self.home_upload_told(told, cx),
            Msg::FileManager(crate::file_manager::Told::Asked(source, handed)) => {
                if let Some(ask) = handed.take() {
                    self.file_manager_asked(source, ask, cx);
                }
            }
            Msg::FileManager(crate::file_manager::Told::Changed(changes)) => {
                for fm in &self.file_managers {
                    fm.view.send(cx, olo_folder_view::folder::FolderMsg::Changed(changes.clone()));
                }
            }
            Msg::FileManagersGone(host) => {
                if !self.file_managers.iter().any(|f| f.host == host) {
                    crate::file_manager::let_go(&host);
                }
            }
            Msg::NewFileManager => {
                if let Some(host) = self.connected_host_id.clone().or_else(|| self.config.active_host_id.clone()) {
                    let id = self.add_file_manager(&host, self.active_tree.clone(), crate::file_manager::home_of(&host), None, cx);
                    self.show_file_manager(id, cx);
                }
            }
            Msg::CompactAgent => {
                if let Some(a) = self.current_agent() {
                    self.run_daemon_action(Request::VerbCompact { tree_id: a.tree_id, handle: a.handle }, olo_kit::words::tr("Compact sent."), cx);
                }
            }
            Msg::AdoptFork => self.ask_change(true, cx),
            Msg::SetEffort(effort) => {
                if let Some(a) = self.current_agent() {
                    let said = if a.cli == CliKind::Codex { ActionSaid::CodexEffort } else { ActionSaid::Daemons { otherwise: olo_kit::words::tr("Effort updated.").into() } };
                    self.run_daemon_action(Request::VerbSetEffort { tree_id: a.tree_id, handle: a.handle, effort }, said, cx);
                }
            }
            Msg::DismissSelectedBoardEntries => {
                // (One goes at once, as Complete Item went, its owner told by the host where
                // that is an agent's harness; several only once the person has said so, the
                // question saying how many.)
                match self.selected_board_entries.as_slice() {
                    [] => {}
                    [one] => self.message(Msg::RemoveBoardEntry(one.clone()), cx),
                    several if self.pending_confirm.is_none() => {
                        self.pending_confirm = Some(ConfirmAction::DismissBoardEntries { ids: several.to_vec() });
                        cx.invalidate();
                    }
                    _ => {}
                }
            }
            Msg::RemoveBoardEntry(entry_id) => {
                if let Some(tid) = self.active_tree.clone() {
                    self.run_daemon_action(Request::BoardRemove { tree_id: tid, entry_id }, olo_kit::words::count(1, "Dismissed 1 item.", "Dismissed {n} items."), cx);
                }
            }
            Msg::Board(msg) => self.board_message(msg, cx),
            Msg::Pins(msg) => self.pins_message(msg, cx),
            Msg::Activity(msg) => self.activity_message(msg, cx),
            Msg::Attach(msg) => self.attach_message(msg, cx),
            Msg::ArrivalsDue => self.arrivals_due(cx),
            Msg::Arrival(event) => self.arrival_event(event, cx),
            Msg::VaultPicked => self.vault_picked(cx),
            Msg::Integrations(action) => self.integrations_action(action, cx),
            Msg::VaultSetUp => self.vault_set_up(cx),
            Msg::VaultSetUpWith(host, keys) if self.host_key() == host => self.run_vault_setup(Some(keys), cx),
            Msg::VaultSetUpWith(_, _) => {}
            Msg::VaultSetUpDone(host, result) if self.vault_setting_up.as_ref() == Some(&host) => {
                self.vault_setting_up = None;
                if self.host_key() == host {
                    match result {
                        Ok(true) => self.message(Msg::VaultRetry, cx),
                        Ok(false) => {}
                        Err(why) => self.say(olo_kit::tr!("Couldn’t set up the Vault. {}", olo_kit::words::of_said(&why)), true, cx),
                    }
                }
                cx.invalidate();
            }
            Msg::VaultSetUpDone(_, _) => {}
            Msg::VaultRetry => self.run_daemon_action(Request::VaultActivate, "", cx),
            Msg::VaultShareChoice(choice) => self.choose_vault_share(choice, cx),
            Msg::VaultShareAt { host, tree, items, share } => {
                if self.host_key() == host {
                    self.run_daemon_action(Request::VaultShare { tree_id: tree, item_ids: items, share }, "", cx);
                }
            }
            Msg::VaultContext(row, at) => self.vault_context(row, at, cx),
            Msg::JobsLoaded(visit, tree_id, jobs, slots, locks) => {
                if visit != self.connect_generation {
                    return;
                }
                self.jobs_answered(cx);
                if self.active_tree.as_deref() == Some(tree_id.as_str()) {
                    if let Some(jobs) = jobs {
                        self.jobs = jobs;
                    }
                    if let Some(slots) = slots {
                        self.slots = slots;
                    }
                    if let Some(locks) = locks {
                        self.locks = locks;
                    }
                    cx.invalidate();
                }
            }
            Msg::Ports(action) => self.port_action(action, cx),
            Msg::Jobs(msg) => self.jobs_message(msg, cx),
            Msg::Providers(msg) => self.providers_message(msg, cx),
            Msg::Accounts(e) => self.account_event(*e, cx),
            Msg::PoolStood(host_id, stood, asked) => self.pool_stood(host_id, stood, asked, cx),
            Msg::PoolInstalled(host_id, done) => self.pool_installed(host_id, done, cx),
            Msg::SkillsInstalled(host_id, cli, done) => self.skills_installed(host_id, cli, done, cx),
            Msg::Screens(msg) => self.screens_message(msg, cx),
            Msg::Files(msg) => self.files_message(msg, cx),
            Msg::Remove(msg) => self.remove_message(msg, cx),
            Msg::OpenSheet(sheet) => {
                self.sheet = sheet;
                if matches!(sheet, InlineSheet::FillScreenVault) {
                    self.ask_fill_items(true, cx);
                }
                cx.invalidate();
            }
            Msg::CloseSheet => {
                self.sheet = InlineSheet::None;
                // (What the daemon said its agent may type, forgotten with the sheet: kept,
                // an answer of nothing kept Fill Password… off once something was shared.)
                self.close_fill_sheet();
                cx.invalidate();
            }
            Msg::SubmitSheet => self.submit_screen_fill(cx),
            Msg::CancelConfirm => {
                self.pending_confirm = None;
                cx.invalidate();
            }
            Msg::ExecuteConfirm => {
                let Some(action) = self.pending_confirm.take() else { return };
                match action {
                    ConfirmAction::RemoveVaultItem { item_id, title, .. } => {
                        if let Some(tid) = self.active_tree.clone() {
                            self.run_daemon_action(Request::VaultRemove { tree_id: tid, item_id }, olo_kit::tr!("Removed “{}” from the Vault.", title), cx);
                        }
                    }
                    ConfirmAction::RemoveVaultItems { tree_id, item_ids } => {
                        let said = olo_kit::words::tr("Removed the selected Vault items.");
                        self.run_daemon_action(Request::VaultRemoveMany { tree_id, item_ids }, said, cx);
                    }
                    ConfirmAction::DeleteScreens { targets } => self.screens_delete(targets, cx),
                    ConfirmAction::CancelJobs { jobs } => {
                        let said = match jobs.as_slice() {
                            [(_, name)] => olo_kit::tr!("Cancelled the job {}.", name),
                            many => olo_kit::words::count(many.len() as u64, "Cancelled 1 job.", "Cancelled {n} jobs."),
                        };
                        self.run_daemon_actions(jobs.into_iter().map(|(job_id, _)| Request::JobCancel { job_id }).collect(), said, cx);
                    }
                    ConfirmAction::DismissBoardEntries { ids } => {
                        if let Some(tree_id) = self.active_tree.clone() {
                            let said = olo_kit::words::count(ids.len() as u64, "Dismissed 1 item.", "Dismissed {n} items.");
                            self.run_daemon_actions(ids.into_iter().map(|entry_id| Request::BoardRemove { tree_id: tree_id.clone(), entry_id }).collect(), said, cx);
                        }
                    }
                }
            }
            Msg::TrustHost(key) => match key.trust() {
                Ok(()) => self.message(Msg::RetryConnect, cx),
                Err(why) => {
                    self.connection_error = Some(why);
                    cx.invalidate();
                }
            },
            Msg::RetryConnect => {
                if let Some(hid) = self.config.active_host_id.clone().or_else(|| self.config.hosts.first().map(|h| h.id.clone())) {
                    self.reconnect_host(&hid, cx);
                }
            }
            Msg::ToggleStandaloneTheme(mode) => {
                if self.standalone {
                    theme::set_standalone_mode(mode);
                    self.config.standalone_theme = Some(if mode == ThemeMode::Dark { "dark".into() } else { "light".into() });
                    self.keep_settings(cx);
                    cx.invalidate();
                }
            }
            Msg::DesktopHeard { exists, newer } => {
                if self.desktop_heard_exists != exists || self.desktop_heard_newer != newer {
                    self.desktop_heard_exists = exists;
                    self.desktop_heard_newer = newer;
                    cx.invalidate();
                }
            }
            Msg::RunUpdateAction(action) => match action {
                crate::update_bar::UpdateAction::OpenSetupWizard => self.handle(Msg::UpdateHost, cx),
                crate::update_bar::UpdateAction::UpdateAgentScreens => {
                    self.tab = MainTab::Screens;
                    self.screens_begin(cx);
                    self.screens_message(crate::screens_tab::ScreensMsg::Update, cx);
                }
                crate::update_bar::UpdateAction::ShowScreensTab => {
                    self.tab = MainTab::Screens;
                    self.screens_begin(cx);
                    cx.invalidate();
                }
                crate::update_bar::UpdateAction::RetryHostSync => {
                    if let Some(conn) = self.conn.clone() {
                        cx.work(
                            move || {
                                let _ = conn.call(Request::HostSyncRetry);
                            },
                            |()| Msg::HostSyncRetried,
                        );
                    }
                }
                crate::update_bar::UpdateAction::OpenAboutOlo => {
                    if let Err(why) = crate::update_bar::open_software_update() {
                        self.say(why, true, cx);
                    }
                }
            },
            Msg::HostSyncRetried => {}
        }
    }
}

impl ArmadaApp {
    /// The page where the host can't be reached: a host key to check, or the card that says
    /// so, in the page's own `page_w` × `page_h`. Where the card is taller than the page at
    /// its width (a horizontal third, 138 to 142 points), it is laid out again, as much wider
    /// as its words need to fit, to the page's sides; and where that isn't enough, the error,
    /// the words of no set length, has the lines that are left, its whole in its tip, to
    /// agents and in Manage Hosts. Held at 520 points and never shorter, a two- or three-line
    /// error ran it 5 to 19 points past the page's foot (found-6).
    fn build_disconnected_alert(&self, cx: &mut Cx<Self>, page_w: f32, page_h: f32) -> Element {
        if self.config.active_host_id.as_deref().is_some_and(|id| self.connections.paused(id)) {
            return div()
                .size_full()
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap(px(m::SPACING))
                .child(StringView::new("Disconnected"))
                .child(Button::new("Connect").default(self.page_default()).on_click(cx.msg(Msg::RetryConnect)))
                .into_element();
        }
        let p = theme::palette();
        // (A host whose key this computer has never seen: its fingerprint, to check and trust.)
        // (Laid out for the page's own size, as the card below is: `KeyCard::fitted`.)
        if let Some(key) = self.connection_error.as_deref().and_then(crate::transport::HostKey::in_error) {
            let (width, fit) = crate::host_wizard::KeyCard::fitted(&key, page_w, page_h);
            let alert = crate::host_wizard::unknown_host_alert(&key, cx.msg(Msg::OpenManageHosts), cx.msg(Msg::TrustHost(Box::new(key.clone()))), fit);
            return div()
                .size_full()
                .flex()
                .flex_col()
                .items_center()
                .px(px(m::SECTION))
                .child(div().flex_1())
                .child(div().w_full().max_w(px(width)).flex_shrink_0().child(alert))
                .child(div().flex_1())
                .child(div().flex_1())
                .into_element();
        }
        let active = self.config.active_host_id.as_deref().and_then(|id| self.config.hosts.iter().find(|h| h.id == id));
        let title = match HostName::of(active) {
            HostName::Here => olo_kit::tr!("Can’t Reach Olo Agent Armada on This Computer").to_owned(),
            HostName::Named(name) => olo_kit::tr!("Can’t Reach {}", name),
            HostName::Unknown => olo_kit::tr!("Can’t Reach {}", "olo-armadad"),
        };

        const SAID: &str = "Olo Agent Armada couldn’t connect to the host daemon. Click Set Up Host… to launch the guided setup wizard, or open Manage Hosts… to connect to another machine.";
        // (Its width: 520 where the page has that, wider where it is too short for it.)
        let (least, widest) = ((page_w - 2.0 * m::SECTION).min(520.0), page_w - 2.0 * m::SECTION);
        let (shown_title, said) = (olo_kit::words::of(title.clone()), olo_kit::words::of(SAID));
        // (The connection's words, kept in English where they are matched and read back (a
        // host's key in them): in the person's language on the card, measured as drawn.)
        let error_said = self.connection_error.as_deref().map(olo_kit::words::of_said);
        let measure = |width: f32| DisconnectedCard::measure(&shown_title, &said, error_said.as_deref(), width);
        let mut width = least;
        let mut card = measure(width);
        while card.height(usize::MAX) > page_h && width < widest {
            width = (width + 20.0).min(widest);
            card = measure(width);
        }
        let error_lines = (card.height(usize::MAX) > page_h).then(|| (1..card.error_rows).rev().find(|&n| card.height(n) <= page_h).unwrap_or(1));

        let mut body_els: Vec<Element> = vec![StringView::new(SAID).small(true).dim(true).wrap(true).into_element()];
        if let Some(err) = error_said {
            let error = StringView::new(err).mono(true).small(true).dim(true);
            body_els.push(
                match error_lines {
                    Some(lines) => error.lines(lines),
                    None => error.wrap(true),
                }
                .into_element(),
            );
        }

        let active_is_local = self.config.active_host_id.as_deref().and_then(|id| self.config.hosts.iter().find(|h| h.id == id)).is_some_and(HostEntry::is_local);
        let manage = Button::new("Manage Hosts…").on_click(cx.msg(Msg::OpenManageHosts));
        let retry = Button::new("Try Again").on_click(cx.msg(Msg::RetryConnect));
        let setup = Button::new("Set Up Host…").default(self.page_default()).on_click(cx.msg(Msg::OpenSetupWizard(active_is_local)));
        let actions = match card.actions {
            DisconnectedActions::Row => div().w_full().flex().flex_row().items_center().justify_between().child(manage).child(button_row().child(retry).child(setup)),
            DisconnectedActions::Pair => {
                div().w_full().flex().flex_col().gap(px(m::TIGHT)).child(div().w_full().flex().flex_row().child(manage)).child(button_row().w_full().child(retry).child(setup))
            }
            DisconnectedActions::Column(width) => {
                // The default button reserves the ring on both sides.
                let ring = px(if self.page_default() { olo_kit::widgets::DEFAULT_RING } else { 0.0 });
                div()
                    .w_full()
                    .flex()
                    .flex_col()
                    .items_end()
                    .gap(px(m::TIGHT))
                    .child(div().pr(ring).child(manage.min_width(width)))
                    .child(div().pr(ring).child(retry.min_width(width)))
                    .child(setup.min_width(width))
            }
        };

        let alert = beos_alert_card("disconnected-alert", "stop", p.failure, title, body_els, actions);

        div()
            .size_full()
            .flex()
            .flex_col()
            .items_center()
            .px(px(m::SECTION))
            .child(div().flex_1())
            .child(div().w_full().max_w(px(width)).flex_shrink_0().child(alert))
            .child(div().flex_1())
            .child(div().flex_1())
            .into_element()
    }

    fn build_confirm_alert_for_tab(&self, tab: MainTab, cx: &mut Cx<Self>) -> Option<Element> {
        let action = self.pending_confirm.as_ref()?;
        let (title, detail, confirm_label): (String, String, SharedString) = match (tab, action) {
            (MainTab::Vault, ConfirmAction::RemoveVaultItem { title, said, .. }) => (olo_kit::tr!("Remove “{}” from the Vault?", title), (*said).to_owned(), "Remove Item".into()),

            (MainTab::Vault, ConfirmAction::RemoveVaultItems { item_ids, .. }) => (
                olo_kit::tr!("Remove {} Vault items?", item_ids.len()),
                olo_kit::words::tr("The selected items will be removed from the project’s Vault.").to_owned(),
                "Remove Items".into(),
            ),
            (MainTab::Board, ConfirmAction::CancelJobs { jobs }) => match jobs.as_slice() {
                [(_, name)] => (
                    olo_kit::tr!("Cancel the job {}?", name).to_owned(),
                    olo_kit::words::tr("Its program is stopped where it runs, or, waiting for its turn, it waits no more. What it wrote is kept.").to_owned(),
                    olo_kit::words::tr("Cancel Job").into(),
                ),
                many => (
                    olo_kit::words::count(many.len() as u64, "Cancel 1 job?", "Cancel {n} jobs?"),
                    olo_kit::words::tr("Their programs are stopped where they run, and those waiting for their turn wait no more. What they wrote is kept.").to_owned(),
                    olo_kit::words::count(many.len() as u64, "Cancel 1 Job", "Cancel {n} Jobs").into(),
                ),
            },
            (MainTab::Board, ConfirmAction::DismissBoardEntries { ids }) => (
                olo_kit::words::count(ids.len() as u64, "Dismiss 1 item?", "Dismiss {n} items?"),
                // (Whether their owners are told is the host's: one from before it told them
                // didn't. Said in the skill and `oa help`, not here.)
                olo_kit::words::tr("They leave the board.").to_owned(),
                olo_kit::words::count(ids.len() as u64, "Dismiss 1 Item", "Dismiss {n} Items").into(),
            ),
            (MainTab::Screens, ConfirmAction::DeleteScreens { targets }) => match targets.screens.as_slice() {
                [one] => (
                    olo_kit::tr!("Delete the Screen “{}”?", one.shown),
                    olo_kit::words::tr("The screen’s history and pictures will be deleted. Its Chrome profile and other files will go to Trash on the host.").to_owned(),
                    olo_kit::words::tr("Delete Screen").into(),
                ),
                // (Each named, five of them and how many more, once.)
                many => {
                    let names: Vec<&str> = many.iter().take(5).map(|screen| screen.shown.as_str()).collect();
                    let named = match (names.split_last(), many.len().saturating_sub(5)) {
                        (Some((last, rest)), 0) => olo_kit::tr!("{} and {}", rest.join(", "), last),
                        (_, more) => olo_kit::tr!("{} and {} more", names.join(", "), more),
                    };
                    (
                        olo_kit::words::count(many.len() as u64, "Delete 1 screen?", "Delete {n} screens?"),
                        olo_kit::tr!("The histories and pictures of {} will be deleted. Each screen’s Chrome profile and other files will go to Trash on the host.", named),
                        olo_kit::words::count(many.len() as u64, "Delete 1 Screen", "Delete {n} Screens").into(),
                    )
                }
            },
            _ => return None,
        };

        // (Not "Cancel" beside "Cancel Job": which of the two cancels the job? The keeping
        // answer the default, Return's and Escape's, on the right, for each: a stray Return
        // stopped a long build, removed a Vault item, dismissed board items or deleted a
        // screen, which nothing takes back, as Remove Agent's alert never makes Remove the
        // default.)
        let keep = if matches!(action, ConfirmAction::CancelJobs { .. }) { "Don’t Cancel" } else { "Cancel" };
        let actions = keep_or_go(cx, Button::new(confirm_label).on_click(cx.msg(Msg::ExecuteConfirm)), keep, Msg::CancelConfirm);

        Some(beos_alert_card("inline-confirm-alert", "warning", WARNING_AMBER, title, vec![StringView::new(detail).small(true).dim(true).wrap(true).into_element()], actions))
    }

    /// The host the app is connected to, or connecting to, by the name the person gave
    /// it: for words about the connection.
    fn host_label(&self) -> Option<String> {
        self.connection_host().map(|h| h.shown_label().trim().to_owned()).filter(|l| !l.is_empty())
    }

    fn connection_host(&self) -> Option<&HostEntry> {
        let id = if self.connecting { self.config.active_host_id.as_deref() } else { self.connected_host_id.as_deref().or(self.config.active_host_id.as_deref()) }?;
        self.config.hosts.iter().find(|h| h.id == id)
    }

    fn connection_name(&self) -> HostName {
        HostName::of(self.connection_host())
    }

    fn build_bottom_status_bar(&self, win_w: f32, inset: f32, cx: &Cx<Self>) -> Element {
        let p = theme::palette();
        // (Connecting first: while it connects again the line said the last count and
        // version, as if all were well, for as long as the tries took.)
        let left_text = if self.connecting {
            match (self.connection_name(), self.reconnect_try > 0) {
                (HostName::Here, true) => olo_kit::tr!("Reconnecting on this computer…").to_owned(),
                (HostName::Here, false) => olo_kit::tr!("Connecting on this computer…").to_owned(),
                (HostName::Named(host), true) => olo_kit::tr!("Connecting to {} again…", host),
                (HostName::Named(host), false) => olo_kit::tr!("Connecting to {}…", host),
                (HostName::Unknown, true) => olo_kit::tr!("Connecting again…").to_owned(),
                (HostName::Unknown, false) => olo_kit::tr!("Connecting…").to_owned(),
            }
        } else if self.is_disconnected() {
            olo_kit::words::tr("Not connected").into()
        } else if let Some(st) = &self.status {
            // (The person the app is signed in as, as the host names what they do; the host's
            // account where the app gives no handle. Then how many agents are live.)
            let me = self.config.user.handle.trim();
            let who = if me.is_empty() { st.user.as_str() } else { me };
            olo_kit::tr!("{} · {} live · v{}", who, st.live_agents, st.version)
        } else {
            olo_kit::words::tr("Local or SSH+QUIC via op://").into()
        };
        let left_color = style::secondary_text(&p);

        let failure_ink = style::c(olo_theme::readable(p.failure, p.panel_background, 4.5));
        // (The bar's hint while its field holds a harness's own command, on the tab it's
        // on, under what is said for a moment.)
        let hint = match self.tab {
            MainTab::Agent => self.command_hint(message_row::MessageFrom::Agent, cx),
            MainTab::Board => self.command_hint(message_row::MessageFrom::Status, cx),
            MainTab::Pins if self.pins_bar_drawn => self.command_hint(message_row::MessageFrom::Pins, cx),
            _ => None,
        };
        // (`now`: said for now, the hint, the connection's trouble unless it is being
        // connected again, which the left says; not who else is here.)
        let (right_text, right_color, right_tip, now) = if let Some((text, is_err)) = &self.toast {
            (text.clone(), if *is_err { failure_ink } else { style::secondary_text(&p) }, None, true)
        } else if let Some(hint) = hint {
            (hint, style::secondary_text(&p), None, true)
        } else if self.waiting_said {
            let waiting = match self.connection_name() {
                HostName::Here => olo_kit::tr!("Waiting for this computer…").to_owned(),
                HostName::Named(host) => olo_kit::tr!("Waiting for {}…", host),
                HostName::Unknown => olo_kit::tr!("Waiting for the host…").to_owned(),
            };
            (waiting, style::secondary_text(&p), None, true)
        } else if self.reconnect_try > 0 {
            (self.connection_name().trouble(""), failure_ink, None, false)
        } else if let Some(trouble) = &self.call_trouble {
            // (In a person's words, the transport's in its tip: the line said "QUIC read:
            // connection lost", "Resource temporarily unavailable (os error 11)".)
            (self.connection_name().trouble(trouble), failure_ink, Some(olo_kit::words::of_said(trouble)), !self.connecting)
        } else {
            // (Who else is here is their marks, at the line's end: below.)
            (String::new(), style::secondary_text(&p), None, false)
        };
        // (Too narrow for both, a vertical third: what is said now takes the line, and the
        // count and version come back when it goes. The line said nothing there of a host
        // that didn't answer.)
        let narrow = win_w < 480.0;
        let (left_text, left_color, left_tip) = if narrow && now && !right_text.is_empty() { (right_text.clone(), right_color, right_tip.clone()) } else { (left_text, left_color, None) };
        let said = |text: String, color, right: bool, tip: Option<String>| {
            let shown = StringView::new(text).small(true).color(color).cut_words(true).right(right).height(16.0).into_element();
            match tip {
                Some(tip) => olo_kit::tip::on(shown, "armada-status-trouble", tip),
                None => shown,
            }
        };

        let bg = canvas(|g, b| {
            let p = theme::palette();
            style::fill_rect(g, b, style::c(p.panel_background));
            let line = style::c(olo_theme::mix(p.panel_background, p.panel_text, 0.14));
            style::hline(g, b.left(), b.right(), b.top(), line);
        })
        .paint_key(style::key("armada-status-bar"))
        .absolute()
        .inset_0();

        let mut row = div()
            .relative()
            .w_full()
            .px(px(inset))
            .py(px(3.0))
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .gap(px(m::SPACING))
            .flex_shrink_0()
            .child(bg)
            .child(div().flex_1().min_w_0().child(said(left_text, left_color, false, left_tip)));
        // (Who else is connected: their marks at the line's end, pressed for the list of
        // them, each mark's tip the person. Alone, nothing: the line as it was.)
        let marks = if self.conn.is_some() { self.people.marks() } else { &[] };
        let who_w = if marks.is_empty() { 0.0 } else { olo_kit::person::StackButton::width(marks.len()) + m::SPACING };
        if !right_text.is_empty() && !narrow {
            // (As wide as it is, to three fifths of the row, then cut where a word ends, its
            // whole in a tip: a long one, an error the host's shell said, ran off the
            // window's edge, the host's line squeezed to "…" beside it.)
            let room = (win_w - 2.0 * inset - m::SPACING - who_w).max(0.0);
            let natural = f32::from(style::text_width(right_text.clone(), style::SMALL_SIZE, style::ui_font(FontWeight::NORMAL))) + 1.0;
            row = row.child(div().flex_shrink_0().w(px(natural.min(room * 0.6))).child(said(right_text, right_color, true, right_tip)));
        }
        if !marks.is_empty() {
            let names: Vec<&str> = marks.iter().map(|s| s.name.as_ref()).collect();
            let label = olo_kit::tr!("Who’s Here: {}", names.join(", ")).to_owned();
            let view = cx.view_ref();
            let who = olo_kit::person::StackButton::new("armada-who", label, marks.to_vec()).on_click(move |_, wcx| {
                let at = wcx.listener_bounds();
                view.send(wcx, Msg::WhosHere(at));
            });
            // (Its marks at the line's inset, as its words are at the other end: the face
            // reaches past them.)
            row = row.child(div().flex_shrink_0().mr(px(-olo_kit::person::STACK_BUTTON_PAD)).child(who));
        }
        row.into_element()
    }
}

/// Keep the default local label out of sentences. German needs “diesem
/// Computer” after “auf”, but the host picker says “Dieser Computer”.
#[derive(Clone)]
pub(crate) enum HostName {
    Here,
    Named(String),
    Unknown,
}

impl HostName {
    fn of(host: Option<&HostEntry>) -> Self {
        match host {
            Some(h) if h.is_this_computer() => Self::Here,
            Some(h) if !h.label.trim().is_empty() => Self::Named(h.label.trim().to_owned()),
            _ => Self::Unknown,
        }
    }

    /// A name for a sentence about a host. None selects the whole local sentence.
    fn in_sentence(&self) -> Option<&str> {
        match self {
            Self::Here => None,
            Self::Named(name) => Some(name),
            Self::Unknown => Some(olo_kit::tr!("this host")),
        }
    }

    fn trouble(&self, words: &str) -> String {
        match (self, transport::unanswered(words)) {
            (Self::Here, true) => olo_kit::tr!("This computer didn’t answer").to_owned(),
            (Self::Here, false) => olo_kit::tr!("Lost the connection to this computer").to_owned(),
            (Self::Named(name), true) => olo_kit::tr!("{} didn’t answer", name),
            (Self::Named(name), false) => olo_kit::tr!("Lost the connection to {}", name),
            (Self::Unknown, true) => olo_kit::tr!("The host didn’t answer").to_owned(),
            (Self::Unknown, false) => olo_kit::tr!("Lost the connection to the host").to_owned(),
        }
    }
}

/// Sleek 32pt standalone CSD titlebar rendered ONLY on CSD-only Linux Wayland
/// desktops (GNOME / Mutter) where no compositor window decoration exists.
/// How tall the title bar of a window drawn standalone is.
const CSD_BAR_HEIGHT: f32 = 32.0;

fn build_standalone_csd_bar_titled<V: View>(title: &str, cx: &mut Cx<V>) -> Element {
    let title_str = title.to_owned();
    let bg = canvas(|g, b| {
        let p = theme::palette();
        let bar_bg =
            if p.mode == ThemeMode::Dark { style::c(olo_theme::mix(p.panel_background, olo_theme::BLACK, 0.22)) } else { style::c(olo_theme::mix(p.panel_background, olo_theme::BLACK, 0.06)) };
        style::fill_rect(g, b, bar_bg);
        let sep = style::c(olo_theme::mix(p.panel_background, p.panel_text, 0.16));
        style::hline_above(g, b.left(), b.right(), b.bottom(), sep);
    })
    .paint_key(style::key("standalone-csd-bar"))
    .absolute()
    .inset_0();

    let app_icon = canvas(|g, b| {
        icons::paint(g, b, "agent-armada");
    })
    .paint_key(style::key("csd-app-icon"))
    .w(px(16.0))
    .h(px(16.0))
    .flex_shrink_0();

    let drag_region = div()
        .flex_1()
        .min_w_0()
        .h_full()
        .flex()
        .flex_row()
        .items_center()
        .gap(px(8.0))
        .on_mouse_down(MouseButton::Left, |_, wcx| {
            wcx.start_window_move();
        })
        .child(app_icon)
        .child(StringView::new(title_str).bold(true).height(28.0));

    let close_btn = Button::new("×").id("csd-close-btn").small().tip("Close Window").on_click(cx.listener(|_, _, wcx| wcx.close_window()));

    div()
        .relative()
        .w_full()
        .h(px(CSD_BAR_HEIGHT))
        .px(px(10.0))
        .flex()
        .flex_row()
        .items_center()
        .justify_between()
        .gap(px(8.0))
        .flex_shrink_0()
        .child(bg)
        .child(drag_region)
        .child(close_btn)
        .into_element()
}

pub(crate) fn is_standalone_csd_env() -> bool {
    let standalone = std::env::args().skip(1).any(|a| a == "--standalone") || std::env::var_os("OLO_SOCKET").is_none_or(|v| v.is_empty());
    needs_standalone_csd(standalone)
}

/// A change to the terminals' look, from the View menu.
#[derive(Clone)]
enum TerminalLook {
    Bigger,
    Smaller,
    DefaultSize,
    Scheme(olo_rex_term::settings::SchemeChoice),
    /// One of Olo's terminal themes by its id, or the look's own.
    Colors(Option<String>),
}

/// Bytes typed into an agent's or a terminal's PTY.
struct PtyWrite {
    tree_id: String,
    handle: String,
    bytes: Vec<u8>,
    /// Its number among what is typed in that terminal (the view's own count: what its
    /// predictions are told of by); 0 for what isn't typing (a mouse report).
    typed: u64,
    /// The terminal it was typed in, as the app knew it: sent again after a reconnect, it
    /// is written there or nowhere (it went to whatever terminal had the name then: another
    /// started in its place, or another host's, chosen meanwhile).
    pty_id: Option<String>,
    /// The host it was typed for ([`ArmadaApp::host_key`]): sent to that one or none. (Typed
    /// as another host was chosen, it waited for a connection, and went in plain to the new
    /// host's terminal of the same name.)
    host: String,
    /// The keys pressed among `bytes` (their spans in them), for the host's terminal to put
    /// as its program asked to be told them.
    keys: Vec<olo_armada_proto::PtyKey>,
    /// Shared with the selected agent until the host denies access.
    revoked: Option<Arc<std::sync::atomic::AtomicBool>>,
}

/// What the writer says of what was typed, for the terminal's predictions (a letter is
/// drawn ahead of the host's echo, and checked against it) and for the person.
#[derive(Clone)]
enum TypingTold {
    /// What was typed in a terminal up to this number leaves for the host now.
    Went(String, String, String, u64),
    /// The host has taken it.
    Answered(String, String, String, u64),
    /// It reached no host, and was given up.
    Lost(String),
    /// The terminal it was typed in had ended (another of its name may be there): nothing
    /// was written.
    Gone(String, String, String),
}

/// The connection the app's one writer of terminal input types through: whichever the app
/// has now, with the host it is to ([`ArmadaApp::host_key`]), none between two. Updating it
/// wakes the writer thread immediately so pending keys flush onto the new connection.
struct TypingSlot {
    conn: olo_sync::Mutex<Option<(Arc<ArmadaConn>, String)>>,
    wake: olo_sync::Mutex<Option<std::sync::mpsc::Sender<WriterEvent>>>,
}

impl TypingSlot {
    fn new() -> TypingConn {
        Arc::new(Self { conn: olo_sync::Mutex::new(None), wake: olo_sync::Mutex::new(None) })
    }

    fn set(&self, next: Option<(Arc<ArmadaConn>, String)>) {
        *self.conn.lock().unwrap_or_else(|e| e.into_inner()) = next;
        if let Some(tx) = self.wake.lock().unwrap_or_else(|e| e.into_inner()).as_ref() {
            let _ = tx.send(WriterEvent::ConnChanged);
        }
    }

    fn get(&self) -> Option<(Arc<ArmadaConn>, String)> {
        self.conn.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    fn attach_wake(&self, tx: std::sync::mpsc::Sender<WriterEvent>) {
        *self.wake.lock().unwrap_or_else(|e| e.into_inner()) = Some(tx);
    }
}

type TypingConn = Arc<TypingSlot>;

/// Events handled by the pipelined terminal input writer (`pty_writer`).
enum WriterEvent {
    Input(PtyWrite),
    ConnChanged,
    Reply(u64, Box<olo_armada_proto::RpcReply>),
    Broken(u64),
    Quit,
}

/// How long what was typed waits for a connection that takes it before it is given up
/// and said (a daemon being updated is back in a second or two; a host gone is gone).
const TYPING_WAITS: std::time::Duration = std::time::Duration::from_secs(20);

/// How long an open pipelined stream may go without answering its oldest unacknowledged
/// write before the writer assumes the stream broke, opens a new one, and resends every
/// unacknowledged `seq` in order: `clamp(max(6 * srtt, 4 * srtt + 1 s), 2 s, 10 s)` (with a
/// 4 s floor while the first reply on a newly opened remote bridge is pending). Keys go out
/// immediately without waiting for replies, so this only governs silent-stream teardown.
fn pipe_reply_wait(srtt: std::time::Duration, opening: bool) -> std::time::Duration {
    let floor = if opening { std::time::Duration::from_secs(4) } else { std::time::Duration::from_secs(2) };
    let scaled = srtt.saturating_mul(6).max(srtt.saturating_mul(4) + std::time::Duration::from_secs(1));
    scaled.clamp(floor, std::time::Duration::from_secs(10))
}

/// The app's one writer of terminal input, for as long as the app runs: pipelines each key
/// (or burst already queued) immediately onto one ordered RPC pipe without waiting for
/// earlier answers. Answers acknowledge `seq`s in order; unacknowledged `seq`s are kept and
/// resent in order on a fresh pipe if the stream breaks or an answer is overdue by
/// [`pipe_reply_wait`]. The daemon deduplicates by `(writer, seq)` so nothing typed is lost,
/// doubled, or out of order. `told` reports sends, acknowledgements, ended PTYs, and
/// [`TypingTold::Lost`] when nothing takes input within [`TYPING_WAITS`].
fn pty_writer(through: TypingConn, told: impl Fn(TypingTold) + Send + 'static) -> std::sync::mpsc::Sender<PtyWrite> {
    pty_writer_with(through, crate::keys_channel::writer_id().to_owned(), TYPING_WAITS, told)
}

fn pty_writer_with(through: TypingConn, writer: String, give_up_after: std::time::Duration, told: impl Fn(TypingTold) + Send + 'static) -> std::sync::mpsc::Sender<PtyWrite> {
    use std::collections::VecDeque;
    use std::time::{Duration, Instant};

    struct PendingWrite {
        seq: u64,
        tree_id: String,
        handle: String,
        typed: u64,
        host: String,
        request: Request,
        revoked: Option<Arc<std::sync::atomic::AtomicBool>>,
        started: Instant,
    }

    struct InFlight {
        rpc_id: u64,
        seq: u64,
        tree_id: String,
        handle: String,
        typed: u64,
        host: String,
        request: Request,
        revoked: Option<Arc<std::sync::atomic::AtomicBool>>,
        started: Instant,
        sent_at: Instant,
        opening: bool,
    }

    let (in_tx, in_rx) = std::sync::mpsc::channel::<PtyWrite>();
    let (ev_tx, ev_rx) = std::sync::mpsc::channel::<WriterEvent>();
    through.attach_wake(ev_tx.clone());

    let ev_tx_in = ev_tx.clone();
    let _ = std::thread::Builder::new().name("armada-pty-in".into()).spawn(move || {
        while let Ok(w) = in_rx.recv() {
            if ev_tx_in.send(WriterEvent::Input(w)).is_err() {
                break;
            }
        }
        let _ = ev_tx_in.send(WriterEvent::Quit);
    });

    let spawned = std::thread::Builder::new().name("armada-pty-input".into()).spawn(move || {
        let mut seq = 0u64;
        let mut pipe_id = 0u64;
        let mut pipe: Option<crate::transport::RpcPipe> = None;
        let mut srtt = Duration::from_millis(50);
        let mut last_progress: Option<Instant> = None;
        let mut in_flight: VecDeque<InFlight> = VecDeque::new();
        let mut pending: VecDeque<PendingWrite> = VecDeque::new();
        let mut backlog: VecDeque<WriterEvent> = VecDeque::new();
        let mut retry_at: Option<Instant> = None;
        let mut consecutive_breaks = 0u32;

        let requeue_in_flight = |in_flight: &mut VecDeque<InFlight>, pending: &mut VecDeque<PendingWrite>| {
            while let Some(item) = in_flight.pop_back() {
                pending.push_front(PendingWrite {
                    seq: item.seq,
                    tree_id: item.tree_id,
                    handle: item.handle,
                    typed: item.typed,
                    host: item.host,
                    request: item.request,
                    revoked: item.revoked,
                    started: item.started,
                });
            }
        };

        let drop_all = |pipe: &mut Option<crate::transport::RpcPipe>,
                        pipe_id: &mut u64,
                        in_flight: &mut VecDeque<InFlight>,
                        pending: &mut VecDeque<PendingWrite>,
                        last_progress: &mut Option<Instant>,
                        retry_at: &mut Option<Instant>,
                        consecutive_breaks: &mut u32| {
            *pipe = None;
            *pipe_id += 1;
            let host = in_flight.front().map(|f| &f.host).or_else(|| pending.front().map(|p| &p.host)).cloned();
            in_flight.clear();
            pending.clear();
            *last_progress = None;
            *retry_at = None;
            *consecutive_breaks = 0;
            if let Some(host) = host {
                told(TypingTold::Lost(host));
            }
        };

        let flush = |pipe: &mut Option<crate::transport::RpcPipe>,
                     pipe_id: &mut u64,
                     srtt: &mut Duration,
                     last_progress: &mut Option<Instant>,
                     in_flight: &mut VecDeque<InFlight>,
                     pending: &mut VecDeque<PendingWrite>,
                     retry_at: &mut Option<Instant>,
                     consecutive_breaks: &mut u32| {
            let now = Instant::now();
            let expired = in_flight.front().is_some_and(|f| now >= f.started + give_up_after) || pending.front().is_some_and(|p| now >= p.started + give_up_after);
            if expired {
                drop_all(pipe, pipe_id, in_flight, pending, last_progress, retry_at, consecutive_breaks);
                return;
            }

            let Some((conn, host)) = through.get() else {
                if pipe.is_some() {
                    *pipe = None;
                    *pipe_id += 1;
                    *last_progress = None;
                    requeue_in_flight(in_flight, pending);
                }
                return;
            };

            if pipe.as_ref().is_some_and(|p| !Arc::ptr_eq(p.conn(), &conn)) {
                *pipe = None;
                *pipe_id += 1;
                *last_progress = None;
                *srtt = conn.round_trip();
                *retry_at = None;
                *consecutive_breaks = 0;
                requeue_in_flight(in_flight, pending);
            } else if pipe.is_none() && in_flight.is_empty() && *consecutive_breaks == 0 {
                *srtt = conn.round_trip();
            }

            while pending.front().is_some_and(|item| item.revoked.as_ref().is_some_and(|flag| flag.load(std::sync::atomic::Ordering::Acquire))) {
                pending.pop_front();
            }
            while pending.front().is_some_and(|item| item.host != host) {
                let dropped = pending.pop_front().unwrap();
                while pending.front().is_some_and(|item| item.host == dropped.host) {
                    pending.pop_front();
                }
                told(TypingTold::Lost(dropped.host));
            }

            if pending.is_empty() {
                return;
            }
            if retry_at.is_some_and(|at| now < at) {
                return;
            }
            *retry_at = None;

            if pipe.is_none() {
                *pipe_id += 1;
                let this_pipe = *pipe_id;
                let cb_tx = ev_tx.clone();
                let open_wait = pipe_reply_wait(*srtt, conn.opens_remote_bridge());
                match conn.open_rpc_pipe(open_wait, move |ev| match ev {
                    crate::transport::PipeEvent::Reply(reply) => {
                        let _ = cb_tx.send(WriterEvent::Reply(this_pipe, reply));
                    }
                    crate::transport::PipeEvent::Broken(why) => {
                        tracing::debug!("terminal input pipe broken: {why}");
                        let _ = cb_tx.send(WriterEvent::Broken(this_pipe));
                    }
                }) {
                    Ok(opened) => {
                        *pipe = Some(opened);
                        *last_progress = None;
                    }
                    Err(_) => {
                        *consecutive_breaks = consecutive_breaks.saturating_add(1);
                        *retry_at = Some(Instant::now() + Duration::from_millis(200));
                        return;
                    }
                }
            }

            while let Some(item) = pending.pop_front() {
                if item.revoked.as_ref().is_some_and(|flag| flag.load(std::sync::atomic::Ordering::Acquire)) {
                    continue;
                }
                if item.host != host {
                    told(TypingTold::Lost(item.host));
                    continue;
                }
                let Some(p) = pipe.as_ref() else {
                    pending.push_front(item);
                    break;
                };
                let opening = last_progress.is_none() && in_flight.is_empty() && p.conn().opens_remote_bridge();
                match p.send(item.request.clone()) {
                    Ok(rpc_id) => {
                        in_flight.push_back(InFlight {
                            rpc_id,
                            seq: item.seq,
                            tree_id: item.tree_id,
                            handle: item.handle,
                            typed: item.typed,
                            host: item.host,
                            request: item.request,
                            revoked: item.revoked,
                            started: item.started,
                            sent_at: Instant::now(),
                            opening,
                        });
                    }
                    Err(_) => {
                        pending.push_front(item);
                        requeue_in_flight(in_flight, pending);
                        *pipe = None;
                        *pipe_id += 1;
                        *last_progress = None;
                        *consecutive_breaks = consecutive_breaks.saturating_add(1);
                        *retry_at = Some(Instant::now() + Duration::from_millis(200));
                        break;
                    }
                }
            }
        };

        loop {
            let next_due = || -> Option<Instant> {
                let mut due = retry_at;
                let mut consider = |t: Instant| {
                    due = Some(due.map_or(t, |cur| cur.min(t)));
                };
                if let Some(front) = in_flight.front() {
                    let base = last_progress.map_or(front.sent_at, |p| p.max(front.sent_at));
                    consider(base + pipe_reply_wait(srtt, front.opening));
                    consider(front.started + give_up_after);
                } else if let Some(front) = pending.front() {
                    consider(front.started + give_up_after);
                }
                due
            };

            let ev = if let Some(ev) = backlog.pop_front() {
                Some(ev)
            } else {
                match next_due() {
                    None => match ev_rx.recv() {
                        Ok(ev) => Some(ev),
                        Err(_) => break,
                    },
                    Some(due) => {
                        let wait = due.saturating_duration_since(Instant::now());
                        if wait.is_zero() {
                            None
                        } else {
                            match ev_rx.recv_timeout(wait) {
                                Ok(ev) => Some(ev),
                                Err(std::sync::mpsc::RecvTimeoutError::Timeout) => None,
                                Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break,
                            }
                        }
                    }
                }
            };

            match ev {
                Some(WriterEvent::Quit) => break,
                Some(WriterEvent::ConnChanged) => {
                    retry_at = None;
                    consecutive_breaks = 0;
                    flush(&mut pipe, &mut pipe_id, &mut srtt, &mut last_progress, &mut in_flight, &mut pending, &mut retry_at, &mut consecutive_breaks);
                }
                Some(WriterEvent::Input(mut write)) => {
                    while let Ok(next) = ev_rx.try_recv() {
                        match next {
                            WriterEvent::Input(more) if more.tree_id == write.tree_id && more.handle == write.handle && more.pty_id == write.pty_id && more.host == write.host
                                && match (&more.revoked, &write.revoked) {
                                    (Some(a), Some(b)) => Arc::ptr_eq(a, b),
                                    (None, None) => true,
                                    _ => false,
                                } => {
                                let shift = write.bytes.len() as u32;
                                write.keys.extend(more.keys.into_iter().map(|k| olo_armada_proto::PtyKey { at: k.at + shift, ..k }));
                                write.bytes.extend_from_slice(&more.bytes);
                                write.typed = write.typed.max(more.typed);
                            }
                            other => {
                                backlog.push_back(other);
                                break;
                            }
                        }
                    }
                    seq += 1;
                    let (of_tree, of_handle, typed, host) = (write.tree_id.clone(), write.handle.clone(), write.typed, write.host.clone());
                    let request = Request::PtyInput { tree_id: write.tree_id, handle: write.handle, bytes: write.bytes, writer: Some(writer.clone()), seq, typed: typed > 0, pty_id: write.pty_id, keys: write.keys };
                    if typed > 0 {
                        told(TypingTold::Went(host.clone(), of_tree.clone(), of_handle.clone(), typed));
                    }
                    pending.push_back(PendingWrite { seq, tree_id: of_tree, handle: of_handle, typed, host, request, revoked: write.revoked, started: Instant::now() });
                    flush(&mut pipe, &mut pipe_id, &mut srtt, &mut last_progress, &mut in_flight, &mut pending, &mut retry_at, &mut consecutive_breaks);
                }
                Some(WriterEvent::Reply(from_pipe, reply)) => {
                    if from_pipe != pipe_id {
                        continue;
                    }
                    let Some(front) = in_flight.pop_front() else {
                        continue;
                    };
                    if front.rpc_id != reply.id {
                        in_flight.push_front(front);
                        requeue_in_flight(&mut in_flight, &mut pending);
                        pipe = None;
                        pipe_id += 1;
                        last_progress = None;
                        if consecutive_breaks == 0 {
                            consecutive_breaks = 1;
                            retry_at = None;
                        } else {
                            consecutive_breaks = consecutive_breaks.saturating_add(1);
                            retry_at = Some(Instant::now() + Duration::from_millis(200));
                        }
                        flush(&mut pipe, &mut pipe_id, &mut srtt, &mut last_progress, &mut in_flight, &mut pending, &mut retry_at, &mut consecutive_breaks);
                        continue;
                    }
                    let now = Instant::now();
                    last_progress = Some(now);
                    consecutive_breaks = 0;
                    if !front.opening {
                        let sample = now.saturating_duration_since(front.sent_at);
                        srtt = ((srtt.saturating_mul(7) + sample) / 8).clamp(Duration::from_millis(1), Duration::from_secs(2));
                    }
                    if reply.ok || !matches!(reply.error_code.as_deref(), Some("daemon_unreachable" | "handing_over")) {
                        if front.typed > 0 {
                            told(TypingTold::Answered(front.host.clone(), front.tree_id.clone(), front.handle.clone(), front.typed));
                        }
                        if reply.error_code.as_deref() == Some("pty_gone") {
                            told(TypingTold::Gone(front.host, front.tree_id, front.handle));
                        }
                    } else {
                        in_flight.push_front(front);
                        requeue_in_flight(&mut in_flight, &mut pending);
                        pipe = None;
                        pipe_id += 1;
                        last_progress = None;
                        consecutive_breaks = consecutive_breaks.saturating_add(1);
                        retry_at = Some(Instant::now() + Duration::from_millis(200));
                    }
                    flush(&mut pipe, &mut pipe_id, &mut srtt, &mut last_progress, &mut in_flight, &mut pending, &mut retry_at, &mut consecutive_breaks);
                }
                Some(WriterEvent::Broken(from_pipe)) => {
                    if from_pipe != pipe_id {
                        continue;
                    }
                    pipe = None;
                    pipe_id += 1;
                    last_progress = None;
                    requeue_in_flight(&mut in_flight, &mut pending);
                    if !pending.is_empty() {
                        if consecutive_breaks == 0 {
                            consecutive_breaks = 1;
                            retry_at = None;
                        } else {
                            consecutive_breaks = consecutive_breaks.saturating_add(1);
                            retry_at = Some(Instant::now() + Duration::from_millis(200));
                        }
                        flush(&mut pipe, &mut pipe_id, &mut srtt, &mut last_progress, &mut in_flight, &mut pending, &mut retry_at, &mut consecutive_breaks);
                    }
                }
                None => {
                    let now = Instant::now();
                    let overdue = in_flight.front().is_some_and(|front| {
                        let base = last_progress.map_or(front.sent_at, |p| p.max(front.sent_at));
                        now >= base + pipe_reply_wait(srtt, front.opening)
                    });
                    if overdue {
                        pipe = None;
                        pipe_id += 1;
                        last_progress = None;
                        requeue_in_flight(&mut in_flight, &mut pending);
                        if consecutive_breaks == 0 {
                            consecutive_breaks = 1;
                            retry_at = None;
                        } else {
                            consecutive_breaks = consecutive_breaks.saturating_add(1);
                            retry_at = Some(now + Duration::from_millis(200));
                        }
                    }
                    flush(&mut pipe, &mut pipe_id, &mut srtt, &mut last_progress, &mut in_flight, &mut pending, &mut retry_at, &mut consecutive_breaks);
                }
            }
        }
        drop(pipe);
    });
    if let Err(e) = spawned {
        tracing::error!("no thread for terminal input: {e}");
    }
    in_tx
}

pub(crate) fn dialog_csd_wrap<V: View>(title: &str, border_key: &'static str, body: Element, cx: &mut Cx<V>) -> Element {
    let csd = is_standalone_csd_env();
    let mut root = div().relative().size_full().flex().flex_col();
    if csd {
        root = root.child(build_standalone_csd_bar_titled(title, cx));
    }
    root = root.child(body).child(
        canvas(move |g, b| {
            let p = theme::palette();
            if csd || p.mode == ThemeMode::Dark {
                let border =
                    if p.mode == ThemeMode::Dark { style::c(olo_theme::mix(p.panel_background, olo_theme::WHITE, 0.24)) } else { style::c(olo_theme::mix(p.panel_background, p.panel_text, 0.24)) };
                style::frame_rect(g, style::snap(g, b), border);
            }
        })
        .paint_key(style::key((border_key, csd)))
        .absolute()
        .inset_0(),
    );
    root.into_element()
}

/// A vault's items by name, as a list to find one in is and as the import's window lists
/// the store (they stood as the daemon keeps them, the newest first, beside it).
fn vault_by_name(items: &mut [olo_armada_proto::VaultItemSummary]) {
    items.sort_by_cached_key(|item| item.title.to_lowercase());
}

/// `list`, the window's table `id`, sorted by a click on a title of a column whose
/// English title is among `titles` (its columns now, left to right as given): the person's
/// sort kept by that title ([`ArmadaApp::sorted`] orders the rows by it).
pub(crate) fn sorts(list: ColumnListView<ArmadaApp>, cx: &Cx<ArmadaApp>, id: &'static str, model: &ListModel, titles: &[&'static str]) -> ColumnListView<ArmadaApp> {
    let (model, titles) = (model.clone(), titles.to_vec());
    list.on_sort(cx.msg_with(move |_: &()| Msg::TableSorted(id, model.state().sort.and_then(|(column, up)| titles.get(column).map(|t| ((*t).to_owned(), up))))))
}

/// A sorted table's columns, each made as wide as its title is drawn when the list is
/// sorted by it, in the person's language (bold, with the arrow: `Column::fits_title`);
/// what the others grew by taken from `rest`, the column that has the table's other room,
/// which keeps at least `least` and its own title's room. (Sorted by it, the pool's
/// "Req/hr" read "Req…" and a pin's "Points" "Poi…": request 99.)
pub(crate) fn fit_titles(mut cols: Vec<Column>, rest: usize, least: f32) -> Vec<Column> {
    let mut grown = 0.0;
    for (i, col) in cols.iter_mut().enumerate() {
        if i != rest {
            let was = col.width;
            *col = col.clone().fits_title();
            grown += col.width - was;
        }
    }
    if let Some(col) = cols.get_mut(rest) {
        col.width = (col.width - grown).max(least);
        *col = col.clone().fits_title();
    }
    cols
}

/// A well with nothing in it: the frame and the ground a list's place has, for a moment
/// in which there is nothing to say yet.
fn armada_blank_well() -> Element {
    canvas(|g, b| {
        let p = theme::palette();
        style::fill_rect(g, style::inset(g, b, 2.0), style::c(p.document_background));
        style::sunken(g, b, &p, false);
    })
    .paint_key(style::key("blank-well"))
    .size_full()
    .into_element()
}

/// What the side list makes, each command with its icon, in the menu bar's order (the
/// Armada menu's, then the Project menu's Launch Lead Agent…): its New ▾'s menu, and the
/// list's own context menu past its rows ([`side_new_menu`]).
const SIDE_NEW: [(&str, &str); 4] = [("files.new", "folder-open"), ("terminal.new", "terminal"), ("terminal.new_in", "terminal"), ("lead.launch", "agent-armada")];

/// The menu of what the side list makes: each of [`SIDE_NEW`] as the menu bar `bar` has it
/// (its words, its keys and whether it can be chosen now, which the bar alone says), with
/// its icon, so the two can't come to say different things; Launch Lead Agent… after a
/// line, as the menu that has it is another.
fn side_new_menu(bar: &[Menu]) -> Menu {
    let mut menu = Menu::new("New");
    for (command, icon) in SIDE_NEW {
        let Some(action) = bar.iter().find_map(|m| m.find_action(command)) else { continue };
        if command == "lead.launch" {
            menu = menu.separator();
        }
        menu.items.push(olo_kit::menu::MenuItem::Action(olo_kit::menu::Action { icon: Some(icon.into()), ..action.clone() }));
    }
    // (Its keys as the bar shows them: a terminal's, `MenuBar::said`'s.)
    olo_kit::menu::resolve(std::slice::from_mut(&mut menu), true);
    menu
}

/// An empty well for the room a page has: whole with its icon, without it in a short
/// one, and its title alone where a tile is a third of the screen high (its three lines
/// under the title ran past the well's edges there). Its words as a widget takes them
/// ([`armada_empty_well_with`]).
fn armada_empty_well_for(icon: &'static str, title: impl Into<SharedString>, detail: impl Into<SharedString>, avail_h: f32) -> Element {
    if avail_h >= 200.0 {
        return armada_empty_well(icon, title, detail, avail_h < 330.0);
    }
    let said = title.into();
    let bg = canvas(|g, b| {
        let p = theme::palette();
        style::fill_rect(g, style::inset(g, b, 2.0), style::c(p.document_background));
        style::sunken(g, b, &p, false);
    })
    .paint_key(style::key("empty-well-line"))
    .absolute()
    .inset_0();
    div()
        .relative()
        .size_full()
        .flex()
        .flex_col()
        .items_center()
        .justify_center()
        .px(px(m::SPACING))
        .child(bg)
        // (The width of the well: in one as wide as its words, a cut title had none, and
        // said "…".)
        .child(div().relative().w_full().child(StringView::new(said).dim(true).cut(true).centred(true).height(m::LABEL_ROW)))
        .into_element()
}

/// BeOS sunken empty well: preserves the sunken frame even when empty, anchors
/// the 48pt icon + bold title + guidance cleanly at ⅓ well height so paired empty
/// columns align on the exact same horizontal baseline!
fn armada_empty_well(icon: &'static str, title: impl Into<SharedString>, detail: impl Into<SharedString>, compact: bool) -> Element {
    armada_empty_well_with(icon, title, detail, compact, 300.0, Vec::new())
}

/// [`armada_empty_well`] with what follows its words under them (the button that mends
/// it, a progress bar while it is mended), its words on a measure of `measure` points.
/// Its words as a widget takes them (`olo_kit::words::of`): a literal in the person's
/// language, words made as it runs (a reason, a path, a name) as they are. (Every well
/// in Armada was in English: they were made strings, which nothing looks up.)
fn armada_empty_well_with(icon: &'static str, title: impl Into<SharedString>, detail: impl Into<SharedString>, compact: bool, measure: f32, more: Vec<Element>) -> Element {
    let title_s = olo_kit::words::of(title);
    let detail: SharedString = detail.into();
    // (No words under the title, and something under them: no empty line between, which
    // stood a line's height under "Reading Project…" before its ring.)
    let said = !detail.is_empty() || more.is_empty();
    let detail_s = olo_kit::words::of(detail);

    let bg = canvas(|g, b| {
        let p = theme::palette();
        let inner = style::inset(g, b, 2.0);
        style::fill_rect(g, inner, style::c(p.document_background));
        style::sunken(g, b, &p, false);
    })
    .paint_key(style::key(("empty-well-bg", icon)))
    .absolute()
    .inset_0();

    let mut content = div().w_full().max_w(px(measure)).flex().flex_col().items_center().gap(px(m::TIGHT)).flex_shrink_0();
    if !compact {
        content = content.child(
            canvas(move |g, b| {
                icons::paint(g, b, icon);
            })
            .paint_key(style::key(("empty-well-icon", icon)))
            .w(px(48.0))
            .h(px(48.0))
            .mb(px(4.0)),
        );
    }
    // (Its words' three lines kept room for where nothing follows them; what follows
    // comes right under them.)
    let detail_least = if more.is_empty() { 48.0 } else { 0.0 };
    content = content.child(div().w_full().text_center().font_weight(FontWeight::BOLD).child(title_s));
    if said {
        content = content.child(div().w_full().min_h(px(detail_least)).text_center().text_size(px(style::DETAIL_SIZE)).text_color(style::secondary_text(&theme::palette())).child(detail_s));
    }
    if !more.is_empty() {
        content = content.child(div().w_full().pt(px(m::TIGHT)).flex().flex_col().items_center().gap(px(m::TIGHT)).children(more));
    }

    // (As tall as what it is in, a column's share or a plain box's whole: left to its own
    // words' height in a box that is no column, it ended under its last line.)
    div()
        .relative()
        .flex_1()
        .min_h_0()
        .h_full()
        .w_full()
        .flex()
        .flex_col()
        .items_center()
        .px(px(m::SECTION))
        .child(bg)
        .child(div().flex_1())
        .child(content)
        .child(div().flex_1())
        .child(div().flex_1())
        .into_element()
}

fn needs_standalone_csd(standalone: bool) -> bool {
    if !standalone || !cfg!(target_os = "linux") {
        return false;
    }
    if std::env::var("OLO_ARMADA_CSD").ok().as_deref() == Some("1") {
        return true;
    }
    if std::env::var("OLO_ARMADA_CSD").ok().as_deref() == Some("0") {
        return false;
    }
    let desk = std::env::var("XDG_CURRENT_DESKTOP").unwrap_or_default().to_ascii_lowercase();
    desk.contains("gnome") || desk.contains("ubuntu") || desk.contains("pop") || desk.contains("pantheon") || desk.contains("cosmic")
}

/// High-contrast readable amber ink on any background (`bg`), passing WCAG >=4.5:1
/// in both light mode (rich dark ochre on white) and dark mode (warm gold on dark/blue).
fn warning_ink_on(bg: Rgba, p: &olo_theme::Palette) -> Hsla {
    let base = if p.mode == ThemeMode::Light { [0x9A, 0x5B, 0x00, 0xFF] } else { WARNING_AMBER };
    style::c(olo_theme::readable(base, bg, 4.5))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum StatusMark {
    Healthy,
    /// Work seen happening, whose end isn't known: the kit's turning ring
    /// (an agent working, starting or draining; a job running; a host's
    /// step under way).
    Busy,
    /// Work an agent says of itself it is doing (a pin's item marked
    /// "doing"): the kit's still three quarters, since nothing here sees
    /// it happen, and the word may be hours old.
    Doing,
    Warning,
    Error,
    Off,
}

impl StatusMark {
    /// Where a row of this mark sorts in a column of states, ascending: what wants the
    /// person most first (a fault, a warning), then work under way, then what is well, then
    /// what is off.
    fn sort_key(self) -> olo_kit::widgets::SortKey {
        olo_kit::widgets::SortKey::Rank(match self {
            StatusMark::Error => 0,
            StatusMark::Warning => 1,
            StatusMark::Busy => 2,
            StatusMark::Doing => 3,
            StatusMark::Healthy => 4,
            StatusMark::Off => 5,
        })
    }
}

/// Words a cell shows, to sort by: none where it shows nothing ("—", or blank), which
/// goes last either way.
pub(crate) fn sort_text(text: impl AsRef<str>) -> olo_kit::widgets::SortKey {
    let text = text.as_ref().trim();
    if text.is_empty() || text == "—" { olo_kit::widgets::SortKey::None } else { olo_kit::widgets::SortKey::Text(text.to_owned()) }
}

/// Status mark for an agent or terminal row: a live terminal (`role == TERMINAL_ROLE`)
/// shows a steady green dot rather than the turning ring because a shell sitting at its
/// prompt is alive, not an agent turning a turn. Non-zero exit stays red; exit 0, stopped,
/// done, and unknown stay grey.
fn agent_state_mark(agent: &AgentView) -> StatusMark {
    if agent.role.as_deref() == Some(TERMINAL_ROLE) {
        return match &agent.state {
            AgentState::AuthExpired { .. } | AgentState::ResumeMismatch { .. } => StatusMark::Error,
            AgentState::Exited { code } if *code != 0 => StatusMark::Error,
            AgentState::Stopped | AgentState::Done | AgentState::Exited { .. } | AgentState::Unknown { .. } => StatusMark::Off,
            s if s.is_live() => StatusMark::Healthy,
            _ => StatusMark::Off,
        };
    }
    state_mark(&agent.state)
}

fn state_mark(state: &AgentState) -> StatusMark {
    match state {
        AgentState::Idle => StatusMark::Healthy,
        // (Working turns, as Rex's Activity's does: an agent at work and
        // one at rest were the same green dot, told apart only by the
        // words under the name. Ben, request 58.)
        AgentState::Working | AgentState::Starting | AgentState::Draining { .. } => StatusMark::Busy,
        AgentState::Paused { .. }
        | AgentState::WaitingApproval(_)
        | AgentState::WaitingQuestion(_)
        | AgentState::QueuedQuestion(_)
        | AgentState::SlowResponseMenu { .. }
        | AgentState::ProviderCapacity { .. }
        | AgentState::QuotaExhausted { .. }
        | AgentState::ContentFiltered { .. } => StatusMark::Warning,
        AgentState::AuthExpired { .. } | AgentState::ResumeMismatch { .. } => StatusMark::Error,
        AgentState::Exited { code } if *code != 0 => StatusMark::Error,
        AgentState::Stopped | AgentState::Done | AgentState::Exited { .. } | AgentState::Unknown { .. } => StatusMark::Off,
    }
}

/// Paint semantic status marks: green dot (healthy), the kit's turning ring (work seen
/// happening: it asks to be drawn again while it can be seen), neutral still ¾ arc (work an
/// agent says it is doing), solid filled amber triangle (warning — never a hollow circle!),
/// red square (error), grey dot (off).
fn paint_status_mark(g: &mut Painter, center: olo_kit::Point<Pixels>, across: f32, mark: StatusMark, bg: Rgba) {
    match mark {
        StatusMark::Healthy => olo_kit::widgets::paint_light(g, center, across, Light::On),
        StatusMark::Busy => olo_kit::widgets::paint_turning(g, center, across),
        StatusMark::Doing => olo_kit::widgets::paint_busy(g, center, across),
        StatusMark::Error => olo_kit::widgets::paint_light(g, center, across, Light::Down),
        StatusMark::Off => olo_kit::widgets::paint_light(g, center, across, Light::Off),
        StatusMark::Warning => {
            let p = theme::palette();
            let color = if p.mode == ThemeMode::Dark { style::c(WARNING_AMBER) } else { style::c(olo_theme::readable(WARNING_AMBER, bg, 3.0)) };
            let r = across * 0.52;
            let mut pb = PathBuilder::fill();
            pb.move_to(point(center.x, center.y - px(r * 0.95)));
            pb.line_to(point(center.x + px(r), center.y + px(r * 0.85)));
            pb.line_to(point(center.x - px(r), center.y + px(r * 0.85)));
            pb.close();
            if let Ok(path) = pb.build() {
                g.paint_path(path, color);
            }
        }
    }
}

fn status_mark_el(mark: StatusMark, bg: Rgba) -> Element {
    canvas(move |g, b| paint_status_mark(g, b.center(), 8.0, mark, bg)).paint_key(style::key(("status-mark", mark, bg))).w(px(8.0)).h(px(8.0)).flex_shrink_0().into_element()
}

/// What a page is told of its width ([`ArmadaApp::body`]'s `rest_w`) that the tab view's
/// panel takes, its insets less what the window's sum left out of it.
pub(crate) const PAGE_INSETS: f32 = 16.0;

/// The tabs' names in full, and as they are where those don't fit (`body`).
const LONG_TABS: [&str; 8] = ["Agent", "Status", "Agent Pins", "Vault", "MCPs & Skills", "Providers", "Agent Screens", "Activity"];
/// Centre the name, activity and small buttons in the same box. Different
/// heights can put their baselines a pixel apart at 1.75×.
const HEAD_ROW: f32 = olo_kit::widgets::SMALL_BUTTON_HEIGHT;

// The kit's warning triangle and the gap before its label.
const WARNING_INSET: f32 = 12.0 + 4.0;

fn caution_width(text: &str) -> f32 {
    WARNING_INSET + f32::from(style::text_width(text.to_owned(), style::SMALL_SIZE, style::ui_font(FontWeight::NORMAL))).ceil() + 1.0
}

fn caution_state(text: impl Into<SharedString>) -> Element {
    let text: SharedString = text.into();
    let w = caution_width(&text);
    let painted = text.clone();
    canvas(move |g, b| {
        let p = theme::palette();
        let base = style::baseline_at(g, b.center().y, style::PLAIN_SIZE);
        olo_kit::widgets::warning_mark(g, b.left(), base);
        let ink = style::c(olo_theme::readable(p.warning, p.panel_background, 4.5));
        style::label_on_baseline(g, b.left() + px(WARNING_INSET), base, style::Align::Left, painted.clone(), style::SMALL_SIZE, style::ui_font(FontWeight::NORMAL), ink);
        g.agent(olo_kit::agent::Node { role: "Label", name: Some(painted.clone()), bounds: b, enabled: true, ..Default::default() });
    })
    .paint_key(style::key(("armada-caution-state", &text)))
    .w(px(w))
    .h(px(HEAD_ROW))
    .flex_shrink_0()
    .into_element()
}

#[derive(Clone, PartialEq)]
struct Refusal {
    title: String,
    said: String,
    rows: Vec<String>,
    advice: String,
}

impl ArmadaApp {
    fn refusal(&self, agent: &AgentView) -> Option<Refusal> {
        let refused = agent.refused.as_ref()?;
        // A stopped lead cannot have seen this refusal in its watch.
        let has_lead = agent.parent_handle.as_deref().is_some_and(|lead| self.agents.iter().any(|a| a.tree_id == agent.tree_id && a.handle == lead && a.role.as_deref() != Some(TERMINAL_ROLE) && a.state.is_live()));
        let n = u64::from(refused.count);
        let title = match (refused.count <= 1, refused.of_shell()) {
            (true, true) => olo_kit::tr!("Auto mode refused {} a command", agent.handle),
            (true, false) => olo_kit::tr!("Auto mode refused {} an action", agent.handle),
            (false, true) => olo_kit::words::fill(&olo_kit::words::count(n, "Auto mode refused {} 1 command", "Auto mode refused {} {n} commands"), &[&agent.handle]),
            (false, false) => olo_kit::words::fill(&olo_kit::words::count(n, "Auto mode refused {} 1 action", "Auto mode refused {} {n} actions"), &[&agent.handle]),
        };
        // (The latest call's rows as an approval's well has a command's: a shell's after "$ ",
        // another tool's after its name.)
        let (rows, reason) = match refused.last() {
            Some(last) if last.tool == "Bash" => (call_rows(&last.call, true), last.reason.as_str()),
            Some(last) => (call_rows(&format!("{}: {}", last.tool, last.call), false), last.reason.as_str()),
            None => (Vec::new(), ""),
        };
        let reason = reason.trim().trim_start_matches('[').trim_end_matches(']').trim().to_owned();
        let show = format!("oa agent show {} {}", agent.tree_id, agent.handle);
        let said = match (reason.is_empty(), refused.count > 1) {
            (false, false) => olo_kit::tr!("Its check’s reason: {}.", reason),
            (false, true) => olo_kit::tr!("Its check’s reason for the latest, below: {}. {} lists the rest.", reason, show),
            (true, true) => olo_kit::tr!("The latest is below; {} lists the rest.", show),
            (true, false) => String::new(),
        };
        let mut go_on = olo_kit::tr!("A message won’t let it go on. Type the go-ahead in its terminal.").to_owned();
        if has_lead {
            // (One paragraph of two sentences: no space after the full stop of a script that
            // sets none.)
            if !go_on.ends_with(['。', '．']) {
                go_on.push(' ');
            }
            go_on.push_str(olo_kit::tr!("Its lead was told too: it may do this itself where it judges that right, or ask you."));
        }
        Some(Refusal { title, said, rows, advice: go_on })
    }
}

impl Refusal {
    fn card(self) -> Element {
        let mut body = Vec::new();
        if !self.said.is_empty() {
            body.push(StringView::new(self.said).small(true).dim(true).wrap(true).into_element());
        }
        if !self.rows.is_empty() {
            body.push(call_rows_well("refused-well", &self.rows));
        }
        body.push(StringView::new(self.advice).small(true).dim(true).wrap(true).into_element());
        beos_alert_card_opt("refused-card", "warning", WARNING_AMBER, self.title, body, None)
    }
}

/// What auto mode refused an agent this turn, on one line in the person's language: its
/// row's and the Fleet's ("Auto mode refused: rm x"; "Auto mode refused 3 commands: rm x",
/// with the latest). (`oa`'s, in English: `AutoModeRefused::line`.)
pub(crate) fn refused_line(refused: &olo_armada_proto::AutoModeRefused) -> String {
    let last = refused.last().map(olo_armada_proto::RefusedCall::first_line).unwrap_or_default();
    let n = u64::from(refused.count);
    let said = match (refused.count <= 1, refused.of_shell()) {
        (true, _) => return olo_kit::tr!("Auto mode refused: {}", last),
        (false, true) => olo_kit::words::count(n, "Auto mode refused 1 command: {}", "Auto mode refused {n} commands: {}"),
        (false, false) => olo_kit::words::count(n, "Auto mode refused 1 action: {}", "Auto mode refused {n} actions: {}"),
    };
    olo_kit::words::fill(&said, &[&last])
}

/// A call's rows, as a card's well shows them (an approval's, a refusal's): each line of
/// `call` its own (a heredoc, a command of several, Claude Code's description under a
/// command), tabs as four spaces, nothing that isn't text, blank lines left out; a shell's
/// first after "$ ".
fn call_rows(call: &str, shell: bool) -> Vec<String> {
    let rows = call.lines().map(|l| l.replace('\t', "    ").chars().filter(|ch| !ch.is_control()).collect::<String>()).filter(|l| !l.trim().is_empty());
    rows.enumerate().map(|(i, l)| if shell && i == 0 { format!("$ {l}") } else { l }).collect()
}

/// A call's `rows` in a well ([`call_well`]): four at most, each one mono line as wide as
/// the well, cut short with its whole in its tip, and the rest counted under them ("… and 2
/// more lines"). `key`: its paint's.
fn call_rows_well(key: &'static str, rows: &[String]) -> Element {
    const WELL_ROWS: usize = 4;
    let more = rows.len().saturating_sub(WELL_ROWS);
    let mut shown: Vec<Element> = rows.iter().take(WELL_ROWS).map(|row| StringView::new(row.clone()).mono(true).cut(true).height(m::LABEL_ROW).into_element()).collect();
    if more > 0 {
        shown.push(StringView::new(olo_kit::words::count(more as u64, "… and 1 more line", "… and {n} more lines")).small(true).dim(true).height(m::LABEL_ROW).into_element());
    }
    call_well(key, shown)
}

/// A call in a well, as a card shows the one it is about (an approval's, a refusal's): its
/// `rows` (mono lines, and a small line under them) on the card's well colour, 8 points in
/// from its sides and 4 from its top and bottom, its corners rounded by 3. `key`: its paint's.
fn call_well(key: &'static str, rows: Vec<Element>) -> Element {
    let mode = theme::palette().mode as u8;
    div()
        .relative()
        .flex()
        .flex_col()
        .w_full()
        .px(px(8.0))
        .py(px(4.0))
        .child(
            canvas(move |g, b| {
                let p = theme::palette();
                g.paint_quad(fill(style::snap(g, b), style::card_ink(&p).well).corner_radii(px(3.0)));
            })
            .paint_key(style::key((key, mode)))
            .absolute()
            .inset_0(),
        )
        .children(rows)
        .into_element()
}

enum DisconnectedActions {
    Row,
    /// Manage Hosts sits above Try Again and Set Up Host.
    Pair,
    /// A vertical third can be too narrow for even the pair in German.
    Column(f32),
}

/// Measure the disconnected card with the same title, error and buttons it draws.
struct DisconnectedCard {
    actions: DisconnectedActions,
    without_error: f32,
    error_rows: usize,
}

impl DisconnectedCard {
    /// `title`, `said` and `error` (as shown, in the person's language) in a card `width`
    /// wide: its insets, each paragraph's lines as the text system breaks them a line's
    /// height each, a gap between each, and its buttons (in one to three rows, each as wide as
    /// in the person's language) with the room under the default's ring.
    fn measure(title: &str, said: &str, error: Option<&str>, width: f32) -> Self {
        // (The words' column: the card less its insets, the icon and the gap beside it.)
        let column = (width - (m::CARD_INSET + 2.0) - m::CARD_INSET - 32.0 - m::SPACING).max(1.0);
        let rows = |text: &str, size: f32, font: olo_kit::Font| -> usize {
            let mut wrapper = olo_kit::text_system().line_wrapper(font, px(size));
            text.split('\n').map(|line| 1 + wrapper.wrap_line(&[olo_kit::LineFragment::text(line)], px(column)).count()).sum()
        };
        let title_h = (rows(title, style::PLAIN_SIZE, style::ui_font(FontWeight::BOLD)) as f32 * style::PLAIN_SIZE * style::LINE_HEIGHT).ceil();
        let said_h = (rows(said, style::SMALL_SIZE, style::ui_font(FontWeight::NORMAL)) as f32 * style::SMALL_SIZE * style::LINE_HEIGHT).ceil();
        let [manage, retry, setup] = ["Manage Hosts…", "Try Again", "Set Up Host…"].map(|label| olo_kit::widgets::button_width(label, false));
        let pair = retry + setup + 2.0 * olo_kit::widgets::DEFAULT_RING + m::SPACING + 2.0;
        let (actions, rows_below) = if column >= manage + m::SECTION + pair {
            (DisconnectedActions::Row, 0.0)
        } else if column >= pair + m::TIGHT {
            (DisconnectedActions::Pair, 1.0)
        } else {
            (DisconnectedActions::Column(manage.max(retry).max(setup)), 2.0)
        };
        let buttons = m::TIGHT + 2.0 + m::CONTROL_HEIGHT + rows_below * (m::TIGHT + m::CONTROL_HEIGHT) + m::CARD_INSET - m::STACK + olo_kit::widgets::DEFAULT_RING;
        DisconnectedCard {
            actions,
            without_error: 2.0 * m::STACK + title_h + m::TIGHT + said_h + buttons,
            error_rows: error.map_or(0, |error| rows(error, style::SMALL_SIZE, style::mono_font(FontWeight::NORMAL))),
        }
    }

    /// Its height with at most `lines` of the error.
    fn height(&self, lines: usize) -> f32 {
        if self.error_rows == 0 {
            return self.without_error;
        }
        self.without_error + m::TIGHT + (self.error_rows.min(lines) as f32 * style::SMALL_SIZE * style::LINE_HEIGHT).ceil()
    }
}

/// BeOS alert card construction: neutral lifted panel surface with crisp 1pt accent border
/// (NO doubled thick left bar!), 32pt BeOS icon, bold title, content column, and right-aligned button row.
pub(crate) fn beos_alert_card(key_id: &'static str, icon_name: &'static str, accent: Rgba, title: impl Into<SharedString>, body: Vec<Element>, actions: Element) -> Element {
    beos_alert_card_opt(key_id, icon_name, accent, title, body, Some(actions))
}

pub(crate) fn beos_alert_card_opt(key_id: &'static str, icon_name: &'static str, accent: Rgba, title: impl Into<SharedString>, body: Vec<Element>, actions: Option<Element>) -> Element {
    let title: SharedString = title.into();
    let icon_el = canvas(move |g, b| {
        icons::paint(g, b, icon_name);
    })
    .paint_key(style::key((key_id, icon_name)))
    .w(px(32.0))
    .h(px(32.0))
    .flex_shrink_0();

    // (Its title wraps: an item's long name, or which of two shares is meant, ran past
    // the card's edge on one line.)
    let mut content_col = div().flex_1().min_w_0().flex().flex_col().gap(px(m::TIGHT)).child(StringView::new(title.clone()).bold(true).wrap(true));
    for el in body {
        content_col = content_col.child(el);
    }
    if let Some(act) = actions {
        // (Its buttons' outer edge as far from the card's foot as from its side, `CARD_INSET`:
        // a default's ring is drawn `DEFAULT_RING` past its face, and its row counts the ring
        // in its width only, so the room under it is kept here. Before, a default's ring
        // stood 7 px from the foot and 12 from the side at 1×, found-3.)
        let under = m::CARD_INSET - m::STACK + if act.holds_default_key() { olo_kit::widgets::DEFAULT_RING } else { 0.0 };
        content_col = content_col.child(div().pt(px(2.0)).pb(px(under)).w_full().child(act));
    }

    // (Read by agents as the alert it is, by its title alone.)
    olo_card_inner(key_id, false, None, Some(accent), m::STACK, div().flex().flex_row().items_start().gap(px(m::SPACING)).w_full().child(icon_el).child(content_col)).agent("Alert", title)
}

/// What a question that removes or stops something is answered with in a card of a page:
/// `go` (what it asks about: Remove Item, Delete Screen, Cancel Job; never the default) and,
/// on the right, `keep` (Cancel, Don’t Cancel, Back), the default, Return’s, and, while the
/// question shows, Escape’s. The app's rule since Remove Agent and the Jobs view: a stray
/// Return or Escape never removes or stops (found-3: Vault's Remove Item and Screens' Delete
/// Screen were the default, and Escape answered no card).
pub(crate) fn keep_or_go<V: View>(cx: &Cx<V>, go: Button, keep: &'static str, keep_msg: V::Message) -> Element
where
    V::Message: Clone,
{
    keep_or_go_sized(cx, go, keep, keep_msg, false)
}

/// [`keep_or_go`], its keeping button small where `small` (a row's).
pub(crate) fn keep_or_go_sized<V: View>(cx: &Cx<V>, go: Button, keep: &'static str, keep_msg: V::Message, small: bool) -> Element
where
    V::Message: Clone,
{
    let keep = Button::new(keep);
    confirmation(cx, go, if small { keep.small() } else { keep }, keep_msg)
}

fn confirmation<V: View>(cx: &Cx<V>, go: Button, keep: Button, keep_msg: V::Message) -> Element
where
    V::Message: Clone,
{
    let escape = cx.msg::<olo_kit::KeyDownEvent>(keep_msg.clone());
    button_row()
        .on_window_key_down(move |e: &olo_kit::KeyDownEvent, wcx: &mut olo_kit::WindowCx| {
            if e.keystroke.key == "escape" && !e.keystroke.modifiers.modified() {
                wcx.stop_propagation();
                escape(e, wcx);
            }
        })
        .child(go)
        .child(keep.default(true).on_click(cx.msg(keep_msg)))
}

/// Native Olo lifted card surface with uniform left inset (so text NEVER shifts horizontally
/// when a problem stripe is present or absent!).
fn olo_card(key_id: impl Into<SharedString>, left_accent: Option<Rgba>, border_tint: Option<Rgba>, content: impl IntoElement) -> Element {
    olo_card_inner(key_id, false, left_accent, border_tint, m::STACK, content)
}

fn olo_card_compact(key_id: impl Into<SharedString>, left_accent: Option<Rgba>, border_tint: Option<Rgba>, content: impl IntoElement) -> Element {
    olo_card_inner(key_id, false, left_accent, border_tint, 3.0, content)
}

fn olo_card_alert_compact(key_id: impl Into<SharedString>, left_accent: Option<Rgba>, border_tint: Option<Rgba>, content: impl IntoElement) -> Element {
    olo_card_inner(key_id, false, left_accent, border_tint, 8.0, content)
}

/// What groups a few things in a page, three ways, none of them paper: a row of a list
/// (`selected`: the list's own selection across it), an alert or a sheet in the page
/// (`border_tint`: the panel lifted a little, a line of the accent round it, square as a
/// BeOS alert), or nothing drawn at all (what it holds stands on the panel, in line with
/// what is under it). `left_accent`: a bar down its left, for what needs the person.
/// (It was a white rounded card with a shadow, wherever it was used. Ben, 2026-12-04:
/// "what even are these white cards? … go look and think about beos, macos 9, rhapsody".)
fn olo_card_inner(key_id: impl Into<SharedString>, selected: bool, left_accent: Option<Rgba>, border_tint: Option<Rgba>, pad_y: f32, content: impl IntoElement) -> Element {
    let key_id: SharedString = key_id.into();
    let plain = !selected && left_accent.is_none() && border_tint.is_none();
    let bg = canvas(move |g, b| {
        let p = theme::palette();
        let r = style::snap(g, b);
        if let Some(bt) = border_tint {
            let lifted = sheet_fill(&p);
            style::fill_rect(g, r, style::c(lifted));
            style::frame_rect(g, r, style::c(olo_theme::readable(bt, lifted, 3.0)));
        } else if selected {
            style::fill_rect(g, r, style::c(p.list_selected_background));
        }
        if let Some(acc) = left_accent {
            // (Against the frame's line, as wide as that is drawn: a point in from the edge
            // left a pixel of the fill between them at 1.5×, the line being one there.)
            let line = style::hairline(g);
            let left = r.left() + line;
            let stripe = Bounds::new(point(left, r.top() + line), size(style::snap_coord(g, left + px(3.0)) - left, (r.size.height - line - line).max(px(0.0))));
            style::fill_rect(g, stripe, style::c(acc));
        }
    })
    .paint_key(style::key((&key_id, selected, left_accent, border_tint)))
    .absolute()
    .inset_0();
    let (pad_left, pad_right, pad_y) = if plain { (0.0, 0.0, 0.0) } else { (m::CARD_INSET + 2.0, m::CARD_INSET, pad_y) };
    div().relative().w_full().flex_shrink_0().pl(px(pad_left)).pr(px(pad_right)).py(px(pad_y)).child(bg).child(content).into_element()
}

/// The fill of an alert or a sheet in the page: the panel lifted a little ([`olo_card_inner`]).
fn sheet_fill(p: &olo_theme::Palette) -> Rgba {
    olo_theme::mix(p.panel_background, olo_theme::WHITE, if p.mode == ThemeMode::Dark { 0.06 } else { 0.4 })
}

/// A box's words split for its banner: its question (up to its first "?", where it asks
/// one early on) and whatever it says besides.
fn approval_words(summary: &str) -> (String, String) {
    // (One line whatever a daemon sends: a line of text is drawn as one.)
    let summary = summary.split_whitespace().collect::<Vec<_>>().join(" ");
    let summary = summary.as_str();
    match summary.char_indices().find(|&(at, c)| c == '?' && at < 240) {
        Some((at, _)) => (summary[..=at].to_owned(), summary[at + 1..].trim().to_owned()),
        None => (summary.to_owned(), String::new()),
    }
}

/// A folder's trust, its buttons by what each does: its no ends the agent's program where
/// the harness's own says so (Claude Code's "No, exit"), never a "Deny" that reads as if it
/// went on; one that doesn't end it (Codex's "Back to Agent Command Center": Codex stays,
/// the folder untrusted) says only that; its yes says what it trusts, the repository too
/// where it does.
fn trust_button_label(ch: &olo_armada_proto::ApprovalChoice) -> String {
    if ch.is_reject && ch.label.to_ascii_lowercase().contains("exit") {
        olo_kit::words::tr("No, Exit").into()
    } else if ch.is_reject {
        olo_kit::words::tr("Don’t Trust Folder").into()
    } else if ch.label.to_ascii_lowercase().contains("repository") {
        olo_kit::words::tr("Trust Folder and Repository").into()
    } else {
        olo_kit::words::tr("Trust Folder").into()
    }
}

fn clean_approval_button_label(ch: &olo_armada_proto::ApprovalChoice) -> String {
    if ch.is_reject {
        return olo_kit::words::tr("Deny").into();
    }
    if ch.safe_once {
        return olo_kit::words::tr("Allow Once").into();
    }
    let raw = ch.label.trim();
    raw.strip_prefix("Yes, and don't ask again for ")
        .map(|rest| olo_kit::tr!("Always Allow {}", rest))
        .or_else(|| (raw == "Yes, and don't ask again").then(|| olo_kit::words::tr("Always Allow").to_owned()))
        .unwrap_or_else(|| raw.to_owned())
}

fn format_elapsed_ms(started_at: Option<i64>, finished_at: Option<i64>, now_ms: i64) -> String {
    let Some(start) = started_at else { return "—".into() };
    let end = finished_at.unwrap_or(now_ms);
    let secs = ((end - start).max(0) / 1000) as u64;
    if secs >= 3600 {
        format!("{}h {}m", secs / 3600, (secs % 3600) / 60)
    } else if secs >= 60 {
        format!("{}m {:02}s", secs / 60, secs % 60)
    } else {
        format!("{secs}s")
    }
}

/// The keys Agent ▸ Send Key sends a harness `cli` without unlocking its terminal (each
/// the daemon's name for it: `SendKey`), named for what each does there where it has a
/// name of its own: Claude Code's Shift+Tab changes its mode. (Escape is Interrupt, above
/// it.)
fn send_keys(cli: Option<CliKind>) -> Vec<(&'static str, &'static str)> {
    let change_mode = if cli == Some(CliKind::Claude) { "Change Mode" } else { "Shift+Tab" };
    vec![
        ("Return", "enter"),
        ("Tab", "tab"),
        (change_mode, "shift-tab"),
        ("Up Arrow", "up"),
        ("Down Arrow", "down"),
        ("Left Arrow", "left"),
        ("Right Arrow", "right"),
        ("Space", "space"),
        ("Backspace", "backspace"),
        // (Its modifier named whole and joined by "+", as Shift+Tab and Shift+Return are.)
        ("Control+C", "ctrl-c"),
    ]
}

/// Format at display time so an earlier update follows a clock change too.
fn hhmm(at: chrono::NaiveTime) -> String {
    olo_kit::when::clock_time(at, olo_kit::when::twenty_four_hour(), false)
}

/// The fields of `item` the fill sheet offers: its own, or a password where it names none.
fn fill_fields(item: &VaultItemSummary) -> Vec<String> {
    if item.field_keys.is_empty() { vec!["password".into()] } else { item.field_keys.clone() }
}

/// The field of `item` the fill sheet chooses first: its password where it has one.
fn fill_default_field(item: &VaultItemSummary) -> String {
    let fields = fill_fields(item);
    fields.iter().find(|f| f.eq_ignore_ascii_case("password")).cloned().unwrap_or_else(|| fields[0].clone())
}

/// The host's state as the window shows it, of project `requested_tree` where it is shown;
/// `asked`, of a listing asked again, the count of pushes the window had applied then.
fn fetch_snapshot(conn: &Arc<ArmadaConn>, requested_tree: Option<String>, asked: Option<u64>) -> Result<FullSnapshot, String> {
    fetch_snapshot_until(conn, requested_tree, asked, std::time::Instant::now() + transport::CONNECT_WAIT, None)
}

fn fetch_snapshot_until(conn: &Arc<ArmadaConn>, requested_tree: Option<String>, asked: Option<u64>, deadline: std::time::Instant, dial: Option<&transport::SignIn>) -> Result<FullSnapshot, String> {
    // (All of it over one line to the daemon: over the SSH fallback each `call` is a
    // channel and a process on the host, and this is a dozen of them.)
    let mut link = conn.ordered();
    let mut call = |request: Request| -> Result<ResponseData, String> {
        let reply = link.ask(request, transport::remaining(deadline)?.min(transport::ANSWER_WAIT), dial)?;
        if !reply.ok {
            // HostName::trouble matches the English error and translates it for the status bar.
            return Err(reply.error.unwrap_or_else(|| olo_kit::en!("daemon error").into()));
        }
        Ok(reply.data.unwrap_or(ResponseData::Ok))
    };
    let trees = match call(Request::TreeList)? {
        ResponseData::Trees(t) => t,
        _ => Vec::new(),
    };
    // (Read before the project is chosen: which are shown is the daemon's to say, whether it
    // makes projects.)
    let status = match call(Request::DaemonStatus) {
        Ok(ResponseData::DaemonStatus(status)) => Some(status),
        _ => None,
    };
    let makes_projects = status.as_ref().is_some_and(|s| s.projects);
    // (A project shown, or none: never every tree's agents at once, as asking with no tree
    // lists them.)
    let active_tree = requested_tree
        .clone()
        .filter(|id| projects::is_shown(&trees, id, makes_projects))
        .or_else(|| projects::shown(&trees, makes_projects).next().map(|t| t.tree_id.clone()));

    let agents = match active_tree.clone() {
        Some(tree_id) => match call(Request::AgentList { tree_id: Some(tree_id), tag: None, include_screens: false })? {
            ResponseData::Agents(a) => a,
            _ => Vec::new(),
        },
        None => Vec::new(),
    };
    let board = if let Some(tid) = active_tree.clone() {
        match call(Request::BoardGet { tree_id: tid }) {
            Ok(ResponseData::Board(b)) => b,
            _ => Vec::new(),
        }
    } else {
        Vec::new()
    };
    let jobs = if let Some(tid) = active_tree.clone() {
        match call(Request::JobList { tree_id: tid, listed: olo_armada_proto::JobsListed::Both }) {
            Ok(ResponseData::Jobs(j)) => j,
            _ => Vec::new(),
        }
    } else {
        Vec::new()
    };
    let slots = match call(Request::SlotList) {
        Ok(ResponseData::Slots(s)) => s,
        _ => Vec::new(),
    };
    let locks = match call(Request::LockList) {
        Ok(ResponseData::Locks(l)) => l,
        _ => Vec::new(),
    };
    let pool = match call(Request::PoolStatus) {
        Ok(ResponseData::PoolStatus(p)) => p,
        _ => PoolStatus::default(),
    };
    let mut providers = match call(Request::ProviderList) {
        Ok(ResponseData::Providers(p)) => p,
        _ => Vec::new(),
    };
    // Keep a pending row blocked if the host cannot confirm its operation after reconnect.
    for program in &mut providers {
        if let Some(status) = &mut program.program
            && let Some(op) = status.operation.as_ref().filter(|op| op.step.active())
        {
            use olo_armada_proto::programs::{Action, Request as ProgramRequest};
            let query = ProgramRequest { target: status.target.clone(), action: Action::Status(op.id.clone()) };
            if let Ok(ResponseData::AgentProgram(reply)) = call(Request::AgentProgram(Box::new(query)))
                && reply.status.target.host == status.target.host
                && reply.status.target.cli == program.cli
                && reply.status.operation.as_ref().is_some_and(|new| new.id == op.id)
            {
                *status = reply.status;
            }
        }
    }
    let agy_auth = match call(Request::AgyAuthStatus) {
        Ok(ResponseData::AgyAuthStatus(a)) => a,
        _ => AgyAuthStatus::default(),
    };
    let vault = match call(Request::VaultList { tree_id: active_tree.clone().unwrap_or_default(), agent_handle: None, from_shell: false }) {
        Ok(ResponseData::VaultSnapshot(v)) => v,
        _ => VaultSnapshot::default(),
    };
    let screens = match call(Request::ScreenList) {
        Ok(ResponseData::Screens(s)) => s,
        _ => Vec::new(),
    };
    let presence = match call(Request::PresenceList) {
        Ok(ResponseData::Presence(p)) => p,
        _ => Vec::new(),
    };
    // (A daemon from before Agent Pins refuses the request: none, then.)
    let pins = match active_tree.clone().map(|tree_id| call(Request::PinList { tree_id })) {
        Some(Ok(ResponseData::Pins(pins))) => pins,
        _ => Vec::new(),
    };
    // Optional requests may be refused by an older host. A deadline reached
    // during one of them still means the listing did not finish.
    transport::remaining(deadline)?;
    Ok(FullSnapshot { trees, agents, board, jobs, slots, locks, pool, providers, agy_auth, vault, screens, presence, pins, active_tree, status, asked, asked_for: requested_tree, project_only: false })
}

/// Project `tree` read from the host, its own parts alone ([`ArmadaApp::refresh_project`]):
/// its agents, board, jobs, Vault and pins, five requests where [`fetch_snapshot`] makes
/// fourteen.
fn fetch_project(conn: &Arc<ArmadaConn>, tree: String, asked: Option<u64>) -> Result<FullSnapshot, String> {
    let mut link = conn.ordered();
    let mut call = |request: Request| -> Result<ResponseData, String> {
        let reply = link.call_reply(request, std::time::Duration::from_secs(30))?;
        if !reply.ok {
            return Err(reply.error.unwrap_or_else(|| olo_kit::en!("daemon error").into()));
        }
        Ok(reply.data.unwrap_or(ResponseData::Ok))
    };
    let agents = match call(Request::AgentList { tree_id: Some(tree.clone()), tag: None, include_screens: false })? {
        ResponseData::Agents(a) => a,
        _ => Vec::new(),
    };
    let board = match call(Request::BoardGet { tree_id: tree.clone() }) {
        Ok(ResponseData::Board(b)) => b,
        _ => Vec::new(),
    };
    let jobs = match call(Request::JobList { tree_id: tree.clone(), listed: olo_armada_proto::JobsListed::Both }) {
        Ok(ResponseData::Jobs(j)) => j,
        _ => Vec::new(),
    };
    let vault = match call(Request::VaultList { tree_id: tree.clone(), agent_handle: None, from_shell: false }) {
        Ok(ResponseData::VaultSnapshot(v)) => v,
        _ => VaultSnapshot::default(),
    };
    let pins = match call(Request::PinList { tree_id: tree.clone() }) {
        Ok(ResponseData::Pins(pins)) => pins,
        _ => Vec::new(),
    };
    Ok(FullSnapshot { agents, board, jobs, vault, pins, active_tree: Some(tree.clone()), asked, asked_for: Some(tree), project_only: true, ..FullSnapshot::default() })
}

fn agent_priority(state: &AgentState) -> u8 {
    match state {
        AgentState::AuthExpired { .. } | AgentState::ResumeMismatch { .. } => 0,
        AgentState::Exited { code } if *code != 0 => 0,
        AgentState::WaitingApproval(_) | AgentState::WaitingQuestion(_) | AgentState::SlowResponseMenu { .. } => 1,
        AgentState::ProviderCapacity { .. } | AgentState::QuotaExhausted { .. } => 2,
        AgentState::Working => 3,
        AgentState::Idle | AgentState::Starting => 4,
        _ => 5,
    }
}

/// The program key used by the sidebar filter. A terminal has its own key.
fn program_word(agent: &AgentView) -> &'static str {
    if agent.role.as_deref() == Some(TERMINAL_ROLE) { "terminal" } else { cli_short(agent.cli) }
}

/// The program label in both the sidebar row and its heading.
fn program_badge(agent: &AgentView) -> &'static str {
    match program_word(agent) {
        word @ ("command" | "terminal") => olo_kit::words::tr(word),
        program => program,
    }
}

fn cli_short(cli: CliKind) -> &'static str {
    match cli {
        CliKind::Claude => "claude",
        CliKind::Codex => "codex",
        CliKind::Antigravity => "agy",
        CliKind::Pi => "pi",
        CliKind::Command => "command",
    }
}

/// How long after a person's last key their typing is said to have stopped.
const TYPING_QUIET: std::time::Duration = std::time::Duration::from_millis(olo_armada_proto::presence::TYPING_QUIET_MS);

/// A stack of `people`'s marks `size` across, on the panel: `width` wide (else in the room
/// left it, giving way), at its start or its end (`align`).
fn people_marks(people: Vec<olo_kit::person::Someone>, size: f32, align: style::Align, width: Option<f32>) -> Element {
    let painted = canvas(move |g, b| {
        let p = theme::palette();
        let x = if matches!(align, style::Align::Right) { b.right() } else { b.left() };
        olo_kit::person::stack(g, x, b.center().y, align, size, &people, f32::from(b.size.width), p.panel_background);
    })
    .h(px(size));
    match width {
        Some(w) => painted.w(px(w)).flex_shrink_0().into_element(),
        None => painted.flex_1().min_w_0().into_element(),
    }
}

fn start_wait_time(wait: &olo_armada_proto::StartWait) -> String {
    let Some(at) = chrono::DateTime::from_timestamp_millis(wait.at_ms) else { return String::new() };
    olo_kit::when::clock_time(at.with_timezone(&chrono::Local).time(), olo_kit::when::twenty_four_hour(), true)
}

/// The provider may describe the reset in a different time zone. Keep
/// its words only when there is no instant to show on the local clock.
fn reset_ahead(state: &AgentState, now: i64, h24: bool) -> Option<String> {
    match state {
        AgentState::QuotaExhausted { reset_at: Some(at), .. } => Some(olo_kit::when::ahead(at.div_euclid(1000), now, h24)),
        _ => state.resets_said().map(str::to_owned),
    }
}

fn account_hold_action(hold: &olo_armada_proto::AccountHold) -> &'static str {
    use olo_armada_proto::AccountReason::*;
    olo_kit::words::tr(match hold.reason {
        Missing => "Restore pool.accounts",
        Unreadable => "Restore the record and key",
        Unknown => "Unknown format. Update Olo.",
        Unfinished => "Resume change in Providers",
        Managed => "Update Armada for Account Pool",
        CodexStatus | ClaudeStatus | AgyStatus => "Restore status line",
        CheckRepair => "Restore sign-in file",
        Unreachable => "Pool offline. Restart it.",
        Incompatible => "Update the pool host",
    })
}

fn account_hold_line(hold: &olo_armada_proto::AccountHold) -> String {
    hold.describe(olo_kit::words::tr(hold.template()))
}

/// These dialogs have a fixed meaning. Keep an agent's own questions in its words.
fn question_label(dialog: &str) -> Option<&'static str> {
    Some(match dialog {
        olo_armada_proto::FULL_PERMISSIONS_DIALOG => olo_kit::tr!("Asks to accept Full Permissions"),
        olo_armada_proto::CODEX_OPEN_ELSEWHERE_DIALOG => olo_kit::tr!("Open in another app: press R"),
        olo_armada_proto::CODEX_HOOKS_REVIEW_DIALOG => olo_kit::tr!("Asks to review new hooks"),
        olo_armada_proto::CODEX_DAEMON_MENU_DIALOG => olo_kit::tr!("Codex daemon menu"),
        olo_armada_proto::CODEX_UPDATE_OFFER_DIALOG => olo_kit::tr!("Codex update offer"),
        olo_armada_proto::CODEX_COMMAND_CENTER_DIALOG => olo_kit::tr!("Command Center: unlock terminal"),
        olo_armada_proto::CODEX_RATE_LIMIT_SWITCH_DIALOG => olo_kit::tr!("Account’s limit: asks to switch model"),
        _ => return None,
    })
}

/// What an agent's second line says: what stops it, first; else what it says it is doing
/// (its own note), else its state. How full its context is only where that is known
/// (a terminal has none, and "0% ctx" under each said nothing).
fn agent_subline_in(agent: &AgentView, project_root: Option<&str>) -> String {
    agent_line_in(agent, project_root).0
}

/// [`agent_subline_in`], and whether what it says stands in for the agent's state (what auto
/// mode refused it, whom it waits for, its own note or wait): its row's words for an agent,
/// and for a person who can't see its mark turn, then say the state as well.
pub(crate) fn agent_line_in(agent: &AgentView, project_root: Option<&str>) -> (String, bool) {
    if let Some(hold) = &agent.account_hold {
        return (account_hold_action(hold).to_owned(), true);
    }
    agent_attention(agent).map_or_else(|| own_line_in(agent, project_root), |said| (said, false))
}

fn agent_attention(agent: &AgentView) -> Option<String> {
    // (Cut off from the daemon, before anything else it shows: what it does now goes nowhere.)
    if agent.cut_off.is_some() && agent.state.is_live() {
        return Some(olo_kit::tr!("Cut off from the daemon: start it again").into());
    }
    let said: String = match &agent.state {
        // (A folder to trust is no tool: said in words, never the daemon's name for it.)
        AgentState::WaitingApproval(b) if b.tool.as_deref() == Some(olo_armada_proto::FOLDER_TRUST_TOOL) => olo_kit::words::tr("Asks to trust its folder").into(),
        AgentState::WaitingApproval(b) => olo_kit::tr!("Approval: {}", b.tool.as_deref().unwrap_or(olo_kit::words::tr("command"))),
        AgentState::QueuedQuestion(_) => olo_kit::tr!("Asks a question").into(),
        AgentState::WaitingQuestion(q) => q.dialog.as_deref().and_then(question_label).unwrap_or_else(|| olo_kit::words::tr("Asks a question")).into(),
        AgentState::ProviderCapacity { retry_after_secs: Some(seconds), .. } => olo_kit::tr!("Provider busy · retry {}s", seconds),
        AgentState::ProviderCapacity { retry_after_secs: None, .. } => olo_kit::tr!("Provider busy").to_owned(),
        // A narrow sidebar must still show that the menu needs attention.
        AgentState::QuotaExhausted { provider, .. } => {
            let reset = reset_ahead(&agent.state, olo_kit::when::now(), olo_kit::when::twenty_four_hour());
            match (agent.state.limit_menu_stands(), reset) {
                (true, Some(when)) => olo_kit::tr!("Its menu needs you: out of quota till {}", when),
                (true, None) => olo_kit::tr!("Its menu needs you: out of quota").to_owned(),
                (false, Some(when)) => olo_kit::tr!("Out of quota till {}", when),
                (false, None) => olo_kit::tr!("Out of quota ({})", provider),
            }
        }
        AgentState::AuthExpired { provider, .. } => olo_kit::tr!("Signed out ({})", provider),
        AgentState::ResumeMismatch { .. } => olo_kit::words::tr("Resumed another conversation").into(),
        // (A start waiting by the clock, for Codex to let go of its conversation: when.)
        AgentState::Starting if agent.start_waits.is_some() => agent.start_waits.as_ref().map(|wait| olo_kit::tr!("Waits for Codex until {}", start_wait_time(wait))).unwrap_or_default(),
        // (Stopped, its conversation unsure: a person's to choose before it starts again.)
        state if !state.is_live() && agent.lineage.unsure.is_some() => olo_kit::tr!("Its conversation to choose").to_owned(),
        // (A terminal kept after it failed as it started: kept for that alone.)
        AgentState::Exited { code } if *code != 0 && agent.role.as_deref() == Some(TERMINAL_ROLE) && agent.has_pty => olo_kit::tr!("Failed as it started (exit {})", code),
        AgentState::Exited { code } if *code != 0 => olo_kit::tr!("Exited ({})", code),
        _ => return None,
    };
    Some(said)
}

/// Last path segment of a terminal's working folder when it differs from `project_root`.
fn terminal_folder_leaf(cwd: &str, project_root: Option<&str>) -> Option<String> {
    fn norm(p: &str) -> &str {
        let trimmed = p.trim();
        if trimmed.is_empty() {
            return "";
        }
        let stripped = trimmed.trim_end_matches('/');
        if stripped.is_empty() { "/" } else { stripped }
    }
    let cwd = norm(cwd);
    if cwd.is_empty() {
        return None;
    }
    if project_root.is_some_and(|root| norm(root) == cwd) {
        return None;
    }
    if cwd == "/" {
        return Some("/".to_owned());
    }
    std::path::Path::new(cwd).file_name().and_then(|s| s.to_str()).filter(|s| !s.is_empty()).map(str::to_owned)
}

/// An agent's line once nothing stops it: what auto mode refused it this turn, whom it
/// waits for, or what it says it is doing (its note, its wait), each in place of its state
/// (true); else its state, its effort and how full its context is.
fn own_line_in(agent: &AgentView, project_root: Option<&str>) -> (String, bool) {
    // (What auto mode refused it this turn, before what it says it is doing.)
    if let Some(refused) = &agent.refused {
        return (refused_line(refused), true);
    }
    // (A wait of its held by the daemon, `oa wait`: whom it waits for, before what it said it
    // was doing; never before what needs someone, above.)
    if !agent.waiting_on.is_empty() && agent.state.is_live() {
        return (waiting_line(&agent.waiting_on), true);
    }
    let mut parts: Vec<String> = Vec::new();
    if agent.lineage.read_only_fork {
        parts.push(olo_kit::words::tr("read-only").into());
    }
    let mut stands_in = true;
    match (&agent.status_note, &agent.wait_state) {
        (Some(note), _) if !note.trim().is_empty() && agent.state.is_live() => parts.push(note.trim().to_owned()),
        (_, wait) if *wait != olo_armada_proto::WaitState::Working && agent.state.is_live() => parts.push(wait_words(wait)),
        _ => {
            stands_in = false;
            if agent.role.as_deref() == Some(TERMINAL_ROLE)
                && agent.state.is_live()
                && !matches!(agent.state, AgentState::Starting | AgentState::Unknown { .. })
            {
                match terminal_folder_leaf(&agent.cwd, project_root) {
                    Some(folder) => parts.push(olo_kit::tr!("running in {}", folder)),
                    None => parts.push(olo_kit::words::tr("running").to_owned()),
                }
            } else {
                parts.push(agent_state_word(agent).to_owned());
            }
            if let Some(effort) = agent.shown_effort() {
                parts.push(effort.as_str().to_owned());
            }
            if agent.usage.context_pct > 0.0 {
                parts.push(olo_kit::tr!("{}% ctx", format!("{:.0}", agent.usage.context_pct)));
            }
            // (Where its folder's settings, or the account's, brought a hook to its run: how
            // many programs they run, folded; the agent tab says them whole. ARMADA-HOST-21.)
            if agent.state.is_live()
                && let Some(part) = agent.lineage.started_with.as_ref().and_then(|with| with.brings.as_deref()).and_then(brings_said::row_part)
            {
                parts.push(part);
            }
        }
    }
    (parts.join(" · "), stands_in)
}

/// State word for a row or accessibility prefix: a live terminal says "running" (or
/// "starting" while starting), never "working".
pub(crate) fn agent_state_word(agent: &AgentView) -> &'static str {
    if agent.role.as_deref() == Some(TERMINAL_ROLE) {
        return match &agent.state {
            AgentState::Starting => olo_kit::words::tr("starting"),
            AgentState::Unknown { .. } => olo_kit::words::tr("unknown"),
            s if s.is_live() => olo_kit::words::tr("running"),
            other => state_word(other),
        };
    }
    state_word(&agent.state)
}

/// An agent's state as its row says it, in the person's language. (`short_label` stays the
/// daemon's word, which `oa` and the logs say: the tree said "working" and "stopped" in
/// English beside a German "Kim tippt …".) The states its row says in words of their own
/// ([`agent_line_in`]) never reach here: they keep the daemon's word.
fn state_word(state: &AgentState) -> &'static str {
    match state {
        AgentState::Starting => olo_kit::words::tr("starting"),
        AgentState::Working => olo_kit::words::tr("working"),
        AgentState::Idle => olo_kit::words::tr("idle"),
        AgentState::Done => olo_kit::words::tr("done"),
        AgentState::Draining { acked: true, .. } => olo_kit::words::tr("drained"),
        AgentState::Draining { acked: false, .. } => olo_kit::words::tr("draining"),
        AgentState::Paused { acked: true } => olo_kit::words::tr("paused"),
        AgentState::Paused { acked: false } => olo_kit::words::tr("pausing"),
        AgentState::Stopped => olo_kit::words::tr("stopped"),
        AgentState::Exited { .. } => olo_kit::words::tr("exited"),
        AgentState::Unknown { .. } => olo_kit::words::tr("unknown"),
        AgentState::SlowResponseMenu { .. } => olo_kit::words::tr("slow-menu"),
        AgentState::ContentFiltered { .. } => olo_kit::words::tr("filtered"),
        other => other.short_label(),
    }
}

/// What an agent said it waits on (`oa wait-state`), on its row, in the person's language:
/// all but its own words, which are as it wrote them.
fn wait_words(wait: &olo_armada_proto::WaitState) -> String {
    use olo_armada_proto::WaitState;
    match wait {
        WaitState::WaitingForLead => olo_kit::words::tr("waiting for lead").into(),
        WaitState::WaitingForChecks => olo_kit::words::tr("waiting for checks").into(),
        WaitState::WaitingForLane(lane) => olo_kit::tr!("waiting for {}", lane),
        other => other.display(),
    }
}

/// Whom an agent waits for (`AgentView::waiting_on`, never empty), on its row.
fn waiting_line(on: &[String]) -> String {
    match on {
        [one] => olo_kit::tr!("Waiting for {}", one).to_owned(),
        [one, two] => olo_kit::tr!("Waiting for {} and {}", one, two).to_owned(),
        [first, rest @ ..] => olo_kit::tr!("Waiting for {} and {} more", first, rest.len()).to_owned(),
        [] => String::new(),
    }
}

fn format_tokens(n: u64) -> String {
    if n >= 1_000_000 {
        format!("{:.1}M", n as f64 / 1_000_000.0)
    } else if n >= 1_000 {
        format!("{:.1}k", n as f64 / 1_000.0)
    } else {
        n.to_string()
    }
}

fn main() {
    olo_crash::install();
    if std::env::args().nth(1).as_deref() == Some("--elevation-payload-digests") {
        use sha2::{Digest, Sha256};
        let Some(payload) = elevation::PAYLOAD else {
            eprintln!("Armada does not carry elevation files");
            std::process::exit(1);
        };
        for (bytes, expected) in [(payload.helper, payload.helper_sha256), (payload.plugin, payload.plugin_sha256)] {
            let actual: String = Sha256::digest(bytes).iter().map(|byte| format!("{byte:02x}")).collect();
            if actual != expected {
                eprintln!("Armada’s embedded elevation file does not match its digest");
                std::process::exit(1);
            }
            println!("{actual}");
        }
        return;
    }
    assets::register_bundled();

    // Detect standalone operation (no Olo compositor socket or explicit --standalone).
    let args: Vec<String> = std::env::args().skip(1).collect();
    let standalone_flag = args.iter().any(|a| a == "--standalone");
    let no_olo_socket = std::env::var_os("OLO_SOCKET").is_none_or(|v| v.is_empty());
    let is_standalone = standalone_flag || no_olo_socket;
    let standalone_mode = if is_standalone {
        let env_theme = std::env::var("OLO_THEME").ok().filter(|s| !s.is_empty());
        let cfg = load_config();
        let chosen = env_theme.as_deref().or(cfg.standalone_theme.as_deref());
        Some(match chosen {
            Some("light") => ThemeMode::Light,
            _ => ThemeMode::Dark,
        })
    } else {
        None
    };

    olo_kit::on_upgrade(|windows| {
        if windows.len() == 1 {
            return windows.into_iter().next();
        }
        let mut main = windows.iter().find_map(|s| serde_json::from_str::<SavedWindowState>(s).ok())?;
        main.manage_hosts = windows.iter().find_map(|s| serde_json::from_str(s).ok());
        serde_json::to_string(&main).ok()
    });
    let restored: Option<SavedWindowState> = olo_kit::restored_state().and_then(|s| serde_json::from_str(&s).ok());

    olo_kit::run(APP_ID, move |_app| {
        // Apply standalone theme AFTER `olo_kit::run` invokes `theme::init()` so it is never overwritten!
        if let Some(mode) = standalone_mode {
            theme::set_standalone_mode(mode);
        }
        let opts = WindowOptions { min_size: Some((MIN_WIDTH, MIN_HEIGHT)), keep_size: Some(SharedString::from("main")), ..WindowOptions::new("Olo Agent Armada", 1060.0, 680.0) };
        open_window(opts, move |cx| ArmadaApp::new(restored, cx));
    });
}

/// The tree's rows, pressed as news arrives (the lead's live run, 2026-12-08: a press on
/// another agent's row lost twice in ten while agents were at work, and the next message
/// went to the agent still shown). In a window with no display, every step on its looper
/// in order: the tree drawn; then, in one step, a press queued at a row as drawn and an
/// agent's update applied as the daemon pushes it, both before the next frame (as when
/// news and a press come in one turn of a busy window); then the release.
#[cfg(test)]
mod tree_rows {
    mod project_menu;
    mod quick_visits;
    use super::*;
    use olo_kit::{MouseButton, WindowHandle};
    use std::{sync::mpsc, time::Duration};

    const WAIT: Duration = Duration::from_secs(10);
    const ADVANCED_HANG_GUARD: Duration = Duration::from_secs(75);
    const FILES_WINDOW_HANG_GUARD: Duration = Duration::from_secs(60);

    fn ask<V: View, R: Send + 'static>(window: &WindowHandle<V>, f: impl FnOnce(&mut V, &mut Cx<V>) -> R + Send + 'static) -> R {
        ask_with_guard(window, WAIT, f)
    }

    fn ask_with_guard<V: View, R: Send + 'static>(window: &WindowHandle<V>, hang_guard: Duration, f: impl FnOnce(&mut V, &mut Cx<V>) -> R + Send + 'static) -> R {
        let (tx, rx) = mpsc::channel();
        window.update(move |app, cx| {
            let answer = f(app, cx);
            cx.after_flush(move |_| {
                let _ = tx.send(answer);
            });
        });
        rx.recv_timeout(hang_guard).expect("the window's looper answers")
    }

    fn agent(handle: &str, state: AgentState) -> AgentView {
        serde_json::from_value(serde_json::json!({ "agent_id": handle, "handle": handle, "tree_id": "t", "cli": CliKind::Claude, "cwd": "/var/tmp", "state": state, "updated_at": 0 })).unwrap()
    }

    #[test]
    fn unchanged_vault_rows_follow_the_clock() {
        use crate::projects::test_host::{ask, drawn_at};
        use chrono::TimeZone as _;
        crate::test_language::in_language("en", || {
            let _lint = olo_kit::lint::Lint::new();
            let window = open_window(WindowOptions::new("Olo Agent Armada", 1180.0, 680.0), |cx| {
                let config = ClientConfig { hosts: Vec::new(), active_host_id: None, ..Default::default() };
                ArmadaApp::with_config(None, config, cx)
            });
            let added = chrono::Utc.with_ymd_and_hms(2025, 11, 18, 12, 0, 0).unwrap().timestamp_millis();
            let end = chrono::Utc.with_ymd_and_hms(2099, 9, 18, 15, 21, 0).unwrap().timestamp_millis();
            let vault: VaultSnapshot = serde_json::from_value(serde_json::json!({
                "tree_id":"t", "owner_handle":"", "storage":"service", "items":[{
                    "item_id":"v1", "tree_id":"t", "title":"Amber", "category":"login",
                    "created_by":"sam", "created_at":added, "updated_at":added, "share":{"until":end}
                }]
            })).unwrap();
            ask(&window, move |app, cx| {
                olo_kit::clock::set_twenty_four_hour(false);
                app.connecting = true;
                app.active_tree = Some("t".into());
                app.tab = MainTab::Vault;
                app.vault = vault;
                app.vault_changed();
                cx.invalidate();
            });
            let row = || {
                olo_kit::lint::nodes(&window).into_iter().filter(|n| n.role == "Row").filter_map(|n| n.name).find(|s| s.contains("Amber")).expect("Amber in the Vault table")
            };
            drawn_at(&window, 1180.0, |ns| ns.iter().any(|n| n.name.as_deref().is_some_and(|s| s.contains("Amber"))));
            let first = row();
            assert!(first.contains("3:21") && !first.contains("15:21"), "{first}");
            ask(&window, |_, cx| {
                olo_kit::clock::set_twenty_four_hour(true);
                cx.invalidate();
            });
            let after = row();
            window.close();
            assert!(after.contains("15:21") && after.contains("2099"), "after switching to 24 hours: {after}");
        });
    }

    #[test]
    fn quota_reset_uses_the_local_clock_when_the_provider_also_gives_an_instant() {
        let state = |reset_at| AgentState::QuotaExhausted {
            provider: "codex".into(),
            account: None,
            reset_at,
            detail: "Resets Dec 18, 3:21 PM (UTC)".into(),
            dialog: None,
        };
        crate::test_language::in_language("de", || {
            use chrono::TimeZone as _;
            let instant = |y, m, d| chrono::Utc.with_ymd_and_hms(y, m, d, 3, 21, 0).unwrap().timestamp();
            let now = instant(2026, 12, 13);
            let at = instant(2026, 12, 18);
            let next = instant(2027, 1, 1);
            let reset = |at, h24| reset_ahead(&state(Some(at * 1000)), now, h24).unwrap();
            assert_eq!(reset(now, true), "03:21");
            assert_eq!(reset(at, false), "18. Dez., 3:21 AM");
            assert_eq!(reset(next, true), "1. Jan. 2027, 03:21");
            olo_kit::words::set("ja");
            assert_eq!(reset(at, true), "12月18日 03:21");
            assert_eq!(reset(next, false), "2027年1月1日 午前3:21");
            assert_eq!(reset_ahead(&state(None), now, true).as_deref(), Some("Dec 18, 3:21 PM (UTC)"));
            let mut out = agent("sam", state(None));
            assert_eq!(agent_attention(&out).unwrap(), "Dec 18, 3:21 PM (UTC)まで割り当てを使い切りました");
            if let AgentState::QuotaExhausted { dialog, .. } = &mut out.state {
                *dialog = Some(olo_armada_proto::CLAUDE_LIMIT_MENU_DIALOG.into());
            }
            assert_eq!(agent_attention(&out).unwrap(), "メニューがあなたを待っています：Dec 18, 3:21 PM (UTC)まで割り当てを使い切りました");
        });
    }

    #[test]
    fn command_and_terminal_badges_use_the_selected_language() {
        const CASE: &str = "OLO_ARMADA_TEST_BADGE_LANGUAGE";
        const BADGE_HANG_GUARD: Duration = Duration::from_secs(60);
        let Ok(language) = std::env::var(CASE) else {
            for language in ["en", "de"] {
                let out = std::process::Command::new(std::env::current_exe().unwrap())
                    .args(["--exact", "tree_rows::command_and_terminal_badges_use_the_selected_language", "--nocapture"])
                    .env(CASE, language)
                    .env("OLO_LANGUAGE", language)
                    .output()
                    .unwrap();
                assert!(out.status.success(), "{language}: {}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
            }
            return;
        };
        let _lint = olo_kit::lint::Lint::new();
        assert_eq!(olo_kit::words::current().code, language);
        let window = olo_kit::open_window(WindowOptions::new("Olo Agent Armada", 1060.0, 680.0), |cx| {
            let config = ClientConfig { hosts: Vec::new(), active_host_id: None, ..Default::default() };
            let mut app = ArmadaApp::with_config(None, config, cx);
            let user = UserIdentity { handle: "dana".into(), email: String::new(), display_name: "Dana".into(), auth_level: AuthLevel::LocalPeer { uid: 0 } };
            app.conn = Some(Arc::new(ArmadaConn::LocalUnix { sock_path: crate::test_dir::nowhere(), user, next_id: Default::default(), wait: crate::transport::ANSWER_WAIT }));
            app.connecting = false;
            app.ever_connected = true;
            app.active_tree = Some("t".into());
            app.trees = vec![crate::projects::test_host::project("t", "Studio", 3)];
            let mut command = agent("preview", AgentState::Idle);
            command.cli = CliKind::Command;
            command.cwd = "/Studio".into();
            let mut terminal = agent("shell", AgentState::Idle);
            terminal.cli = CliKind::Command;
            terminal.role = Some(TERMINAL_ROLE.into());
            terminal.cwd = command.cwd.clone();
            // The sidebar shows an agent's kind when the project's agents run different programs.
            app.agents = vec![command, terminal, agent("builder", AgentState::Idle)];
            app.tab = MainTab::Agent;
            app.side_pane.show_pane();
            app
        });
        let badges = if language == "de" { [("preview", "Befehl"), ("shell", "Terminal")] } else { [("preview", "command"), ("shell", "terminal")] };
        for (handle, label) in badges {
            ask_with_guard(&window, BADGE_HANG_GUARD, move |app, cx| {
                app.selected_agent = Some(handle.into());
                cx.invalidate();
            });
            let nodes = olo_kit::lint::nodes(&window);
            assert!(nodes.iter().any(|node| node.role == "Label" && node.name.as_deref() == Some(label)), "{handle}'s heading should show {label:?}");
            let (tx, rx) = mpsc::channel();
            window.with(move |cx| {
                let _ = tx.send(olo_kit::review::drawn_lines(cx));
            });
            let drawn = rx.recv_timeout(BADGE_HANG_GUARD).expect("the agent badge paint hang guard expired");
            assert_eq!(drawn.iter().filter(|(text, _, _)| text == label).count(), 2, "{label:?} should be painted in the row and heading: {drawn:?}");
        }
        window.close();
    }

    #[test]
    fn the_effort_menu_offers_only_levels_the_host_reads() {
        use olo_kit::MenuItem;
        let _lint = olo_kit::lint::Lint::new();
        let window = olo_kit::open_window(WindowOptions::new("Olo Agent Armada", 1060.0, 680.0), |cx| ArmadaApp::with_config(None, ClientConfig::default(), cx));
        let menus = ask_with_guard(&window, Duration::from_secs(60), |app, _| {
            let mut builder = agent("builder", AgentState::Idle);
            builder.cli = CliKind::Codex;
            builder.model = Some("gpt-6.3-astra".into());
            app.selected_agent = Some(builder.handle.clone());
            app.agents = vec![builder];
            let mut status = ordered_status();
            [status.wire, olo_armada_proto::WIRE_LEVEL].map(|wire| {
                status.wire = wire;
                app.status = Some(status.clone());
                app.agent_menu()
                    .items
                    .into_iter()
                    .find_map(|item| match item {
                        MenuItem::Submenu(menu) if menu.title == "Effort" => Some(
                            menu.items
                                .into_iter()
                                .filter_map(|row| match row {
                                    MenuItem::Action(a) => Some(a.command),
                                    _ => None,
                                })
                                .collect::<Vec<_>>(),
                        ),
                        _ => None,
                    })
                    .unwrap()
            })
        });
        window.close();
        assert_eq!(menus[0], ["effort.low", "effort.medium", "effort.high", "effort.xhigh", "effort.max"]);
        assert_eq!(menus[1], ["effort.low", "effort.medium", "effort.high", "effort.xhigh", "effort.persistent", "effort.max", "effort.ultra"]);
    }

    #[test]
    fn copy_reference_from_both_menus_and_the_focused_project_tree() {
        const HANG_GUARD: Duration = Duration::from_secs(60);
        const BUILDER: &str = "t/builder-8 (project “Shop”, Claude Code, ID 01a256ca-ec3e-7513-9e47-a6973fb3ff15). oa agent show t/builder-8";
        const TERMINAL: &str = "t/shell (project “Shop”, Terminal, ID 01a256ca-ec3e-7513-9e47-a6973fb3ff16). oa agent show t/shell";
        const REMOTE: &str = "t/builder-8 (project “Shop”, Claude Code, ID 01a256ca-ec3e-7513-9e47-a6973fb3ff15, host “Lab”). oa agent show t/builder-8";
        let _lint = olo_kit::lint::Lint::new();
        let window = olo_kit::open_window(WindowOptions::new("Olo Agent Armada", 1060.0, 680.0), |cx| ArmadaApp::with_config(None, ClientConfig::default(), cx));
        let clipboard = || {
            let (tx, rx) = mpsc::channel();
            olo_kit::clipboard::paste_item(move |item| {
                let _ = tx.send(item.and_then(|i| i.text()).unwrap_or_default());
            });
            rx.recv_timeout(HANG_GUARD).expect("clipboard answers")
        };
        fn copy_is_last(menu: &Menu) -> bool {
            matches!(menu.items.as_slice(), [.., olo_kit::MenuItem::Separator, olo_kit::MenuItem::Action(a)] if a.command == "agent.copy_reference" && a.enabled)
        }
        ask_with_guard(&window, HANG_GUARD, |app, cx| {
            let user = UserIdentity { handle: "dana".into(), email: String::new(), display_name: "Dana".into(), auth_level: AuthLevel::LocalPeer { uid: 0 } };
            app.conn = Some(Arc::new(ArmadaConn::LocalUnix { sock_path: crate::test_dir::nowhere(), user, next_id: Default::default(), wait: crate::transport::ANSWER_WAIT }));
            app.connecting = false;
            app.ever_connected = true;
            app.active_tree = Some("t".into());
            app.trees = vec![crate::projects::test_host::project("t", "Shop", 2)];
            let mut builder = agent("builder-8", AgentState::Idle);
            builder.agent_id = "01a256ca-ec3e-7513-9e47-a6973fb3ff15".into();
            let mut terminal = agent("shell", AgentState::Idle);
            terminal.agent_id = "01a256ca-ec3e-7513-9e47-a6973fb3ff16".into();
            terminal.cli = CliKind::Command;
            terminal.role = Some(TERMINAL_ROLE.into());
            app.agents = vec![builder, terminal];
            app.tab = MainTab::Agent;
            app.selected_agent = Some("builder-8".into());
            app.side_pane.show_pane();
            cx.invalidate();
        });
        let in_bar = ask_with_guard(&window, HANG_GUARD, |app, cx| {
            let menu = app.menus(cx).into_iter().find(|menu| menu.title == "Agent").expect("Agent menu in the bar");
            app.command("agent.copy_reference", cx);
            copy_is_last(&menu)
        });
        let copied_builder = clipboard();
        let said_copy = olo_kit::lint::nodes(&window).iter().any(|n| n.name.as_deref() == Some("Copied a reference to builder-8."));

        let row = olo_kit::lint::nodes(&window).into_iter().find(|n| {
            n.role == "Row" && n.name.as_deref().is_some_and(|name| name.split_whitespace().next() == Some("shell"))
        }).expect("terminal row is drawn");
        let at = point(px(row.x + 20.0), px(row.y + row.height / 2.0));
        ask_with_guard(&window, HANG_GUARD, move |_, cx| cx.headless_move(at, None, Default::default())).recv_timeout(HANG_GUARD).unwrap();
        for pressed in [true, false] {
            ask_with_guard(&window, HANG_GUARD, move |_, cx| cx.headless_button(at, MouseButton::Right, pressed)).recv_timeout(HANG_GUARD).unwrap();
        }
        let (in_context, chose) = ask_with_guard(&window, HANG_GUARD, |app, cx| {
            let menu = olo_kit::menu::shown(cx).expect("terminal row opened its menu");
            // A change of selection while the menu is open must not retarget the copy.
            app.selected_agent = Some("builder-8".into());
            (copy_is_last(&menu), olo_kit::menu::choose_shown(cx, "agent.copy_reference"))
        });
        let copied_terminal = clipboard();
        if !chose {
            // The popup's Escape means Cancel. Leave it before trying Edit.
            ask_with_guard(&window, HANG_GUARD, |_, cx| cx.headless_key("escape")).recv_timeout(HANG_GUARD).unwrap();
        }

        let in_edit = ask_with_guard(&window, HANG_GUARD, |app, cx| {
            let host = serde_json::from_value(serde_json::json!({"id": "lab", "label": "Lab", "address": "dana@lab.example.invalid"})).unwrap();
            app.config.hosts = vec![host];
            app.connected_host_id = Some("lab".into());
            let row = app.side_rows.iter().position(|row| row.key == crate::sidebar_filter::RowKey::Agent("builder-8".into())).unwrap();
            app.agent_list.state_mut().select(row);
            app.agent_list.focus(cx);
            let edit = app.menus(cx).into_iter().find(|m| m.title == "Edit").unwrap();
            app.command("terminal.copy", cx);
            edit.items.iter().any(|item| matches!(item, olo_kit::MenuItem::Action(a) if a.command == "terminal.copy" && a.enabled))
        });
        let copied_remote = clipboard();
        window.close();
        let failures: Vec<_> = [
            ("Copy Reference ends the Agent menu", in_bar),
            ("Copy Reference ends the row menu", in_context && chose),
            ("the Agent menu copies the full agent reference", copied_builder == BUILDER),
            ("the status line confirms the copy", said_copy),
            ("the row menu copies the terminal under the pointer", copied_terminal == TERMINAL),
            ("Edit enables Copy for the project list", in_edit),
            ("Edit copies the selected row and includes its remote host", copied_remote == REMOTE),
        ].into_iter().filter_map(|(what, passed)| (!passed).then_some(what)).collect();
        assert!(failures.is_empty(), "{failures:?}; clipboard copies: {copied_builder:?}, {copied_terminal:?}, {copied_remote:?}");
    }

    /// a, b and c idle (in that order), `shown` shown; `pressed`'s row pressed where it is
    /// drawn as `turns`, the daemon says, starts working (to the top, the shown agent's row
    /// moved by it). Who is shown after.
    fn press_as_news_arrives(window: &WindowHandle<ArmadaApp>, shown: &str, pressed: &str, turns: &str) -> Option<String> {
        let shown = shown.to_owned();
        ask(window, move |app, cx| {
            app.agents = ["a", "b", "c"].iter().map(|h| agent(h, AgentState::Idle)).collect();
            app.selected_agent = Some(shown);
            cx.invalidate();
        });
        ask(window, |_, _| ());
        let pressed = pressed.to_owned();
        let row = olo_kit::lint::nodes(window)
            .into_iter()
            .find(|n| n.role == "Row" && n.name.as_deref().is_some_and(|name| name.split(' ').next() == Some(pressed.as_str())))
            .unwrap_or_else(|| panic!("{pressed}'s row is drawn"));
        let at = point(px(row.x + 20.0), px(row.y + row.height / 2.0));
        ask(window, move |_, cx| cx.headless_move(at, None, Default::default())).recv_timeout(WAIT).expect("the display thread takes the move");
        let news = agent(turns, AgentState::Working);
        ask(window, move |app, cx| {
            cx.headless_button(at, MouseButton::Left, true).recv_timeout(WAIT).expect("the display thread queues the press");
            app.message(Msg::Push(Box::new(ServerPush::AgentUpdated(news))), cx);
            // A busy looper can try to draw before taking the next message.
            // Try as soon as the view returns, with the press still queued.
            let id = cx.window_id();
            cx.looper().defer(move |looper| {
                let _ = olo_kit::with_window_on(looper, id, |cx| cx.flush_now()).expect("the agent window is open");
            });
        });
        ask(window, move |_, cx| cx.headless_button(at, MouseButton::Left, false)).recv_timeout(WAIT).expect("the display thread takes the release");
        ask(window, |app, _| app.selected_agent.clone())
    }

    /// Status ▸ Jobs lists what its search leaves, what runs or waits first, then the newest,
    /// or by a column's head once one is pressed; the count left on its heading. The job
    /// chosen stays chosen, by its id, as jobs come and go, and gone, nothing is. The view,
    /// its sort and the job chosen come back with the window; a window kept by a build from
    /// before the tab was "Status" opens on the tab and the view it had. (ARMADA-HOST-8 B.)
    #[test]
    fn status_jobs_lists_what_is_asked_and_keeps_the_job_chosen() {
        let _lint = olo_kit::lint::Lint::new();
        let job = |id: &str, status: &str, at: i64| -> JobRecord {
            serde_json::from_value(serde_json::json!({ "job_id": id, "tree_id": "t", "requested_by": "b-1", "name": id, "command": ["make", id], "cwd": "/var/tmp", "status": status, "created_at": at })).unwrap()
        };
        let open = |saved: Option<SavedWindowState>| {
            let config = ClientConfig { hosts: Vec::new(), active_host_id: None, ..Default::default() };
            olo_kit::open_window(WindowOptions::new("Olo Agent Armada", 1060.0, 680.0), move |cx| {
                let mut app = ArmadaApp::with_config(saved, config, cx);
                app.connecting = true;
                app
            })
        };
        let nodes = |window: &WindowHandle<ArmadaApp>| {
            ask(window, |_, _| ());
            olo_kit::lint::nodes(window)
        };
        // (The jobs' rows in the order drawn, by name, and the one selected.)
        let names = ["lint", "e2e", "build", "smoke", "deploy", "audit"];
        let listed = |window: &WindowHandle<ArmadaApp>| {
            let mut rows: Vec<_> = nodes(window).into_iter().filter(|n| n.role == "Row" && n.name.as_deref().and_then(|n| n.split(' ').next()).is_some_and(|w| names.contains(&w))).collect();
            rows.sort_by_key(|n| n.row);
            let first = |name: Option<&str>| name.unwrap_or_default().split(' ').next().unwrap_or_default().to_owned();
            (rows.iter().map(|n| first(n.name.as_deref())).collect::<Vec<_>>(), rows.iter().find(|n| n.selected == Some(true)).map(|n| first(n.name.as_deref())))
        };
        let press = |window: &WindowHandle<ArmadaApp>, role: &str, starts: &str| {
            let all = nodes(window);
            let node = all.iter().find(|n| n.role == role && n.name.as_deref().is_some_and(|n| n.starts_with(starts))).unwrap_or_else(|| panic!("no {role} {starts}"));
            let at = point(px(node.x + 12.0), px(node.y + node.height / 2.0));
            ask(window, move |_, cx| cx.headless_move(at, None, Default::default())).recv_timeout(WAIT).expect("the display thread takes the move");
            ask(window, move |_, cx| cx.headless_button(at, MouseButton::Left, true)).recv_timeout(WAIT).expect("the display thread takes the press");
            ask(window, move |_, cx| cx.headless_button(at, MouseButton::Left, false)).recv_timeout(WAIT).expect("the display thread takes the release");
        };
        let says = |window: &WindowHandle<ArmadaApp>, words: &str| nodes(window).iter().any(|n| n.name.as_deref() == Some(words));

        let window = open(None);
        ask(&window, move |app, cx| {
            app.tab = MainTab::Board;
            app.board_pane.view = crate::board::BoardView::Jobs;
            app.jobs = vec![job("lint", "succeeded", 1), job("e2e", "failed", 3), job("build", "running", 2), job("smoke", "failed", 4), job("deploy", "queued", 5)];
            cx.invalidate();
        });
        assert_eq!(listed(&window).0, ["deploy", "build", "smoke", "e2e", "lint"], "what runs or waits first, then the newest");
        ask(&window, |app, cx| app.message(Msg::Jobs(crate::jobs_view::JobsMsg::Filtered("status:failed".into())), cx));
        assert_eq!(listed(&window).0, ["smoke", "e2e"]);
        assert!(says(&window, "2 of 5"), "the count the search leaves isn't on the heading");
        ask(&window, |app, cx| app.message(Msg::Jobs(crate::jobs_view::JobsMsg::Filtered(String::new())), cx));
        press(&window, "ColumnHeader", "Job");
        assert_eq!(listed(&window).0, ["build", "deploy", "e2e", "lint", "smoke"], "by name, once its head is pressed");
        press(&window, "Row", "e2e");
        assert_eq!(listed(&window).1.as_deref(), Some("e2e"));
        ask(&window, move |app, cx| {
            app.jobs.push(job("audit", "running", 6));
            cx.invalidate();
        });
        assert_eq!(listed(&window), (["audit", "build", "deploy", "e2e", "lint", "smoke"].map(String::from).to_vec(), Some("e2e".to_owned())), "the job chosen moved off by one that came");
        let saved: SavedWindowState = ask(&window, |app, cx| serde_json::from_str(&app.save_state(cx).unwrap()).unwrap());
        ask(&window, |app, cx| {
            app.jobs.retain(|j| j.job_id != "e2e");
            cx.invalidate();
        });
        assert_eq!(listed(&window).1, None, "a job gone is still chosen");
        assert!(says(&window, "No Job Chosen"));
        // (Cancel Job…'s confirmation: Return is "Don’t Cancel"'s, nothing asked of the host;
        // its "Cancel Job" asks, here "Not connected" as no host is. Before, Return cancelled.)
        press(&window, "Row", "build");
        press(&window, "Button", "Cancel Job…");
        assert!(says(&window, "Cancel the job build?"), "Cancel Job… asks nothing");
        ask(&window, |_, cx| cx.headless_key("enter")).recv_timeout(WAIT).expect("the display thread takes Return");
        assert_eq!(ask(&window, |app, _| (app.pending_confirm.is_some(), app.toast.clone())), (false, None), "Return cancelled the job");
        press(&window, "Button", "Cancel Job…");
        let confirm = nodes(&window).into_iter().find(|n| n.role == "Button" && n.name.as_deref() == Some("Cancel Job")).expect("the confirmation's Cancel Job");
        let at = point(px(confirm.x + 12.0), px(confirm.y + confirm.height / 2.0));
        ask(&window, move |_, cx| cx.headless_move(at, None, Default::default())).recv_timeout(WAIT).expect("the display thread takes the move");
        ask(&window, move |_, cx| cx.headless_button(at, MouseButton::Left, true)).recv_timeout(WAIT).expect("the display thread takes the press");
        ask(&window, move |_, cx| cx.headless_button(at, MouseButton::Left, false)).recv_timeout(WAIT).expect("the display thread takes the release");
        assert_eq!(ask(&window, |app, _| app.toast.clone()), Some(("Not connected to olo-armadad.".to_owned(), true)));
        window.close();

        // (One at a time, in a narrow window: a job chosen is shown in the list's place; back
        // at the list by its arrow, a press on its row shows it again. Before, that press
        // selected nothing new and nothing came.)
        let config = ClientConfig { hosts: Vec::new(), active_host_id: None, ..Default::default() };
        let window = olo_kit::open_window(WindowOptions::new("Olo Agent Armada", 400.0, 680.0), move |cx| {
            let mut app = ArmadaApp::with_config(None, config, cx);
            app.connecting = true;
            app
        });
        ask(&window, move |app, cx| {
            app.tab = MainTab::Board;
            app.side_pane.show_rest();
            app.board_pane.view = crate::board::BoardView::Jobs;
            app.jobs = vec![job("build", "running", 2), job("lint", "succeeded", 1)];
            cx.invalidate();
        });
        assert_eq!(listed(&window).0, ["build", "lint"], "the list first");
        press(&window, "Row", "build");
        assert!(listed(&window).0.is_empty() && says(&window, "Asked by"), "build chosen isn't shown");
        press(&window, "Button", "Jobs");
        assert_eq!(listed(&window), (["build", "lint"].map(String::from).to_vec(), Some("build".to_owned())), "the arrow isn't back at the list");
        press(&window, "Row", "build");
        assert!(listed(&window).0.is_empty() && says(&window, "Asked by"), "a press on the job chosen showed nothing");
        window.close();

        let kept = saved.jobs.clone().expect("the view's own isn't kept");
        assert_eq!((saved.board_view, kept.chosen.as_deref(), kept.sort.clone()), (3, Some("e2e"), Some(("Job".to_owned(), true))));
        let window = open(Some(saved));
        assert_eq!(ask(&window, |app, _| (app.tab, app.board_pane.view, app.jobs_pane.chosen.clone())), (MainTab::Board, crate::board::BoardView::Jobs, Some("e2e".to_owned())));
        window.close();
        // (As v2026.12.08.2 kept it: no `jobs`, the Fleet third of three.)
        let before: SavedWindowState = serde_json::from_value(serde_json::json!({ "host_id": null, "tree_id": null, "agent_handle": null, "tab": "board", "sidebar_width": 240.0, "sidebar_collapsed": false, "board_view": 2 })).unwrap();
        let window = open(Some(before));
        assert_eq!(ask(&window, |app, _| (app.tab, app.board_pane.view)), (MainTab::Board, crate::board::BoardView::Fleet));
        assert!(nodes(&window).iter().any(|n| n.role == "Tab" && n.name.as_deref() == Some("Status") && n.selected == Some(true)), "the tab isn't “Status”, chosen");
        window.close();
    }

    /// Status ▸ Jobs as a person meets it: the archived out of the list and its count until
    /// the Status filter names them; the filters reached by Tab from the search; several
    /// jobs selected by the keyboard (⇧↓, Ctrl+A) and
    /// said in a job's place, whose Archive asks the host for each that can be archived; a
    /// host older than archiving refuses in words and is asked nothing; a slot chosen under
    /// the list says who holds it, a job by its name (pressed, it is chosen in the list) and
    /// someone's own command as no job; the slots sorted by a header, a row pressed is the
    /// slot it shows. (New: no archive, one row at a time, filters Tab passed over, a slot
    /// said "2 of 32" and nothing of who, and headers that sorted nothing.)
    #[test]
    fn jobs_are_archived_several_at_once_and_a_slot_says_who_holds_it() {
        let _lint = olo_kit::lint::Lint::new();
        let (window, asked, _dir) = app_on_a_host(1060.0, 680.0);
        let job = |id: &str, status: &str, at: i64, archived: bool| -> JobRecord {
            let mut job: JobRecord = serde_json::from_value(serde_json::json!({ "job_id": id, "tree_id": "t", "requested_by": "b-1", "name": id, "command": ["make", id], "cwd": "/var/tmp", "status": status, "created_at": at, "started_at": at })).unwrap();
            if archived {
                (job.archived_at, job.archived_by) = (Some(at), Some("@kim".into()));
            }
            job
        };
        let jobs = move || vec![job("lint", "succeeded", 1, false), job("e2e", "failed", 3, false), job("build", "running", 2, false), job("smoke", "failed", 4, true), job("deploy", "cancelled", 5, false)];
        let nodes = |window: &WindowHandle<ArmadaApp>| {
            ask(window, |_, _| ());
            olo_kit::lint::nodes(window)
        };
        let names = ["lint", "e2e", "build", "smoke", "deploy"];
        let listed = |window: &WindowHandle<ArmadaApp>| {
            let mut rows: Vec<_> = nodes(window).into_iter().filter(|n| n.role == "Row" && n.name.as_deref().and_then(|n| n.split(' ').next()).is_some_and(|w| names.contains(&w))).collect();
            rows.sort_by_key(|n| n.row);
            rows.iter().map(|n| n.name.as_deref().unwrap_or_default().split(' ').next().unwrap_or_default().to_owned()).collect::<Vec<_>>()
        };
        let press = |window: &WindowHandle<ArmadaApp>, role: &str, starts: &str| {
            let all = nodes(window);
            let node = all.iter().find(|n| n.role == role && n.name.as_deref().is_some_and(|n| n.starts_with(starts))).unwrap_or_else(|| panic!("no {role} {starts}"));
            let at = point(px(node.x + 12.0), px(node.y + node.height / 2.0));
            ask(window, move |_, cx| cx.headless_move(at, None, Default::default())).recv_timeout(WAIT).expect("the display thread takes the move");
            ask(window, move |_, cx| cx.headless_button(at, MouseButton::Left, true)).recv_timeout(WAIT).expect("the display thread takes the press");
            ask(window, move |_, cx| cx.headless_button(at, MouseButton::Left, false)).recv_timeout(WAIT).expect("the display thread takes the release");
        };
        let key = |window: &WindowHandle<ArmadaApp>, keys: &'static str| ask(window, move |_, cx| cx.headless_key(keys)).recv_timeout(WAIT).expect("the display thread takes the key");
        let says = |window: &WindowHandle<ArmadaApp>, words: &str| nodes(window).iter().any(|n| n.name.as_deref().is_some_and(|n| n.contains(words)));
        let first_archive = || std::iter::from_fn(|| asked.recv_timeout(WAIT).ok()).find_map(|r| if let Request::JobArchive { job_ids, archived } = r { Some((job_ids, archived)) } else { None });

        ask(&window, move |app, cx| {
            app.tab = MainTab::Board;
            app.board_pane.view = crate::board::BoardView::Jobs;
            app.jobs = jobs();
            cx.invalidate();
        });
        assert_eq!(listed(&window), ["build", "deploy", "e2e", "lint"], "the archived listed, or not what runs first");
        assert!(says(&window, "4 jobs"), "the count isn't of what is listed");
        ask(&window, |app, cx| app.message(Msg::Jobs(crate::jobs_view::JobsMsg::Filtered("status:archived".into())), cx));
        assert_eq!(listed(&window), ["smoke"]);
        assert!(says(&window, "1 job"));
        ask(&window, |app, cx| app.message(Msg::Jobs(crate::jobs_view::JobsMsg::Filtered(String::new())), cx));
        // (The keyboard alone: Tab goes from the search to the Status filter's menu, then to
        // Asked By's. Fault: the four filters were passed over, the search's Tab going to
        // the list.)
        let focused = |window: &WindowHandle<ArmadaApp>| nodes(window).into_iter().find(|n| n.focused).map(|n| (n.role, n.name.unwrap_or_default()));
        press(&window, "TextInput", "Search");
        assert_eq!(focused(&window).map(|f| f.0), Some("TextInput".to_owned()), "the search didn't take the keyboard");
        key(&window, "tab");
        assert_eq!(focused(&window), Some(("ComboBox".to_owned(), "Status".to_owned())), "Tab passed over the Status filter");
        key(&window, "tab");
        assert_eq!(focused(&window), Some(("ComboBox".to_owned(), "Asked By".to_owned())), "Tab passed over the Asked By filter");

        press(&window, "Row", "deploy");
        key(&window, "shift-down");
        assert!(says(&window, "2 Jobs Selected"), "⇧↓ selected no second job");
        // (A host older than archiving: said, and asked nothing.)
        press(&window, "Button", "Archive");
        assert_eq!(ask(&window, |app, _| app.toast.clone()), Some(("This host’s daemon is older than archiving jobs: update Olo there.".to_owned(), true)));
        ask(&window, |app, cx| {
            app.status.as_mut().unwrap().job_archive = true;
            cx.invalidate();
        });
        press(&window, "Row", "lint");
        key(&window, "ctrl-a");
        assert!(says(&window, "4 Jobs Selected"), "Ctrl+A selected not every job listed");
        press(&window, "Button", "Archive");
        assert_eq!(first_archive(), Some((["deploy", "e2e", "lint"].map(String::from).to_vec(), true)), "not those that can be, or the older host was asked");
        // (Its answer taken in, and the project the host gave after it, before what follows
        // is set: the stand-in host's empty project came after it, as it happened, and took
        // the slot or the job holding it away.)
        let given_up = std::time::Instant::now() + WAIT;
        while ask(&window, |app, _| app.actions_out) > 0 {
            assert!(std::time::Instant::now() < given_up, "the archive was never answered");
            std::thread::yield_now();
        }

        // A slot chosen: who holds it.
        let now = olo_armada_proto::now_ms();
        ask(&window, move |app, cx| {
            app.jobs = jobs();
            let mine = olo_armada_proto::Holder { holder: "t/b-6:41".into(), who: Some("t/b-6".into()), places: 1, since: Some(now - 120_000), command: vec!["cargo".into(), "test".into()], cwd: Some("/var/tmp/w".into()), ..Default::default() };
            let theirs = olo_armada_proto::Holder { holder: "build".into(), job_id: Some("build".into()), job_name: Some("build".into()), who: Some("t/b-1".into()), places: 1, since: Some(now - 60_000), command: vec!["make".into(), "build".into()], ..Default::default() };
            let docs = olo_armada_proto::SlotInfo { name: "a-docs".into(), capacity: 2, held_by: Vec::new(), queued: Vec::new(), holders: Vec::new(), waiting: Vec::new() };
            app.slots = vec![docs, olo_armada_proto::SlotInfo { name: "ci".into(), capacity: 32, held_by: vec!["t/b-6:41".into(), "build".into()], queued: Vec::new(), holders: vec![mine, theirs], waiting: Vec::new() }];
            cx.invalidate();
        });
        press(&window, "Row", "ci");
        assert!(says(&window, "Slot ci") && says(&window, "b-6’s command, not a job") && says(&window, "Job build"), "the slot doesn't say who holds it");
        press(&window, "Row", "Job build");
        assert_eq!(ask(&window, |app, _| app.jobs_pane.chosen.clone()), Some("build".to_owned()), "the job holding it isn't chosen");
        assert!(says(&window, "Asked by"), "the job holding it isn't shown");

        // (The slots sorted by how much of each is in use, the most first: a row pressed is
        // the slot it shows.)
        press(&window, "ColumnHeader", "In Use");
        press(&window, "ColumnHeader", "In Use");
        let mut slots: Vec<_> = nodes(&window).into_iter().filter(|n| n.role == "Row" && n.name.as_deref().is_some_and(|n| n.starts_with("ci") || n.starts_with("a-docs"))).collect();
        slots.sort_by_key(|n| n.row);
        assert_eq!(slots.iter().map(|n| n.name.as_deref().unwrap_or_default().split(' ').next().unwrap_or_default()).collect::<Vec<_>>(), ["ci", "a-docs"], "In Use, pressed twice, didn't sort the most used first");
        press(&window, "Row", "a-docs");
        assert!(says(&window, "Slot a-docs") && !says(&window, "Slot ci"), "the row pressed isn't the slot shown");
        window.close();
    }

    /// A running job's time moves by itself, and a view of ended jobs rests: listed, a
    /// running job's Took asks to be drawn again within a second, and chosen, its "Running
    /// for" holds a second; with none running, nothing in the view asks so soon. Decided by
    /// what the drawing asks of the window's clock, with no time let pass. (Before: a running
    /// job's "Running for" stood at "0s (started just now)" till something else drew it.)
    #[test]
    fn a_running_jobs_time_moves_by_itself_and_ended_ones_rest() {
        let _lint = olo_kit::lint::Lint::new();
        let (window, _asked, _dir) = app_on_a_host(1060.0, 680.0);
        let now = olo_armada_proto::now_ms();
        let job = |id: &str, status: &str, ago_ms: i64| -> JobRecord {
            let ended = (status != "running").then_some(now - ago_ms + 45_000);
            serde_json::from_value(serde_json::json!({ "job_id": id, "tree_id": "t", "requested_by": "b-1", "name": id, "command": ["make", id], "cwd": "/var/tmp", "status": status, "created_at": now - ago_ms, "started_at": now - ago_ms, "finished_at": ended })).unwrap()
        };
        const DAYS: i64 = 3 * 24 * 3600 * 1000;
        let ended = vec![job("lint", "succeeded", DAYS), job("e2e", "failed", DAYS + 60_000)];
        // (What was drawn since the clock last ticked asked, after a tick: each drawing that
        // moves with time asks again as it is drawn.)
        let asks = |window: &WindowHandle<ArmadaApp>| {
            ask(window, |_, cx| cx.headless_tick());
            ask(window, |_, cx| (cx.headless_paint_asked(), cx.headless_wakes_within()))
        };
        let shown = ended.clone();
        ask(&window, move |app, cx| {
            app.tab = MainTab::Board;
            app.board_pane.view = crate::board::BoardView::Jobs;
            app.jobs = shown;
            app.jobs_pane.chosen = Some("lint".into());
            cx.invalidate();
        });
        let (paint, wake) = asks(&window);
        assert!(paint.is_none_or(|s| s > 1.0) && wake.is_none_or(|w| w > Duration::from_secs(1)), "with nothing running the view asked to be drawn within {paint:?} s and said again within {wake:?}");

        let mut running = ended;
        running.push(job("build", "running", 5_000));
        ask(&window, move |app, cx| {
            app.jobs = running;
            app.jobs_pane.chosen = Some("build".into());
            cx.invalidate();
        });
        assert!(olo_kit::lint::nodes(&window).iter().any(|n| n.name.as_deref().is_some_and(|n| n.starts_with("Running for"))), "the running job isn't shown");
        let (paint, wake) = asks(&window);
        assert!(paint.is_some_and(|s| s <= 1.0), "a running job's Took asked to be drawn again within {paint:?} s");
        assert!(wake.is_some_and(|w| w <= Duration::from_secs(1)), "its Running for holds for {wake:?}");
        window.close();
    }

    /// The jobs' list made in a window too narrow for a job beside it is fitted the first time
    /// both show: a window opened in a vertical half, then made wider, shows when each job
    /// started. (Before: the list stayed as wide as it was made, 260 points, its jobs' names
    /// and how each went and no time, in every language longer than English, 2026-12-10.)
    #[test]
    fn a_jobs_list_first_made_folded_is_fitted_when_the_window_widens() {
        let _lint = olo_kit::lint::Lint::new();
        let (window, _asked, _dir) = app_on_a_host(560.0, 700.0);
        let now = olo_armada_proto::now_ms();
        let jobs: Vec<JobRecord> = ["lint", "e2e"]
            .iter()
            .map(|id| serde_json::from_value(serde_json::json!({ "job_id": id, "tree_id": "t", "requested_by": "b-1", "name": id, "command": ["make", id], "cwd": "/var/tmp", "status": "succeeded", "created_at": now - 600_000, "started_at": now - 600_000, "finished_at": now - 540_000 })).unwrap())
            .collect();
        ask(&window, move |app, cx| {
            app.tab = MainTab::Board;
            app.board_pane.view = crate::board::BoardView::Jobs;
            app.jobs = jobs;
            cx.invalidate();
        });
        let beside = |nodes: &[olo_kit::commands::UiNode]| nodes.iter().any(|n| n.name.as_deref() == Some("No Job Chosen"));
        ask(&window, |_, _| ());
        assert!(!beside(&olo_kit::lint::nodes(&window)), "560 points wide, the list and a job showed side by side");
        ask(&window, |_, cx| cx.resize_window(olo_kit::size(px(1060.0), px(680.0))));
        let given_up = std::time::Instant::now() + WAIT;
        let nodes = loop {
            ask(&window, |_, _| ());
            let nodes = olo_kit::lint::nodes(&window);
            if beside(&nodes) {
                break nodes;
            }
            assert!(std::time::Instant::now() < given_up, "made wider, the window never showed a job's place beside the list");
            std::thread::yield_now();
        };
        assert!(nodes.iter().any(|n| n.role == "ColumnHeader" && n.name.as_deref() == Some("Started")), "the list kept the width it was made folded: no Started");
        window.close();
    }

    /// A job of the project shown archived or put back, its Activity is asked for again: its
    /// lines are drawn seen for everyone, or news again. (Before: no item comes of an archive,
    /// and an archived job's "may be waiting at its terminal" stayed new, in the list and in
    /// the tab's count, till something else was.)
    #[test]
    fn activity_is_asked_again_as_a_job_is_archived() {
        let (window, asked, _dir) = app_on_a_host(1060.0, 680.0);
        ask(&window, |app, _| {
            app.activity.tree_id = Some("t".into());
            app.status.as_mut().unwrap().activity = true;
        });
        while asked.try_recv().is_ok() {}
        let archived: olo_armada_proto::ArmadaEvent = serde_json::from_value(serde_json::json!({
            "seq": 9, "ts": 2, "tree_id": "t", "handle": "@kim", "kind": "job_archived", "summary": "@kim archived job build"
        }))
        .unwrap();
        ask(&window, move |app, cx| app.message(Msg::Push(Box::new(ServerPush::Event(archived))), cx));
        let again = std::iter::from_fn(|| asked.recv_timeout(WAIT).ok()).any(|r| matches!(&r, Request::ActivityList { tree_id, .. } if tree_id == "t"));
        assert!(again, "a job archived, Activity wasn't asked for again");
        window.close();
    }

    /// The closed project picker marks, in amber, how many of the other projects' agents and
    /// pins need the person, the project it shows left out: its tip (what agents read of
    /// it) names the one project, or says how many; with no other project needing them, no
    /// mark. (Fault: a decision waiting in another project was seen only by opening the
    /// picker, request 94.)
    #[test]
    fn the_closed_project_picker_counts_what_other_projects_need() {
        let (window, _asked, _dir) = app_on_a_host(1060.0, 680.0);
        let project = |id: &str, name: &str, agents: usize, pins: usize| TreeSummary { attention_count: agents, pins_wanting: pins, ..crate::projects::test_host::project(id, name, 2) };
        let shown = |trees: Vec<TreeSummary>, front: &'static str| {
            ask(&window, move |app, cx| {
                app.trees = trees;
                app.active_tree = Some(front.into());
                cx.invalidate();
            });
            let nodes = olo_kit::lint::nodes(&window);
            let field = nodes.iter().find(|n| n.role == "Button" && n.name.as_deref() == Some("Switch project")).expect("the project picker").clone();
            let inside = |n: &&olo_kit_base::commands::UiNode| n.x >= field.x && n.x + n.width <= field.x + field.width && n.y >= field.y && n.y + n.height <= field.y + field.height;
            nodes.iter().filter(|n| n.role == "Status").find(inside).map(|n| (n.value.clone().unwrap_or_default(), n.name.clone().unwrap_or_default()))
        };
        let (website, docs) = (project("t", "website", 1, 1), project("docs", "docs", 0, 0));
        assert_eq!(shown(vec![website.clone(), project("billing", "billing", 2, 1), docs.clone()], "t"), Some(("3".into(), "“billing” needs you".into())), "website's own two left out");
        assert_eq!(shown(vec![website.clone(), project("billing", "billing", 2, 1), project("docs", "docs", 0, 1)], "t"), Some(("4".into(), "2 other projects need you".into())));
        assert_eq!(shown(vec![website.clone(), project("billing", "billing", 2, 1), docs.clone()], "billing"), Some(("2".into(), "“website” needs you".into())));
        assert_eq!(shown(vec![website, project("billing", "billing", 0, 0), docs], "t"), None, "a mark with nothing elsewhere");
        window.close();
    }

    /// The app on a stand-in host whose project `t` is in front, and what the host is asked
    /// from then on: every request answered, none acted on.
    fn app_on_a_host(width: f32, height: f32) -> (WindowHandle<ArmadaApp>, mpsc::Receiver<Request>, crate::test_dir::TestDir) {
        let dir = crate::test_dir::TestDir::new("questions-test");
        let sock = dir.join("d.sock");
        let asked = crate::projects::test_host::serve(&sock, |request| {
            Ok(match request {
                Request::DaemonStatus => ResponseData::DaemonStatus(ordered_status()),
                Request::TreeList => ResponseData::Trees(vec![crate::projects::test_host::project("t", "t", 0)]),
                Request::AgentList { .. } => ResponseData::Agents(Vec::new()),
                Request::JobList { .. } => ResponseData::Jobs(Vec::new()),
                _ => ResponseData::Ok,
            })
        });
        let user = UserIdentity { handle: "dana".into(), email: String::new(), display_name: String::new(), auth_level: AuthLevel::LocalPeer { uid: 0 } };
        let conn = Arc::new(ArmadaConn::LocalUnix { sock_path: sock, user, next_id: Default::default(), wait: crate::transport::ANSWER_WAIT });
        let config = ClientConfig { hosts: Vec::new(), active_host_id: None, ..Default::default() };
        let window = olo_kit::open_window(WindowOptions::new("Olo Agent Armada", width, height), move |cx| ArmadaApp::with_config(None, config, cx));
        ask(&window, move |app, cx| {
            app.connecting = false;
            app.conn = Some(conn);
            app.status = Some(ordered_status());
            app.active_tree = Some("t".into());
            cx.invalidate();
        });
        (window, asked, dir)
    }

    /// A test's window keeps what it saves in a folder of its own, gone with the window: the
    /// settings it saves as the person changes them (Bigger Text, one of its eight saves).
    /// (Fault: every test window saved its made-up hosts over the account's settings as it
    /// connected, found-7.)
    #[test]
    fn a_test_window_saves_in_a_folder_of_its_own_gone_with_it() {
        let config = ClientConfig { hosts: Vec::new(), active_host_id: None, ..Default::default() };
        let window = olo_kit::open_window(WindowOptions::new("Olo Agent Armada", 1060.0, 680.0), move |cx| ArmadaApp::with_config(None, config, cx));
        let (hosts, size) = ask(&window, |app, cx| {
            app.message(Msg::TerminalLook(TerminalLook::Bigger), cx);
            (app.files.hosts.clone(), app.config.terminal.font_size)
        });
        assert!(crate::test_dir::is_a_tests(&hosts), "saved at {}", hosts.display());
        let saved: ClientConfig = serde_json::from_slice(&std::fs::read(&hosts).expect("saved in the window's folder")).unwrap();
        assert_eq!(saved.terminal.font_size, size, "what it saved");
        let folder = hosts.parent().unwrap().to_owned();
        window.close();
        let until = std::time::Instant::now() + WAIT;
        while folder.exists() && std::time::Instant::now() < until {
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(!folder.exists(), "{} left after its window", folder.display());
    }

    /// A window over a settings file it can't read saves nothing over it, from its start's
    /// connection on, and says so across the window, in its whole and in its row (a short
    /// window), never by a value from the file; Start Fresh… asks, its keeping answer on the
    /// right, Return's and Escape's; its Start Fresh puts the file aside, bytes and mode as
    /// they were, says where in the notice's place, and the window saves from then on.
    /// (Fault: the start's connection saved This Computer alone over a newer build's file,
    /// every host lost: found-7.)
    #[test]
    fn a_window_over_settings_it_cant_read_saves_nothing_until_started_fresh() {
        use crate::projects::test_host::{alert_buttons, alert_says, press_key};
        use std::os::unix::fs::PermissionsExt as _;
        let _lint = olo_kit::lint::Lint::new();
        let files = AppFiles::of_a_test();
        let hosts = files.hosts.clone();
        std::fs::create_dir_all(hosts.parent().unwrap()).unwrap();
        let bytes = "{\"hosts\": [{\"id\": \"lab\", \"label\": \"Lab\", \"address\": \"dana@lab.example\", \"ssh_auth\": {\"kind\": \"passkey\", \"reference\": \"op://dana-vault/lab/key\"}}], \"active_host_id\": \"lab\"}";
        std::fs::write(&hosts, bytes).unwrap();
        std::fs::set_permissions(&hosts, std::fs::Permissions::from_mode(0o640)).unwrap();
        let mut settings = crate::config::load_settings_at(&hosts);
        // (This Computer's daemon: a socket of the test's own, never there.)
        settings.config.hosts[0].socket_path = Some(hosts.with_file_name("d.sock").to_string_lossy().into_owned());
        let window = olo_kit::open_window(WindowOptions::new("Olo Agent Armada", 1060.0, 680.0), move |cx| ArmadaApp::with_files(None, settings, files, cx));
        let title = "Armada Can’t Read Its Settings";
        let said = |window: &WindowHandle<ArmadaApp>| {
            ask(window, |_, _| ());
            olo_kit::lint::nodes(window).into_iter().find(|n| n.role == "Alert" && n.name.as_deref() == Some(title))
        };
        let values = ["dana@", "lab.example", "passkey", "op://", "\"Lab\""];
        let at = |width: f32, height: f32, scale: f32| {
            let until = std::time::Instant::now() + WAIT;
            while !ask(&window, move |_, cx| {
                cx.set_headless_scale(scale);
                cx.resize_window(olo_kit::size(px(width), px(height)));
                cx.scale_factor() == scale && (f32::from(cx.viewport_size().width) - width).abs() < 0.5 && (f32::from(cx.viewport_size().height) - height).abs() < 0.5
            }) {
                assert!(std::time::Instant::now() < until, "the window never came to {width}×{height} at {scale}×");
            }
        };
        let click = |x: f32, y: f32| {
            let at = point(px(x), px(y));
            ask(&window, move |_, cx| cx.headless_move(at, None, Default::default())).recv_timeout(WAIT).expect("the display thread takes the move");
            ask(&window, move |_, cx| cx.headless_button(at, MouseButton::Left, true)).recv_timeout(WAIT).expect("the display thread takes the press");
            ask(&window, move |_, cx| cx.headless_button(at, MouseButton::Left, false)).recv_timeout(WAIT).expect("the display thread takes the release");
            ask(&window, |_, _| ());
        };
        // (Its buttons, left to right, in the alert at `y` or below: the title in the menu
        // bar's line, a button that shows the whole, left out.)
        let buttons_of = |window: &WindowHandle<ArmadaApp>, name: &str, below: f32| {
            ask(window, |_, _| ());
            let nodes = olo_kit::lint::nodes(window);
            let alert = nodes.iter().find(|n| n.role == "Alert" && n.name.as_deref() == Some(name) && n.y >= below).unwrap_or_else(|| panic!("no alert {name} below {below}"));
            let mut buttons: Vec<_> = nodes
                .iter()
                .filter(|n| {
                    n.role == "Button"
                        // The folded tabs' back button can sit behind the alert.
                        && n.name.as_deref() != Some("Show Agents")
                        && n.name.as_deref() != Some(name)
                        && n.x >= alert.x
                        && n.x + n.width <= alert.x + alert.width + 0.5
                        && n.y >= alert.y
                        && n.y + n.height <= alert.y + alert.height + 0.5
                })
                .cloned()
                .collect();
            buttons.sort_by(|a, b| a.x.total_cmp(&b.x));
            buttons
        };
        let names = |buttons: Vec<olo_kit_base::commands::UiNode>| buttons.into_iter().filter_map(|n| n.name).collect::<Vec<_>>();
        // (Whole under the menu bar in a tall window, wide and a vertical third; in a short one,
        // in the menu bar's line right of its titles, the pages' room their own: a horizontal
        // half and a quarter; in one so narrow too that its bar folds its titles, the row
        // under the bar.)
        let form = |window: &WindowHandle<ArmadaApp>, width: f32, height: f32| {
            ask(window, move |app, cx| {
                let titles_end = crate::settings_notice::titles_end(&app.menus(cx));
                match app.settings_notice(width, height, titles_end, cx) {
                    Some(crate::settings_notice::Notice::Line { .. }) => (true, 0.0),
                    Some(crate::settings_notice::Notice::Under(_, h)) => (false, h),
                    None => panic!("no notice at {width}×{height}"),
                }
            })
        };
        for (width, height) in [(1060.0, 680.0), (420.0, 680.0), (1060.0, 400.0), (640.0, 400.0), (360.0, 300.0)] {
            for scale in [1.0f32, 1.5, 2.0] {
                at(width, height, scale);
                let alert = said(&window).unwrap_or_else(|| panic!("no notice at {width}×{height}, {scale}×"));
                let nodes = olo_kit::lint::nodes(&window);
                let (in_line, kept) = form(&window, width, height);
                if height < crate::settings_notice::ROW_UNDER && width >= 560.0 {
                    // (In the bar's line, right of its last title: where the kit's bar puts its
                    // titles, as `settings_notice::titles_end` has them. Fault: a row under the
                    // bar left a horizontal third's pages less room than they fit in.)
                    let titles_end = nodes.iter().filter(|n| n.role == "MenuBarItem").map(|n| n.x + n.width).fold(0.0f32, f32::max);
                    assert!(titles_end > 0.0, "no menu bar's titles");
                    let placed = alert.y >= 0.0 && alert.y + alert.height <= olo_kit::menu::BAR_HEIGHT + 0.5 && alert.x > titles_end && alert.x + alert.width <= width + 0.5;
                    assert!(placed, "{width}×{height}, {scale}×: at {},{} {}×{}, not in the bar's line right of its titles (to {titles_end})", alert.x, alert.y, alert.width, alert.height);
                    assert!(in_line, "{width}×{height}: room taken from the pages");
                } else {
                    // (Under the bar, its card filling the room kept for it, to the device pixel:
                    // what is under it is laid out in the window less that room, neither
                    // overlapped nor apart.)
                    assert!(!in_line && alert.y >= olo_kit::menu::BAR_HEIGHT - 0.5, "{width}×{height}, {scale}×: not under the bar");
                    let pad = if height < crate::settings_notice::ROW_UNDER { m::TIGHT } else { m::SPACING };
                    assert!((alert.height + pad - kept).abs() * scale < 1.0, "{width}×{height}, {scale}×: its card is {} tall in {kept} kept", alert.height + pad);
                }
                let words = nodes.into_iter().filter(|n| n.y < alert.y + alert.height).flat_map(|n| [n.name, n.value]).flatten().collect::<Vec<_>>().join(" ");
                assert!(words.contains("hosts.json") && words.contains("line 1"), "{width}×{height}: where isn't said: {words}");
                assert!(values.iter().all(|value| !words.contains(value)), "{width}×{height}: a value from the file said: {words}");
                assert_eq!(names(buttons_of(&window, title, 0.0)), ["Start Fresh…"], "{width}×{height}, {scale}×");
            }
        }
        // (A line without the width for its button: the mark and the title, which shows the
        // whole below the bar, Start Fresh… there; its Close puts it away.)
        at(560.0, 400.0, 1.0);
        assert!(buttons_of(&window, title, 0.0).is_empty(), "a button in a line without room for it");
        let show = olo_kit::lint::nodes(&window).into_iter().find(|n| n.role == "Button" && n.name.as_deref() == Some(title)).expect("the title shows the whole");
        click(show.x + show.width / 2.0, show.y + show.height / 2.0);
        let below = olo_kit::menu::BAR_HEIGHT - 0.5;
        assert_eq!(names(buttons_of(&window, title, below)), ["Close", "Start Fresh…"]);
        let close = buttons_of(&window, title, below).into_iter().next().unwrap();
        click(close.x + close.width / 2.0, close.y + close.height / 2.0);
        // (Its own whole: the absent daemon's alert is in the page too.)
        let wholes = olo_kit::lint::nodes(&window).into_iter().filter(|n| n.role == "Alert" && n.name.as_deref() == Some(title) && n.y >= below).count();
        assert_eq!(wholes, 0, "the whole not put away");
        at(1060.0, 680.0, 1.0);
        // (The start's connection, and a change the person makes: neither saved.)
        ask(&window, |app, cx| app.message(Msg::TerminalLook(TerminalLook::Bigger), cx));
        assert_eq!(std::fs::read_to_string(&hosts).unwrap(), bytes, "saved over while unread");

        // (Something has the keyboard when it asks, as an agent's terminal does (this window
        // has no host: Tab gives it to a control): asking takes it. Fault: the question's
        // Return and Escape went to the agent's program.)
        let focused = |window: &WindowHandle<ArmadaApp>| {
            ask(window, |_, _| ());
            olo_kit::lint::nodes(window).into_iter().filter(|n| n.focused).map(|n| (n.role, n.name)).collect::<Vec<_>>()
        };
        let tab = |window: &WindowHandle<ArmadaApp>| {
            ask(window, |_, cx| cx.headless_key("tab")).recv_timeout(WAIT).expect("the display thread takes the key");
            assert!(!focused(window).is_empty(), "Tab gave nothing the keyboard");
        };
        tab(&window);
        let fresh = alert_buttons(&window, title).into_iter().next().unwrap();
        click(fresh.x + fresh.width / 2.0, fresh.y + fresh.height / 2.0);
        let question = "Start Fresh?";
        for key in ["enter", "escape"] {
            assert_eq!(alert_says(&window, question), ["Start Fresh", "Cancel"], "the keeping answer isn't on the right");
            let has = focused(&window);
            assert!(has.is_empty(), "{key}: {has:?} has the keyboard while it asks");
            press_key(&window, key);
            assert!(said(&window).is_some(), "{key}: not kept");
            assert_eq!(std::fs::read_to_string(&hosts).unwrap(), bytes, "{key}: moved");
            tab(&window);
            ask(&window, |app, cx| app.message(Msg::StartFresh, cx));
        }
        let go = alert_buttons(&window, question).into_iter().next().unwrap();
        click(go.x + go.width / 2.0, go.y + go.height / 2.0);
        let aside = hosts.with_file_name("hosts.json.unread-1");
        assert_eq!(std::fs::read_to_string(&aside).unwrap(), bytes);
        assert_eq!(std::fs::metadata(&aside).unwrap().permissions().mode() & 0o7777, 0o640);
        assert!(said(&window).is_none() && !olo_kit::lint::nodes(&window).iter().any(|n| n.role == "Alert" && n.name.as_deref() == Some(question)), "still said");
        // (Where it went, said whole, till it is closed. Fault: said in the status line, the
        // new name cut off.)
        let started = "Armada Started Fresh";
        let notice = olo_kit::lint::nodes(&window).into_iter().find(|n| n.role == "Alert" && n.name.as_deref() == Some(started)).expect("where it went isn't said");
        let words = olo_kit::lint::nodes(&window).into_iter().filter(|n| n.y >= notice.y && n.y < notice.y + notice.height && n.role != "Alert").filter_map(|n| n.name).collect::<Vec<_>>().join(" ");
        assert!(words.contains("hosts.json.unread-1") && words.contains("quit Armada"), "{words}");
        let close = alert_buttons(&window, started).into_iter().next().unwrap();
        assert_eq!(alert_says(&window, started), ["Close"]);
        click(close.x + close.width / 2.0, close.y + close.height / 2.0);
        let alerts = olo_kit::lint::nodes(&window).into_iter().filter(|n| n.role == "Alert").filter_map(|n| n.name).collect::<Vec<_>>();
        assert!(!alerts.iter().any(|name| name == started), "not closed: {alerts:?}");
        // (Saved from now on: This Computer, and the text size changed since it started.)
        let saved: ClientConfig = serde_json::from_slice(&std::fs::read(&hosts).expect("saved once started fresh")).unwrap();
        assert_eq!(saved.hosts.iter().map(|h| h.id.as_str()).collect::<Vec<_>>(), ["local"]);
        assert_eq!(saved.terminal.font_size, ask(&window, |app, _| app.config.terminal.font_size));
        assert_eq!(std::fs::metadata(&hosts).unwrap().permissions().mode() & 0o7777, 0o600);
        window.close();
    }

    /// A question in a page that removes or stops something (Vault's Remove Item, Activity's
    /// Remove File, Status ▸ Jobs' Cancel Job, Status's Dismiss of several board items) keeps
    /// at a Return and at an Escape: its keeping button on the right, nothing asked of the
    /// host; its removing button, pressed, asks.
    /// (Fault: Remove Item and Remove File were the default, on the right, and a Return
    /// removed, for everyone, what nothing brings back; no question heard Escape: found-3.)
    #[test]
    fn a_question_that_removes_keeps_at_return_and_at_escape() {
        use crate::projects::test_host::{alert_buttons, alert_says, drained, press_key};
        let _lint = olo_kit::lint::Lint::new();
        let (window, asked, _dir) = app_on_a_host(1060.0, 680.0);
        let removes = |asked: &mpsc::Receiver<Request>| drained(asked).into_iter().filter(|r| matches!(r, Request::VaultRemove { .. } | Request::DeliveryRemove { .. } | Request::JobCancel { .. } | Request::BoardRemove { .. })).count();
        // (Each question as its page asks it: the tab, the question put, its title, and its
        // buttons as they stand, left to right.)
        type Put = Box<dyn Fn(&mut ArmadaApp) + Send>;
        type Question = (MainTab, fn() -> Put, &'static str, [&'static str; 2]);
        let questions: [Question; 4] = [
            (
                MainTab::Vault,
                || Box::new(|app: &mut ArmadaApp| app.pending_confirm = Some(ConfirmAction::RemoveVaultItem { item_id: "v1".into(), title: "Deploy key".into(), said: "It goes from the Vault." })),
                "Remove “Deploy key” from the Vault?",
                ["Remove Item", "Cancel"],
            ),
            (MainTab::Activity, || Box::new(|app: &mut ArmadaApp| app.activity.confirm = Some(vec!["f1".into()])), "Remove 1 file from the host?", ["Remove File", "Cancel"]),
            (
                MainTab::Board,
                || Box::new(|app: &mut ArmadaApp| app.pending_confirm = Some(ConfirmAction::CancelJobs { jobs: vec![("j1".into(), "build".into())] })),
                "Cancel the job build?",
                ["Cancel Job", "Don’t Cancel"],
            ),
            (
                MainTab::Board,
                || Box::new(|app: &mut ArmadaApp| app.pending_confirm = Some(ConfirmAction::DismissBoardEntries { ids: vec!["e1".into(), "e2".into()] })),
                "Dismiss 2 items?",
                ["Dismiss 2 Items", "Cancel"],
            ),
        ];
        for (tab, put, title, buttons) in questions {
            ask(&window, move |app, cx| {
                app.message(Msg::SelectTab(tab.index()), cx);
                app.board_pane.view = crate::board::BoardView::Jobs;
            });
            drained(&asked);
            for key in ["enter", "escape"] {
                ask(&window, move |app, cx| {
                    put()(app);
                    cx.invalidate();
                });
                assert_eq!(alert_says(&window, title), buttons, "{title}: the keeping answer isn't on the right");
                press_key(&window, key);
                assert!(!olo_kit::lint::nodes(&window).iter().any(|n| n.role == "Alert" && n.name.as_deref() == Some(title)), "{title}: still asked after {key}");
                assert_eq!(removes(&asked), 0, "{title}: {key} removed");
            }
            ask(&window, move |app, cx| {
                put()(app);
                cx.invalidate();
            });
            let go = alert_buttons(&window, title).into_iter().next().unwrap();
            let at = point(px(go.x + go.width / 2.0), px(go.y + go.height / 2.0));
            ask(&window, move |_, cx| cx.headless_move(at, None, Default::default())).recv_timeout(WAIT).expect("the display thread takes the move");
            ask(&window, move |_, cx| cx.headless_button(at, MouseButton::Left, true)).recv_timeout(WAIT).expect("the display thread takes the press");
            ask(&window, move |_, cx| cx.headless_button(at, MouseButton::Left, false)).recv_timeout(WAIT).expect("the display thread takes the release");
            let (until, mut n) = (std::time::Instant::now() + WAIT, 0);
            while n == 0 && std::time::Instant::now() < until {
                n += removes(&asked);
            }
            assert!(n > 0, "{title}: {} pressed asked nothing", buttons[0]);
        }
        window.close();
    }

    /// An inline alert's buttons stand as far from its card's foot as from its side: a
    /// default's ring (drawn `DEFAULT_RING` past its face) too, to the device pixel, at 1×,
    /// 1.5× and 2×. (Fault: the ring was 7 px from the foot and 12 from the side at 1×,
    /// the room under it not kept: found-3.)
    #[test]
    fn an_alerts_default_ring_stands_as_far_from_its_foot_as_from_its_side() {
        use crate::projects::test_host::alert_buttons;
        let _lint = olo_kit::lint::Lint::new();
        let (window, _asked, _dir) = app_on_a_host(1060.0, 680.0);
        let title = "Remove “Deploy key” from the Vault?";
        ask(&window, |app, cx| {
            app.message(Msg::SelectTab(MainTab::Vault.index()), cx);
            app.pending_confirm = Some(ConfirmAction::RemoveVaultItem { item_id: "v1".into(), title: "Deploy key".into(), said: "It goes from the Vault." });
            cx.invalidate();
        });
        for scale in [1.0f32, 1.5, 2.0] {
            let until = std::time::Instant::now() + WAIT;
            while !ask(&window, move |_, cx| {
                cx.set_headless_scale(scale);
                cx.scale_factor() == scale
            }) {
                assert!(std::time::Instant::now() < until, "{scale}×: the window never took the scale");
                std::thread::sleep(Duration::from_millis(20));
            }
            let card = olo_kit::lint::nodes(&window).into_iter().find(|n| n.role == "Alert" && n.name.as_deref() == Some(title)).expect("the question's card");
            let keep = alert_buttons(&window, title).pop().expect("its Cancel");
            let ring = olo_kit::widgets::DEFAULT_RING;
            let (side, foot) = ((card.x + card.width) - (keep.x + keep.width + ring), (card.y + card.height) - (keep.y + keep.height + ring));
            assert!((side - foot).abs() * scale <= 1.0, "{scale}×: the ring {side} from the card's side, {foot} from its foot");
        }
        window.close();
    }

    /// A job asked to be shown by its id (`--job`, Activity's line for it) that the listing
    /// doesn't hold (ended, and older than the host's newest 200) is asked of the host and
    /// shown, while it is the one chosen in its own project; a name is a search of the
    /// listing alone: the newest listed of that name, or, of none listed, nothing. Another
    /// project's job, asked by its id, is said whose and shown not. (Faults: `--job` found
    /// only what was listed, and showed no job older: builder-3, found-3. Then the job looked
    /// up was shown whatever its project, and stood chosen under the next project shown:
    /// the lead's reading of found-3.)
    #[test]
    fn a_job_older_than_the_listing_is_shown_by_its_id() {
        use crate::projects::test_host::{comes_to_show, drained, serve, shows};
        let _lint = olo_kit::lint::Lint::new();
        let job = |id: &str, name: &str, at: i64| -> JobRecord {
            serde_json::from_value(serde_json::json!({ "job_id": id, "tree_id": "t", "requested_by": "b-1", "name": name, "command": ["make", name], "cwd": "/var/tmp", "status": "succeeded", "created_at": at })).unwrap()
        };
        let old = job("j-old", "nightly", 1);
        let elsewhere = JobRecord { tree_id: "u".into(), ..job("j-else", "publish", 2) };
        let dir = crate::test_dir::TestDir::new("job-show-test");
        let sock = dir.join("d.sock");
        let asked = serve(&sock, move |request| match request {
            Request::JobShow { job_id } if job_id == "j-old" => Ok(ResponseData::Job(old.clone())),
            Request::JobShow { job_id } if job_id == "j-else" => Ok(ResponseData::Job(elsewhere.clone())),
            Request::JobShow { job_id } => Err(("no_job".into(), format!("no job `{job_id}`"))),
            Request::DaemonStatus => Ok(ResponseData::DaemonStatus(ordered_status())),
            _ => Ok(ResponseData::Ok),
        });
        let user = UserIdentity { handle: "dana".into(), email: String::new(), display_name: String::new(), auth_level: AuthLevel::LocalPeer { uid: 0 } };
        let conn = Arc::new(ArmadaConn::LocalUnix { sock_path: sock, user, next_id: Default::default(), wait: crate::transport::ANSWER_WAIT });
        let config = ClientConfig { hosts: Vec::new(), active_host_id: None, ..Default::default() };
        let window = olo_kit::open_window(WindowOptions::new("Olo Agent Armada", 1060.0, 680.0), move |cx| ArmadaApp::with_config(None, config, cx));
        // (The listing: the host's newest 200, "build" the newest of its name.)
        let listed: Vec<JobRecord> = (0..200).map(|i| job(&format!("j-{i}"), if i % 2 == 0 { "build" } else { "lint" }, 100 + i)).collect();
        ask(&window, move |app, cx| {
            app.connecting = false;
            app.conn = Some(conn);
            app.status = Some(ordered_status());
            app.trees = vec![crate::projects::test_host::project("t", "website", 0), crate::projects::test_host::project("u", "docs", 0)];
            app.active_tree = Some("t".into());
            app.tab = MainTab::Board;
            app.board_pane.view = crate::board::BoardView::Jobs;
            app.jobs = listed;
            cx.invalidate();
        });
        let show = |what: &'static str| {
            drained(&asked);
            ask(&window, move |app, cx| {
                app.jobs_pane.show_job(what.to_owned());
                cx.invalidate();
            });
            ask(&window, |_, _| ());
        };
        let looked_up = |asked: &[Request]| asked.iter().filter_map(|r| if let Request::JobShow { job_id } = r { Some(job_id.clone()) } else { None }).collect::<Vec<_>>();
        show("j-old");
        assert!(comes_to_show(&window, "make nightly"), "the job of that id isn't shown");
        assert_eq!(ask(&window, |app, _| app.jobs_pane.chosen.clone()).as_deref(), Some("j-old"));
        show("build");
        assert_eq!(ask(&window, |app, _| app.jobs_pane.chosen.clone()).as_deref(), Some("j-198"), "a name isn't the newest listed of it");
        assert_eq!(looked_up(&drained(&asked)), Vec::<String>::new(), "a name listed was asked of the host");
        show("nightly");
        let until = std::time::Instant::now() + WAIT;
        let mut said = Vec::new();
        while said.is_empty() && std::time::Instant::now() < until {
            said = looked_up(&drained(&asked));
        }
        assert_eq!(said, ["nightly"], "a name not listed is asked as the id it could be, and no more");
        assert_eq!(ask(&window, |app, _| app.jobs_pane.chosen.clone()), None, "a name of no job listed showed one");
        // (Another project's job, by its id: said whose, and nothing shown, here or after.)
        show("j-else");
        let until = std::time::Instant::now() + WAIT;
        let mut told = None;
        while told.is_none() && std::time::Instant::now() < until {
            told = ask(&window, |app, _| app.toast.clone());
        }
        assert_eq!(told, Some(("That job is another project’s: “docs”.".to_owned(), false)), "another project's job wasn't said whose");
        ask(&window, |_, _| ());
        assert!(!shows(&window, "make publish"), "another project's job was shown in this one's Jobs");
        assert_eq!(ask(&window, |app, _| app.jobs_pane.chosen.clone()), None, "another project's job was chosen");
        // (The job looked up, then another project shown: let go, chosen no more.)
        show("j-old");
        assert!(comes_to_show(&window, "make nightly"), "the job of that id isn't shown the second time");
        ask(&window, |app, cx| {
            app.set_active_tree(Some("u".into()), cx);
            cx.invalidate();
        });
        ask(&window, |_, _| ());
        assert_eq!(ask(&window, |app, _| app.jobs_pane.chosen.clone()), None, "the job looked up stood chosen under another project");
        assert!(!shows(&window, "make nightly"), "the job looked up was shown under another project");
        window.close();
    }

    /// Advanced's Remove Reminder asks with Cancel on the right, the default: a Return and
    /// an Escape keep the reminder, and Remove Reminder pressed removes it. (Fault: Cancel
    /// stood left of Remove Reminder, as no other question of the app's: found-3.)
    #[test]
    fn removing_a_reminder_keeps_at_return_and_at_escape() {
        use crate::projects::test_host::{alert_buttons, alert_says, drained, press_key, serve};
        let _lint = olo_kit::lint::Lint::new();
        let dir = crate::test_dir::TestDir::new("reminder-question-test");
        let sock = dir.join("d.sock");
        let user = UserIdentity { handle: "dana".into(), email: String::new(), display_name: String::new(), auth_level: AuthLevel::LocalPeer { uid: 0 } };
        let by = serde_json::to_value(olo_armada_proto::MessageEnvelope::Human { user: user.clone(), place: None }).unwrap();
        let reminder: olo_armada_proto::InboxItem =
            serde_json::from_value(serde_json::json!({ "id": "r1", "tree_id": "t", "agent_handle": "a", "pinned": true, "body": "Run the gate before each commit.", "envelope": by, "created_at": 1 })).unwrap();
        let asked = serve(&sock, move |request| {
            Ok(match request {
                Request::InboxList { .. } => ResponseData::Inbox(vec![reminder.clone()]),
                _ => ResponseData::Ok,
            })
        });
        let conn = Arc::new(ArmadaConn::LocalUnix { sock_path: sock, user, next_id: Default::default(), wait: crate::transport::ANSWER_WAIT });
        let advanced = advanced::AdvancedWindow::open(conn, HostName::Named("build-box".into()), agent("a", AgentState::Idle), PoolStatus::default(), Vec::new());
        // (Its row is named by its words and when and by whom they were given.)
        let until = std::time::Instant::now() + WAIT;
        while !olo_kit::lint::nodes(&advanced).iter().any(|n| n.role == "Row" && n.name.as_deref().is_some_and(|said| said.starts_with("Run the gate before each commit."))) {
            assert!(std::time::Instant::now() < until, "the reminder isn't listed");
            ask(&advanced, |_, _| ());
            std::thread::sleep(Duration::from_millis(20));
        }
        let title = "Remove this reminder?";
        let removes = |asked: &mpsc::Receiver<Request>| drained(asked).into_iter().filter(|r| matches!(r, Request::ReminderRemove { .. })).count();
        drained(&asked);
        for key in ["enter", "escape"] {
            ask(&advanced, |w, cx| w.message(advanced::AdvancedMsg::AskRemove, cx));
            assert_eq!(alert_says(&advanced, title), ["Remove Reminder", "Cancel"], "Cancel isn't on the right");
            press_key(&advanced, key);
            assert!(!olo_kit::lint::nodes(&advanced).iter().any(|n| n.role == "Alert" && n.name.as_deref() == Some(title)), "still asked after {key}");
            assert_eq!(removes(&asked), 0, "{key} removed the reminder");
        }
        ask(&advanced, |w, cx| w.message(advanced::AdvancedMsg::AskRemove, cx));
        let go = alert_buttons(&advanced, title).into_iter().next().unwrap();
        let at = point(px(go.x + go.width / 2.0), px(go.y + go.height / 2.0));
        ask(&advanced, move |_, cx| cx.headless_move(at, None, Default::default())).recv_timeout(WAIT).expect("the display thread takes the move");
        ask(&advanced, move |_, cx| cx.headless_button(at, MouseButton::Left, true)).recv_timeout(WAIT).expect("the display thread takes the press");
        ask(&advanced, move |_, cx| cx.headless_button(at, MouseButton::Left, false)).recv_timeout(WAIT).expect("the display thread takes the release");
        let (until, mut n) = (std::time::Instant::now() + WAIT, 0);
        while n == 0 && std::time::Instant::now() < until {
            n += removes(&asked);
        }
        assert_eq!(n, 1, "Remove Reminder pressed asked nothing");
        advanced.close();
    }

    /// Pin and activity counts change without moving the next destination
    /// under the pointer. A narrow window keeps Section on the same edge.
    #[test]
    fn the_tabs_show_each_name_whole_at_every_width_and_count() {
        let _lint = olo_kit::lint::Lint::new();
        let config = ClientConfig { hosts: Vec::new(), active_host_id: None, ..Default::default() };
        let window = olo_kit::open_window(WindowOptions::new("Olo Agent Armada", 550.0, 800.0), move |cx| ArmadaApp::with_config(None, config, cx));
        // (A fault on Providers: a program an agent runs that can't sign in.)
        let claude: ProviderConfigInfo = serde_json::from_value(serde_json::json!({ "cli": CliKind::Claude, "display_name": "Claude Code", "supports_pool": true, "use_token_pool": false, "cli_available": true, "direct_signed_in": false })).unwrap();
        ask(&window, move |app, cx| {
            app.connecting = true;
            app.tab = MainTab::Vault;
            app.agents = vec![agent("a", AgentState::Idle)];
            app.providers = vec![claude];
            app.side_pane.show_rest();
            cx.invalidate();
        });
        #[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
        enum Form {
            PopUp,
            Short,
            Long,
        }
        // (At `width` and `scale`, with `unseen` items on Activity: the form, every tab's
        // name drawn whole.)
        let at = |width: f32, scale: f32, unseen: u32| -> Form {
            let until = std::time::Instant::now() + WAIT;
            while !ask(&window, move |app, cx| {
                app.activity.unseen = unseen;
                cx.set_headless_scale(scale);
                cx.resize_window(olo_kit::size(px(width), px(800.0)));
                cx.invalidate();
                cx.scale_factor() == scale && (f32::from(cx.viewport_size().width) - width).abs() * scale < 1.0
            }) {
                assert!(std::time::Instant::now() < until, "{scale}×: the window never took {width}");
                std::thread::sleep(Duration::from_millis(5));
            }
            let drawn = {
                let (tx, rx) = mpsc::channel();
                window.with(move |cx| {
                    let _ = tx.send(olo_kit::review::drawn_lines(cx));
                });
                rx.recv_timeout(WAIT).expect("the window's looper answers")
            };
            let tabs: Vec<String> = olo_kit::lint::nodes(&window).into_iter().filter(|n| n.role == "Tab").filter_map(|n| n.name).collect();
            for name in &tabs {
                assert!(drawn.iter().any(|(said, _, _)| said == name), "{scale}× at {width} with {unseen} unseen: “{name}” cut: {:?}", drawn.iter().map(|d| &d.0).collect::<Vec<_>>());
            }
            if tabs.is_empty() {
                Form::PopUp
            } else if tabs.iter().any(|t| t == "Agent Pins") {
                Form::Long
            } else {
                Form::Short
            }
        };
        let list_away = |away: bool| {
            ask(&window, move |app, cx| {
                app.side_pane.set_collapsed(away);
                cx.invalidate();
            })
        };
        for scale in [1.0f32, 1.5, 2.0] {
            // In a vertical third, choosing Status moved the middle of Section
            // under the Launch Lead dialog, hiding the way back to Agent.
            for width in [MIN_WIDTH, 407.0] {
                let section = |tab| {
                    ask(&window, move |app, _| app.tab = tab);
                    at(width, scale, 36);
                    let field = olo_kit::lint::nodes(&window).into_iter().find(|n| n.role == "ComboBox" && n.name.as_deref() == Some("Section")).unwrap();
                    (field.x, field.width)
                };
                assert_eq!(section(MainTab::Agent), section(MainTab::Board), "Section moved at {width}, {scale}×");
            }
            ask(&window, |app, _| app.tab = MainTab::Vault);
            // (A vertical third of 1650 points, where they were cut; and every width with the
            // agents' list beside the tabs where there is room for it, each name whole.)
            at(550.0, scale, 36);
            at(550.0, scale, 136);
            for width in (420..=1200).step_by(40).map(|w| w as f32) {
                at(width, scale, 36);
                at(width, scale, 136);
            }
            let positions = |n| {
                assert_eq!(at(1200., scale, n), Form::Long);
                olo_kit::lint::nodes(&window).into_iter().filter(|n| n.role == "Tab").map(|n| (n.name, n.x, n.y)).collect::<Vec<_>>()
            };
            assert_eq!(positions(0), positions(136));
            list_away(true);
            assert_eq!(at(1200., scale, 36), Form::PopUp);
            list_away(false);
        }
        window.close();
    }

    /// In a longer language the jobs list's set columns hold their words whole: German's
    /// "Angefordert von" over its column, "Fehlgeschlagen" in Status. (Fault: each had its
    /// English width, and read "Angefordert…" and "Fehlgeschla…".) Run again alone, in a
    /// process of its own: the language is the whole process's (`$OLO_LANGUAGE`, as the
    /// headless program starts), and the other tests read English.
    #[test]
    fn the_jobs_list_holds_a_longer_languages_words_whole() {
        const CASE: &str = "OLO_ARMADA_TEST_IN_GERMAN";
        if std::env::var_os(CASE).is_none() {
            let out = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", "tree_rows::the_jobs_list_holds_a_longer_languages_words_whole", "--nocapture", "--test-threads", "1"])
                .env(CASE, "1")
                .env("OLO_LANGUAGE", "de")
                .output()
                .unwrap();
            let said = format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
            assert!(out.status.success() && said.contains("1 passed"), "in German: {said}");
            return;
        }
        let _lint = olo_kit::lint::Lint::new();
        let job = |id: &str, status: &str| -> JobRecord {
            serde_json::from_value(serde_json::json!({ "job_id": id, "tree_id": "t", "requested_by": "b-1", "name": id, "command": ["make", id], "cwd": "/var/tmp", "status": status, "created_at": 1 })).unwrap()
        };
        let config = ClientConfig { hosts: Vec::new(), active_host_id: None, ..Default::default() };
        // (As wide as a third of the smallest screen, where the list shows alone.)
        let window = olo_kit::open_window(WindowOptions::new("Olo Agent Armada", 480.0, 680.0), move |cx| {
            let mut app = ArmadaApp::with_config(None, config, cx);
            app.connecting = true;
            app
        });
        ask(&window, move |app, cx| {
            app.tab = MainTab::Board;
            app.board_pane.view = crate::board::BoardView::Jobs;
            app.side_pane.show_rest();
            app.jobs = vec![job("smoke", "failed"), job("lint", "succeeded"), job("build", "running"), job("deploy", "queued"), job("audit", "cancelled")];
            cx.invalidate();
        });
        ask(&window, |_, _| ());
        assert_eq!(olo_kit::words::tr("Failed"), "Fehlgeschlagen", "not in German: no German catalog in Olo's data?");
        let heads: Vec<String> = olo_kit::lint::nodes(&window).into_iter().filter(|n| n.role == "ColumnHeader").filter_map(|n| n.name).collect();
        assert_eq!(heads.len(), 4, "the list's four columns: {heads:?}");
        let cut: Vec<String> = ask(&window, |_, cx| cx.cut_texts().into_iter().map(|(_, words)| words.to_string()).collect());
        for words in ["Angefordert von", "Dauer", "Fehlgeschlagen", "Erfolgreich", "Läuft", "Wartet", "Abgebrochen"] {
            assert!(!cut.iter().any(|c| c == words), "{words} is cut short: {cut:?}");
        }
        window.close();
    }

    /// What the window says of the fleet and the host it is on reads in the person's
    /// language: the board's line with its counts in German's forms, the host pop-up's
    /// "Dieser Computer" for the computer it runs on and "Hosts …" beside it, a row's state
    /// and its wait, a well with nothing in it. (Fault: each was English in every language.)
    /// The name Olo gave this computer is ours to say in German and stays English where it
    /// is kept (hosts.json, read by every other app), edited or not; a host far away that
    /// someone called "This Computer" is theirs, and is shown as they wrote it. Run alone, in
    /// a process of its own, as the jobs list's German is.
    #[test]
    fn armadas_own_words_read_in_german() {
        const CASE: &str = "OLO_ARMADA_TEST_WORDS_IN_GERMAN";
        if std::env::var_os(CASE).is_none() {
            let out = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", "tree_rows::armadas_own_words_read_in_german", "--nocapture", "--test-threads", "1"])
                .env(CASE, "1")
                .env("OLO_LANGUAGE", "de")
                .output()
                .unwrap();
            let said = format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
            assert!(out.status.success() && said.contains("1 passed"), "in German: {said}");
            return;
        }
        let _lint = olo_kit::lint::Lint::new();
        assert_eq!(olo_kit::words::tr("working"), "arbeitet", "not in German: no German catalog in Olo's data?");
        // (Neither host is dialled: their sockets are nowhere, and nothing asks to connect.)
        let host = |id: &str, address: &str| HostEntry {
            id: id.into(),
            label: crate::config::THIS_COMPUTER.into(),
            address: address.into(),
            ssh_key_op_ref: None,
            ssh_auth: crate::config::SshAuth::Auto,
            socket_path: Some(crate::test_dir::nowhere().display().to_string()),
            admin_address: None,
            setup_mode: None,
            ssh_keys: false,
            agents_sudo: Default::default(),
            agents_sudo_kept: false,
            containers_declined: false,
        };
        let hosts = vec![host("here", "local"), host("far", "sam@far.example")];
        let entry = |id: &str, section: BoardSection| BoardEntry {
            id: id.into(),
            tree_id: "t".into(),
            section,
            text: id.into(),
            owner: None,
            updated_by: "plain".into(),
            updated_at: 1,
            updated_by_person: None,
            updated_by_known: None,
        };
        let mut config = ClientConfig { hosts: Vec::new(), active_host_id: None, ..Default::default() };
        config.user.handle = "dana".into();
        let window = olo_kit::open_window(WindowOptions::new("Olo Agent Armada", 1060.0, 680.0), move |cx| {
            let mut app = ArmadaApp::with_config(None, config, cx);
            let user = UserIdentity { handle: "dana".into(), email: String::new(), display_name: String::new(), auth_level: AuthLevel::LocalPeer { uid: 0 } };
            app.conn = Some(Arc::new(ArmadaConn::LocalUnix { sock_path: crate::test_dir::nowhere(), user, next_id: Default::default(), wait: crate::transport::ANSWER_WAIT }));
            app.status = Some(ordered_status());
            app.active_tree = Some("t".into());
            app.trees = vec![TreeSummary { tree_id: "t".into(), name: "website".into(), root_cwd: "/var/tmp".into(), owner_role_handle: None, lead: None, total_agents: 2, live_agents: 2, attention_count: 0, pins_wanting: 0 }];
            let mut held = serde_json::to_value(agent("held", AgentState::Working)).unwrap();
            held.as_object_mut().unwrap().insert("wait_state".into(), serde_json::json!({ "kind": "waiting_for_lead" }));
            app.agents = vec![agent("plain", AgentState::Working), serde_json::from_value(held).unwrap()];
            app.choose_agent("plain".into());
            app
        });
        let shown = hosts.clone();
        ask(&window, move |app, cx| {
            app.config.hosts = shown;
            app.config.active_host_id = Some("here".into());
            app.connected_host_id = Some("here".into());
            app.tab = MainTab::Board;
            app.board_pane.view = crate::board::BoardView::List;
            app.board = vec![entry("a", BoardSection::DecisionsForOwner), entry("b", BoardSection::DecisionsForOwner), entry("c", BoardSection::BlockedOn), entry("d", BoardSection::Doing)];
            cx.invalidate();
        });
        let drawn = |window: &WindowHandle<ArmadaApp>| -> Vec<String> {
            let (tx, rx) = mpsc::channel();
            window.with(move |cx| {
                let _ = tx.send(olo_kit::review::drawn_lines(cx).into_iter().map(|(words, ..)| words).collect::<Vec<String>>());
            });
            rx.recv_timeout(Duration::from_secs(10)).expect("the window's looper answers")
        };
        let picker = |window: &WindowHandle<ArmadaApp>| {
            olo_kit::lint::nodes(window).into_iter().find(|n| n.role == "Button" && n.name.as_deref() == Some(olo_kit::words::tr("Switch project"))).and_then(|n| n.value).unwrap_or_default()
        };
        let said = drawn(&window);
        // (The board's line drawn in parts, each with the "·" before or after it.)
        for words in ["2 Entscheidungen für Sie", "1 blockiert"] {
            assert!(said.iter().any(|s| s.trim_matches(|c| c == '·' || c == ' ') == words), "“{words}” isn't drawn: {said:?}");
        }
        assert_eq!(picker(&window), "website auf Dieser Computer", "the host pop-up names this computer in German");
        ask(&window, |app, cx| {
            app.waiting_said = true;
            cx.invalidate();
        });
        let lines = drawn(&window);
        assert!(lines.iter().any(|line| line == "Warten auf diesen Computer …"), "{lines:?}");
        // While the connection changes, both messages must name the new host.
        for (id, again, lost) in [
            ("far", "Erneute Verbindung mit This Computer …", "Verbindung mit This Computer verloren"),
            ("here", "Erneute Verbindung auf diesem Computer …", "Verbindung mit diesem Computer verloren"),
        ] {
            ask(&window, move |app, cx| {
                app.waiting_said = false;
                app.connecting = true;
                app.reconnect_try = 1;
                app.config.active_host_id = Some(id.into());
                cx.invalidate();
            });
            // The review shortens each line to 28 characters. Read the full labels.
            let lines: Vec<_> = olo_kit::lint::nodes(&window).into_iter().filter(|n| !n.offscreen).filter_map(|n| n.name).collect();
            for words in [again, lost] {
                assert!(lines.iter().any(|line| line == words), "missing {words}: {lines:?}");
            }
        }
        ask(&window, |app, cx| {
            app.connecting = false;
            app.reconnect_try = 0;
            cx.invalidate();
        });
        let nodes = olo_kit::lint::nodes(&window);
        let row_of = |handle: &str| nodes.iter().find(|n| n.role == "Row" && n.name.as_deref().is_some_and(|name| name.split(' ').next() == Some(handle))).and_then(|n| n.name.clone()).unwrap_or_default();
        assert!(row_of("plain").contains("arbeitet"), "{:?}", row_of("plain"));
        assert!(row_of("held").contains("wartet auf Leitagent"), "{:?}", row_of("held"));
        // (Nothing on the board: its well says so in German.)
        ask(&window, |app, cx| {
            app.board.clear();
            cx.invalidate();
        });
        // (A well's words are a paragraph, read by the window's nodes, not a drawn line.)
        let said: Vec<String> = olo_kit::lint::nodes(&window).into_iter().filter_map(|n| n.name).collect();
        assert!(said.iter().any(|s| s == "Nichts auf dem Board"), "the empty board's well: {said:?}");
        // (The host far away called "This Computer", chosen: shown as its name was written.)
        ask(&window, |app, cx| {
            app.config.active_host_id = Some("far".into());
            app.connected_host_id = Some("far".into());
            app.waiting_said = true;
            cx.invalidate();
        });
        assert_eq!(picker(&window), "website auf This Computer", "a far host's own name is shown as written");
        let lines = drawn(&window);
        assert!(lines.iter().any(|line| line == "Warten auf This Computer …"), "{lines:?}");
        // The lock stays clear of Agent when the sidebar folds.
        ask(&window, |app, cx| {
            app.waiting_said = false;
            app.tab = MainTab::Agent;
            app.sync_terminal_for_selected(cx);
            cx.invalidate();
        });
        let lock = olo_kit::words::tr("Unlock Terminal…");
        let actions = olo_kit::words::tr("Agent");
        let mut shown = 0;
        for width in (560..=1060u32).step_by(2) {
            let width = width as f32;
            ask(&window, move |_, cx| cx.resize_window(olo_kit::size(px(width), px(680.0))));
            let until = std::time::Instant::now() + Duration::from_secs(10);
            while ask(&window, |_, cx| f32::from(cx.viewport_size().width)) != width {
                assert!(std::time::Instant::now() < until, "the window never given {width}");
                std::thread::sleep(Duration::from_millis(2));
            }
            ask(&window, |_, _| ());
            let nodes = olo_kit::lint::nodes(&window);
            let button = |word: &str| nodes.iter().find(|n| n.role == "Button" && n.name.as_deref() == Some(word));
            let last = button(actions).expect("the Agent menu");
            assert!(last.x + last.width <= width - m::WINDOW_INSET, "{width}: {actions} reaches into the window inset");
            if let Some(first) = button(lock) {
                shown += 1;
                assert!(first.x + first.width <= last.x - m::TIGHT, "{width}: the lock crowds Agent");
            }
        }
        assert!(shown > 0, "{lock} never shown");
        window.close();

        // Manage Hosts: the name shown, in German for this computer and as written for the
        // far one, and kept as it was when saved unchanged.
        for (id, field) in [("here", "Dieser Computer"), ("far", "This Computer")] {
            let (tx, rx) = mpsc::channel::<Vec<HostEntry>>();
            let tx = std::sync::Mutex::new(tx);
            let states = [(id.into(), host_dialog::HostState::Connected)].into();
            let connection = crate::host_dialog::HostsConnection { active_host_id: Some(id.into()), connected_host_id: Some(id.into()), states, containers: None, settings_held: false };
            let user = LocalUserConfig { handle: "dana".into(), email: String::new(), display_name: "dana".into() };
            let dialog = crate::host_dialog::ManageHostsDialog::open(hosts.clone(), connection, user, Arc::new(move |hosts, _, _, _| {
                let _ = tx.lock().unwrap().send(hosts);
            }));
            // (The list's row of buttons in its box, German's longer labels and all: its last,
            // to the right, ran 12 pt into the box's inset.)
            ask(&dialog, |_, _| ());
            let nodes = olo_kit::lint::nodes(&dialog);
            let room = nodes.iter().find(|n| n.role == "Window").map(|n| n.width).unwrap_or_default() - m::WINDOW_INSET - m::BOX_INSET;
            let last = nodes.iter().find(|n| n.role == "Button" && n.name.as_deref() == Some(olo_kit::words::tr("More Actions"))).map(|n| n.x + n.width);
            assert!(last.is_some_and(|right| right <= room + 0.01), "{id}: More Actions ends at {last:?}, past the box's room, {room}");
            ask(&dialog, |d, cx| d.message(crate::host_dialog::ManageHostsMsg::StartEdit, cx));
            ask(&dialog, |_, _| ());
            let values: Vec<String> = olo_kit::lint::nodes(&dialog).into_iter().filter(|n| n.role == "TextInput").filter_map(|n| n.value).collect();
            assert!(values.iter().any(|v| v == field), "{id}: the name field reads “{field}”: {values:?}");
            ask(&dialog, |d, cx| d.message(crate::host_dialog::ManageHostsMsg::SaveEdit, cx));
            let saved = rx.recv_timeout(Duration::from_secs(10)).expect("Save Changes hands the hosts back to be kept");
            for h in &saved {
                assert_eq!(h.label, "This Computer", "{id} saved: {}'s name is kept as it was: {saved:?}", h.id);
            }
            dialog.close();
        }
    }

    /// What Armada paints and says as it goes reads in the person's language, not only its
    /// widgets' words: the board list's section and column cells, the agent's head line, the
    /// Token Pool tab's table of programs, a sentence said as something happens, and Manage
    /// Hosts' painted state and sign-in under a host. (Fault: each was English in every
    /// language, the buttons around them in German.) Run alone, in a process of its own, as
    /// the window's other German is.
    #[test]
    fn armadas_cells_and_sentences_read_in_german() {
        const CASE: &str = "OLO_ARMADA_TEST_CELLS_IN_GERMAN";
        if std::env::var_os(CASE).is_none() {
            let out = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", "tree_rows::armadas_cells_and_sentences_read_in_german", "--nocapture", "--test-threads", "1"])
                .env(CASE, "1")
                .env("OLO_LANGUAGE", "de")
                .output()
                .unwrap();
            let said = format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
            assert!(out.status.success() && said.contains("1 passed"), "in German: {said}");
            return;
        }
        let _lint = olo_kit::lint::Lint::new();
        assert_eq!(olo_kit::words::tr("working"), "arbeitet", "not in German: no German catalog in Olo's data?");
        // (Everything a window shows: the lines it paints and its nodes' names.)
        fn seen<V: View>(window: &WindowHandle<V>) -> Vec<String> {
            let (tx, rx) = mpsc::channel();
            window.with(move |cx| {
                let _ = tx.send(olo_kit::review::drawn_lines(cx).into_iter().map(|(words, ..)| words).collect::<Vec<String>>());
            });
            let mut said = rx.recv_timeout(Duration::from_secs(10)).expect("the window's looper answers");
            said.extend(olo_kit::lint::nodes(window).into_iter().filter_map(|n| n.name));
            said
        }
        let mut config = ClientConfig { hosts: Vec::new(), active_host_id: None, ..Default::default() };
        config.user.handle = "dana".into();
        let window = olo_kit::open_window(WindowOptions::new("Olo Agent Armada", 1060.0, 680.0), move |cx| {
            let mut app = ArmadaApp::with_config(None, config, cx);
            let user = UserIdentity { handle: "dana".into(), email: String::new(), display_name: String::new(), auth_level: AuthLevel::LocalPeer { uid: 0 } };
            app.conn = Some(Arc::new(ArmadaConn::LocalUnix { sock_path: crate::test_dir::nowhere(), user, next_id: Default::default(), wait: crate::transport::ANSWER_WAIT }));
            app.status = Some(ordered_status());
            app.active_tree = Some("t".into());
            app.trees = vec![TreeSummary { tree_id: "t".into(), name: "website".into(), root_cwd: "/var/tmp".into(), owner_role_handle: None, lead: None, total_agents: 1, live_agents: 1, attention_count: 0, pins_wanting: 0 }];
            app.agents = vec![agent("plain", AgentState::Working)];
            app.choose_agent("plain".into());
            app.tab = MainTab::Board;
            app.board_pane.view = crate::board::BoardView::List;
            app.board = vec![BoardEntry {
                id: "load-test".into(),
                tree_id: "t".into(),
                section: BoardSection::Next,
                text: "Load test at 2k rps".into(),
                owner: None,
                updated_by: "plain".into(),
                updated_at: 1,
                updated_by_person: None,
                updated_by_known: None,
            }];
            app
        });
        let shows = |window: &WindowHandle<ArmadaApp>, words: &str, how: fn(&str, &str) -> bool| {
            let said = seen(window);
            assert!(said.iter().any(|s| how(s, words)), "“{words}” isn't shown: {said:?}");
        };
        let whole = |s: &str, words: &str| s == words;

        // (The board list: its section, Up Next, is a cell it paints.)
        shows(&window, "Als Nächstes", whole);
        // Agent keeps the effort label in the menu, even in a narrow window.
        ask(&window, |app, cx| {
            app.tab = MainTab::Agent;
            cx.invalidate();
        });
        assert!(ask(&window, |app, _| app
            .agent_menu()
            .items
            .iter()
            .any(|entry| matches!(entry,olo_kit::menu::MenuItem::Action(note) if note.informational && note.label.contains("Standardaufwand")))));
        // (The programs' table, before the host has said anything of them.)
        ask(&window, |app, cx| {
            app.tab = MainTab::TokenPool;
            cx.invalidate();
        });
        shows(&window, "Noch nicht gefragt", whole);
        // (What a program signs in with, whole however long its language makes it: at 150
        // points "Seine Endpunkt-Einstellungen" was cut.)
        ask(&window, |app, cx| {
            app.providers = vec![ProviderConfigInfo {
                cli: CliKind::Pi,
                display_name: "Pi".into(),
                supports_pool: false,
                use_token_pool: false,
                cli_available: true,
                direct_signed_in: false,
                direct_email: None,
                direct_detail: None,
                program: None,
                quota_issue: None,
                skills: None,
            }];
            cx.invalidate();
        });
        shows(&window, "Seine Endpunkt-Einstellungen", whole);
        // (The Vault's columns each as wide as its title in German, all in the table's well:
        // "Hinzugefügt" grew after the title's room was worked out, and went out of it.)
        ask(&window, |app, cx| {
            app.tab = MainTab::Vault;
            app.vault.tree_id = "t".into();
            app.vault.items = vec![VaultItemSummary {
                item_id: "staging".into(),
                tree_id: "t".into(),
                title: "Staging Stripe".into(),
                category: "login".into(),
                url: Some("https://staging.example.com".into()),
                username: Some("qa@example.com".into()),
                source_op_ref: None,
                field_keys: Vec::new(),
                created_by: "dana".into(),
                created_at: 1,
                updated_at: 1,
                added_by_agent: false,
                share: VaultShare::On,
            }];
            app.vault_changed();
            cx.invalidate();
        });
        let _ = seen(&window);
        let added = olo_kit::lint::nodes(&window).into_iter().find(|n| n.role == "ColumnHeader" && n.name.as_deref() == Some("Hinzugefügt")).expect("the Vault's Added column");
        let needs = f32::from(style::text_width(SharedString::from("Hinzugefügt"), style::PLAIN_SIZE, style::ui_font(FontWeight::NORMAL)));
        assert!(added.width >= needs, "“Hinzugefügt” is cut: {} of the {needs} points it needs show", added.width);
        // (A sentence said as it happens: a terminal asked for with no host to open it on.)
        ask(&window, |app, cx| {
            app.conn = None;
            app.open_terminal(None, cx);
        });
        shows(&window, "Verbinden Sie sich mit einem Host, bevor Sie ein Terminal öffnen.", whole);
        // (The agents list, empty while the host is being connected to.)
        ask(&window, |app, cx| {
            app.agents.clear();
            app.connecting = true;
            cx.invalidate();
        });
        shows(&window, "Verbindung zum Host wird hergestellt …", whole);
        window.close();

        // Manage Hosts: a host not connected, its state painted beside it and its sign-in
        // under its address.
        let here = HostEntry {
            id: "here".into(),
            label: crate::config::THIS_COMPUTER.into(),
            address: "local".into(),
            ssh_key_op_ref: None,
            ssh_auth: crate::config::SshAuth::Auto,
            socket_path: Some(crate::test_dir::nowhere().display().to_string()),
            admin_address: None,
            setup_mode: None,
            ssh_keys: false,
            agents_sudo: Default::default(),
            agents_sudo_kept: false,
            containers_declined: false,
        };
        let states = [(here.id.clone(), host_dialog::HostState::Disconnected)].into();
        let connection = crate::host_dialog::HostsConnection { active_host_id: None, connected_host_id: None, states, containers: None, settings_held: false };
        let user = LocalUserConfig { handle: "dana".into(), email: String::new(), display_name: "Dana".into() };
        let dialog = crate::host_dialog::ManageHostsDialog::open(vec![here], connection, user, Arc::new(|_, _, _, _| {}));
        ask(&dialog, |_, _| ());
        shows_in(&dialog, "Getrennt");
        shows_in(&dialog, "Lokaler Socket");
        dialog.close();
        fn shows_in<V: View>(window: &WindowHandle<V>, words: &str) {
            let said = seen(window);
            assert!(said.iter().any(|s| s == words), "“{words}” isn't shown: {said:?}");
        }
    }

    /// What the connection says when it fails reads in the person's language where it is
    /// shown, on the card that can't reach the host and in Manage Hosts' row of it, and is
    /// made and kept in English, where it is matched and read back (`transport::unanswered`,
    /// `HostKey::in_error`) and logged. (Fault: the transport's sentences were English in
    /// every language; made in the person's, every timeout would be said as a connection
    /// lost.) Run alone, in a process of its own, as the jobs list's German is.
    #[test]
    fn the_connections_failure_reads_in_german_where_it_is_shown() {
        const CASE: &str = "OLO_ARMADA_TEST_CONNECTION_IN_GERMAN";
        if std::env::var_os(CASE).is_none() {
            let out = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", "tree_rows::the_connections_failure_reads_in_german_where_it_is_shown", "--nocapture", "--test-threads", "1"])
                .env(CASE, "1")
                .env("OLO_LANGUAGE", "de")
                .output()
                .unwrap();
            let said = format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
            assert!(out.status.success() && said.contains("1 passed"), "in German: {said}");
            return;
        }
        let _lint = olo_kit::lint::Lint::new();
        assert_eq!(olo_kit::words::tr("working"), "arbeitet", "not in German: no German catalog in Olo's data?");
        // (A daemon's socket that isn't there, in a test's own folder never made.)
        let sock = crate::test_dir::nowhere();
        let here = HostEntry {
            id: "here".into(),
            label: crate::config::THIS_COMPUTER.into(),
            address: "local".into(),
            ssh_key_op_ref: None,
            ssh_auth: crate::config::SshAuth::Auto,
            socket_path: Some(sock.display().to_string()),
            admin_address: None,
            setup_mode: None,
            ssh_keys: false,
            agents_sudo: Default::default(),
            agents_sudo_kept: false,
            containers_declined: false,
        };
        let user = LocalUserConfig { handle: "dana".into(), email: String::new(), display_name: "dana".into() };
        // (The connection's own failure, as the window meets it: a daemon whose socket isn't there.)
        let Err(failed) = ArmadaConn::connect(&here, &user) else { panic!("a socket that isn't there answered") };
        assert!(failed.starts_with(&format!("cannot connect to {}: ", sock.display())), "not made in English, where it is matched: {failed}");
        let shown = format!("keine Verbindung zu {}: ", sock.display());
        let read = |nodes: Vec<olo_kit::commands::UiNode>| -> Vec<String> { nodes.into_iter().filter_map(|n| n.name).collect() };

        // (The card: its well of the connection's words, measured and drawn in German.)
        let mut config = ClientConfig { hosts: Vec::new(), active_host_id: None, ..Default::default() };
        config.user.handle = "dana".into();
        let window = olo_kit::open_window(WindowOptions::new("Olo Agent Armada", 1060.0, 680.0), move |cx| ArmadaApp::with_config(None, config, cx));
        let (shown_host, error) = (here.clone(), failed.clone());
        ask(&window, move |app, cx| {
            app.config.hosts = vec![shown_host];
            app.config.active_host_id = Some("here".into());
            app.connection_error = Some(error);
            cx.invalidate();
        });
        let said = read(olo_kit::lint::nodes(&window));
        assert!(said.iter().any(|s| s.starts_with(&shown)), "the card's well isn't in German: {said:?}");
        assert!(!said.iter().any(|s| s.contains("cannot connect to")), "the card says the English too: {said:?}");
        assert_eq!(ask(&window, |app, _| app.connection_error.clone()), Some(failed.clone()), "the words kept are no longer the ones made");
        window.close();

        // (Manage Hosts' row of the host it can't reach: its address, then the words.)
        let connection = crate::host_dialog::HostsConnection {
            active_host_id: Some("here".into()),
            connected_host_id: None,
            states: std::collections::HashMap::from([("here".into(), host_dialog::HostState::Unreachable(failed))]),
            containers: None,
            settings_held: false,
        };
        let dialog = crate::host_dialog::ManageHostsDialog::open(vec![here], connection, user, Arc::new(|_, _, _, _| {}));
        ask(&dialog, |_, _| ());
        let said = read(olo_kit::lint::nodes(&dialog));
        assert!(said.iter().any(|s| s.contains(&shown)), "the row isn't in German: {said:?}");
        dialog.close();
    }

    /// The press is on the row the person saw, whatever news came since: never lost on
    /// the row where the agent shown is about to be drawn (the list's selection was put
    /// there before it was drawn, and a press on a row "already selected" did nothing),
    /// never taken as the agent news will draw there (the row resolved by an order not
    /// yet drawn).
    #[test]
    fn a_press_on_a_row_is_on_the_row_drawn_whatever_news_came() {
        let _lint = olo_kit::lint::Lint::new();
        // (No host: nothing is dialled. Marked as connecting, its tree is listed.)
        let config = ClientConfig { hosts: Vec::new(), active_host_id: None, ..Default::default() };
        let window = olo_kit::open_window(WindowOptions::new("Olo Agent Armada", 1060.0, 680.0), move |cx| {
            let mut app = ArmadaApp::with_config(None, config, cx);
            app.connecting = true;
            app
        });
        let first = press_as_news_arrives(&window, "b", "a", "b");
        let last = press_as_news_arrives(&window, "a", "c", "c");
        window.close();
        assert_eq!((first.as_deref(), last.as_deref()), (Some("a"), Some("c")), "b moved into each pressed row");
    }

    /// The bar's hint of a harness's own command is there exactly while its field holds
    /// one for the agent shown, under what is said for a moment: set as the toast, it
    /// stood naming one agent as another's draft was shown, and went for good with any
    /// other words said.
    #[test]
    fn the_bars_command_hint_follows_its_field() {
        let _lint = olo_kit::lint::Lint::new();
        let config = ClientConfig { hosts: Vec::new(), active_host_id: None, ..Default::default() };
        let window = olo_kit::open_window(WindowOptions::new("Olo Agent Armada", 1060.0, 680.0), move |cx| {
            let mut app = ArmadaApp::with_config(None, config, cx);
            app.connecting = true;
            app.agents = vec![agent("a", AgentState::Idle), agent("b", AgentState::Idle)];
            app.selected_agent = Some("a".into());
            app
        });
        let hint = "“/compact” goes to a as its own command, as typed.";
        let shows = |words: &str| {
            ask(&window, |_, _| ());
            olo_kit::lint::nodes(&window).into_iter().any(|n| n.name.as_deref() == Some(words))
        };
        let show = |handle: &'static str| {
            ask(&window, move |app, cx| {
                app.selected_agent = Some(handle.into());
                cx.invalidate();
            })
        };
        ask(&window, |app, cx| {
            app.agent_message.field.update(cx, |f, cx| f.set_text("/compact", cx));
            app.message(Msg::Message(message_row::MessageMsg::Typed(message_row::MessageFrom::Agent)), cx);
        });
        assert!(shows(hint), "no hint for a harness's own command");
        show("b");
        assert!(!shows(hint), "a's hint stood over b's draft");
        show("a");
        assert!(shows(hint), "a's draft back, its hint not");
        ask(&window, |app, cx| app.say("Copied.".into(), false, cx));
        assert!(shows("Copied.") && !shows(hint), "what was said for a moment is said over the hint");
        ask(&window, |app, cx| {
            app.toast = None;
            cx.invalidate();
        });
        assert!(shows(hint), "the hint went for good with other words said");
        window.close();
    }

    /// What auto mode refused an agent is said where a person would try to let it go on
    /// (Ben, 2026-12-08: "Type in Its Terminal", "Show It, Lead Acts"). Its card says a
    /// message won't, and to type the go-ahead in its terminal; with a lead that runs, what
    /// the lead was told it may do (a stopped one is told nothing). The message bar says it
    /// in a line over it while the person writes to that agent, and not before, nor once
    /// the refusal is put away, nor for an agent at an ordinary box.
    #[test]
    fn a_refused_agents_card_and_bar_say_how_it_goes_on() {
        let _lint = olo_kit::lint::Lint::new();
        let refused = |mut a: AgentView| {
            a.refused = Some(olo_armada_proto::AutoModeRefused {
                count: 1,
                calls: vec![olo_armada_proto::RefusedCall { at_ms: 0, tool: "Bash".into(), call: "rm -rf build".into(), reason: "[Destructive or Unwanted Actions]".into() }],
            });
            a
        };
        let config = ClientConfig { hosts: Vec::new(), active_host_id: None, ..Default::default() };
        let first = refused(agent("a", AgentState::Idle));
        let window = olo_kit::open_window(WindowOptions::new("Olo Agent Armada", 1060.0, 680.0), move |cx| {
            let mut app = ArmadaApp::with_config(None, config, cx);
            app.connecting = true;
            app.agents = vec![first];
            app.selected_agent = Some("a".into());
            app
        });
        let card = "A message won’t let it go on. Type the go-ahead in its terminal.";
        let lead = "Its lead was told too: it may do this itself where it judges that right, or ask you.";
        let bar = "a is stopped by auto mode: a message won’t let it go on. Type the go-ahead in its terminal.";
        let said = || {
            ask(&window, |_, _| ());
            olo_kit::lint::nodes(&window).into_iter().filter_map(|n| n.name).collect::<Vec<String>>()
        };
        let shows = |words: &str| said().iter().any(|n| n == words);
        let now = |agents: Vec<AgentView>| {
            ask(&window, move |app, cx| {
                app.agents = agents;
                cx.invalidate();
            })
        };
        assert!(shows(card), "a refused agent's card didn't say how it goes on: {:?}", said());
        assert!(!said().iter().any(|n| n.contains(lead)), "a card with no lead said its lead was told");
        assert!(!shows(bar), "the bar's line before the person wrote to it");
        ask(&window, |app, cx| {
            app.agent_message.field.update(cx, |f, cx| f.set_text("go on", cx));
            app.message(Msg::Message(message_row::MessageMsg::Typed(message_row::MessageFrom::Agent)), cx);
        });
        assert!(shows(bar), "the bar said nothing as the person wrote to a refused agent: {:?}", said());
        // (Its lead stopped: told nothing, so nothing is said of it; its own line stays.)
        let mut led_by_stopped = refused(agent("a", AgentState::Idle));
        led_by_stopped.parent_handle = Some("lead".into());
        now(vec![agent("lead", AgentState::Stopped), led_by_stopped]);
        assert!(shows(card) && !said().iter().any(|n| n.contains(lead)), "a card said a stopped lead was told: {:?}", said());
        // (With a lead above it in its tree, running.)
        let mut led = refused(agent("a", AgentState::Idle));
        led.parent_handle = Some("lead".into());
        now(vec![agent("lead", AgentState::Working), led]);
        assert!(shows(&format!("{card} {lead}")), "a card with a lead didn't say what it was told: {:?}", said());
        assert!(said().iter().filter(|n| n.starts_with(card)).all(|n| !n.contains("approve")), "a card said its lead can approve it: {:?}", said());
        // (The refusal put away, as its next turn begins.)
        now(vec![agent("lead", AgentState::Working), agent("a", AgentState::Working)]);
        assert!(!shows(bar) && !said().iter().any(|n| n.starts_with(card)), "said after the refusal was put away: {:?}", said());
        // (At an ordinary box, nothing refused.)
        let asked = serde_json::json!({ "approval_id": "ap-1", "tool": "Bash", "command": "rm -rf build", "summary": "Bash command", "choices": [], "raw_box": "", "raised_at": 0 });
        now(vec![agent("a", AgentState::WaitingApproval(serde_json::from_value(asked).unwrap()))]);
        assert!(!shows(bar), "the bar's line for an agent at an ordinary box");

        // In a quarter the tree folds away and Refusals sits under Section.
        now(vec![refused(agent("a", AgentState::Working))]);
        let quarter = olo_kit::size(px(618.0), px(357.0));
        ask(&window, move |app, cx| {
            app.side_pane.show_rest();
            cx.resize_window(quarter);
        });
        let until = std::time::Instant::now() + WAIT;
        while !ask(&window, move |_, cx| cx.viewport_size() == quarter) {
            assert!(std::time::Instant::now() < until, "the window never reached a quarter");
        }
        let nodes = olo_kit::lint::nodes(&window);
        let button = |name: &str| nodes.iter().find(|n| n.role == "Button" && n.name.as_deref() == Some(name)).unwrap_or_else(|| panic!("missing {name}"));
        let back = button("Show Agents");
        let refusals = button("Refusals (1)…");
        let section = nodes.iter().find(|n| n.role == "ComboBox" && n.name.as_deref() == Some("Section")).unwrap();
        assert!((section.x - refusals.x).abs() < 1., "Section and Refusals start at different insets");
        let gap = refusals.y - (back.y + back.height);
        assert!(gap >= m::TIGHT, "Show Agents and Refusals are {gap} pt apart");
        window.close();
    }

    /// The sidebar says an agent is cut off from the daemon as soon as the daemon pushes it
    /// so: one whose sockets couldn't be made again runs on, so how many are live doesn't
    /// change, and that alone had the daemon's status, which counts those cut off, asked
    /// again: the line came at the next reconnect (HOST-19's pictures, 2026-12-08).
    #[test]
    fn the_sidebar_says_an_agent_cut_off_as_soon_as_it_is() {
        use std::io::{BufRead, Write};
        use std::sync::atomic::{AtomicUsize, Ordering};
        let _lint = olo_kit::lint::Lint::new();
        let dir = crate::test_dir::TestDir::new("cut-off-test");
        let sock = dir.join("d.sock");
        // (A host whose status counts `cut` agents cut off.)
        let cut = Arc::new(AtomicUsize::new(0));
        let listener = std::os::unix::net::UnixListener::bind(&sock).unwrap();
        let counted = cut.clone();
        std::thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let mut out = stream.try_clone().unwrap();
                for line in std::io::BufReader::new(stream).lines().map_while(Result::ok) {
                    let Ok(env) = serde_json::from_str::<olo_armada_proto::RpcEnvelope>(&line) else { break };
                    let data = match env.request {
                        Request::DaemonStatus => {
                            let mut status = ordered_status();
                            status.cut_off = counted.load(Ordering::SeqCst);
                            ResponseData::DaemonStatus(status)
                        }
                        Request::TreeList => ResponseData::Trees(Vec::new()),
                        _ => ResponseData::Ok,
                    };
                    if out.write_all(format!("{}\n", serde_json::to_string(&olo_armada_proto::RpcReply::ok(env.id, data)).unwrap()).as_bytes()).is_err() {
                        break;
                    }
                }
            }
        });
        let user = UserIdentity { handle: "zoe".into(), email: String::new(), display_name: String::new(), auth_level: AuthLevel::LocalPeer { uid: 0 } };
        let conn = Arc::new(ArmadaConn::LocalUnix { sock_path: sock, user, next_id: Default::default(), wait: crate::transport::ANSWER_WAIT });
        let config = ClientConfig { hosts: Vec::new(), active_host_id: None, ..Default::default() };
        let window = olo_kit::open_window(WindowOptions::new("Olo Agent Armada", 1060.0, 680.0), move |cx| ArmadaApp::with_config(None, config, cx));
        let said = "1 agent is cut off from the daemon: its sockets were removed and couldn’t be made again. Start it again.";
        let shows = |window: &WindowHandle<ArmadaApp>| {
            ask(window, |_, _| ());
            olo_kit::lint::nodes(window).into_iter().any(|n| n.name.as_deref() == Some(said))
        };
        ask(&window, move |app, cx| {
            app.connecting = false;
            app.conn = Some(conn);
            app.status = Some(ordered_status());
            app.agents = vec![agent("a", AgentState::Working)];
            cx.invalidate();
        });
        assert!(!shows(&window), "said before any agent was cut off");
        // (Its sockets gone for good: the daemon counts it cut off, and pushes it so, at work
        // still.)
        cut.store(1, Ordering::SeqCst);
        let mut news = agent("a", AgentState::Working);
        news.cut_off = Some("its sockets were removed and couldn't be made again".into());
        news.updated_at = 1;
        ask(&window, move |app, cx| app.message(Msg::Push(Box::new(ServerPush::AgentUpdated(news))), cx));
        let until = std::time::Instant::now() + WAIT;
        while !shows(&window) {
            assert!(std::time::Instant::now() < until, "the sidebar never said the agent cut off");
            std::thread::sleep(Duration::from_millis(20));
        }
        window.close();
    }

    /// The host's warnings give the agents' list its room in a short window: in full they
    /// took the sidebar's whole height in a horizontal third (at 2×, 226 points, the list
    /// was laid out to nothing; at 1.5×, 340, to 10 points: HOST-19's pictures). There each
    /// is one line, its whole told to agents; where the window is tall, in full.
    #[test]
    fn a_hosts_warnings_leave_the_agents_list_its_rows_in_a_short_window() {
        let _lint = olo_kit::lint::Lint::new();
        let linger = "2 agents’ sockets are in a login’s runtime folder, and this account doesn’t linger: they will be lost when its last login ends, and those agents cut off. On the host, as this account: loginctl enable-linger \"$(id -un)\" (or start them again: a new run’s sockets are in the daemon’s own folder).";
        let cut = "1 agent is cut off from the daemon: its sockets were removed and couldn’t be made again. Start it again.";
        for (height, least_rows) in [(225.0, 2.0), (226.0, 2.0), (227.0, 2.0), (230.0, 2.0), (340.0, 3.0), (680.0, 3.0)] {
            let config = ClientConfig { hosts: Vec::new(), active_host_id: None, ..Default::default() };
            let window = olo_kit::open_window(WindowOptions::new("Olo Agent Armada", 1060.0, height), move |cx| ArmadaApp::with_config(None, config, cx));
            // (A connection the app has: never called here.)
            let user = UserIdentity { handle: "zoe".into(), email: String::new(), display_name: String::new(), auth_level: AuthLevel::LocalPeer { uid: 0 } };
            let conn = Arc::new(ArmadaConn::LocalUnix { sock_path: crate::test_dir::nowhere(), user, next_id: Default::default(), wait: crate::transport::ANSWER_WAIT });
            ask(&window, move |app, cx| {
                app.connect_generation += 1;
                app.connecting = false;
                app.conn = Some(conn);
                let mut status = ordered_status();
                status.sockets_in_logins = 2;
                status.lingers = Some(false);
                status.cut_off = 1;
                app.status = Some(status);
                app.agents = (0..12).map(|i| agent(&format!("a{i}"), AgentState::Working)).collect();
                cx.invalidate();
            });
            ask(&window, |_, _| ());
            let nodes = olo_kit::lint::nodes(&window);
            let at = |name: &str| nodes.iter().find(|n| n.name.as_deref() == Some(name));
            for said in [linger, cut] {
                let node = at(said).unwrap_or_else(|| panic!("{height} tall: not told whole to agents: {said}"));
                let in_full = node.height > 2.0 * m::LABEL_ROW;
                assert_eq!(in_full, height >= 680.0, "{height} tall: {said:?} {}, {} points", if in_full { "in full" } else { "on one line" }, node.height);
            }
            let (Some(up), Some(down)) = (at("Scroll Up"), at("Scroll Down")) else { panic!("{height} tall: the agents' list has no scroll bar for its 12 rows") };
            let list = down.y + down.height - up.y;
            assert!(list >= least_rows * 40.0, "{height} tall: the agents' list is {list} points, less than {least_rows} rows");
            if height == 230. {
                ask(&window, |app, cx| app.message(Msg::RunCommand("edit.find".into()), cx));
                ask(&window, |_, _| ());
                assert!(ask(&window, |app, cx| app.sidebar_search.read(cx).is_focused(cx)));
                ask(&window, |app, cx| {
                    // The list draws two rows. Put the stopped child under the first match.
                    let mut stopped = agent("a-stopped", AgentState::Stopped);
                    stopped.parent_handle = Some("a0".into());
                    app.agents.push(stopped);
                    app.message(Msg::SidebarFiltered("a".into()), cx);
                });
                for shown in [true, false] {
                    ask(&window, move |app, cx| app.message(Msg::SidebarShowStopped(shown), cx));
                    ask(&window, |_, _| ());
                    let nodes = olo_kit::lint::nodes(&window);
                    let at = |name: &str| nodes.iter().find(|n| n.name.as_deref() == Some(name)).unwrap();
                    assert!(at("Scroll Down").y + at("Scroll Down").height - at("Scroll Up").y >= 80.);
                    assert!(nodes.iter().any(|n| n.role == "ComboBox" && n.name.as_deref() == Some("Filter")));
                    assert_eq!(nodes.iter().any(|n| n.role == "Row" && n.name.as_deref().is_some_and(|s| s.starts_with("a-stopped"))), shown);
                }
            }
            window.close();
        }
    }

    /// Install Skills is the host's it was asked of: a host changed while it is answered
    /// leaves no button grey, and one host's failure isn't said under another's program.
    #[test]
    fn install_skills_is_the_hosts_it_was_asked_of() {
        let _lint = olo_kit::lint::Lint::new();
        let config = ClientConfig { hosts: Vec::new(), active_host_id: None, ..Default::default() };
        let window = olo_kit::open_window(WindowOptions::new("Olo Agent Armada", 1060.0, 680.0), move |cx| ArmadaApp::with_config(None, config, cx));
        // (Each host's Codex told apart by its sign-in; no connection is ever called. The
        // pool there, asked through the host's shell as each connects: none.)
        let sock = crate::test_dir::nowhere();
        crate::transport::test_roads::shell_answers(&sock, |_| (true, "none\n".into()));
        let codex = |of: &str| ProviderConfigInfo {
            cli: CliKind::Codex,
            display_name: "Codex".into(),
            supports_pool: true,
            use_token_pool: false,
            cli_available: true,
            direct_signed_in: true,
            direct_email: Some(format!("{of}@example.com")),
            direct_detail: None,
            program: None,
            quota_issue: None,
            skills: Some(olo_armada_proto::SkillsStand::NotInstalled),
        };
        let connect = move |app: &mut ArmadaApp, cx: &mut Cx<ArmadaApp>, id: &str| {
            let user = UserIdentity { handle: "zoe".into(), email: String::new(), display_name: String::new(), auth_level: AuthLevel::LocalPeer { uid: 0 } };
            let conn = Arc::new(ArmadaConn::LocalUnix { sock_path: sock.clone(), user, next_id: Default::default(), wait: crate::transport::ANSWER_WAIT });
            let host = serde_json::from_value(serde_json::json!({ "id": id, "label": id, "address": "local" })).unwrap();
            let snapshot = FullSnapshot { providers: vec![codex(id)], ..Default::default() };
            let payload =
                ConnectedPayload { host_id: id.into(), host, conn, status: ordered_status(), daemon_behind: false, profile: Default::default(), snapshot, hearing: transport::Hearing::none() };
            app.show_connected(payload, Vec::new(), cx);
        };
        let seen = ask(&window, move |app, cx| {
            let email = |app: &ArmadaApp| app.providers.first().and_then(|p| p.direct_email.clone()).unwrap_or_default();
            // Pressed on a; the host changed to b; a's answer comes.
            connect(app, cx, "a");
            app.message(Msg::Providers(crate::providers::ProvidersMsg::InstallSkills(CliKind::Codex)), cx);
            connect(app, cx, "b");
            app.message(Msg::SkillsInstalled("a".into(), CliKind::Codex, Ok(vec![codex("a")])), cx);
            let after_a = (app.skills_pane.doing.clone(), email(app));
            // Pressed on b, failed there; the host changed to a.
            app.message(Msg::Providers(crate::providers::ProvidersMsg::InstallSkills(CliKind::Codex)), cx);
            app.message(Msg::SkillsInstalled("b".into(), CliKind::Codex, Err("no room.".into())), cx);
            let failed_on_b = app.skills_pane.failed.clone();
            connect(app, cx, "a");
            (after_a, failed_on_b, app.skills_pane.failed.clone(), app.skills_pane.doing.clone())
        });
        window.close();
        let ((doing, shown), failed_on_b, failed_on_a, doing_on_a) = seen;
        assert_eq!(doing, None, "Install Skills stays grey on b for a's answer");
        assert_eq!(shown, "b@example.com", "a's answer put its programs in b's table");
        assert_eq!(failed_on_b, Some((CliKind::Codex, "no room.".to_owned())), "b's failure isn't said on b");
        assert_eq!((failed_on_a, doing_on_a), (None, None), "b's failure (or its press) carried to a");
    }

    /// What the status line says of the connection is so while it is: a refresh that
    /// failed as the network went says why, and the next that succeeds takes it away (it
    /// stayed, the app back and working, until another tree was shown: Ben, 2026-12-08).
    /// In a window too narrow for both sides (a vertical third) too, where it said nothing.
    #[test]
    fn the_status_line_says_the_connections_trouble_only_while_it_lasts() {
        let _lint = olo_kit::lint::Lint::new();
        for width in [1060.0, 420.0] {
            the_status_line_at(width);
        }
    }

    fn the_status_line_at(width: f32) {
        let host = HostEntry {
            id: "box".into(),
            label: "build-box".into(),
            address: "sam@build-box".into(),
            ssh_key_op_ref: None,
            ssh_auth: crate::config::SshAuth::Auto,
            socket_path: None,
            admin_address: None,
            setup_mode: None,
            ssh_keys: true,
            agents_sudo: Default::default(),
            agents_sudo_kept: false,
            containers_declined: false,
        };
        // (Opened with no host, and given build-box after: given it as it opens, the window
        // dials it, found-9. Nothing here connects to build-box.)
        let window = olo_kit::open_window(WindowOptions::new("Olo Agent Armada", width, 680.0), move |cx| ArmadaApp::with_config(None, ClientConfig::default(), cx));
        // (A connection the app has: never called here, its answers are the test's; its
        // socket in a folder of the test's own, where nothing listens.)
        let dir = crate::test_dir::TestDir::new("status-test");
        let user = UserIdentity { handle: "sam".into(), email: String::new(), display_name: String::new(), auth_level: AuthLevel::LocalPeer { uid: 0 } };
        let conn = Arc::new(ArmadaConn::LocalUnix { sock_path: dir.join("none.sock"), user, next_id: Default::default(), wait: crate::transport::ANSWER_WAIT });
        let from = Arc::downgrade(&conn);
        let shows = |window: &WindowHandle<ArmadaApp>, words: &str| {
            ask(window, |_, _| ());
            olo_kit::lint::nodes(window).into_iter().any(|n| n.name.as_deref() == Some(words))
        };
        let (got, failed, quiet) = (from.clone(), from.clone(), from.clone());
        ask(&window, move |app, cx| {
            app.config.hosts = vec![host];
            app.config.active_host_id = Some("box".into());
            app.connecting = false;
            app.connection_error = None;
            app.conn = Some(conn);
            app.message(Msg::Refreshed(failed, Err("QUIC read: connection lost".into())), cx);
        });
        assert!(
            shows(&window, "Lost the connection to build-box"),
            "a refresh that failed says why, in a person's words, {width} wide: {:?}",
            olo_kit::lint::nodes(&window).into_iter().filter_map(|n| n.name).filter(|n| n.contains("build-box") || n.contains("onnect")).collect::<Vec<_>>()
        );
        assert!(!shows(&window, "QUIC read: connection lost"), "the transport's words on the line");
        ask(&window, move |app, cx| app.message(Msg::Refreshed(got, Ok(Box::default())), cx));
        assert!(!shows(&window, "Lost the connection to build-box"), "the next refresh succeeded: the host is back, and the line says nothing of it");
        ask(&window, move |app, cx| app.message(Msg::Refreshed(quiet, Err("Resource temporarily unavailable (os error 11)".into())), cx));
        assert!(shows(&window, "build-box didn’t answer"), "{width} wide");

        // An action the host doesn't answer: the line says it waits after a second, then
        // what met it, in a person's words, never the transport's in red; gone once the
        // host answers again. (It said "Resource temporarily unavailable (os error 11)" in
        // red after thirty silent seconds, and kept it after the host was back.)
        let silent = std::os::unix::net::UnixListener::bind(dir.join("d.sock")).unwrap();
        let user = UserIdentity { handle: "sam".into(), email: String::new(), display_name: String::new(), auth_level: AuthLevel::LocalPeer { uid: 0 } };
        let quiet_host = Arc::new(ArmadaConn::LocalUnix { sock_path: dir.join("d.sock"), user, next_id: Default::default(), wait: crate::transport::ANSWER_WAIT });
        let (back, answered) = (Arc::downgrade(&quiet_host), Arc::downgrade(&quiet_host));
        ask(&window, move |app, cx| {
            app.conn = Some(quiet_host);
            app.message(Msg::Refreshed(back, Ok(Box::default())), cx);
            app.run_daemon_action(Request::TreeList, "Done.", cx);
        });
        assert!(!shows(&window, "build-box didn’t answer"), "{width} wide");
        let comes = |words: &str| {
            let until = std::time::Instant::now() + WAIT;
            while std::time::Instant::now() < until {
                if shows(&window, words) {
                    return true;
                }
                std::thread::sleep(Duration::from_millis(20));
            }
            false
        };
        assert!(comes("Waiting for build-box…"), "{width} wide");
        // (The host goes without answering: its connection is reset.)
        drop(silent);
        assert!(comes("Lost the connection to build-box"), "{width} wide");
        assert!(!shows(&window, "Waiting for build-box…"), "still waiting, after the answer failed");
        assert!(!olo_kit::lint::nodes(&window).into_iter().filter_map(|n| n.name).any(|n| n.contains("os error") || n.contains("reset by peer")), "the transport's words on the line, {width} wide");
        ask(&window, move |app, cx| app.message(Msg::Refreshed(answered, Ok(Box::default())), cx));
        assert!(!shows(&window, "Lost the connection to build-box"), "the host answered again, and the line still says it went");

        // Connecting again: the line says so, not the last count and version.
        let status: DaemonStatus = serde_json::from_value(serde_json::json!({
            "version": "0.1.0", "protocol_version": 1, "pid": 1, "user": "olo-agent-armada", "home": "/home/olo-agent-armada",
            "uptime_secs": 1, "trees": 1, "live_agents": 5, "connected_users": 1
        }))
        .unwrap();
        ask(&window, move |app, cx| {
            app.status = Some(status);
            app.connecting = true;
            app.reconnect_try = 2;
            cx.invalidate();
        });
        assert!(shows(&window, "Connecting to build-box again…"), "{width} wide");
        assert!(!shows(&window, "olo-agent-armada · 5 live · v0.1.0"), "the last count and version, while connecting again");
        window.close();
    }

    /// A host for one agent, `a` of tree `t`, as the daemon answers the requests a window
    /// sends about its Keep It Going (each line of each connection, in turn), and a stop as
    /// a host from before ARMADA-HOST-4 answers it, with its agents: every request it is
    /// asked, as asked. It lists no agents: a test whose window reads the host again (as it
    /// does after an action of its own) gives [`agent_host`] the agents to list.
    fn one_agent_host(sock: &std::path::Path) -> mpsc::Receiver<Request> {
        agent_host(sock, Arc::default())
    }

    /// Someone connected, as the daemon pushes them: `apps`, each app's channel and the
    /// agent of tree t it has in front of it (none: another tab), typing to it or not.
    fn someone(handle: &str, name: &str, apps: &[(u64, Option<&str>, bool)]) -> PresenceEntry {
        use olo_armada_proto::presence::{Place, PlaceTab, PresencePlace, PresenceVia, TypingInto};
        let places = apps
            .iter()
            .map(|&(conn, agent, typing)| PresencePlace {
                conn,
                since_ms: 0,
                via: PresenceVia::Ssh,
                place: Place {
                    tree_id: Some("t".into()),
                    tab: Some(if agent.is_some() { PlaceTab::Agent } else { PlaceTab::Board }),
                    agent: agent.map(str::to_owned),
                    typing: typing.then_some(TypingInto::Bar),
                    unlocked: false,
                },
                typing_since_ms: None,
                changed_ms: conn as i64,
            })
            .collect();
        PresenceEntry { handle: handle.into(), display_name: name.into(), focused_agent: None, auth_level: AuthLevel::ClaimedHandle { handle: handle.into(), email: String::new() }, connected_at: 0, places }
    }

    /// A row's words, as an agent reads them (and a person who can't see its mark turn),
    /// say the agent's state whenever something else stands in its second line: its own
    /// note, whom `oa wait` holds it for, what auto mode refused it, someone typing to it.
    /// Where the line says its state already, or says what stops it, nothing is added.
    #[test]
    fn a_rows_words_say_its_state_whatever_stands_in_its_second_line() {
        let _lint = olo_kit::lint::Lint::new();
        let mut config = ClientConfig { hosts: Vec::new(), active_host_id: None, ..Default::default() };
        config.user.handle = "zoe".into();
        let window = olo_kit::open_window(WindowOptions::new("Olo Agent Armada", 1060.0, 680.0), move |cx| {
            let mut app = ArmadaApp::with_config(None, config, cx);
            let user = UserIdentity { handle: "zoe".into(), email: String::new(), display_name: String::new(), auth_level: AuthLevel::LocalPeer { uid: 0 } };
            app.conn = Some(Arc::new(ArmadaConn::LocalUnix { sock_path: crate::test_dir::nowhere(), user, next_id: Default::default(), wait: crate::transport::ANSWER_WAIT }));
            let mut status = ordered_status();
            status.presence_channel = true;
            app.status = Some(status);
            app.active_tree = Some("t".into());
            app.trees = vec![TreeSummary { tree_id: "t".into(), name: "website".into(), root_cwd: "/var/tmp".into(), owner_role_handle: None, lead: None, total_agents: 6, live_agents: 6, attention_count: 0, pins_wanting: 0 }];
            let with = |handle: &str, state: AgentState, more: serde_json::Value| -> AgentView {
                let mut agent = serde_json::to_value(agent(handle, state)).unwrap();
                agent.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
                serde_json::from_value(agent).unwrap()
            };
            app.agents = vec![
                agent("plain", AgentState::Working),
                with("noted", AgentState::Working, serde_json::json!({ "status_note": "billing endpoints: 14 of 22 done" })),
                with("held", AgentState::Working, serde_json::json!({ "waiting_on": ["plain"] })),
                with("refused", AgentState::Working, serde_json::json!({ "refused": { "count": 1, "calls": [{ "at_ms": 0, "tool": "Bash", "call": "rm -rf build" }] } })),
                agent("typed", AgentState::Idle),
                agent("busy", AgentState::ProviderCapacity { provider: "anthropic".into(), retry_after_secs: Some(15), detail: String::new() }),
            ];
            app.choose_agent("plain".into());
            app
        });
        ask(&window, |app, cx| app.message(Msg::Push(Box::new(ServerPush::Present { conn: 1 })), cx));
        ask(&window, |app, cx| app.message(Msg::Push(Box::new(ServerPush::PresenceUpdated(vec![someone("sam", "Sam", &[(3, Some("typed"), true)])]))), cx));
        ask(&window, |_, _| ());
        let nodes = olo_kit::lint::nodes(&window);
        let row_of = |handle: &str| nodes.iter().find(|n| n.role == "Row" && n.name.as_deref().is_some_and(|name| name.split(' ').next() == Some(handle))).and_then(|n| n.name.clone()).unwrap_or_default();
        assert!(row_of("noted").contains("working · billing endpoints: 14 of 22 done"), "{:?}", row_of("noted"));
        assert!(row_of("held").contains("working · Waiting for plain"), "{:?}", row_of("held"));
        assert!(row_of("refused").contains("working · Auto mode refused: rm -rf build"), "{:?}", row_of("refused"));
        assert!(row_of("typed").contains("idle · Sam is typing"), "{:?}", row_of("typed"));
        // (Said once where its line says it; nothing added to what stops one.)
        assert_eq!(row_of("plain").matches("working").count(), 1, "{:?}", row_of("plain"));
        assert!(row_of("busy").contains("Provider busy · retry 15s") && !row_of("busy").contains("capacity"), "{:?}", row_of("busy"));
        window.close();
    }

    /// Another person is shown where they are, and only there: on the row of the agent
    /// whose terminal they have in front of them (said with them to agents: "with Sam"),
    /// their mark named by its tip, typing said on that row; moved, there; gone, nowhere.
    /// This app's person on another app of theirs is no one else, and alone the window
    /// shows nobody, and no "who is here". Five others are three marks and "+2" wherever
    /// a stack is, the same at every scale.
    #[test]
    fn another_person_is_on_the_row_of_the_agent_in_front_of_them() {
        let _lint = olo_kit::lint::Lint::new();
        let mut config = ClientConfig { hosts: Vec::new(), active_host_id: None, ..Default::default() };
        config.user.handle = "zoe".into();
        let window = olo_kit::open_window(WindowOptions::new("Olo Agent Armada", 1060.0, 680.0), move |cx| {
            let mut app = ArmadaApp::with_config(None, config, cx);
            let user = UserIdentity { handle: "zoe".into(), email: String::new(), display_name: String::new(), auth_level: AuthLevel::LocalPeer { uid: 0 } };
            app.conn = Some(Arc::new(ArmadaConn::LocalUnix { sock_path: crate::test_dir::nowhere(), user, next_id: Default::default(), wait: crate::transport::ANSWER_WAIT }));
            let mut status = ordered_status();
            status.presence_channel = true;
            app.status = Some(status);
            app.active_tree = Some("t".into());
            app.trees = vec![TreeSummary { tree_id: "t".into(), name: "website".into(), root_cwd: "/var/tmp".into(), owner_role_handle: None, lead: None, total_agents: 3, live_agents: 3, attention_count: 0, pins_wanting: 0 }];
            app.agents = ["a", "b", "c"].iter().map(|h| agent(h, AgentState::Idle)).collect();
            app.selected_agent = Some("a".into());
            app
        });
        let push = |p: ServerPush| {
            ask(&window, move |app, cx| app.message(Msg::Push(Box::new(p)), cx));
            ask(&window, |_, _| ());
            olo_kit::lint::nodes(&window)
        };
        let row_of = |nodes: &[olo_kit::commands::UiNode], handle: &str| nodes.iter().find(|n| n.role == "Row" && n.name.as_deref().is_some_and(|name| name.split(' ').next() == Some(handle))).and_then(|n| n.name.clone()).unwrap_or_default();
        let marked = |nodes: &[olo_kit::commands::UiNode]| nodes.iter().any(|n| n.role == "Image" && n.name.as_deref().is_some_and(|name| name.starts_with("Sam (sam)\n")));
        let who_is_here = |nodes: &[olo_kit::commands::UiNode]| nodes.iter().any(|n| n.name.as_deref().is_some_and(|name| name.starts_with("Who’s Here")));
        let me = |apps: &[(u64, Option<&str>, bool)]| someone("zoe", "Zoe", apps);

        push(ServerPush::Present { conn: 1 });
        let nodes = push(ServerPush::PresenceUpdated(vec![me(&[(1, Some("a"), false), (2, Some("c"), false)]), someone("sam", "Sam", &[(3, Some("b"), true)])]));
        assert!(row_of(&nodes, "b").ends_with(" with Sam"), "sam not on b's row: {:?}", row_of(&nodes, "b"));
        assert!(row_of(&nodes, "b").contains("Sam is typing…"), "sam's typing not on b's row");
        assert!(!row_of(&nodes, "a").contains("with") && !row_of(&nodes, "c").contains("with"), "this app's person shown as another: {:?}", row_of(&nodes, "c"));
        assert!(marked(&nodes) && who_is_here(&nodes), "sam's mark, or who is here, not shown");

        let nodes = push(ServerPush::PresenceUpdated(vec![me(&[(1, Some("a"), false)]), someone("sam", "Sam", &[(3, Some("c"), false)])]));
        assert!(row_of(&nodes, "c").ends_with(" with Sam") && !row_of(&nodes, "b").contains("with"), "sam didn't move: {:?}", row_of(&nodes, "b"));

        let nodes = push(ServerPush::PresenceUpdated(vec![me(&[(1, Some("a"), false), (2, None, false)])]));
        assert!(["a", "b", "c"].iter().all(|h| !row_of(&nodes, h).contains("with")), "sam stayed on a row");
        assert!(!marked(&nodes) && !who_is_here(&nodes), "alone, someone was shown");

        // (A stack's box snapped to the device pixel, 57.7 points of 58 at 1.75×, lost a mark.)
        let also = |nodes: &[olo_kit::commands::UiNode]| {
            let mut also: Vec<String> = nodes.iter().filter(|n| n.role == "Image").filter_map(|n| n.name.clone().filter(|name| name.starts_with("Also here: "))).collect();
            also.sort();
            also
        };
        let mut five = vec![me(&[(1, Some("a"), false)])];
        five.extend(["sam", "jo", "kim", "lee", "max"].iter().zip(10..).map(|(h, conn)| someone(h, h, &[(conn, Some("a"), false)])));
        let at_one = also(&push(ServerPush::PresenceUpdated(five)));
        assert_eq!(at_one.len(), 4, "the tree's, the head's, the row's and the status line's \"+2\": {at_one:?}");
        for scale in [1.0, 1.25, 1.5, 1.75, 2.0] {
            ask(&window, move |_, cx| cx.set_headless_scale(scale));
            let began = std::time::Instant::now();
            while ask(&window, |_, cx| cx.scale_factor()) != scale && began.elapsed() < WAIT {
                std::thread::sleep(Duration::from_millis(20));
            }
            ask(&window, |_, _| ());
            assert_eq!(also(&olo_kit::lint::nodes(&window)), at_one, "at {scale}×");
        }
        window.close();
    }

    /// What a person did is under Activity's Who by their mark and name, the mark's tip
    /// saying how the host knew them (or that the record doesn't say), an agent's by its
    /// handle; an answered item says who answered; and the status line names the person the
    /// app is signed in as, never the host's account.
    #[test]
    fn activity_names_a_person_by_their_mark_and_how_the_host_knew_them() {
        use olo_armada_proto::KnownBy;
        use olo_armada_proto::activity::{ActivityItem, ActivityKind, ActivityPage, ActivityState, ActivityTarget, PersonNamed};
        let _lint = olo_kit::lint::Lint::new();
        let mut config = ClientConfig { hosts: Vec::new(), active_host_id: None, ..Default::default() };
        config.user.handle = "jo".into();
        let window = olo_kit::open_window(WindowOptions::new("Olo Agent Armada", 1060.0, 680.0), move |cx| {
            let mut app = ArmadaApp::with_config(None, config, cx);
            let user = UserIdentity { handle: "jo".into(), email: String::new(), display_name: String::new(), auth_level: AuthLevel::LocalPeer { uid: 0 } };
            app.conn = Some(Arc::new(ArmadaConn::LocalUnix { sock_path: crate::test_dir::nowhere(), user, next_id: Default::default(), wait: crate::transport::ANSWER_WAIT }));
            app.status = Some(ordered_status());
            app.active_tree = Some("t".into());
            app.trees = vec![TreeSummary { tree_id: "t".into(), name: "website".into(), root_cwd: "/var/tmp".into(), owner_role_handle: None, lead: None, total_agents: 1, live_agents: 1, attention_count: 0, pins_wanting: 0 }];
            app.agents = vec![agent("b-api", AgentState::Working)];
            app.tab = MainTab::Activity;
            app.activity.tree_id = Some("t".into());
            app
        });
        let item = |seq: u64, kind, by: Option<&str>, person: Option<&str>, known_by, line: &str| ActivityItem {
            seq,
            seqs: vec![seq],
            at_ms: 0,
            since_ms: 0,
            kind,
            by: by.map(Into::into),
            person: person.map(Into::into),
            known_by,
            answered_by: None,
            wording: None,
            line: line.into(),
            target: ActivityTarget::Unknown,
            state: ActivityState::Open,
            count: 1,
            seen: true,
            archived: false,
            file: None,
        };
        let answered = ActivityItem {
            state: ActivityState::Answered,
            answered_by: Some(PersonNamed { name: "sam".into(), known_by: Some(KnownBy::OwnKey) }),
            ..item(3, ActivityKind::WantsYou, Some("b-api"), None, None, "b-api asks you to decide: Ship on Friday?")
        };
        let items = vec![
            item(5, ActivityKind::People, None, Some("sam"), Some(KnownBy::OwnKey), "sam turned Auto Approve on for b-api"),
            item(4, ActivityKind::Pin, None, Some("ana"), None, "ana pinned “Standup”"),
            answered,
            item(2, ActivityKind::Agent, Some("b-api"), None, None, "b-api stopped: it exited with code 1"),
        ];
        let page = ActivityPage { total: items.len() as u32, items, marked: true, ..ActivityPage::default() };
        ask(&window, move |app, cx| {
            let conn = Arc::downgrade(app.conn.as_ref().unwrap());
            app.message(Msg::Activity(activity_tab::ActivityMsg::Listed(conn, activity_tab::Asked { tree: "t".into(), filter: activity_tab::Filter::All, sort: None, past: false }, Ok(page))), cx);
        });
        ask(&window, |_, _| ());
        let nodes = olo_kit::lint::nodes(&window);
        let named = |name: &str| nodes.iter().any(|n| n.name.as_deref() == Some(name));
        let tips: Vec<&str> = nodes.iter().filter(|n| n.role == "Image").filter_map(|n| n.name.as_deref()).filter(|n| n.contains('\n')).collect();
        assert!(tips.contains(&"sam\nKnown by their own SSH key"), "sam's mark doesn't say how the host knew them: {tips:?}");
        assert!(tips.contains(&"ana\nHow the host knew them isn’t kept with this"), "an older record's person said as known: {tips:?}");
        assert!(!tips.iter().any(|t| t.starts_with("b-api")), "an agent was given a person's mark: {tips:?}");
        let rows: Vec<&str> = nodes.iter().filter(|n| n.role == "Row").filter_map(|n| n.name.as_deref()).collect();
        assert!(rows.iter().any(|r| r.contains("Ship on Friday? · answered by sam")), "who answered isn't said: {rows:?}");
        assert!(named("jo · 1 live · vtest") && !nodes.iter().any(|n| n.name.as_deref().is_some_and(|n| n.starts_with("zoe ·"))), "the status line doesn't name the person signed in");
        window.close();
    }

    /// Twenty agents ending at once are one line in the status line, not twenty said one
    /// over another; and one about the agent in front of the person is not said at all (its
    /// banner says it).
    #[test]
    fn a_burst_of_notifications_is_said_once_and_none_of_the_agent_in_front() {
        let _lint = olo_kit::lint::Lint::new();
        let config = ClientConfig { hosts: Vec::new(), active_host_id: None, ..Default::default() };
        let window = olo_kit::open_window(WindowOptions::new("Olo Agent Armada", 1060.0, 680.0), move |cx| {
            let mut app = ArmadaApp::with_config(None, config, cx);
            app.connecting = true;
            app.active_tree = Some("t".into());
            app.agents = vec![agent("a", AgentState::Idle)];
            app.selected_agent = Some("a".into());
            app
        });
        let notice = |handle: &str| olo_armada_proto::QueuedNotification {
            id: 0,
            ts: 0,
            tree_id: "t".into(),
            handle: Some(handle.into()),
            title: format!("{handle} needs attention"),
            body: "it exited (code 1)".into(),
            urgent: true,
        };
        let toast = || ask(&window, |app, _| app.toast.clone().map(|(text, _)| text));
        let n = notice("a");
        ask(&window, move |app, cx| app.message(Msg::Push(Box::new(ServerPush::Notification(n))), cx));
        assert_eq!(toast(), None, "the agent in front was said again");
        for i in 0..20 {
            let n = notice(&format!("b-{i}"));
            ask(&window, move |app, cx| app.message(Msg::Push(Box::new(ServerPush::Notification(n))), cx));
        }
        assert_eq!(toast().as_deref(), Some("b-0 needs attention: it exited (code 1) (and 19 more)"));
        window.close();
    }

    /// A daemon's status as today's says it: its views ordered, so what the app reads
    /// again after an action never puts back what a later push told it.
    fn ordered_status() -> olo_armada_proto::DaemonStatus {
        serde_json::from_value(serde_json::json!({
            "version": "test", "protocol_version": olo_armada_proto::PROTOCOL_VERSION, "pid": 1, "user": "zoe", "home": "/home/zoe",
            "uptime_secs": 1, "trees": 1, "live_agents": 1, "connected_users": 1, "ordered_views": true
        }))
        .unwrap()
    }

    /// How a run of [`the_update_lines_and_the_notice_stand_whole_in_every_language`] is told
    /// the one language it draws in.
    const IN_LANGUAGE: &str = "OLO_ARMADA_TEST_IN_LANGUAGE";

    /// The sidebar's lines that a host's daemon wants updating, in every language Olo has, at
    /// every scale, at the sidebar's least width as at its own: "Daemon update ready" (B4) and
    /// "Daemon out of date" each whole, on its Update… button's label's line to the device
    /// pixel (each centred in a box of its own height, each box's top rounded to the pixels
    /// on its own, the two stood a pixel apart, B4), or, where both don't fit, the button
    /// under it; and under "Daemon out of date" what it means, read whole, never cut to "…"
    /// with its end in a tip; and the sidebar counting, for what it fits under them, the
    /// height they're drawn. Each language in a run of this test of its own: the language
    /// is the whole program's, and the tests beside it read English meanwhile. (In three
    /// lines, the sidebar counting three, the notice was cut in eight languages: German at
    /// the sidebar's own width, Dutch, French, Italian, Japanese, Portuguese, Russian and
    /// Spanish at its least. Beside their longer Update…, "Daemon out of date" was cut in five
    /// at the least width, and "Daemon update ready" in eight, French's and Italian's at its
    /// own too, found-1 r1.)
    #[test]
    fn the_update_lines_and_the_notice_stand_whole_in_every_language() {
        if let Ok(code) = std::env::var(IN_LANGUAGE) {
            return update_lines_whole_in(&code);
        }
        let me = std::env::current_exe().expect("the test's own program");
        let failed: Vec<String> = olo_kit::words::LANGUAGES
            .iter()
            .filter_map(|language| {
                let run = std::process::Command::new(&me)
                    .args(["--exact", "tree_rows::the_update_lines_and_the_notice_stand_whole_in_every_language", "--nocapture", "--test-threads=1"])
                    .env(IN_LANGUAGE, language.code)
                    // (Else the kit takes the settings' language as a window opens.)
                    .env("OLO_LANGUAGE", language.code)
                    .output()
                    .expect("the test run again");
                let said = String::from_utf8_lossy(&run.stderr).into_owned();
                eprint!("{}", said.lines().filter(|l| l.starts_with("NOTICE")).map(|l| format!("{l}\n")).collect::<String>());
                if !run.status.success() {
                    let failure = said.lines().skip_while(|l| !l.contains("panicked")).skip(1).take(1).collect::<String>();
                    return Some(format!("{}: {}", language.code, failure.chars().take(400).collect::<String>()));
                }
                // (Its proof that it drew: a run that matched no test, the test or its module
                // renamed and the name above left behind, ran nothing and passed.)
                let drew = said.lines().any(|l| l.starts_with(&format!("NOTICE {}:", language.code)));
                (!drew).then(|| format!("{}: drew nothing (no test ran by the name it was asked for)", language.code))
            })
            .collect();
        assert!(failed.is_empty(), "{} of {} languages:\n{}", failed.len(), olo_kit::words::LANGUAGES.len(), failed.join("\n"));
    }

    /// [`the_update_lines_and_the_notice_stand_whole_in_every_language`] in `code`'s words.
    fn update_lines_whole_in(code: &str) {
        let _lint = olo_kit::lint::Lint::new();
        olo_kit::words::set(code);
        assert_eq!(olo_kit::words::current().code, code, "not drawn in {code}");
        let update = olo_kit::words::tr("Update…");
        let notice = olo_kit::words::tr("Every account on this host can read your name, email and key fingerprint on its command line.");
        let window = sidebar_with_a_host();
        let c = code.to_owned();
        ask(&window, move |_, _| {
            // (How it's laid out in this language, said with the runs of the others.)
            let beside = |english: &'static str, width: f32| if ArmadaApp::update_beside(olo_kit::words::tr(english), width) { "beside" } else { "under" };
            let (ready, older) = ("Daemon update ready", "Daemon out of date");
            eprintln!(
                "NOTICE {c}: {} lines at {SIDEBAR_DEFAULT}, {} at {SIDEBAR_MIN}; ready {}, {}; out of date {}, {}",
                ArmadaApp::notice_lines(SIDEBAR_DEFAULT),
                ArmadaApp::notice_lines(SIDEBAR_MIN),
                beside(ready, SIDEBAR_DEFAULT),
                beside(ready, SIDEBAR_MIN),
                beside(older, SIDEBAR_DEFAULT),
                beside(older, SIDEBAR_MIN)
            )
        });
        for older in [false, true] {
            ask(&window, move |app, cx| {
                app.daemon_behind = !older;
                app.person_on_command_line = older;
                app.side_pane = SidePane::new(SIDEBAR_DEFAULT, SIDEBAR_MIN).first(Front::Rest);
                cx.invalidate();
            });
            for width in [None, Some(SIDEBAR_MIN)] {
                if let Some(width) = width {
                    ask(&window, move |app, cx| {
                        app.side_pane = SidePane::new(SIDEBAR_DEFAULT, SIDEBAR_MIN).first(Front::Rest).restored(Some(width), false);
                        cx.invalidate();
                    });
                }
                for scale in [1.0f32, 1.25, 1.5, 1.75, 2.0] {
                    let (drawn, cut) = drawn_at(&window, scale);
                    let at = format!("{code}, {scale}×, {width:?}");
                    let nodes = olo_kit::lint::nodes(&window);
                    let (said_h, sidebar, gap) = ask(&window, |app, _| (app.update_said_h(app.side_pane.width()), app.side_pane.width(), ArmadaApp::sidebar_spacing(SIDEBAR_WINDOW.1 < TIGHT_WINDOW_H, SIDEBAR_WINDOW.1).1));
                    if !older {
                        // `daemon_behind` lives in the top-level Update bar across the window,
                        // never duplicated in the sidebar.
                        assert_eq!(said_h, None, "{at}: daemon_behind must not occupy the sidebar");
                        let top_bar_btn = nodes.iter().find(|n| n.role == "Button" && n.name.as_deref() == Some(update) && n.y < olo_kit::menu::BAR_HEIGHT + crate::update_bar::UPDATE_BAR_HEIGHT + 2.0);
                        assert!(top_bar_btn.is_some(), "{at}: top-level Update bar missing Update… button: {nodes:?}");
                        continue;
                    }
                    let line = olo_kit::words::tr("Daemon out of date");
                    // (As the review keeps a drawn text: its first 28 characters, baseline y, and size.
                    // Below the top-level Update bar so the sidebar's own Update… is counted once.)
                    let below_top_bar = olo_kit::menu::BAR_HEIGHT + crate::update_bar::UPDATE_BAR_HEIGHT;
                    let on_in_sidebar = |words: &str| {
                        let kept: String = words.chars().take(28).collect();
                        drawn.iter().filter(|(w, baseline, _)| *w == kept && *baseline > below_top_bar).map(|(_, baseline, _)| (baseline * scale).round() as i32).collect::<Vec<_>>()
                    };
                    let (l, u) = (on_in_sidebar(line), on_in_sidebar(update));
                    assert!(l.len() == 1 && u.len() == 1, "{at}: “{line}” and its sidebar button's label not drawn once each: {drawn:?}");
                    assert!(!cut.iter().any(|c| c == line), "{at}: “{line}” is cut: {drawn:?}");
                    // (Beside it, on its baseline to the device pixel; else under it.)
                    let under = (olo_kit::widgets::SMALL_BUTTON_HEIGHT * scale) as i32;
                    assert!(u[0] == l[0] || u[0] >= l[0] + under, "{at}: “{line}” and its button's label apart by {} device pixels: {drawn:?}", u[0] - l[0]);
                    // Measure the notice between the picker and the next row.
                    let named_in_sidebar = |name: &str| {
                        nodes.iter().find(|n| n.role == "Button" && n.x < sidebar && n.name.as_deref() == Some(name)).unwrap_or_else(|| panic!("{at}: no sidebar button {name}: {nodes:?}"))
                    };
                    let (hosts, button) = (named_in_sidebar(olo_kit::words::tr("Switch project")), named_in_sidebar(update));
                    let theirs = |n: &olo_kit::commands::UiNode| n.id == button.id || n.name.as_deref().is_some_and(|name| name == line || name == notice);
                    let next = nodes.iter().filter(|n| n.x < sidebar && n.y >= button.y + button.height - 0.5 && !theirs(n)).map(|n| n.y).fold(f32::MAX, f32::min);
                    let tall = next - (hosts.y + hosts.height) - 2.0 * gap;
                    assert!((tall - said_h.unwrap_or(0.0)).abs() < 1.0, "{at}: drawn {tall} points tall, counted {said_h:?}: {nodes:?}");
                    assert!(drawn.iter().any(|(w, _, _)| w.trim().chars().count() > 3 && notice.contains(w.trim())), "{at}: the notice isn't drawn: {drawn:?}");
                    assert!(!cut.iter().any(|c| c == notice), "{at}: the notice is cut, its end in a tip: {drawn:?}");
                }
            }
        }
        window.close();
    }

    /// The size of [`sidebar_with_a_host`]'s window.
    const SIDEBAR_WINDOW: (f32, f32) = (1060.0, 680.0);

    /// The app connected to a host (a socket nothing answers on), with its status read.
    pub(super) fn sidebar_with_a_host() -> WindowHandle<ArmadaApp> {
        let config = ClientConfig { hosts: Vec::new(), active_host_id: None, ..Default::default() };
        let window = olo_kit::open_window(WindowOptions::new("Olo Agent Armada", SIDEBAR_WINDOW.0, SIDEBAR_WINDOW.1), move |cx| ArmadaApp::with_config(None, config, cx));
        let user = UserIdentity { handle: "dana".into(), email: String::new(), display_name: String::new(), auth_level: AuthLevel::LocalPeer { uid: 0 } };
        let conn = Arc::new(ArmadaConn::LocalUnix { sock_path: crate::test_dir::nowhere(), user, next_id: Default::default(), wait: crate::transport::ANSWER_WAIT });
        ask(&window, move |app, cx| {
            app.connect_generation += 1;
            app.connecting = false;
            app.conn = Some(conn);
            app.status = Some(ordered_status());
            cx.invalidate();
        });
        window
    }

    /// The settings notice fills the menu bar, so Update takes a row below it.
    pub(super) fn with_both_notices() -> WindowHandle<ArmadaApp> {
        let window = sidebar_with_a_host();
        let dir = crate::test_dir::TestDir::new("unread");
        let hosts = dir.join("hosts.json");
        std::fs::write(&hosts, "{").unwrap();
        let unread = crate::config::load_settings_at(&hosts).unread.unwrap();
        ask(&window, move |app, cx| {
            app.settings_unread = Some(unread);
            app.daemon_behind = true;
            cx.invalidate();
        });
        window
    }

    /// `window` drawn at `scale`: its lines as the review keeps them (each's first 28
    /// characters, its baseline, its left), and the whole of each text noted as cut.
    fn drawn_at(window: &WindowHandle<ArmadaApp>, scale: f32) -> (Vec<(String, f32, f32)>, Vec<String>) {
        let until = std::time::Instant::now() + WAIT;
        while !ask(window, move |_, cx| {
            cx.set_headless_scale(scale);
            cx.scale_factor() == scale
        }) {
            assert!(std::time::Instant::now() < until, "{scale}×: the window never took the scale");
            std::thread::sleep(Duration::from_millis(20));
        }
        let (tx, rx) = mpsc::channel();
        window.with(move |cx| {
            let _ = tx.send((olo_kit::review::drawn_lines(cx), cx.cut_texts().into_iter().map(|(_, whole)| whole.to_string()).collect::<Vec<_>>()));
        });
        rx.recv_timeout(WAIT).expect("the window's looper answers")
    }

    #[test]
    fn the_stopped_count_and_show_share_a_baseline_beside_status() {
        let _lint = olo_kit::lint::Lint::new();
        let window = sidebar_with_a_host();
        ask(&window, |app, cx| {
            app.status = Some(crate::projects::test_host::status(true));
            app.trees = vec![crate::projects::test_host::project("t", "Amber", 2)];
            app.active_tree = Some("t".into());
            app.agents = vec![agent("sam", AgentState::Idle), agent("kim", AgentState::Stopped)];
            app.tab = MainTab::Board;
            app.side_pane = SidePane::new(380.0, SIDEBAR_MIN);
            cx.invalidate();
        });
        // The roster and its Show button now sit above Tools.
        let (_, folded) = crate::projects::test_host::drawn_at(&window, 940.0, |_| true);
        assert!(!folded);
        for scale in [1.0, 1.25, 1.5, 1.75, 2.0] {
            let (lines, _) = drawn_at(&window, scale);
            let baseline = |name: &str| {
                let (_, y, _) = lines.iter().find(|(text, ..)| text == name).unwrap_or_else(|| panic!("{scale}×: missing {name} in {lines:?}"));
                (y * scale).round() as i32
            };
            assert_eq!(baseline("Dismiss Item"), baseline("Refresh"), "{scale}×");
            assert_eq!(baseline("Show"), baseline("1 stopped, hidden"), "{scale}×");
        }
        window.close();
    }

    /// A box taller than its terminal (`ApprovalBox::unread`, B4): its card shows its hook's
    /// words whole, to read and select (agents read them whole), in a tall tab and a short
    /// one, and nothing on it answers the box: no choice, only Answer in Terminal.
    #[test]
    fn a_box_taller_than_its_terminal_shows_its_words_whole_and_nothing_that_answers_it() {
        let _lint = olo_kit::lint::Lint::new();
        let long = (1..=12).map(|n| format!("echo line {n}")).collect::<Vec<_>>().join("\n");
        // (Twelve lines, in a tall tab and in a short one's row; and one line that fits a short
        // tab's row, at 1× and 2×: it scrolled by its view's frame, left out of its height.
        // That it fits the tab at every height is
        // `the_agent_tab_fits_every_height_from_the_windows_least_with_a_box_standing`'s.)
        for (call, height, scale) in [(long.as_str(), 680.0, 1.0f32), (long.as_str(), 260.0, 1.0), ("make test", 260.0, 1.0), ("make test", 260.0, 2.0)] {
            let whole = format!("$ {call}");
            let dir = crate::test_dir::TestDir::new("unread-card");
            let sock = dir.join("d.sock");
            let listed: Arc<std::sync::Mutex<Option<Vec<AgentView>>>> = Arc::default();
            let _asked = agent_host(&sock, listed.clone());
            let user = UserIdentity { handle: "dana".into(), email: String::new(), display_name: String::new(), auth_level: AuthLevel::LocalPeer { uid: 0 } };
            let conn = Arc::new(ArmadaConn::LocalUnix { sock_path: sock, user, next_id: Default::default(), wait: crate::transport::ANSWER_WAIT });
            let me = crate::config::LocalUserConfig { handle: "dana".into(), email: String::new(), display_name: "dana".into() };
            let config = ClientConfig { hosts: Vec::new(), active_host_id: None, user: me, ..Default::default() };
            let window = olo_kit::open_window(WindowOptions::new("Olo Agent Armada", 1060.0, height), move |cx| ArmadaApp::with_config(None, config, cx));
            let until = std::time::Instant::now() + WAIT;
            while !ask(&window, move |_, cx| {
                cx.set_headless_scale(scale);
                cx.scale_factor() == scale
            }) {
                assert!(std::time::Instant::now() < until, "{scale}×: the window never took the scale");
                std::thread::sleep(Duration::from_millis(20));
            }
            let boxed: olo_armada_proto::ApprovalBox = serde_json::from_value(serde_json::json!({
                "approval_id": "ap1", "tool": "Bash", "command": call, "summary": "Its box is taller than its terminal shows: a person answers it there",
                "raw_box": "", "raised_at": 0, "choices": [], "words_from": "hook", "unread": true
            }))
            .unwrap();
            let mut asking = b3_agent("a");
            (asking.state, asking.updated_at) = (AgentState::WaitingApproval(boxed), 1);
            *listed.lock().unwrap() = Some(vec![asking.clone()]);
            ask(&window, move |app, cx| {
                app.conn = Some(conn);
                app.status = Some(ordered_status());
                app.active_tree = Some(asking.tree_id.clone());
                app.agents = vec![agent("a", AgentState::Idle)];
                app.selected_agent = Some("a".into());
                app.sync_terminal_for_selected(cx);
                app.message(Msg::Push(Box::new(ServerPush::AgentUpdated(asking))), cx);
            });
            let until = std::time::Instant::now() + WAIT;
            let nodes = loop {
                ask(&window, |_, _| ());
                let nodes = olo_kit::lint::nodes(&window);
                if nodes.iter().any(|n| n.role == "Button" && n.name.as_deref() == Some("Answer in Terminal")) {
                    break nodes;
                }
                assert!(std::time::Instant::now() < until, "{height} tall: no card: {:?}", nodes.iter().filter_map(|n| n.name.clone()).collect::<Vec<_>>());
                std::thread::sleep(Duration::from_millis(20));
            };
            let words: Vec<&str> = nodes.iter().filter(|n| n.role == "Document").filter_map(|n| n.value.as_deref()).collect();
            assert_eq!(words, [whole.as_str()], "{height} tall at {scale}×: its words not whole");
            // The two-line card has a knob without arrows. A command that fits
            // should have no bar at all, including at 2×.
            let doc = nodes.iter().find(|n| n.role == "Document").unwrap();
            let track = nodes.iter().find(|n| n.role == "ScrollBar" && n.x >= doc.x - 2.0 && n.x + n.width <= doc.x + doc.width + 2.0 && n.y >= doc.y - 2.0 && n.y + n.height <= doc.y + doc.height + 2.0);
            assert_eq!(track.map(|n| n.enabled), (call.lines().count() > 1).then_some(true), "{height} tall at {scale}×: {track:?}");
            for answer in ["Yes", "No", "Allow Once", "Allow", "Deny"] {
                assert!(!nodes.iter().any(|n| n.role == "Button" && n.name.as_deref() == Some(answer)), "{height} tall: {answer} on a box nothing may answer");
            }
            window.close();
        }
    }

    /// The Agent tab fits its window at every height from the window's least, a box standing
    /// alone or with what auto mode refused or a read-only fork's line beside it, or those
    /// two with no box, or with its provider busy: the message bar on the page's foot,
    /// nothing past it, at 1×, 1.5× and 2× (B4: at heights no tiling gives, the head, the
    /// strips and the terminal's least ran Send up to 84 points past the foot; the busy
    /// provider's strip, uncounted, the lead's look).
    #[test]
    fn the_agent_tab_fits_every_height_from_the_windows_least_with_a_box_standing() {
        let _lint = olo_kit::lint::Lint::new();
        let long = (1..=12).map(|n| format!("echo line {n}")).collect::<Vec<_>>().join("\n");
        let unread = serde_json::json!({ "approval_id": "ap1", "tool": "Bash", "command": long, "summary": "Its box is taller than its terminal shows: a person answers it there", "raw_box": "", "raised_at": 0, "choices": [], "words_from": "hook", "unread": true });
        let choice = |index: usize, label: &str, safe_once: bool, is_reject: bool| serde_json::json!({ "index": index, "label": label, "changes_mode": false, "safe_once": safe_once, "is_reject": is_reject });
        let answerable = serde_json::json!({ "approval_id": "ap2", "shown_whole":true, "tool": "Bash", "command": "make deploy-everything-at-once REGION=eu-west-1 STAGE=production", "summary": "Bash command", "raw_box": "", "raised_at": 0, "choices": [choice(1, "Yes", true, false), choice(2, "No", false, true)] });
        let (mut wrong, mut looked) = (Vec::new(), 0);
        for scale in [1.0f32, 1.5, 2.0] {
            // (Its provider busy is its state, as a box is: never both at once.)
            let busy = serde_json::json!("busy");
            for (what, boxed, refused, fork) in [
                ("its unread box", Some(&unread), false, false),
                ("its unread box and a refusal", Some(&unread), true, false),
                ("a box and a refusal", Some(&answerable), true, false),
                ("a fork's unread box", Some(&unread), false, true),
                ("a fork's unread box and a refusal", Some(&unread), true, true),
                ("a fork refused, no box", None, true, true),
                ("a fork refused, its provider busy", Some(&busy), true, true),
            ] {
                let dir = crate::test_dir::TestDir::new("every-height");
                let sock = dir.join("d.sock");
                let listed: Arc<std::sync::Mutex<Option<Vec<AgentView>>>> = Arc::default();
                let _asked = agent_host(&sock, listed.clone());
                let user = UserIdentity { handle: "dana".into(), email: String::new(), display_name: String::new(), auth_level: AuthLevel::LocalPeer { uid: 0 } };
                let conn = Arc::new(ArmadaConn::LocalUnix { sock_path: sock, user, next_id: Default::default(), wait: crate::transport::ANSWER_WAIT });
                let me = crate::config::LocalUserConfig { handle: "dana".into(), email: String::new(), display_name: "dana".into() };
                let config = ClientConfig { hosts: Vec::new(), active_host_id: None, user: me, ..Default::default() };
                let window = olo_kit::open_window(WindowOptions::new("Olo Agent Armada", 1060.0, 720.0), move |cx| ArmadaApp::with_config(None, config, cx));
                let until = std::time::Instant::now() + WAIT;
                while !ask(&window, move |_, cx| {
                    cx.set_headless_scale(scale);
                    cx.scale_factor() == scale
                }) {
                    assert!(std::time::Instant::now() < until, "{scale}×: the window never took the scale");
                    std::thread::sleep(Duration::from_millis(20));
                }
                let mut asking = b3_agent("a");
                asking.updated_at = 1;
                match boxed {
                    Some(b) if *b == busy => asking.state = AgentState::ProviderCapacity { provider: "anthropic".into(), retry_after_secs: Some(15), detail: "overloaded_error: the model is overloaded, try again shortly".into() },
                    Some(boxed) => asking.state = AgentState::WaitingApproval(serde_json::from_value(boxed.clone()).unwrap()),
                    None => {}
                }
                (asking.lineage.read_only_fork, asking.lineage.fork_of_session_id) = (fork, fork.then(|| "01a258e4".to_owned()));
                if refused {
                    asking.refused = Some(serde_json::from_value(serde_json::json!({ "count": 1, "calls": [{ "at_ms": 0, "tool": "Bash", "call": "rm -rf build/cache", "reason": "[Destructive or Unwanted Actions]" }] })).unwrap());
                }
                *listed.lock().unwrap() = Some(vec![asking.clone()]);
                ask(&window, move |app, cx| {
                    app.conn = Some(conn);
                    app.status = Some(ordered_status());
                    app.active_tree = Some(asking.tree_id.clone());
                    app.agents = vec![agent("a", AgentState::Idle)];
                    app.selected_agent = Some("a".into());
                    app.sync_terminal_for_selected(cx);
                    app.message(Msg::Push(Box::new(ServerPush::AgentUpdated(asking))), cx);
                });
                let until = std::time::Instant::now() + WAIT;
                while !olo_kit::lint::nodes(&window).iter().any(|n| n.role == "Button" && matches!(n.name.as_deref(), Some("Answer in Terminal" | "Allow Once" | "Review Request…" | "Make It the Lead"))) {
                    assert!(std::time::Instant::now() < until, "{scale}×, {what}: no card");
                    ask(&window, |_, _| ());
                    std::thread::sleep(Duration::from_millis(20));
                }
                for height in (MIN_HEIGHT as u32..=720).step_by(2) {
                    let height = height as f32;
                    ask(&window, move |_, cx| cx.resize_window(olo_kit::size(px(1060.0), px(height))));
                    // (Given on the display's thread: drawn at it a flush after it has come.)
                    let until = std::time::Instant::now() + WAIT;
                    while ask(&window, |_, cx| f32::from(cx.viewport_size().height)) != height {
                        assert!(std::time::Instant::now() < until, "{scale}×: the window never given {height}");
                        std::thread::sleep(Duration::from_millis(2));
                    }
                    ask(&window, |_, _| ());
                    let nodes = olo_kit::lint::nodes(&window);
                    let named = |name: &str| nodes.iter().find(|n| n.role == "Button" && n.name.as_deref() == Some(name));
                    let send = named("Send").expect("its message bar");
                    // (The page's foot: the window's, less the status line where there is one,
                    // the room round the tabs and their panel's inset.)
                    let tight = height < TIGHT_WINDOW_H;
                    let foot = height - if height >= 270. { 22.0 } else { 0.0 } - if tight { m::WINDOW_INSET } else { m::SPACING };
                    looked += 1;
                    if (send.y + send.height - foot).abs() > 0.75 || named("Agent").is_none() || named("Unlock Terminal…").is_some() == fork || (fork && named("Make It the Lead").is_none()) {
                        let terminal = nodes.iter().find(|n| n.role == "Terminal").map_or(0.0, |n| n.height);
                        let refusal = nodes.iter().any(|n| n.name.as_deref().is_some_and(|t| t.contains("refused") || t.starts_with("Refusals (")));
                        let head = named("Agent").is_some();
                        wrong.push(format!(
                            "{scale}× {height} tall, {what}: Send's foot {:+.1} from the page's; head {head}, fork {}, refusal {refusal}, terminal {terminal:.1}",
                            send.y + send.height - foot,
                            named("Make It the Lead").is_some()
                        ));
                    }
                }
                window.close();
            }
        }
        assert!(wrong.is_empty(), "{} of {looked} heights:\n{}", wrong.len(), wrong.join("\n"));
    }

    fn open_settings(window: &WindowHandle<ArmadaApp>) -> Menu {
        let node = olo_kit::lint::nodes(window).into_iter().find(|n| n.name.as_deref() == Some("Agent") && n.role == "Button").expect("Agent over the terminal");
        let at = olo_kit::point(px(node.x + node.width / 2.0), px(node.y + node.height / 2.0));
        ask(window, move |_, cx| cx.headless_move(at, None, Default::default())).recv_timeout(WAIT).expect("the display took the move");
        for down in [true, false] {
            ask(window, move |_, cx| cx.headless_button(at, olo_kit::MouseButton::Left, down)).recv_timeout(WAIT).expect("the display took the click");
        }
        ask(window, |_, cx| olo_kit::menu::shown(cx)).expect("Agent opened its menu")
    }

    #[test]
    fn a_command_with_a_second_line_goes_to_review_whole_before_it_can_be_allowed() {
        let _lint = olo_kit::lint::Lint::new();
        let (window, asked, _dir) = app_on_a_host(618.0, 357.0);
        let call = "make check\nmake install";
        let request = serde_json::from_value(serde_json::json!({
            "approval_id": "sam-1", "tool": "Bash", "command": call,
            "summary": "Run the checks? This also installs Amber.", "raw_box": "", "raised_at": 0,
            "words_from": "hook", "screen_key": "checks",
            "choices": [
                { "index": 1, "label": "Yes", "changes_mode": false, "safe_once": true, "is_reject": false },
                { "index": 2, "label": "No", "changes_mode": false, "safe_once": false, "is_reject": true }
            ]
        })).unwrap();
        ask(&window, move |app, cx| {
            app.agents = vec![agent("sam", AgentState::WaitingApproval(request)), agent("ana", AgentState::Idle)];
            app.choose_agent("sam".to_owned());
            app.sync_terminal_for_selected(cx);
            cx.invalidate();
        });
        ask(&window, |_, _| ());
        let buttons: Vec<_> = olo_kit::lint::nodes(&window).into_iter().filter(|n| n.role == "Button").filter_map(|n| n.name).collect();
        assert!(!buttons.iter().any(|b| b == "Allow Once"), "an answer beside only the first line: {buttons:?}");
        assert!(buttons.iter().any(|b| b == "Review Request…"), "the rest of the command should be readable");
        assert!(!asked.try_iter().any(|r| matches!(r, Request::Approve { .. })));
        let key = |key: &'static str| {
            ask(&window, move |_, cx| cx.headless_key(key)).recv_timeout(WAIT).expect("the window took the key");
            ask(&window, |_, _| ());
        };
        let focus = || ask(&window, |app, cx| assert!(app.command("agent.focus_request", cx)));
        focus();
        key("enter");
        let review = ask(&window, |app, _| app.review.clone().expect("Return opens the complete request"));
        // The fitted window opens one point tall and gets its size from
        // the display. Wait for the document to appear at that size.
        let until = std::time::Instant::now() + WAIT;
        let document = loop {
            let nodes = olo_kit::lint::nodes(&review);
            if let Some(doc) = nodes.into_iter().find(|n| n.role == "Document") {
                break doc;
            }
            assert!(std::time::Instant::now() < until, "the review never drew the command");
            ask(&review, |_, _| ());
        };
        assert_eq!(document.value.as_deref(), Some(call));
        ask(&window, |app, cx| {
            let old = app.standing.clone().unwrap();
            let mut next = app.current_agent().unwrap();
            let AgentState::WaitingApproval(b) = &mut next.state else { unreachable!() };
            b.command = Some("make test".into());
            b.screen_key = "tests".into();
            b.summary = "Run the checks?".into();
            next.updated_at += 1;
            app.message(Msg::Push(Box::new(ServerPush::AgentUpdated(next))), cx);
            app.message(Msg::ApproveChoice(old, 1), cx);
            assert_eq!(app.actions_out, 0, "a replaced box took the old answer");
            assert!(app.review.is_none());
        });
        assert!(olo_kit::lint::nodes(&window).iter().any(|n| n.name.as_deref() == Some("Allow Once")));
        key("enter");
        ask(&window, |app, _| assert_eq!(app.actions_out, 0, "Return allowed a new request without focus"));
        focus();
        key("escape");
        ask(&window, |app, cx| {
            let old = app.standing.clone().unwrap();
            app.choose_agent("ana".into());
            app.message(Msg::ApproveChoice(old, 1), cx);
            assert_eq!(app.actions_out, 0, "an answer followed the selection");
            app.choose_agent("sam".into());
            cx.invalidate();
        });
        ask(&window, |_, _| ());
        focus();
        key("enter");
        loop {
            let request = asked.recv_timeout(WAIT).expect("the focused answer reaches the host");
            if let Request::Approve { tree_id, handle, approval_id, choice_index, allow_mode_change, .. } = request {
                assert_eq!((tree_id.as_str(), handle.as_str(), approval_id.as_str(), choice_index, allow_mode_change), ("t", "sam", "sam-1", 1, false));
                break;
            }
        }
        window.close();
    }

    #[test]
    fn agent_lock_rejects_an_answer_after_switching_away_and_back() {
        let _lint = olo_kit::lint::Lint::new();
        let (window, _asked, _dir) = app_on_a_host(1060.0, 680.0);
        ask(&window, |app, cx| {
            let mut sam = agent("sam", AgentState::Working);
            sam.has_pty = true;
            sam.pty_id = Some("one".into());
            app.agents = vec![sam, agent("ana", AgentState::Working)];
            app.choose_agent("sam".into());
            app.sync_terminal_for_selected(cx);
            assert!(app.command("agent.toggle_lock", cx));
        });
        ask(&window, |app, cx| {
            let old = app.asking.as_ref().expect("the unlock warning").question.clone();
            for name in ["ana", "sam"] {
                app.choose_agent(name.into());
                app.sync_terminal_for_selected(cx);
            }
            app.message(Msg::ChangeAnswered(old, true), cx);
        });
        ask(&window, |app, cx| {
            assert!(app.terminal.read(cx).is_locked(), "a late answer unlocked the terminal");
            assert!(app.unlocked_terminals.is_empty());
            assert!(app.command("agent.toggle_lock", cx));
        });
        ask(&window, |app, cx| {
            let old = app.asking.as_ref().expect("a fresh warning").question.clone();
            app.message(Msg::SelectTab(MainTab::Board.index()), cx);
            app.message(Msg::SelectTab(MainTab::Agent.index()), cx);
            app.message(Msg::ChangeAnswered(old, true), cx);
            assert!(app.terminal.read(cx).is_locked(), "a late answer after changing tabs unlocked the terminal");
        });
        window.close();
    }

    #[test]
    fn agent_lock_stays_beside_actions_during_a_question() {
        let _lint = olo_kit::lint::Lint::new();
        let (window, asked, _dir) = app_on_a_host(1060.0, 680.0);
        ask(&window, |app, cx| {
            let mut sam = agent(
                "sam",
                AgentState::WaitingQuestion(olo_armada_proto::QuestionBox {
                    question_id: "day".into(),
                    prompt: "Which day?".into(),
                    options: vec!["Monday".into(), "Tuesday".into()],
                    queued: false,
                    raised_at: 0,
                    dialog: None,
                }),
            );
            sam.has_pty = true;
            sam.pty_id = Some("one".into());
            app.agents = vec![sam];
            app.choose_agent("sam".into());
            app.sync_terminal_for_selected(cx);
            let attached = AttachAnswer::Snapshot { pty_id: "one".into(), seq: None, bytes: b"Which day? Monday or Tuesday?".to_vec() };
            app.message(Msg::Attached(Arc::downgrade(app.conn.as_ref().unwrap()), app.term_sync.attachment(), "t".into(), "sam".into(), attached), cx);
            cx.invalidate();
        });
        let nodes = olo_kit::lint::nodes(&window);
        let button = |name: &str| nodes.iter().find(|n| n.role == "Button" && n.name.as_deref() == Some(name));
        let actions = button("Agent").expect("the Agent menu");
        let lock = button("Unlock Terminal…").expect("a lock beside Agent");
        assert!(lock.enabled && lock.x + lock.width <= actions.x);
        let at = point(px(lock.x + lock.width / 2.0), px(lock.y + lock.height / 2.0));
        let click = |down| {
            ask(&window, move |_, cx| cx.headless_button(at, MouseButton::Left, down)).recv_timeout(WAIT).unwrap();
        };
        ask(&window, |app, cx| {
            app.agent_message.field.update(cx, |f, cx| {
                f.set_text("Keep this draft.", cx);
                f.set_selection(5..9, cx);
            });
            app.agent_message.field.focus(cx);
        });
        ask(&window, move |_, cx| cx.headless_move(at, None, Default::default())).recv_timeout(WAIT).unwrap();
        click(true);
        ask(&window, |app, cx| {
            app.agents[0].restart_pending = true;
            cx.invalidate();
        });
        click(false);
        let answer = |index| {
            ask(&window, move |app, cx| {
                assert!(app.terminal.read(cx).is_locked());
                let alert = app.asking.as_ref().expect("the lock opens the warning").alert.unwrap();
                alert.update(cx, move |a, cx| a.message(olo_kit::widgets::alert::AlertMessage::Choose(index), cx)).unwrap();
            });
        };
        // The same agent attaches again on a host that sends no
        // sequence numbers. A late answer must leave the new warning open.
        let old = ask(&window, |app, cx| {
            let old = app.asking.as_ref().expect("the first warning").question.clone();
            app.message(Msg::ShowAgent("sam".into()), cx);
            let again = AttachAnswer::Snapshot { pty_id: "one".into(), seq: None, bytes: b"Which day?".to_vec() };
            app.message(Msg::Attached(Arc::downgrade(app.conn.as_ref().unwrap()), app.term_sync.attachment(), "t".into(), "sam".into(), again), cx);
            assert!(app.asking.is_none(), "the old warning stayed open across an attach");
            old
        });
        click(true);
        click(false);
        ask(&window, move |app, cx| app.message(Msg::ChangeAnswered(old, true), cx));
        answer(1);
        ask(&window, |app, cx| {
            assert!(app.terminal.read(cx).is_locked());
            assert_eq!(app.agent_message.field.read(cx).text(), "Keep this draft.");
            assert_eq!(app.agent_message.field.read(cx).selection(), 5..9);
        });
        click(true);
        click(false);
        answer(0);
        ask(&window, |app, cx| {
            assert!(matches!(app.terminal.read(cx).lock(), Lock::Unlocked(_)));
            assert!(matches!(app.agents[0].state, AgentState::WaitingQuestion(_)));
            let saved: SavedWindowState = serde_json::from_str(&app.save_state(cx).unwrap()).unwrap();
            assert_eq!(saved.unlocked_terminals, [app.agent_key("t", "sam")]);
            assert!(saved.message_drafts.values().any(|draft| draft == "Keep this draft."));
        });
        let open = olo_kit::lint::nodes(&window);
        assert!(open.iter().any(|n| n.name.as_deref() == Some("Terminal Unlocked")));
        assert!(open.iter().any(|n| n.name.as_deref() == Some("Lock Terminal") && n.x == lock.x));
        click(true);
        click(false);
        ask(&window, |app, cx| {
            assert!(app.terminal.read(cx).is_locked());
            assert!(app.agent_message.field.is_focused(cx));
            assert_eq!(app.agent_message.field.read(cx).text(), "Keep this draft.");
            assert_eq!(app.agent_message.field.read(cx).selection(), 5..9);
            app.agents[0].state = AgentState::Stopped;
            cx.invalidate();
        });
        assert!(olo_kit::lint::nodes(&window).iter().any(|n| n.name.as_deref() == Some("Unlock Terminal…") && !n.enabled));
        assert!(!asked.try_iter().any(|r| matches!(r, Request::PtyInput { .. } | Request::AnswerQuestion { .. })));
        window.close();
    }

    #[test]
    fn changing_permissions_waits_for_confirmation() {
        let _lint = olo_kit::lint::Lint::new();
        let (window, asked, _dir) = app_on_a_host(1060.0, 680.0);
        ask(&window, |app, cx| {
            app.agents = vec![agent("sam", AgentState::Working)];
            app.choose_agent("sam".into());
            assert!(app.command("agent.full_permissions", cx));
            assert_eq!(app.actions_out, 0, "the setting changed before the person confirmed it");
        });
        assert!(!asked.try_iter().any(|r| matches!(r, Request::AgentSetAssist { .. })));
        use olo_kit::widgets::alert::AlertMessage;
        let press = |button| ask(&window, move |app, cx| {
            let alert = app.asking.as_ref().expect("a question").alert.expect("a confirmation over the app");
            alert.update(cx, |alert, cx| alert.message(AlertMessage::Choose(button), cx)).expect("an open confirmation");
        });
        press(1);
        ask(&window, |app, _| assert!(app.asking.is_none() && app.actions_out == 0));
        let settings = open_settings(&window);
        assert!(settings.find_action("agent.full_permissions").unwrap().enabled);
        assert!(ask(&window, |_, cx| olo_kit::menu::choose_shown(cx, "agent.full_permissions")));
        ask(&window, |app, cx| {
            let first = app.asking.as_ref().unwrap().question.clone();
            app.command("agent.full_permissions", cx);
            app.message(Msg::ChangeAnswered(first, true), cx);
            assert_eq!(app.actions_out, 0, "a superseded answer was accepted");
            let replaced = app.asking.as_ref().unwrap().question.clone();
            app.agents[0].pty_id = Some("another".into());
            app.message(Msg::ChangeAnswered(replaced, true), cx);
            assert_eq!(app.actions_out, 0, "a new run took an old answer");
            app.command("agent.full_permissions", cx);
        });
        assert!(!asked.try_iter().any(|r| matches!(r, Request::AgentSetAssist { .. })));
        press(0);
        let set = loop {
            let request = asked.recv_timeout(WAIT).expect("a confirmed change reaches the host");
            if matches!(request, Request::AgentSetAssist { .. }) {
                break request;
            }
        };
        assert!(matches!(set, Request::AgentSetAssist { tree_id, handle, auto_approve: None, keep_going: None, full_permissions: Some(true), .. } if tree_id == "t" && handle == "sam"));
        window.close();
    }

    #[test]
    fn adopting_the_fork_names_both_agents_before_the_lead_changes() {
        let _lint = olo_kit::lint::Lint::new();
        let (window, asked, _dir) = app_on_a_host(1060.0, 680.0);
        ask(&window, |app, cx| {
            let mut fork = agent("sam", AgentState::Idle);
            fork.lineage.read_only_fork = true;
            fork.lineage.fork_of_session_id = Some("amber-project".into());
            fork.parent_handle = Some("ana".into());
            let mut tree = crate::projects::test_host::project("t", "Amber", 2);
            tree.owner_role_handle = Some("ana".into());
            app.trees = vec![tree];
            app.agents = vec![agent("ana", AgentState::Idle), fork];
            app.choose_agent("sam".into());
            assert!(app.command("tree.adopt", cx));
        });
        let nodes = olo_kit::lint::nodes(&window);
        assert!(nodes.iter().any(|n| n.role == "Button" && n.name.as_deref() == Some("Cancel")));
        assert!(nodes.iter().any(|n| n.name.as_deref().is_some_and(|s| s.contains("sam") && s.contains("ana"))));
        assert!(!asked.try_iter().any(|r| matches!(r, Request::TreeAdopt { .. })));
        ask(&window, |app, cx| {
            let old = app.fork_question().unwrap().clone();
            app.choose_agent("ana".into());
            app.message(Msg::ChangeAnswered(old, true), cx);
            assert_eq!(app.actions_out, 0, "the old confirmation followed the selection");
            app.choose_agent("sam".into());
            app.command("tree.adopt", cx);
            let yes = app.fork_question().unwrap().clone();
            app.message(Msg::ChangeAnswered(yes, true), cx);
        });
        let request = loop {
            let request = asked.recv_timeout(WAIT).expect("a confirmed adoption reaches the host");
            if matches!(request, Request::TreeAdopt { .. }) {
                break request;
            }
        };
        assert!(matches!(request, Request::TreeAdopt { tree_id, new_owner_handle, from_fork: true } if tree_id == "t" && new_owner_handle == "sam"));
        window.close();
    }

    #[test]
    fn a_short_agent_tab_keeps_the_grant_and_its_stop_with_a_request() {
        let _lint = olo_kit::lint::Lint::new();
        let (window, asked, _dir) = app_on_a_host(1060.0, MIN_HEIGHT);
        ask(&window, |app, cx| {
            let mut sam = b3_agent("sam");
            sam.state = AgentState::WaitingApproval(serde_json::from_value(serde_json::json!({
                "approval_id":"ask", "tool":"Bash", "command":"make test", "summary":"Run the tests?",
                "raw_box":"", "raised_at":0, "choices":[], "unread":true
            })).unwrap());
            app.elevation_clock = || 0;
            sam.elevation = Some(olo_armada_proto::ElevationView { until_epoch_secs: 900, generation: 7 });
            app.agents = vec![sam];
            app.choose_agent("sam".into());
            cx.invalidate();
        });
        let nodes = olo_kit::lint::nodes(&window);
        let shows = |word: &str| nodes.iter().any(|n| n.name.as_deref().is_some_and(|s| s.contains(word)));
        assert!(shows("Answer in Terminal"));
        assert!(shows("min left"), "the request hid the remaining time");
        assert!(shows("End Elevation"));
        ask(&window, |app, cx| {
            let mut next = app.current_agent().unwrap();
            let grant = next.elevation.as_mut().unwrap();
            grant.until_epoch_secs += 300;
            grant.generation = 8;
            next.updated_at += 1;
            app.message(Msg::Push(Box::new(ServerPush::AgentUpdated(next))), cx);
            assert!(app.command("agent.elevation_end", cx));
        });
        loop {
            let request = asked.recv_timeout(WAIT).expect("End Elevation should reach the host");
            if let Request::ElevationEnd { handle, generation, .. } = request {
                assert_eq!((handle.as_str(), generation), ("sam", 8));
                break;
            }
        }
        window.close();
    }

    #[test]
    fn a_long_agent_name_leaves_room_for_auto_approve_and_the_terminal_lock() {
        let _lint = olo_kit::lint::Lint::new();
        let dir = crate::test_dir::TestDir::new("long-name");
        let sock = dir.join("d.sock");
        let mut lead = agent("language-documentation-maintainer", AgentState::Working);
        lead.cli = CliKind::Codex;
        lead.auto_approve = true;
        lead.full_permissions = true;
        lead.has_pty = true;
        let _asked = agent_host(&sock, Arc::new(std::sync::Mutex::new(Some(vec![lead.clone()]))));
        let window = files_window();
        connect_files(&window, "studio", sock, false);
        ask(&window, move |app, cx| {
            cx.resize_window(olo_kit::size(px(960.), px(440.)));
            app.active_tree = Some("t".into());
            app.agents = vec![lead.clone()];
            app.choose_agent(lead.handle);
            app.sync_terminal_for_selected(cx);
            cx.invalidate();
        });
        ask(&window, |_, _| ());
        let labels: Vec<_> = olo_kit::lint::nodes(&window).into_iter().filter_map(|n| n.name).collect();
        for state in ["Full Permissions", "Auto Approve on", "Terminal locked"] {
            assert!(labels.iter().any(|s| s == state), "missing {state} in {labels:?}");
        }
        window.close();
    }

    #[test]
    fn the_agent_head_follows_activity_and_keeps_details_when_narrow() {
        let _lint = olo_kit::lint::Lint::new();
        let dir = crate::test_dir::TestDir::new("agent-head");
        let sock = dir.join("d.sock");
        let mut sam = agent("sam", AgentState::Working);
        sam.cli = CliKind::Codex;
        sam.lineage.started_with = Some(olo_armada_proto::StartedWith { codex_unhooked: Some(olo_armada_proto::CodexUnhooked::Refused), ..Default::default() });
        sam.lineage.conversation_id = Some("abcd1234-studio".into());
        sam.owner_label = Some("ana".into());
        sam.has_pty = true;
        sam.resources.cpu_pct = 17.0;
        let listed = Arc::new(std::sync::Mutex::new(Some(vec![sam.clone()])));
        let _asked = agent_host(&sock, listed.clone());
        let window = files_window();
        connect_files(&window, "studio", sock, false);
        let mut waiting = sam.clone();
        ask(&window, move |app, cx| {
            app.active_tree = Some("t".into());
            app.agents = vec![sam];
            app.choose_agent("sam".into());
            app.sync_terminal_for_selected(cx);
            cx.invalidate();
        });
        ask(&window, |app, cx| app.agent_message.field.focus(cx));
        let names = || olo_kit::lint::nodes(&window).into_iter().filter_map(|n| n.name).collect::<Vec<_>>();
        let working = names();
        assert!(working.iter().any(|s| s == "Working"), "the head should say Working: {working:?}");
        assert!(working.iter().any(|s| s.contains("17% CPU")));
        assert!(working.iter().any(|s| s == "Without Hooks"));
        assert!(working.iter().any(|s| s == "Startup settings"));
        waiting.has_pty = false;
        waiting.lineage.started_with = None;
        waiting.state = AgentState::Starting;
        waiting.start_waits = Some(olo_armada_proto::StartWait { at_ms: 1_800_000_000_000, why: "Conversation open elsewhere".into() });
        waiting.updated_at += 1;
        *listed.lock().unwrap() = Some(vec![waiting.clone()]);
        ask(&window, move |app, cx| {
            app.message(Msg::Push(Box::new(ServerPush::AgentUpdated(waiting))), cx);
            cx.resize_window(olo_kit::size(px(417.0), px(680.0)));
        });
        assert!(ask(&window, |app, cx| app.agent_message.field.is_focused(cx)), "the host update took the keyboard");
        let starting = names();
        assert!(starting.iter().any(|s| s.starts_with("Waits for Codex until")), "{starting:?}");
        assert!(!starting.iter().any(|s| s.contains("% CPU") || s == "Without Hooks"));
        let details = ask(&window, |app, cx| {
            assert!(app.command("agent.details", cx));
            app.details_window.as_ref().unwrap().0.clone()
        });
        ask(&details, |_, _| ());
        let fields = olo_kit::lint::nodes(&details);
        let field = |name: &str| fields.iter().find(|n| n.name.as_deref() == Some(name)).unwrap_or_else(|| panic!("missing {name} in Agent Details"));
        for (key, value) in [("Owner", "ana"), ("Session", "abcd1234-studio")] {
            let (label, data) = (field(key), field(value));
            let middle = label.y + label.height / 2.0;
            assert!(label.x + label.width < data.x && (data.y..data.y + data.height).contains(&middle), "{key} and {value} should share a row: {label:?}, {data:?}");
        }
        details.close();
        window.close();
    }

    fn agent_host(sock: &std::path::Path, listed: Arc<std::sync::Mutex<Option<Vec<AgentView>>>>) -> mpsc::Receiver<Request> {
        use std::io::{BufRead, Write};
        use std::sync::atomic::{AtomicBool, Ordering};
        let listener = std::os::unix::net::UnixListener::bind(sock).unwrap();
        let (tx, asked) = mpsc::channel();
        let on = Arc::new(AtomicBool::new(false));
        std::thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let (tx, on, listed) = (tx.clone(), on.clone(), listed.clone());
                std::thread::spawn(move || {
                    let mut out = stream.try_clone().unwrap();
                    for line in std::io::BufReader::new(stream).lines() {
                        let Ok(env) = line.map_err(|e| e.to_string()).and_then(|l| serde_json::from_str::<olo_armada_proto::RpcEnvelope>(&l).map_err(|e| e.to_string())) else { return };
                        if let Request::AgentSetAssist { keep_going: Some(v), .. } = &env.request {
                            on.store(*v, Ordering::SeqCst);
                        }
                        let data = match &env.request {
                            Request::InboxList { .. } => ResponseData::Inbox(Vec::new()),
                            Request::AgentSetAssist { .. } | Request::AgentSetAdvanced { .. } => {
                                let mut view = b3_agent("a");
                                view.keep_going = on.load(Ordering::SeqCst);
                                ResponseData::Agent(view)
                            }
                            Request::AgentStop { .. } => ResponseData::Agents(vec![agent("a", AgentState::Stopped)]),
                            Request::AgentList { .. } if listed.lock().unwrap().is_some() => ResponseData::Agents(listed.lock().unwrap().clone().unwrap_or_default()),
                            Request::DaemonStatus if listed.lock().unwrap().is_some() => ResponseData::DaemonStatus(ordered_status()),
                            // (Its agents' project: a window with none lists no agents.)
                            Request::TreeList if listed.lock().unwrap().is_some() => ResponseData::Trees(vec![crate::projects::test_host::project("t", "t", 1)]),
                            _ => ResponseData::Ok,
                        };
                        let _ = tx.send(env.request);
                        let reply = olo_armada_proto::RpcReply::ok(env.id, data);
                        if out.write_all(format!("{}\n", serde_json::to_string(&reply).unwrap()).as_bytes()).is_err() {
                            return;
                        }
                    }
                });
            }
        });
        asked
    }

    /// A press on `window`'s check box named `name`, on its mark; whether it was checked.
    fn press_box<V: View>(window: &WindowHandle<V>, name: &str) -> Option<bool> {
        ask(window, |_, _| ());
        let nodes = olo_kit::lint::nodes(window);
        let Some(mark) = nodes.iter().find(|n| n.role == "CheckBox" && n.name.as_deref() == Some(name)) else {
            panic!("no box “{name}”: {:?}", nodes.iter().filter(|n| n.role == "CheckBox").filter_map(|n| n.name.clone()).collect::<Vec<_>>())
        };
        let at = point(px(mark.x + mark.height / 2.0), px(mark.y + mark.height / 2.0));
        ask(window, move |_, cx| cx.headless_move(at, None, Default::default())).recv_timeout(WAIT).expect("the display thread takes the move");
        ask(window, move |_, cx| cx.headless_button(at, MouseButton::Left, true)).recv_timeout(WAIT).expect("the display thread takes the press");
        ask(window, move |_, cx| cx.headless_button(at, MouseButton::Left, false)).recv_timeout(WAIT).expect("the display thread takes the release");
        mark.checked
    }

    /// Whether `window`'s check box named `name` comes to read `checked`, in time.
    fn box_reads<V: View>(window: &WindowHandle<V>, name: &str, checked: bool) -> bool {
        let until = std::time::Instant::now() + WAIT;
        while std::time::Instant::now() < until {
            ask(window, |_, _| ());
            if olo_kit::lint::nodes(window).iter().any(|n| n.role == "CheckBox" && n.name.as_deref() == Some(name) && n.checked == Some(checked)) {
                return true;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        false
    }

    /// An agent as this build's daemon tells it: Keep It Going's wait and count, Auto
    /// Approve's countdown and a kept command's answer, each as it comes.
    fn b3_agent(handle: &str) -> AgentView {
        let mut view = agent(handle, AgentState::Idle);
        view.keep_going_after_minutes = Some(2);
        view.keep_going_in_a_row = Some(3);
        view.auto_approve_after_secs = Some(10);
        view.kept_prompt = Some(olo_armada_proto::KeptPrompt::No);
        view
    }

    /// The Advanced… window of `shown`, on a host (`one_agent_host`'s) whose Token Pool and
    /// programs are `pool` and `providers`, open once the host has answered what it asks as
    /// it opens; the folder the host's socket is in, to remove; and what the host is asked
    /// from then on.
    #[allow(clippy::type_complexity)]
    fn advanced_of(
        shown: AgentView,
        pool: PoolStatus,
        providers: Vec<ProviderConfigInfo>,
    ) -> (WindowHandle<ArmadaApp>, WindowHandle<advanced::AdvancedWindow>, crate::test_dir::TestDir, mpsc::Receiver<Request>) {
        let dir = crate::test_dir::TestDir::new("advanced-test");
        let sock = dir.join("d.sock");
        // (Its requests are answered whether or not they are read.)
        let asked = one_agent_host(&sock);
        let user = UserIdentity { handle: "zoe".into(), email: String::new(), display_name: String::new(), auth_level: AuthLevel::LocalPeer { uid: 0 } };
        let conn = Arc::new(ArmadaConn::LocalUnix { sock_path: sock, user, next_id: Default::default(), wait: ADVANCED_HANG_GUARD });
        let config = ClientConfig { hosts: Vec::new(), active_host_id: None, ..Default::default() };
        let window = olo_kit::open_window(WindowOptions::new("Olo Agent Armada", 1060.0, 680.0), move |cx| ArmadaApp::with_config(None, config, cx));
        let advanced = ask_with_guard(&window, ADVANCED_HANG_GUARD, move |app, cx| {
            app.conn = Some(conn);
            app.selected_agent = Some(shown.handle.clone());
            app.agents = vec![shown];
            app.pool = pool;
            app.providers = providers;
            app.open_advanced(cx);
            cx.invalidate();
            app.advanced_windows.values().next().cloned().expect("its Advanced window opened")
        });
        // The host reports each request before sending its reply. Either
        // opening reply can clear a warning, so wait for the window to
        // apply both and draw the result before the test starts.
        let applied = ask_with_guard(&advanced, ADVANCED_HANG_GUARD, |w, _| w.opening.1.take().unwrap());
        let (mut probe, mut reminders) = (false, false);
        while !probe || !reminders {
            match applied.recv_timeout(ADVANCED_HANG_GUARD).expect("Advanced should show the probe and reminders replies") {
                advanced::Asked::Probe => probe = true,
                advanced::Asked::Reminders => reminders = true,
                _ => unreachable!(),
            }
        }
        let opening: Vec<_> = asked.try_iter().collect();
        assert!(opening.iter().any(|request| advanced_sets(request).is_some_and(|set| set.is_empty())), "the opening probe should leave every setting alone");
        assert!(olo_kit::lint::nodes(&advanced).iter().any(|n| n.role == "Button" && n.name.as_deref() == Some("Add Reminder…") && n.enabled), "Add Reminder… should be enabled");
        (window, advanced, dir, asked)
    }

    /// `window`'s node of `role` named `name`, as it is drawn now.
    fn named_node<V: View>(window: &WindowHandle<V>, role: &str, name: &str) -> Option<olo_kit_base::commands::UiNode> {
        ask(window, |_, _| ());
        olo_kit::lint::nodes(window).into_iter().find(|n| n.role == role && n.name.as_deref() == Some(name))
    }

    /// Auto Approve answers nothing of Pi's, whose own hook reports no box (the daemon
    /// refuses it: `CliKind::auto_approve_answers`): the Agent menu's item and Advanced's box
    /// and countdown are greyed, Advanced saying why. An agent of Antigravity's, the one
    /// exception, has them as any agent's. (The fault: the app offered Pi's switch, which the
    /// daemon refuses.)
    #[test]
    fn auto_approve_is_greyed_for_pi_saying_why() {
        let _lint = olo_kit::lint::Lint::new();
        let why = "Auto Approve answers only a box its harness’s own hook reports, and Pi has no such hook.";
        for (cli, answers) in [(CliKind::Pi, false), (CliKind::Antigravity, true)] {
            let mut shown = b3_agent("a");
            shown.cli = cli;
            let (window, advanced, _dir, _) = advanced_of(shown.clone(), PoolStatus::default(), Vec::new());
            let item = ask(&window, |app, _| app.agent_menu().find_action("agent.auto_approve").map(|a| a.enabled));
            assert_eq!(item, Some(answers), "{cli:?}: the Agent menu's Auto Approve");
            let settings = open_settings(&window);
            assert_eq!(settings.find_action("agent.auto_approve").unwrap().enabled, answers);
            assert_eq!(settings.items.iter().any(|i| matches!(i, olo_kit::menu::MenuItem::Action(note) if note.informational && note.english.as_ref() == why)), !answers);
            // (Told as the host tells it, after the stand-in host's own answer of a Claude Code
            // agent to the window's probe.)
            let told = AgentView { updated_at: shown.updated_at + 1_000_000, ..shown };
            ask(&advanced, move |w, cx| {
                w.message(advanced::AdvancedMsg::Agent(Box::new(told)), cx);
                w.message(advanced::AdvancedMsg::Choose(2), cx);
            });
            let until = std::time::Instant::now() + WAIT;
            let nodes = loop {
                let nodes = olo_kit::lint::nodes(&advanced);
                if nodes.iter().any(|n| n.role == "CheckBox" && n.name.as_deref() == Some("Automatically answer eligible prompts with Yes")) {
                    break nodes;
                }
                assert!(std::time::Instant::now() < until, "{cli:?}: its Auto Approve pane never shown: {:?}", nodes.into_iter().map(|n| (n.role, n.name)).collect::<Vec<_>>());
                std::thread::sleep(Duration::from_millis(20));
            };
            let enabled = |role: &str, name: &str| nodes.iter().find(|n| n.role == role && n.name.as_deref() == Some(name)).map(|n| n.enabled);
            assert_eq!(enabled("CheckBox", "Automatically answer eligible prompts with Yes"), Some(answers), "{cli:?}: Advanced's box");
            assert_eq!(enabled("ComboBox", "Answer after"), Some(answers), "{cli:?}: its countdown");
            assert_eq!(nodes.iter().any(|n| n.name.as_deref() == Some(why)), !answers, "{cli:?}: why, said");
            advanced.close();
            window.close();
        }
    }

    #[test]
    fn an_old_host_says_why_it_cannot_change_an_agents_harness() {
        let _lint = olo_kit::lint::Lint::new();
        let window = files_window();
        connect_files(&window, "older-harness-host", crate::test_dir::nowhere(), true);
        ask_with_guard(&window, FILES_WINDOW_HANG_GUARD, |app, cx| {
            app.active_tree = Some("t".into());
            app.agents = vec![agent("studio", AgentState::Stopped)];
            app.choose_agent("studio".into());
            let older = app.agent_menu();
            assert!(!older.find_action("agent.harness").unwrap().enabled);
            assert!(older.items.iter().any(|item| matches!(item, olo_kit::menu::MenuItem::Action(note) if note.informational && note.english.as_ref() == change_harness_dialog::OLDER)));
            app.status.as_mut().unwrap().change_harness = true;
            assert!(app.agent_menu().find_action("agent.harness").unwrap().enabled);
            app.agents[0].cli = CliKind::Command;
            assert!(app.agent_menu().find_action("agent.harness").is_none());
            app.agents[0].state = AgentState::Idle;
            app.agents[0].has_pty = true;
            app.agents[0].pty_id = Some("running".into());
            app.agents[0].cli = CliKind::Codex;
            assert!(!app.agent_menu().find_action("agent.goal").unwrap().enabled);
            app.status.as_mut().unwrap().native_goals = true;
            assert!(app.agent_menu().find_action("agent.goal").unwrap().enabled);
            app.agents[0].cli = CliKind::Pi;
            assert!(!app.agent_menu().find_action("agent.goal").unwrap().enabled);
            cx.invalidate();
        });
        window.close();
    }

    /// A new reminder's words, typed, enable Save Reminder with nothing else happening: the
    /// pane was drawn again only for something else, and the button stayed greyed for up to
    /// six seconds after the words were in, a press then saving nothing (the lead's live
    /// run, 2026-12-08).
    #[test]
    fn a_new_reminders_words_enable_save_reminder_at_once() {
        let _lint = olo_kit::lint::Lint::new();
        let (_window, advanced, _dir, _) = advanced_of(agent("a", AgentState::Idle), PoolStatus::default(), Vec::new());
        ask(&advanced, |w, cx| w.message(advanced::AdvancedMsg::Add, cx));
        assert!(named_node(&advanced, "Button", "Save Reminder").is_some_and(|b| !b.enabled), "Save Reminder enabled with no words");
        ask(&advanced, |w, cx| w.editor.update(cx, |f, cx| olo_kit::TextInput::insert_text(f, "Run the gate before each commit.", cx)));
        assert!(named_node(&advanced, "Button", "Save Reminder").is_some_and(|b| b.enabled), "Save Reminder still greyed with words in");
    }

    /// What the Advanced window said of a host that didn't answer goes once the host tells
    /// news: of the agent, its reminders, or the pool. (It stayed in red after the host had
    /// taken the request and told the agent's new setting, until the window's next request:
    /// the lead's live run, 2026-12-08.)
    #[test]
    fn the_advanced_windows_unanswered_words_go_with_the_hosts_news() {
        let _lint = olo_kit::lint::Lint::new();
        let shown = agent("a", AgentState::Idle);
        let (_window, advanced, _dir, _) = advanced_of(shown.clone(), PoolStatus::default(), Vec::new());
        let says = |words: &str| olo_kit::lint::nodes(&advanced).into_iter().filter_map(|n| n.name).any(|n| n == words);
        let news = [
            ("a successful probe", advanced::AdvancedMsg::Answered(advanced::Asked::Probe, Ok(Box::new(ResponseData::Agent(shown.clone()))))),
            ("the agent", advanced::AdvancedMsg::Agent(Box::new(AgentView { keep_going: true, updated_at: shown.updated_at + 1, ..shown.clone() }))),
            ("the pool", advanced::AdvancedMsg::PoolChanged(Box::new((PoolStatus::default(), Vec::new())))),
            // (Last: it reads the reminders again, and that answer would clear what the next
            // round says before it is looked at.)
            ("its reminders", advanced::AdvancedMsg::RemindersChanged),
        ];
        for (what, told) in news {
            // (As its worker tells it of a request the host never answered.)
            let unanswered = advanced::Failure::Unanswered("Resource temporarily unavailable (os error 11)".into());
            ask_with_guard(&advanced, ADVANCED_HANG_GUARD, move |w, cx| w.message(advanced::AdvancedMsg::Answered(advanced::Asked::KeepGoing, Err(unanswered)), cx));
            assert!(says("The host didn’t answer"), "the unanswered request unsaid, before news of {what}");
            ask_with_guard(&advanced, ADVANCED_HANG_GUARD, move |w, cx| w.message(told, cx));
            assert!(!says("The host didn’t answer"), "still said after the host told news of {what}");
        }
    }

    /// At Next Start says what the agent's next start does with Use Token Pool on, as the
    /// host's pool stands, and follows it: no pool running, its program signing in on its
    /// own, no account turned on for it, then served. (It said the agent's requests went
    /// through the pool on a host where none ran: the lead's live run, 2026-12-08.)
    #[test]
    fn at_next_start_says_what_the_pool_does_for_the_next_start() {
        let _lint = olo_kit::lint::Lint::new();
        use olo_armada_proto::PoolAccountInfo;
        let mut shown = agent("a", AgentState::Idle);
        shown.allow_token_pool = true;
        let claude = |pooled: bool| -> ProviderConfigInfo {
            serde_json::from_value(
                serde_json::json!({ "cli": CliKind::Claude, "display_name": "Claude Code", "supports_pool": true, "use_token_pool": pooled, "cli_available": true, "direct_signed_in": true }),
            )
            .unwrap()
        };
        let account = |enabled: bool| -> PoolAccountInfo {
            serde_json::from_value(
                serde_json::json!({ "id": "c1", "provider": "claude", "label": "Work", "enabled": enabled, "priority": 0, "status": "healthy", "requests_hour": 0, "tokens_today": 0 }),
            )
            .unwrap()
        };
        let pool = |accounts: Vec<PoolAccountInfo>| PoolStatus { running: true, accounts, ..Default::default() };
        // (Told as the daemon tells a change, newer than what the test's host answers its
        // questions with: an agent whose box is off.)
        let mut on = shown.clone();
        on.updated_at += 1;
        let (_window, advanced, _dir, _) = advanced_of(shown, PoolStatus::default(), vec![claude(true)]);
        ask(&advanced, move |w, cx| {
            w.message(advanced::AdvancedMsg::Agent(Box::new(on)), cx);
            w.message(advanced::AdvancedMsg::Choose(3), cx);
        });
        let says = |words: &str| {
            ask(&advanced, |_, _| ());
            olo_kit::lint::nodes(&advanced).into_iter().filter_map(|n| n.name).any(|n| n == words)
        };
        assert!(
            says("The Token Pool on this host isn’t running: a starts with its own sign-in."),
            "no pool runs: {:?}",
            olo_kit::lint::nodes(&advanced).into_iter().filter_map(|n| n.name).collect::<Vec<_>>()
        );
        for (told, words) in [
            ((pool(vec![account(true)]), vec![claude(false)]), "The Token Pool on this host is off for Claude Code (Providers): a starts with its own sign-in."),
            ((pool(vec![account(false)]), vec![claude(true)]), "Its requests go to this host’s Token Pool, which has no Claude account turned on: they fail until it has one."),
            ((pool(vec![account(true)]), vec![claude(true)]), "Its requests go through this host’s Token Pool and its accounts."),
        ] {
            ask(&advanced, move |w, cx| w.message(advanced::AdvancedMsg::PoolChanged(Box::new(told)), cx));
            assert!(says(words), "{words}: {:?}", olo_kit::lint::nodes(&advanced).into_iter().filter_map(|n| n.name).filter(|n| n.contains("Pool")).collect::<Vec<_>>());
        }
    }

    /// A change from Advanced reaches the Agent menu, and a change there reaches Advanced.
    #[test]
    fn keep_it_going_is_one_setting_in_its_pane_and_menu() {
        let _lint = olo_kit::lint::Lint::new();
        let dir = crate::test_dir::TestDir::new("keep-going-test");
        let sock = dir.join("d.sock");
        // The host lists the agent on refresh so its Advanced window stays open.
        let asked = agent_host(&sock, Arc::new(std::sync::Mutex::new(Some(vec![agent("a", AgentState::Idle)]))));
        let user = UserIdentity { handle: "zoe".into(), email: String::new(), display_name: String::new(), auth_level: AuthLevel::LocalPeer { uid: 0 } };
        let conn = Arc::new(ArmadaConn::LocalUnix { sock_path: sock, user, next_id: Default::default(), wait: crate::transport::ANSWER_WAIT });
        let config = ClientConfig { hosts: Vec::new(), active_host_id: None, ..Default::default() };
        let window = olo_kit::open_window(WindowOptions::new("Olo Agent Armada", 1060.0, 680.0), move |cx| ArmadaApp::with_config(None, config, cx));
        let advanced = ask(&window, move |app, cx| {
            app.conn = Some(conn);
            app.agents = vec![agent("a", AgentState::Idle)];
            app.selected_agent = Some("a".into());
            app.open_advanced(cx);
            cx.invalidate();
            app.advanced_windows.values().next().cloned().expect("its Advanced window opened")
        });
        ask(&advanced, |w, cx| w.message(advanced::AdvancedMsg::Choose(1), cx));
        let set = |on: bool| serde_json::json!({ "method": "agent_set_assist", "params": { "tree_id": "t", "handle": "a", "auto_approve": null, "keep_going": on, "full_permissions": null, "keep_going_message": null } });
        let next_set = || loop {
            let request = asked.recv_timeout(WAIT).expect("the host is asked to set it");
            if matches!(request, Request::AgentSetAssist { .. }) {
                break serde_json::to_value(&request).unwrap();
            }
        };
        let pane = "Keep a going when it stops with work left";
        assert_eq!(press_box(&advanced, pane), Some(false), "the pane's box read the agent's setting");
        assert_eq!(next_set(), set(true));
        assert!(box_reads(&advanced, pane, true));
        let mut on = agent("a", AgentState::Idle);
        (on.keep_going, on.updated_at) = (true, 1);
        ask(&window, move |app, cx| {
            app.message(Msg::Push(Box::new(ServerPush::AgentUpdated(on))), cx);
            assert!(app.agent_menu().find_action("agent.keep_going").unwrap().checked);
            assert!(app.command("agent.keep_going", cx));
        });
        assert_eq!(next_set(), set(false));
        let mut off = agent("a", AgentState::Idle);
        (off.keep_going, off.updated_at) = (false, 2);
        ask(&window, move |app, cx| app.message(Msg::Push(Box::new(ServerPush::AgentUpdated(off))), cx));
        // Wait for the refresh after the command before reading the pane.
        let until = std::time::Instant::now() + WAIT;
        while ask(&window, |app, _| app.actions_out) > 0 && std::time::Instant::now() < until {
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(box_reads(&advanced, pane, false), "the pane didn't follow the menu");
        advanced.close();
        window.close();
    }

    /// What `request` sets, if it is the Advanced window's request: each setting it carries.
    fn advanced_sets(request: &Request) -> Option<Vec<String>> {
        let Request::AgentSetAdvanced { keep_going_message, model, allow_token_pool, keep_going_after_minutes, keep_going_in_a_row, auto_approve_after_secs, kept_prompt, .. } = request else {
            return None;
        };
        let mut set = Vec::new();
        let mut put = |name: &str, value: Option<String>| set.extend(value.map(|v| format!("{name}={v}")));
        put("keep_going_message", keep_going_message.clone());
        put("model", model.clone());
        put("allow_token_pool", allow_token_pool.map(|v| v.to_string()));
        put("keep_going_after_minutes", keep_going_after_minutes.map(|v| v.to_string()));
        put("keep_going_in_a_row", keep_going_in_a_row.map(|v| v.to_string()));
        put("auto_approve_after_secs", auto_approve_after_secs.map(|v| v.to_string()));
        put("kept_prompt", kept_prompt.map(|v| v.as_str().to_owned()));
        set.sort();
        Some(set)
    }

    /// Keep It Going's wait and count, Auto Approve's countdown and a kept command's answer
    /// each send the daemon their own setting and nothing else (no words, model or pool
    /// riding along to undo another's); Yes to a kept command is asked first, and sends
    /// nothing until it is answered so; an agent on a daemon from before them has its
    /// menus off, says what that daemon does, and sends nothing.
    #[test]
    fn the_advanced_windows_menus_each_send_their_own_setting_alone() {
        let _lint = olo_kit::lint::Lint::new();
        let (_window, advanced, _dir, asked) = advanced_of(b3_agent("a"), PoolStatus::default(), Vec::new());
        ask(&advanced, |w, cx| {
            // (Their rows: 5 minutes, 5 times, 30 seconds, Leave it to Claude.)
            w.message(advanced::AdvancedMsg::GoingAfter(4), cx);
            w.message(advanced::AdvancedMsg::GoingRow(4), cx);
            w.message(advanced::AdvancedMsg::ApproveAfter(5), cx);
            w.message(advanced::AdvancedMsg::Kept(2), cx);
        });
        let mut sent: Vec<Vec<String>> = (0..4)
            .map(|_| {
                loop {
                    if let Some(set) = advanced_sets(&asked.recv_timeout(WAIT).expect("the host is asked to set each")) {
                        break set;
                    }
                }
            })
            .collect();
        sent.sort();
        assert_eq!(sent, [["auto_approve_after_secs=30"], ["keep_going_after_minutes=5"], ["keep_going_in_a_row=5"], ["kept_prompt=leave"]]);
        let says = |words: &str| {
            ask(&advanced, |_, _| ());
            olo_kit::lint::nodes(&advanced).into_iter().filter_map(|n| n.name).any(|n| n == words)
        };
        let none_sent = |what: &str| {
            let late = std::time::Instant::now() + Duration::from_millis(500);
            while let Some(left) = late.checked_duration_since(std::time::Instant::now()) {
                if let Ok(request) = asked.recv_timeout(left) {
                    assert!(advanced_sets(&request).is_none(), "{what}: sent {:?}", advanced_sets(&request));
                }
            }
        };

        // Yes, asked first: chosen, nothing is sent; cancelled (what its alert's Cancel, the
        // default, sends), nothing at all, and the menu shows what stood; answered, Yes.
        ask(&advanced, |w, cx| {
            w.message(advanced::AdvancedMsg::Choose(2), cx);
            w.message(advanced::AdvancedMsg::Kept(1), cx);
        });
        none_sent("Yes chosen, before its alert was answered");
        ask(&advanced, |w, cx| w.message(advanced::AdvancedMsg::KeptYes(false), cx));
        none_sent("Yes cancelled");
        let kept_menu = || {
            ask(&advanced, |_, _| ());
            olo_kit::lint::nodes(&advanced)
                .into_iter()
                .find(|n| n.role == "ComboBox" && n.name.as_deref() == Some("If a person must decide"))
                .and_then(|n| n.value)
        };
        assert_eq!(kept_menu().as_deref(), Some("Answer No"), "the menu doesn't show what stood");
        ask(&advanced, |w, cx| w.message(advanced::AdvancedMsg::KeptYes(true), cx));
        let yes = loop {
            if let Some(set) = advanced_sets(&asked.recv_timeout(WAIT).expect("the host is asked to set Yes")) {
                break set;
            }
        };
        assert_eq!(yes, ["kept_prompt=yes"]);

        // (A daemon from before: its agent has none of them.)
        let mut before = agent("a", AgentState::Idle);
        before.updated_at = 1;
        ask(&advanced, move |w, cx| {
            w.message(advanced::AdvancedMsg::Agent(Box::new(before)), cx);
            w.message(advanced::AdvancedMsg::Choose(1), cx);
        });
        assert!(says("Olo Agent Armada on this host waits 20 seconds and has no limit: update it to choose these."), "Keep It Going's pane on a daemon from before");
        ask(&advanced, |w, cx| w.message(advanced::AdvancedMsg::Choose(2), cx));
        assert!(says("Olo Agent Armada on this host answers 2.5 seconds after it sees a box, with no countdown: update it to choose one."), "Auto Approve's pane on a daemon from before");
        assert!(
            !says("Claude Code asks through its own hook, which holds its answer for the countdown: only a box showing what its hook asked is answered."),
            "a countdown said of a daemon from before, which counts none down"
        );
        ask(&advanced, |w, cx| {
            w.message(advanced::AdvancedMsg::GoingAfter(0), cx);
            w.message(advanced::AdvancedMsg::ApproveAfter(0), cx);
            w.message(advanced::AdvancedMsg::Kept(0), cx);
        });
        none_sent("a daemon from before");
    }

    /// Auto Approve's countdown, as the daemon tells it: over the box standing, shown over
    /// the terminal (and said on the approval) counting down, its Stop asking the daemon to
    /// leave that box, by its id and its hook's request, to the person; a key pressed over
    /// the terminal, locked, asks the same and types nothing; over a request its hook holds
    /// with no box standing, shown over the terminal in that request's words (and on no
    /// approval), its Stop naming the request; and once nothing counts, the window's
    /// second's tick is off (idle costs nothing). An agent counted down over needs no one:
    /// no badge. It lies on the terminal's rows in the very frame it is first shown, its
    /// terminal never shown before, and in the frame after the terminal's text changes size.
    #[test]
    fn the_countdown_is_shown_from_the_hold_and_its_stop_names_what_it_answers() {
        use olo_kit::TextInput as _;
        let _lint = olo_kit::lint::Lint::new();
        let dir = crate::test_dir::TestDir::new("countdown-test");
        let sock = dir.join("d.sock");
        // (The host's list is what the test last told the app: an action reads it again.)
        let listed: Arc<std::sync::Mutex<Option<Vec<AgentView>>>> = Arc::default();
        let asked = agent_host(&sock, listed.clone());
        let user = UserIdentity { handle: "zoe".into(), email: String::new(), display_name: String::new(), auth_level: AuthLevel::LocalPeer { uid: 0 } };
        let conn = Arc::new(ArmadaConn::LocalUnix { sock_path: sock, user, next_id: Default::default(), wait: crate::transport::ANSWER_WAIT });
        let config = ClientConfig { hosts: Vec::new(), active_host_id: None, ..Default::default() };
        let window = olo_kit::open_window(WindowOptions::new("Olo Agent Armada", 1060.0, 680.0), move |cx| ArmadaApp::with_config(None, config, cx));
        let boxed: olo_armada_proto::ApprovalBox = serde_json::from_value(serde_json::json!({
            "approval_id": "ap1", "shown_whole": true, "tool": "Bash", "command": "cargo test", "summary": "Do you want to proceed?", "raw_box": "",
            "raised_at": 0, "choices": [
                { "index": 1, "label": "Yes", "changes_mode": false, "safe_once": true, "is_reject": false },
                { "index": 3, "label": "No", "changes_mode": false, "safe_once": false, "is_reject": true }
            ]
        }))
        .unwrap();
        let mut counting = b3_agent("a");
        counting.state = AgentState::WaitingApproval(boxed);
        counting.auto_approve = true;
        counting.updated_at = 1;
        counting.auto_answer = Some(olo_armada_proto::AutoAnswer { approval_id: "ap1".into(), request: Some(5), words: "Bash: cargo test".into(), yes: true, left_ms: 8_000 });
        let mut held = counting.clone();
        (held.state, held.updated_at) = (AgentState::Working, 2);
        held.auto_answer = Some(olo_armada_proto::AutoAnswer { approval_id: String::new(), request: Some(7), words: "Bash: make deploy-everything".into(), yes: true, left_ms: 8_000 });
        let mut done = counting.clone();
        (done.state, done.auto_answer, done.updated_at) = (AgentState::Working, None, 3);
        *listed.lock().unwrap() = Some(vec![counting.clone()]);
        // (Where the countdown lies over the terminal, as the one frame laid after `change`
        // has them: read in that frame, before anything else can lay the window out again.
        // The terminal's rows, read just after: they change with its text's size, the
        // window's scale and the band of its standing words, which nothing changes in
        // between.)
        type Change = Box<dyn FnOnce(&mut ArmadaApp, &mut Cx<ArmadaApp>) + Send>;
        // (The band's bounds, the terminal's, and its rows: the first row's top, a row's height.)
        type Laid = (Option<Bounds<Pixels>>, Option<Bounds<Pixels>>, (f32, f32));
        let laid = |change: Change| {
            let (tx, rx) = mpsc::channel();
            window.update(move |app, cx| {
                change(app, cx);
                cx.after_flush(move |cx| {
                    let nodes = cx.agent_nodes();
                    let band = nodes.iter().find(|n| n.role == "Status" && n.name.as_ref().is_some_and(|n| n.starts_with("Auto Approve answers"))).map(|n| n.bounds);
                    let term = nodes.iter().find(|n| n.role == "Terminal").map(|n| n.bounds);
                    let _ = tx.send((band, term));
                });
            });
            let (band, term) = rx.recv_timeout(WAIT).expect("the window's looper answers");
            (
                band,
                term,
                ask(&window, |app, cx| {
                    let scale = cx.scale_factor();
                    app.terminal.read(cx).row_grid(scale)
                }),
            )
        };
        // (On the screen's rows: its top a row's top, whole rows tall, so no row shows cut at
        // its edges; it cut the first row's letters at 1.5× and 2×, 2026-12-08.)
        let on_rows = |(band, term, (top, row)): Laid, when: &str| {
            let (Some(band), Some(term)) = (band, term) else { return Err(format!("{when}: no countdown over a terminal: {band:?} over {term:?}")) };
            let whole = |v: f32| (v / row - (v / row).round()).abs() < 0.01;
            let (from, tall) = (f32::from(band.origin.y - term.origin.y) - top, f32::from(band.size.height));
            if whole(from) && whole(tall) { Ok(row) } else { Err(format!("{when}: the countdown cuts the terminal's rows: {tall} tall, {from} below its first row's top, a row every {row}")) }
        };
        // Its first frame, the terminal never shown before.
        let first = on_rows(
            laid(Box::new(move |app, cx| {
                app.active_tree = Some("t".into());
                app.conn = Some(conn);
                app.status = Some(ordered_status());
                app.agents = vec![agent("a", AgentState::Idle)];
                // (Selected as a press on its row selects it: its terminal locked.)
                app.selected_agent = Some("a".into());
                app.sync_terminal_for_selected(cx);
                app.message(Msg::Push(Box::new(ServerPush::AgentUpdated(counting))), cx);
            })),
            "its first frame",
        );
        // The terminal's text a size bigger, as Bigger Text makes it (not saved: the test's
        // home is the person's).
        let bigger = on_rows(
            laid(Box::new(|app, cx| {
                let look = &mut app.config.terminal;
                look.font_size = (look.font_size + 1.0).min(olo_rex_term::settings::TEXT_SIZES.1);
                let look = look.clone();
                app.terminal.update(cx, |t, cx| t.set_look(look, cx));
                cx.invalidate();
            })),
            "its text a size bigger",
        );
        match (first, bigger) {
            (Ok(row), Ok(bigger)) => assert_ne!(row, bigger, "a size bigger, its rows are as tall as they were"),
            (first, bigger) => panic!("{}", [first.err(), bigger.err()].into_iter().flatten().collect::<Vec<_>>().join("; ")),
        }
        let shown = || {
            ask(&window, |_, _| ());
            olo_kit::lint::nodes(&window).into_iter().filter(|n| n.name.as_deref().is_some_and(|n| n.starts_with("Auto Approve answers Yes in"))).collect::<Vec<_>>()
        };
        // (The host's next request to stop a countdown, and whether anything was typed before it.)
        let hold_asked = || {
            let mut typed = false;
            loop {
                match asked.recv_timeout(WAIT).expect("the host is asked to stop the countdown") {
                    Request::AgentAutoAnswerHold { tree_id, handle, approval_id, request } => break ((tree_id, handle, approval_id, request), typed),
                    Request::PtyInput { .. } => typed = true,
                    _ => continue,
                }
            }
        };
        let press_stop = |status: &olo_kit_base::commands::UiNode| {
            let nodes = olo_kit::lint::nodes(&window);
            let stop = nodes.iter().find(|n| n.role == "Button" && n.name.as_deref() == Some("Stop") && (n.y - status.y).abs() < status.height).expect("the countdown's Stop");
            let at = point(px(stop.x + stop.width / 2.0), px(stop.y + stop.height / 2.0));
            ask(&window, move |_, cx| cx.headless_move(at, None, Default::default())).recv_timeout(WAIT).expect("the display thread takes the move");
            ask(&window, move |_, cx| cx.headless_button(at, MouseButton::Left, true)).recv_timeout(WAIT).expect("the display thread takes the press");
            ask(&window, move |_, cx| cx.headless_button(at, MouseButton::Left, false)).recv_timeout(WAIT).expect("the display thread takes the release");
        };

        // (What is said of it outside its own box, whose words are a label of their own.)
        let elsewhere = |said: &[olo_kit_base::commands::UiNode], status: &olo_kit_base::commands::UiNode| {
            said.iter().filter(|n| n.role != "Status" && !(n.x >= status.x && n.y >= status.y && n.x + n.width <= status.x + status.width && n.y + n.height <= status.y + status.height)).count()
        };
        let said = shown();
        let Some(status) = said.iter().find(|n| n.role == "Status").cloned() else { panic!("no countdown over the terminal: {said:?}") };
        assert_eq!(elsewhere(&said, &status), 1, "the approval doesn't say the countdown: {said:?}");
        assert!(ask(&window, |app, _| app.countdown_timer.is_some()), "nothing ticks while it counts");
        assert!(ask(&window, |app, _| app.tab_badges().0[0].is_none()), "an agent counted down over needs someone");
        // (Its own Stop, on its row: the head has one for the agent.)
        press_stop(&status);
        assert_eq!(hold_asked(), (("t".to_owned(), "a".to_owned(), "ap1".to_owned(), Some(5)), false));

        // A key over its terminal, locked: the host asked to stop, the key kept from it.
        assert!(ask(&window, |app, cx| matches!(app.terminal.read(cx).lock(), Lock::Locked(_))), "an agent's terminal not locked");
        ask(&window, |app, cx| app.terminal.update(cx, |t, cx| t.insert_text("x", cx)));
        assert_eq!(hold_asked(), (("t".to_owned(), "a".to_owned(), "ap1".to_owned(), Some(5)), false), "a key over a locked terminal was typed, or didn't stop it");

        // A request held with no box standing: shown by its words, on no approval.
        *listed.lock().unwrap() = Some(vec![held.clone()]);
        ask(&window, move |app, cx| app.message(Msg::Push(Box::new(ServerPush::AgentUpdated(held))), cx));
        let said = shown();
        let statuses: Vec<_> = said.iter().filter(|n| n.role == "Status").collect();
        let ([status], 0) = (statuses.as_slice(), statuses.first().map_or(1, |s| elsewhere(&said, s))) else {
            let told = ask(&window, |app, _| app.current_agent().map(|a| (a.state.clone(), a.auto_answer.clone(), app.counting(&a).map(|(left, _)| left))));
            panic!("a held request's countdown, alone, over the terminal: {said:?}; the agent shown, its countdown and what counts: {told:?}")
        };
        let status = (*status).clone();
        let status = &status;
        assert!(status.role == "Status" && status.name.as_deref().is_some_and(|n| n.ends_with(": Bash: make deploy-everything")), "{status:?}");
        // The click on the previous countdown arrived after its replacement.
        ask(&window, |app, cx| {
            let sent = app.actions_out;
            let run = agent_head::Run::new(app, &app.current_agent().unwrap()).unwrap();
            app.message(Msg::StopAutoAnswer(run, "ap1".to_owned(), Some(5)), cx);
            assert_eq!(app.actions_out, sent, "a stale Stop went to the host");
        });
        press_stop(status);
        assert_eq!(hold_asked(), (("t".to_owned(), "a".to_owned(), String::new(), Some(7)), false));

        // (Answered: nothing counts.)
        *listed.lock().unwrap() = Some(vec![done.clone()]);
        ask(&window, move |app, cx| app.message(Msg::Push(Box::new(ServerPush::AgentUpdated(done))), cx));
        assert!(shown().is_empty(), "the countdown outlived what it answered");
        assert!(ask(&window, |app, _| app.countdown_timer.is_none()), "the second's tick runs with nothing counting");
        window.close();
    }

    /// Stop says the agent stopped: in the host's words where it gives some ("b-1 stopped,
    /// after its restart finished"), the app's own where it gives none. A host from before
    /// ARMADA-HOST-4 answers a stop with its agents, and the app said nothing at all (the
    /// lead's review of item 26, 2026-12-08).
    #[test]
    fn stop_says_the_agent_stopped_on_a_host_that_answers_with_its_agents() {
        let _lint = olo_kit::lint::Lint::new();
        let dir = crate::test_dir::TestDir::new("stop-said-test");
        let sock = dir.join("d.sock");
        let asked = one_agent_host(&sock);
        let user = UserIdentity { handle: "zoe".into(), email: String::new(), display_name: String::new(), auth_level: AuthLevel::LocalPeer { uid: 0 } };
        let conn = Arc::new(ArmadaConn::LocalUnix { sock_path: sock, user, next_id: Default::default(), wait: crate::transport::ANSWER_WAIT });
        let config = ClientConfig { hosts: Vec::new(), active_host_id: None, ..Default::default() };
        let window = olo_kit::open_window(WindowOptions::new("Olo Agent Armada", 1060.0, 680.0), move |cx| ArmadaApp::with_config(None, config, cx));
        ask(&window, move |app, cx| {
            app.conn = Some(conn);
            app.agents = vec![agent("a", AgentState::Idle)];
            app.selected_agent = Some("a".into());
            app.message(Msg::StopAgent, cx);
        });
        assert!(matches!(asked.recv_timeout(WAIT), Ok(Request::AgentStop { .. })), "the host was not asked to stop it");
        let until = std::time::Instant::now() + WAIT;
        let said = loop {
            match ask(&window, |app, _| app.toast.clone()) {
                Some(said) => break said,
                None if std::time::Instant::now() < until => std::thread::sleep(Duration::from_millis(20)),
                None => panic!("nothing said of the stop"),
            }
        };
        assert_eq!(said, ("Agent stopped.".to_owned(), false));
        window.close();
    }

    /// A host's folders stream as its daemon serves one, over a made-up home (`/home/sam`):
    /// `~` holds `src` (a folder of `olo` and `notes.txt`) and `README.md`.
    fn folders_host(sock: &std::path::Path) {
        folders_host_making(sock, None);
    }

    /// [`folders_host`], where a file, `new.txt`, is made in folder `made_in` (`src`) just
    /// after its first listing is read: in every listing after, and told to a stream that
    /// follows the folder as it is made, as a host's watch tells it.
    fn folders_host_making(sock: &std::path::Path, made_in: Option<&'static str>) {
        use olo_armada_proto::folders::{FolderAsk as Ask, FolderItem, FolderSaid as Said, ItemKind};
        use std::io::{BufRead, Write};
        let listener = std::os::unix::net::UnixListener::bind(sock).unwrap();
        let made = Arc::new(std::sync::atomic::AtomicBool::new(false));
        std::thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let made = made.clone();
                std::thread::spawn(move || {
                    let mut out = stream.try_clone().unwrap();
                    let mut lines = std::io::BufReader::new(stream).lines();
                    // (A folders stream's header, or nothing: this host serves no other.)
                    if !lines.next().and_then(Result::ok).is_some_and(|l| l.starts_with("FOLDERS ")) {
                        return;
                    }
                    let mut say = |said: Said| out.write_all(format!("{}\n", serde_json::to_string(&said).unwrap()).as_bytes()).is_ok();
                    if !say(Said::Hello { home: "/home/sam".into(), host: "build-box".into() }) {
                        return;
                    }
                    let item = |name: &str, kind: ItemKind| FolderItem {
                        name: name.into(),
                        kind,
                        size: 12,
                        modified_ms: Some(1_765_000_000_000),
                        mode: if kind == ItemKind::Folder { 0o40755 } else { 0o100644 },
                        ..FolderItem::default()
                    };
                    let mut followed: Vec<String> = Vec::new();
                    for line in lines.map_while(Result::ok) {
                        let Ok(ask) = serde_json::from_str::<Ask>(&line) else { return };
                        let said = match ask {
                            Ask::List { id, dir, .. } => {
                                let mut items = match dir.as_str() {
                                    "" => vec![
                                        item("src", ItemKind::Folder),
                                        item("README.md", ItemKind::File),
                                        FolderItem { name: "System Settings".into(), kind: ItemKind::Out, size: 4, mode: 0o120777, link: Some("/etc".into()), ..FolderItem::default() },
                                    ],
                                    "src" => vec![item("olo", ItemKind::Folder), item("notes.txt", ItemKind::File)],
                                    "src/olo" => Vec::new(),
                                    _ => {
                                        say(Said::Refused { id: Some(id), code: "missing".into(), words: format!("There’s nothing at ~/{dir}") });
                                        continue;
                                    }
                                };
                                let here = made_in == Some(dir.as_str());
                                if here && made.load(std::sync::atomic::Ordering::SeqCst) {
                                    items.push(item("new.txt", ItemKind::File));
                                }
                                let count = items.len() as u64;
                                let mut said = vec![Said::Items { id, items }, Said::Listed { id, dir: dir.clone(), free_bytes: Some(1 << 30), count }];
                                // (Made now, after the listing read its folder: told only
                                // where the folder is followed as it is made.)
                                if here && !made.swap(true, std::sync::atomic::Ordering::SeqCst) && followed.contains(&dir) {
                                    said.push(Said::Changed { dir, items: vec![item("new.txt", ItemKind::File)], gone: Vec::new(), relist: false });
                                }
                                said
                            }
                            Ask::Follow { dirs } => {
                                followed = dirs;
                                Vec::new()
                            }
                            Ask::Stat { id, path } => {
                                let name = path.rsplit('/').next().unwrap_or_default().to_owned();
                                let kind = if name.contains('.') { ItemKind::File } else { ItemKind::Folder };
                                vec![Said::Info { id, item: Some(item(&name, kind)), path }]
                            }
                            _ => Vec::new(),
                        };
                        for said in said {
                            if !say(said) {
                                return;
                            }
                        }
                    }
                });
            }
        });
    }

    /// A window, no host connected (none is in its settings: it connects to nothing).
    fn files_window() -> WindowHandle<ArmadaApp> {
        let config = ClientConfig { hosts: Vec::new(), active_host_id: None, ..Default::default() };
        olo_kit::open_window(WindowOptions::new("Olo Agent Armada", 1060.0, 680.0), move |cx| ArmadaApp::with_config(None, config, cx))
    }

    /// `window` connected to host `host` ("build-box"), its daemon at `sock`, as a connection
    /// made leaves it; a daemon with file managers' streams, or one from before them.
    fn connect_files(window: &WindowHandle<ArmadaApp>, host: &'static str, sock: std::path::PathBuf, home_files: bool) {
        let user = UserIdentity { handle: "sam".into(), email: String::new(), display_name: String::new(), auth_level: AuthLevel::LocalPeer { uid: 0 } };
        let conn = Arc::new(ArmadaConn::LocalUnix { sock_path: sock.clone(), user, next_id: Default::default(), wait: crate::transport::ANSWER_WAIT });
        let status: DaemonStatus = serde_json::from_value(serde_json::json!({
            "version": "test", "protocol_version": olo_armada_proto::PROTOCOL_VERSION, "pid": 1, "user": "sam", "home": "/home/sam",
            "uptime_secs": 1, "trees": 1, "live_agents": 0, "connected_users": 1, "home_files": home_files
        }))
        .unwrap();
        let entry = HostEntry {
            id: host.into(),
            label: "build-box".into(),
            address: "local".into(),
            ssh_key_op_ref: None,
            ssh_auth: crate::config::SshAuth::Auto,
            socket_path: Some(sock.to_string_lossy().into_owned()),
            admin_address: None,
            setup_mode: None,
            ssh_keys: false,
            agents_sudo: Default::default(),
            agents_sudo_kept: false,
            containers_declined: false,
        };
        ask_with_guard(window, FILES_WINDOW_HANG_GUARD, move |app, cx| {
            app.config.hosts = vec![entry];
            app.config.active_host_id = Some(host.into());
            app.status = Some(status);
            app.connected_host_id = Some(host.into());
            crate::file_manager::connected(host, conn.clone());
            app.conn = Some(conn);
            app.file_managers_reached(host, &app.host_home(), cx);
            cx.invalidate();
        });
    }

    /// Whether something `window` shows comes to be named `name`, in time (where it doesn't,
    /// what it shows is printed, for the failure to say).
    fn comes_named(window: &WindowHandle<ArmadaApp>, name: &str) -> bool {
        comes(window, name, |said| said == name)
    }

    /// Whether item `name` comes to be listed in the file manager shown (its row says its
    /// name, then its other columns), in time.
    fn comes_listed(window: &WindowHandle<ArmadaApp>, name: &str) -> bool {
        let row = format!("{name}  ");
        comes(window, name, |said| said == name || said.starts_with(&row))
    }

    fn comes(window: &WindowHandle<ArmadaApp>, name: &str, is: impl Fn(&str) -> bool) -> bool {
        let until = std::time::Instant::now() + WAIT;
        while std::time::Instant::now() < until {
            ask(window, |_, cx| cx.invalidate());
            if olo_kit::lint::nodes(window).iter().any(|n| n.name.as_deref().is_some_and(&is)) {
                return true;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        let shown: Vec<String> = olo_kit::lint::nodes(window).into_iter().filter_map(|n| n.name.map(|name| format!("{}: {name}", n.role))).collect();
        eprintln!("“{name}” never shown; the window shows {shown:?}");
        false
    }

    fn armada_path(host: &str, path: &str) -> std::path::PathBuf {
        olo_kit_base::tracker::RexPath::new(host, path).with_scheme(olo_kit_base::tracker::RemoteScheme::Armada).to_path_buf()
    }

    /// A file manager left in a folder, in another view, an item selected, is the same
    /// after the window is reloaded (an upgrade in place, a reload): its row, its folder,
    /// its view and what was selected; none of it was kept before.
    #[test]
    fn a_file_manager_comes_back_after_a_reload_as_it_was() {
        let _lint = olo_kit::lint::Lint::new();
        let dir = crate::test_dir::TestDir::new("files-reload-test");
        let sock = dir.join("d.sock");
        folders_host(&sock);
        let host = "files-reload-test";
        let window = files_window();
        connect_files(&window, host, sock.clone(), true);
        ask(&window, |app, cx| app.message(Msg::NewFileManager, cx));
        assert!(comes_listed(&window, "README.md"), "the host's home was never shown");
        // (A link out of home: said as one, never as what its own mode makes it, a program.)
        assert!(comes(&window, "System Settings", |said| said.starts_with("System Settings  ") && said.ends_with("Link to /etc")), "a link out wasn't said as one");

        let (src, notes) = (armada_path(host, "~/src"), armada_path(host, "~/src/notes.txt"));
        ask(&window, move |app, cx| {
            let fm = app.shown_file_manager().expect("the new file manager shown");
            fm.view.update(cx, move |v, cx| v.go_to(src, None, cx));
        });
        assert!(comes_listed(&window, "notes.txt"), "~/src was never shown");
        let picked = notes.clone();
        ask(&window, move |app, cx| {
            assert!(app.command("files:view-mini", cx), "the Files menu's command wasn't taken");
            let fm = app.shown_file_manager().expect("the file manager shown");
            fm.view.update(cx, move |v, cx| {
                v.select_paths(&[picked]);
                cx.invalidate();
            });
        });
        // (What it keeps is what it last said: said as it draws.)
        let until = std::time::Instant::now() + WAIT;
        let kept = loop {
            let wanted = notes.clone();
            let kept = ask(&window, move |app, cx| {
                cx.invalidate();
                app.file_managers.first().and_then(crate::file_manager::FileManager::kept).filter(|k| k.folder.selected_paths() == [wanted.clone()])
            });
            match kept {
                Some(_) => break ask(&window, |app, cx| app.save_state(cx)).expect("the window's state"),
                None if std::time::Instant::now() < until => std::thread::sleep(Duration::from_millis(20)),
                None => panic!("the file manager never said where it was"),
            }
        };
        window.close();

        let config = ClientConfig { hosts: Vec::new(), active_host_id: None, ..Default::default() };
        let restored: SavedWindowState = serde_json::from_str(&kept).unwrap();
        let window = olo_kit::open_window(WindowOptions::new("Olo Agent Armada", 1060.0, 680.0), move |cx| ArmadaApp::with_config(Some(restored), config, cx));
        connect_files(&window, host, sock, true);
        assert!(comes_named(&window, "File manager: src, ~/src"), "its row didn't come back where it was");
        assert!(comes_listed(&window, "notes.txt"), "its folder wasn't listed again");
        let (view, selected) = ask(&window, |app, cx| {
            let fm = app.shown_file_manager().expect("the file manager shown again");
            let v = fm.view.read(cx);
            (v.view, v.selected_paths())
        });
        assert_eq!(view, olo_folder_view::ViewMode::MiniIcons, "its view wasn't kept");
        assert_eq!(selected, [notes], "what was selected wasn't kept");
        window.close();
    }

    /// New ▾ at the side list's foot makes what the menu bar makes: the menu it opens is the
    /// bar's New File Manager, New Terminal, New Terminal in Folder… and Launch Lead Agent…,
    /// in the bar's order, each with the words, keys and command the bar gives it, and can be
    /// chosen where the bar's can: New dimmed with no host, opening nothing; with one, New
    /// File Manager alone till a project is shown (nothing else starts outside one), then all
    /// four. What is chosen there is done (New File Manager: one opens, shown), and the list's
    /// own menu, past its rows, is the same. New is whole beside the page at the list's
    /// narrowest and with the list alone in the window, in English, German and Russian (its
    /// word the longest there, "Создать"). (It was three icons with no words, Ben,
    /// 2026-12-10: "we need some other kind of widget here for this that's actually
    /// intuitive".)
    #[test]
    fn new_makes_what_the_menu_bar_makes_and_waits_for_a_host() {
        use crate::projects::test_host::alone_in;
        const TEST: &str = "tree_rows::new_makes_what_the_menu_bar_makes_and_waits_for_a_host";
        // (Run again alone in German and in Russian, each in a process of its own, the
        // language being the whole process's: there, New's room alone.)
        let again = alone_in("de", TEST) | alone_in("ru", TEST);
        let _lint = olo_kit::lint::Lint::new();
        let dir = crate::test_dir::TestDir::new("files-new-test");
        let sock = dir.join("d.sock");
        folders_host(&sock);
        let window = files_window();
        // (New as drawn, by its name in the language shown, as an agent reads it.)
        let new = |window: &WindowHandle<ArmadaApp>| {
            ask(window, |_, cx| cx.invalidate());
            let nodes = olo_kit::lint::nodes(window);
            nodes
                .iter()
                .find(|n| n.role == "Button" && n.name.as_deref() == Some(olo_kit::words::tr("New")))
                .cloned()
                .unwrap_or_else(|| panic!("no button New: {:?}", nodes.iter().filter_map(|n| n.name.clone()).collect::<Vec<_>>()))
        };

        // Whole, at the list's inset, the list beside the page at its narrowest (the window
        // that page's least and the list's) and alone in the window at its least.
        for (width, alone) in [(SIDEBAR_MIN + REST_MIN, false), (MIN_WIDTH, true)] {
            ask(&window, move |app, cx| {
                if alone {
                    app.side_pane.show_pane();
                }
                cx.resize_window(olo_kit::size(px(width), px(680.0)));
                cx.invalidate();
            });
            let until = std::time::Instant::now() + WAIT;
            let (room, button) = loop {
                if !ask(&window, |_, cx| cx.resize_pending()) {
                    let room = ask(&window, move |app, _| match app.side_pane.panes(width, REST_MIN) {
                        olo_kit::widgets::Panes::Both(shown) => Some(shown),
                        olo_kit::widgets::Panes::Pane => Some(width),
                        olo_kit::widgets::Panes::Rest => None,
                    });
                    let button = new(&window);
                    if let Some(room) = room
                        && button == new(&window)
                    {
                        break (room, button);
                    }
                }
                assert!(std::time::Instant::now() < until, "the window never came to be {width} wide with the list shown");
            };
            assert_eq!(room, if alone { MIN_WIDTH } else { SIDEBAR_MIN }, "not the list's narrowest");
            assert!(
                button.x >= m::SPACING - 0.5 && (button.x + button.width - (room - m::SPACING)).abs() < 0.5,
                "New isn't whole within the list's insets, {room} wide: {:.1} to {:.1}",
                button.x,
                button.x + button.width
            );
        }
        if again {
            window.close();
            return;
        }
        ask(&window, |app, cx| {
            app.side_pane.show_rest();
            cx.resize_window(olo_kit::size(px(1060.0), px(680.0)));
        });
        let until = std::time::Instant::now() + WAIT;
        while ask(&window, |_, cx| cx.resize_pending() || f32::from(cx.viewport_size().width) != 1060.0) {
            assert!(std::time::Instant::now() < until, "the window never came back to 1060 wide");
        }

        // (The bar's own items for what New makes, in the bar's order, with the keys it shows
        // (as a terminal's: `MenuBar::said`); and what a menu offers of them. Each as it's
        // said, its command, keys, and whether it can be chosen.)
        type Said = Vec<(String, String, Option<String>, bool)>;
        let said = |menu: &Menu| -> Said {
            fn walk(items: &[olo_kit::menu::MenuItem], out: &mut Said) {
                for item in items {
                    match item {
                        olo_kit::menu::MenuItem::Action(a) if ["files.new", "terminal.new", "terminal.new_in", "lead.launch"].contains(&a.command.as_str()) => {
                            out.push((a.label.to_string(), a.command.to_string(), a.keys.as_ref().map(ToString::to_string), a.enabled))
                        }
                        olo_kit::menu::MenuItem::Submenu(m) => walk(&m.items, out),
                        _ => {}
                    }
                }
            }
            let mut out = Vec::new();
            walk(&menu.items, &mut out);
            out
        };
        let bar = move |window: &WindowHandle<ArmadaApp>| -> Said {
            let mut bar = ask(window, |app, cx| app.menus(cx));
            olo_kit::menu::resolve(&mut bar, true);
            bar.iter().flat_map(&said).collect()
        };
        let shown = |window: &WindowHandle<ArmadaApp>| ask(window, |_, cx| olo_kit::menu::shown(cx)).map(|m| said(&m));
        let click = |window: &WindowHandle<ArmadaApp>, at: olo_kit::Point<Pixels>, button: MouseButton| {
            ask(window, move |_, cx| cx.headless_move(at, None, Default::default())).recv_timeout(WAIT).expect("the display thread takes the move");
            ask(window, move |_, cx| cx.headless_button(at, button, true)).recv_timeout(WAIT).expect("the display thread takes the press");
            ask(window, move |_, cx| cx.headless_button(at, button, false)).recv_timeout(WAIT).expect("the display thread takes the release");
            ask(window, |_, _| ());
        };
        let middle = |n: &olo_kit_base::commands::UiNode| point(px(n.x + n.width / 2.0), px(n.y + n.height / 2.0));

        let button = new(&window);
        assert!(!button.enabled, "New can be used with no host");
        click(&window, middle(&button), MouseButton::Left);
        assert_eq!(shown(&window), None, "New opened a menu with no host");

        connect_files(&window, "files-new-test", sock, true);
        let button = new(&window);
        assert!(button.enabled, "New is dimmed with a host");
        click(&window, middle(&button), MouseButton::Left);
        let offered = shown(&window).expect("New opened no menu");
        assert_eq!(offered, bar(&window), "New's menu isn't the menu bar's");
        assert_eq!(
            offered.iter().map(|(_, command, _, on)| (command.as_str(), *on)).collect::<Vec<_>>(),
            [("files.new", true), ("terminal.new", false), ("terminal.new_in", false), ("lead.launch", false)]
        );
        assert!(!ask(&window, |_, cx| olo_kit::menu::choose_shown(cx, "terminal.new")), "a terminal can be opened with no project");
        assert!(ask(&window, |_, cx| olo_kit::menu::choose_shown(cx, "files.new")), "New File Manager can't be chosen");
        assert!(comes_listed(&window, "README.md"), "New File Manager chosen in New's menu showed no file manager");
        assert!(comes_named(&window, "File manager: Home, ~"), "no row for the file manager");
        assert_eq!(shown(&window), None, "New's menu stayed open once chosen from");

        // A project shown: all four, and the same past the list's rows (a right click on the
        // well's empty part below the last file manager).
        ask(&window, |app, cx| {
            app.trees = vec![crate::projects::test_host::project("t", "Site", 0)];
            app.active_tree = Some("t".into());
            cx.invalidate();
        });
        let blank = ask(&window, |app, _| {
            let rows = app.agent_list.rows_bounds();
            point(rows.center().x, rows.bottom() - px(m::TIGHT))
        });
        click(&window, blank, MouseButton::Right);
        let offered = shown(&window).expect("no menu past the list's rows");
        assert_eq!(offered, bar(&window), "the list's own menu isn't the menu bar's");
        assert!(offered.iter().all(|(.., on)| *on), "something can't be made with a host and a project: {offered:?}");
        window.close();
    }

    #[test]
    fn opening_home_reveals_its_row_once_even_with_stopped_agents() {
        let _lint = olo_kit::lint::Lint::new();
        let window = files_window();
        connect_files(&window, "home-row", crate::test_dir::nowhere(), false);
        ask(&window, |app, cx| {
            app.trees = vec![crate::projects::test_host::project("t", "Site", 12)];
            app.active_tree = Some("t".into());
            app.agents = (0..12).map(|i| agent(&format!("agent-{i}"), AgentState::Stopped)).collect();
            app.message(Msg::SidebarShowStopped(true), cx);
        });
        let shown = || {
            let rows = ask(&window, |app, _| app.agent_list.rows_bounds());
            olo_kit::lint::nodes(&window).iter().any(|n| {
                n.role == "Row"
                    && n.selected == Some(true)
                    && n.name.as_deref().is_some_and(|name| name.contains("Home"))
                    && !n.offscreen
                    && px(n.y) >= rows.top()
                    && px(n.y + n.height) <= rows.bottom()
                    && n.height == 40.
            })
        };
        ask(&window, |app, cx| app.message(Msg::NewFileManager, cx));
        assert!(shown(), "new file manager below the list");
        ask(&window, |app, cx| {
            app.agent_list.scroll().set_offset(cx, point(px(0.), px(0.)));
            app.agents[0].status_note = Some("Finished".into());
            cx.invalidate();
        });
        assert!(!shown(), "a status change took the list back to Home");
        ask(&window, |app, cx| app.message(Msg::SidebarShowStopped(false), cx));
        assert!(shown());
        ask(&window, |app, cx| app.message(Msg::SidebarShowStopped(true), cx));
        assert!(shown(), "Show Stopped hid the selected file manager");
        window.close();
    }

    /// The host's connection ends (its daemon restarted, the network gone) while a file
    /// manager shows its home: the app connects again, and the file manager keeps what it
    /// shows and says its host is connecting, never "connected" over a stream that is gone.
    #[test]
    fn a_file_manager_says_its_host_is_connecting_again() {
        let _lint = olo_kit::lint::Lint::new();
        let dir = crate::test_dir::TestDir::new("files-again-test");
        let sock = dir.join("d.sock");
        folders_host(&sock);
        let window = files_window();
        connect_files(&window, "files-again-test", sock, true);
        ask(&window, |app, cx| app.message(Msg::NewFileManager, cx));
        assert!(comes_listed(&window, "README.md"), "the host's home was never shown");
        let state = ask(&window, |app, cx| {
            let which = Arc::downgrade(app.conn.as_ref().expect("connected"));
            app.message(Msg::PushEnded(which), cx);
            app.shown_file_manager().expect("the file manager shown").view.read(cx).remote_state.clone()
        });
        assert_eq!(state, Some(olo_folder_view::remote::HostState::Reconnecting), "its host wasn't said to be connecting");
        assert!(comes_listed(&window, "README.md"), "what it showed went while connecting again");
        window.close();
    }

    /// A file made in a folder just after its host read it for the listing is shown: the
    /// folder is followed on the host before it is listed. (Followed only once its view
    /// said it showed the folder, the file was never shown, 2026-12-09.)
    #[test]
    fn a_file_made_as_its_folder_is_listed_is_shown() {
        let _lint = olo_kit::lint::Lint::new();
        let dir = crate::test_dir::TestDir::new("files-made-test");
        let sock = dir.join("d.sock");
        folders_host_making(&sock, Some("src"));
        let host = "files-made-test";
        let window = files_window();
        connect_files(&window, host, sock, true);
        ask(&window, |app, cx| app.message(Msg::NewFileManager, cx));
        assert!(comes_listed(&window, "README.md"), "the host's home was never shown");
        let src = armada_path(host, "~/src");
        ask(&window, move |app, cx| {
            let fm = app.shown_file_manager().expect("the new file manager shown");
            fm.view.update(cx, move |v, cx| v.go_to(src, None, cx));
        });
        assert!(comes_listed(&window, "notes.txt"), "~/src was never shown");
        assert!(comes_listed(&window, "new.txt"), "a file made as its folder was listed was never shown");
        window.close();
    }

    /// A host's folders stream as its daemon serves one, over a made-up home (`/home/sam`)
    /// of `items` (paths from home; a name with a dot a file, any other a folder): what it
    /// is asked to look at, as the stream names it, to `looked`.
    fn paths_host(sock: &std::path::Path, items: &'static [&'static str]) -> std::sync::mpsc::Receiver<String> {
        use olo_armada_proto::folders::{FolderAsk as Ask, FolderItem, FolderSaid as Said, ItemKind};
        use std::io::{BufRead, Write};
        let listener = std::os::unix::net::UnixListener::bind(sock).unwrap();
        let (looked, asked) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let looked = looked.clone();
                std::thread::spawn(move || {
                    let mut out = stream.try_clone().unwrap();
                    let mut lines = std::io::BufReader::new(stream).lines();
                    if !lines.next().and_then(Result::ok).is_some_and(|l| l.starts_with("FOLDERS ")) {
                        return;
                    }
                    let mut say = |said: Said| out.write_all(format!("{}\n", serde_json::to_string(&said).unwrap()).as_bytes()).is_ok();
                    if !say(Said::Hello { home: "/home/sam".into(), host: "build-box".into() }) {
                        return;
                    }
                    let item = |path: &str| {
                        let name = path.rsplit('/').next().unwrap_or(path);
                        let kind = if name.contains('.') { ItemKind::File } else { ItemKind::Folder };
                        FolderItem { name: name.into(), kind, size: 12, modified_ms: Some(1_765_000_000_000), mode: if kind == ItemKind::Folder { 0o40755 } else { 0o100644 }, ..FolderItem::default() }
                    };
                    for line in lines.map_while(Result::ok) {
                        let Ok(ask) = serde_json::from_str::<Ask>(&line) else { continue };
                        let said = match ask {
                            Ask::List { id, dir, .. } => {
                                let within = |p: &&str| p.rsplit_once('/').map_or("", |(parent, _)| parent) == dir;
                                let items: Vec<FolderItem> = items.iter().copied().filter(within).map(&item).collect();
                                let count = items.len() as u64;
                                vec![Said::Items { id, items }, Said::Listed { id, dir, free_bytes: Some(1 << 30), count }]
                            }
                            Ask::Stat { id, path } => {
                                let _ = looked.send(path.clone());
                                let item = items.contains(&path.as_str()).then(|| item(&path));
                                vec![Said::Info { id, item, path }]
                            }
                            _ => Vec::new(),
                        };
                        for said in said {
                            if !say(said) {
                                return;
                            }
                        }
                    }
                });
            }
        });
        asked
    }

    /// Request 89: a path an agent's terminal names (a compiler's `src/main.rs:12:5`), read
    /// against the agent's folder and asked of its host as a person's file manager asks,
    /// is shown by a Super+click in a file manager at its folder, the file selected; a
    /// second path in that folder is shown in that same file manager, not a new one; and
    /// on a host whose daemon is older than file managers the click says so.
    #[test]
    fn a_path_an_agent_names_is_shown_in_a_file_manager() {
        let _lint = olo_kit::lint::Lint::new();
        let dir = crate::test_dir::TestDir::new("path-click-test");
        let sock = dir.join("d.sock");
        let looked = paths_host(&sock, &["proj", "proj/src", "proj/src/main.rs", "proj/src/lib.rs"]);
        let host = "path-click-test";
        let window = files_window();
        connect_files(&window, host, sock, true);
        ask(&window, |app, cx| {
            app.active_tree = Some("t".into());
            let mut a = agent("a", AgentState::Working);
            a.cwd = "/home/sam/proj".into();
            app.agents = vec![a];
            app.choose_agent("a".into());
            app.terminal.update(cx, |t, cx| t.load_content(b"error[E0425]: cannot find value `x`\r\n --> src/main.rs:12:5\r\n --> src/lib.rs:3:1\r\n --> src/gone.rs:1:1\r\n", cx));
            cx.invalidate();
        });
        ask(&window, |_, _| ());
        ask(&window, |app, cx| app.terminal.update(cx, |t, cx| t.press_cell(8, 1, true, cx)));
        assert_eq!(looked.recv_timeout(WAIT).as_deref(), Ok("proj/src/main.rs"), "the path wasn't asked of the host from the agent's folder");
        assert!(comes_listed(&window, "lib.rs"), "no file manager showed the path's folder");
        // (The file managers, the shown one's folder and selection, and whether its list has
        // the keyboard: the arrows go on from the file.)
        let selected = |wanted: &'static str| {
            let wanted = armada_path(host, wanted);
            let until = std::time::Instant::now() + WAIT;
            loop {
                let (count, shown, keyboard) = ask(&window, |app, cx| {
                    cx.invalidate();
                    let fm = app.shown_file_manager();
                    (app.file_managers.len(), fm.and_then(crate::file_manager::FileManager::kept).map(|k| (k.folder.path.clone(), k.folder.selected_paths())), fm.is_some_and(|f| f.view.read(cx).has_keyboard(cx)))
                });
                if (keyboard && shown.as_ref().is_some_and(|(_, selected)| *selected == [wanted.clone()])) || std::time::Instant::now() >= until {
                    return (count, shown, keyboard);
                }
                std::thread::sleep(Duration::from_millis(20));
            }
        };
        let (src, main_rs, lib_rs) = (armada_path(host, "~/proj/src"), armada_path(host, "~/proj/src/main.rs"), armada_path(host, "~/proj/src/lib.rs"));
        assert_eq!(selected("~/proj/src/main.rs"), (1, Some((src.clone(), vec![main_rs])), true), "the file manager wasn't at the file's folder, the file selected, its list with the keyboard");

        ask(&window, |app, cx| {
            app.choose_agent("a".into());
            app.terminal.update(cx, |t, cx| t.press_cell(8, 2, true, cx));
        });
        assert_eq!(looked.recv_timeout(WAIT).as_deref(), Ok("proj/src/lib.rs"));
        assert_eq!(selected("~/proj/src/lib.rs"), (1, Some((src, vec![lib_rs])), true), "a second path in that folder wasn't shown in the file manager already there");

        // (A host whose daemon is older: asked nothing, and said where it's clicked.)
        ask(&window, |app, cx| {
            app.status.as_mut().unwrap().home_files = false;
            app.choose_agent("a".into());
            app.terminal.update(cx, |t, cx| t.press_cell(8, 3, true, cx));
        });
        assert!(comes(&window, "older", |said| said.contains("This host’s Olo Agent Armada is older: update it to see its files.")), "an older host wasn't said");
        assert!(looked.try_recv().is_err(), "an older host was asked");
        window.close();
    }

    /// A host whose daemon is older than file managers: the file manager says so in its
    /// place, and how to mend it; New File Manager is still there to use.
    #[test]
    fn an_older_daemon_says_so_where_its_files_would_be() {
        let _lint = olo_kit::lint::Lint::new();
        let dir = crate::test_dir::TestDir::new("files-older-test");
        let sock = dir.join("d.sock");
        folders_host(&sock);
        let window = files_window();
        connect_files(&window, "files-older-test", sock, false);
        ask(&window, |app, cx| app.message(Msg::NewFileManager, cx));
        assert!(comes_named(&window, "This host’s Olo Agent Armada is older"), "the older daemon wasn't said");
        assert!(comes_named(&window, "Update…"), "no way to update it");
        ask(&window, |_, _| ());
        let nodes = olo_kit::lint::nodes(&window);
        assert!(nodes.iter().any(|n| n.role == "Button" && n.enabled && n.name.as_deref() == Some("New")), "New went with the older daemon");
        let offered = ask(&window, |app, cx| side_new_menu(&app.menus(cx)));
        assert!(offered.find_action("files.new").is_some_and(|a| a.enabled), "New File Manager went from New's menu with the older daemon");
        window.close();
    }

    #[test]
    fn an_older_daemon_can_browse_but_refuses_file_manager_upload_input() {
        let _lint = olo_kit::lint::Lint::new();
        let window = files_window();
        connect_files(&window, "upload-older", crate::test_dir::nowhere(), true);
        ask_with_guard(&window, FILES_WINDOW_HANG_GUARD, |app, cx| {
            app.message(Msg::NewFileManager, cx);
            let id = app.shown_file_manager().unwrap().id;
            let _pane = app.build_file_manager_pane(id, cx, 640.0, 480.0);
            let menus = app.menus(cx);
            let files = menus.iter().find(|menu| menu.find_action("files.upload").is_some()).expect("Files has Upload");
            assert!(!files.find_action("files.upload").unwrap().enabled);
            assert!(!app.takes_drops());
            assert!(files.items.iter().any(|item| matches!(item, olo_kit::menu::MenuItem::Action(row)
                if row.informational && row.english.contains("Update it to upload files"))));
            let fm = app.shown_file_manager().unwrap();
            assert!(!fm.view.read(cx).takes_drops());
            let here = fm.view.read(cx).current_dir();
            app.upload_incoming(id, here.clone(), here.clone(), olo_folder_view::IncomingFiles::Named { name: "test.txt".into(), data: vec![1] }, cx);
            assert!(app.home_uploads.is_empty(), "the direct upload entry point started work");
            let offer = olo_kit::DropOffer { types: vec!["text/uri-list".into()], copy: true, move_: true, ask: false, from_us: false, paths: Vec::new() };
            let at = point(px(2.0), px(1.0));
            assert!(app.drop_over(Some(&offer), at, cx).is_none());
            app.status.as_mut().unwrap().home_upload = true;
            let _pane = app.build_file_manager_pane(id, cx, 640.0, 480.0);
            let drop = app.drop_over(Some(&offer), at, cx).expect("the window passes file offers to the File Manager");
            assert_eq!(drop.action, olo_kit::DragAction::Copy);
            assert_eq!(drop.target, format!("folder:{}", here.display()));
        });
        window.close();
    }

    /// Agent `a` of tree `t` in front, then a file manager of the host's home shown in its
    /// place, in a window connected to a host of folders at `sock`.
    fn agent_then_files(host: &'static str, sock: std::path::PathBuf, then: impl FnOnce(&mut ArmadaApp, &mut Cx<ArmadaApp>) + Send + 'static) -> WindowHandle<ArmadaApp> {
        folders_host(&sock);
        let window = files_window();
        connect_files(&window, host, sock, true);
        ask(&window, move |app, cx| {
            app.active_tree = Some("t".into());
            app.agents = vec![agent("a", AgentState::Working)];
            app.choose_agent("a".into());
            app.sync_terminal_for_selected(cx);
            then(app, cx);
            app.message(Msg::NewFileManager, cx);
        });
        assert!(comes_listed(&window, "README.md"), "no file manager shown");
        window
    }

    /// While a file manager is shown, the person is on no agent for others to see: the
    /// Agent tab, no agent, no typing and nothing unlocked, though the agent they were on
    /// was unlocked and typed in. (Others saw this person's mark on the agent last chosen,
    /// typing, while they looked at files.)
    #[test]
    fn a_file_manager_shown_is_no_agents_place_to_others() {
        use olo_armada_proto::presence::{Place, PlaceTab, TypingInto};
        let _lint = olo_kit::lint::Lint::new();
        let dir = crate::test_dir::TestDir::new("files-place-test");
        let (out, heard) = crate::transport::PresenceOut::heard();
        let said = std::sync::Arc::new(std::sync::Mutex::new(None));
        let before = said.clone();
        let window = agent_then_files("files-place-test", dir.join("d.sock"), move |app, cx| {
            app.presence_out = Some(out);
            let a = app.current_agent().expect("a, chosen");
            let Lock::Locked(say) = app.terminal_lock(&a) else { panic!("an agent's terminal is locked") };
            app.terminal.update(cx, |t, cx| t.set_lock(Lock::Unlocked(say), cx));
            app.typed(TypingInto::Terminal, cx);
            app.say_where(cx);
            *before.lock().unwrap() = Some(app.place_now(cx));
        });
        let on = |agent: Option<&str>, typing: Option<TypingInto>, unlocked: bool| Place { tree_id: Some("t".into()), tab: Some(PlaceTab::Agent), agent: agent.map(str::to_owned), typing, unlocked };
        assert_eq!(said.lock().unwrap().clone(), Some(on(Some("a"), Some(TypingInto::Terminal), true)), "the agent wasn't in front, typed in, unlocked");
        ask(&window, |_, _| ());
        let last = heard.try_iter().last().map(|line| match line {
            olo_armada_proto::presence::PresenceSays::Place { place } => place,
            _ => panic!("expected the public place"),
        });
        assert_eq!(last, Some(on(None, None, false)), "a file manager shown was said to be on its agent");
        window.close();
    }

    /// A notification about the agent a file manager covers is said: the person isn't
    /// looking at it. Its terminal in front again, one about it is its own banner's.
    #[test]
    fn the_agent_behind_a_file_manager_is_told_of() {
        let _lint = olo_kit::lint::Lint::new();
        let dir = crate::test_dir::TestDir::new("files-notice-test");
        let window = agent_then_files("files-notice-test", dir.join("d.sock"), |_, _| ());
        let notice = || olo_armada_proto::QueuedNotification { id: 0, ts: 0, tree_id: "t".into(), handle: Some("a".into()), title: "a needs attention".into(), body: "it exited (code 1)".into(), urgent: true };
        let toast = || ask(&window, |app, _| app.toast.clone().map(|(text, _)| text));
        let n = notice();
        ask(&window, move |app, cx| app.message(Msg::Push(Box::new(ServerPush::Notification(n))), cx));
        assert_eq!(toast().as_deref(), Some("a needs attention: it exited (code 1)"), "passed over as in front behind a file manager");
        let n = notice();
        ask(&window, move |app, cx| {
            app.toast = None;
            app.notices = None;
            app.choose_agent("a".into());
            app.sync_terminal_for_selected(cx);
            app.message(Msg::Push(Box::new(ServerPush::Notification(n))), cx);
        });
        assert_eq!(toast(), None, "the agent in front was said again");
        window.close();
    }

    /// What shows an agent shows it where a file manager was: a terminal opened (⌘T) while
    /// one is shown is in front, and the file manager's row is kept. (It was chosen behind
    /// the file manager, which stayed in front.)
    #[test]
    fn a_terminal_opened_is_shown_in_a_file_managers_place() {
        let _lint = olo_kit::lint::Lint::new();
        let dir = crate::test_dir::TestDir::new("files-terminal-test");
        let window = agent_then_files("files-terminal-test", dir.join("d.sock"), |_, _| ());
        let (front, files, managers) = ask(&window, |app, cx| {
            let from = Arc::downgrade(app.conn.as_ref().expect("connected"));
            let mut term = agent("term-1", AgentState::Working);
            term.role = Some(TERMINAL_ROLE.into());
            app.message(Msg::TerminalOpened(from, Ok(Box::new(term))), cx);
            (app.agent_in_front().map(str::to_owned), app.shown_file_manager().is_some(), app.file_managers.len())
        });
        assert_eq!((front.as_deref(), files), (Some("term-1"), false), "the terminal opened isn't in front");
        assert_eq!(managers, 1, "the file manager went");
        window.close();
    }

    /// Nothing is dragged out of a file manager (its paths are `armada://…`, which a
    /// terminal, the message bar, Tracker or the desktop doesn't know): a press on a row that
    /// moves draws a band, as it does past the rows, and selects what it crosses.
    #[test]
    fn nothing_is_dragged_out_of_a_file_manager() {
        let _lint = olo_kit::lint::Lint::new();
        let dir = crate::test_dir::TestDir::new("files-drag-test");
        let sock = dir.join("d.sock");
        folders_host(&sock);
        let window = files_window();
        connect_files(&window, "files-drag-test", sock, true);
        ask(&window, |app, cx| app.message(Msg::NewFileManager, cx));
        assert!(comes_listed(&window, "README.md"), "the host's home was never shown");
        ask(&window, |_, _| ());
        let nodes = olo_kit::lint::nodes(&window);
        let row = |name: &str| nodes.iter().find(|n| n.name.as_deref().is_some_and(|n| n.starts_with(&format!("{name}  ")))).cloned().unwrap_or_else(|| panic!("no row {name}"));
        let (from, to) = (row("src"), row("README.md"));
        let (from, to) = (point(px(from.x + 30.0), px(from.y + from.height / 2.0)), point(px(to.x + 30.0), px(to.y + to.height / 2.0)));
        let id = ask(&window, |app, _| app.shown_file_manager().expect("shown").id);
        ask(&window, move |_, cx| cx.headless_move(from, None, Default::default())).recv_timeout(WAIT).expect("the display thread takes the move");
        ask(&window, move |_, cx| cx.headless_button(from, MouseButton::Left, true)).recv_timeout(WAIT).expect("the display thread takes the press");
        ask(&window, move |_, cx| cx.headless_move(to, Some(MouseButton::Left), Default::default())).recv_timeout(WAIT).expect("the display thread takes the move");
        let dragging = ask(&window, move |_, _| olo_folder_view::items::from_view(id));
        ask(&window, move |_, cx| cx.headless_button(to, MouseButton::Left, false)).recv_timeout(WAIT).expect("the display thread takes the release");
        let selected = ask(&window, |app, cx| app.shown_file_manager().expect("shown").view.read(cx).selected_paths().len());
        assert!(!dragging, "a drag began out of a file manager");
        assert_eq!(selected, 2, "a press that moved drew no band");
        window.close();
    }

    /// A file manager's keys (⌘1 to ⌘4, ⌘O, ⌘↑, ⌘[ and ⌘], ⇧⌘G, and their forms on Windows' and
    /// BeOS' keys) are its menus' only while it is shown: with an agent's terminal in front
    /// the bar holds nothing on them, so the terminal sends them on to its program as
    /// before (it keeps a command-key chord back only for an item of the bar). One key of
    /// each set: Icon View's, ⌘1, Ctrl+Shift+1 and Alt+1.
    #[test]
    fn a_file_managers_keys_are_a_terminals_program_while_it_is_in_front() {
        use olo_protocol::shortcuts::{Chord, KeyboardProfile, Platform};
        let _lint = olo_kit::lint::Lint::new();
        let dir = crate::test_dir::TestDir::new("files-keys-test");
        let window = agent_then_files("files-keys-test", dir.join("d.sock"), |_, _| ());
        // (The bar's commands on `key` with the keys of `platform`, as the app's own entries
        // give each its keys.)
        let bound = |platform: Platform, key: &'static str| {
            let profile = KeyboardProfile::builtin(platform);
            let key: Chord = key.parse().unwrap();
            ask(&window, move |app, cx| {
                fn commands(items: &[olo_kit::menu::MenuItem], out: &mut Vec<String>) {
                    for item in items {
                        match item {
                            olo_kit::menu::MenuItem::Action(a) => out.push(a.command.to_string()),
                            olo_kit::menu::MenuItem::Submenu(m) => commands(&m.items, out),
                            olo_kit::menu::MenuItem::Separator => {}
                        }
                    }
                }
                let mut all = Vec::new();
                for menu in app.menus(cx) {
                    commands(&menu.items, &mut all);
                }
                all.retain(|command| {
                    let keys = olo_protocol::app_keys::app_key(APP_ID, command).and_then(|e| olo_protocol::shortcuts::entry(e.id)).map(|e| e.keys(&profile)).unwrap_or_default();
                    keys.iter().any(|k| k.single() == Some(key))
                });
                all
            })
        };
        for (platform, key) in [(Platform::Mac, "Cmd+1"), (Platform::Windows, "Ctrl+Shift+1"), (Platform::Beos, "Alt+1")] {
            assert_eq!(bound(platform, key), ["files:view-icons"], "{key} isn't Icon View's with a file manager in front");
        }
        ask(&window, |app, cx| {
            app.choose_agent("a".into());
            app.sync_terminal_for_selected(cx);
            cx.invalidate();
        });
        for (platform, key) in [(Platform::Mac, "Cmd+1"), (Platform::Windows, "Ctrl+Shift+1"), (Platform::Beos, "Alt+1")] {
            assert_eq!(bound(platform, key), Vec::<String>::new(), "{key} is the bar's with a terminal in front");
        }
        window.close();
    }
}

/// The window's projects (ARMADA-HOST-12): every agent and terminal is in one, made first.
#[cfg(test)]
mod projects_shown {
    use super::*;
    use crate::projects::test_host::{WAIT, ask, comes_to_show, drained, project, serve, shows, status};
    use olo_kit::WindowHandle;
    use std::sync::Mutex;

    fn local_host(id: &str, sock: &std::path::Path) -> HostEntry {
        HostEntry {
            id: id.into(),
            label: id.into(),
            address: "local".into(),
            ssh_key_op_ref: None,
            ssh_auth: crate::config::SshAuth::Auto,
            socket_path: Some(sock.to_string_lossy().into_owned()),
            admin_address: None,
            setup_mode: None,
            ssh_keys: false,
            agents_sudo: Default::default(),
            agents_sudo_kept: false,
            containers_declined: false,
        }
    }

    /// A host whose projects are `trees` (as the test changes them) and whose daemon makes
    /// projects or is from before; the person's profile there kept as the app saves it.
    fn host(sock: &std::path::Path, trees: Arc<Mutex<Vec<TreeSummary>>>, projects: bool, profile: Option<String>) -> std::sync::mpsc::Receiver<Request> {
        host_of(sock, trees, Vec::new(), projects, profile)
    }

    /// [`host`], its projects holding `agents`.
    fn host_of(sock: &std::path::Path, trees: Arc<Mutex<Vec<TreeSummary>>>, agents: Vec<AgentView>, projects: bool, profile: Option<String>) -> std::sync::mpsc::Receiver<Request> {
        let kept = Arc::new(Mutex::new(UserProfile { handle: "zoe".into(), active_tree: profile, ..Default::default() }));
        serve(sock, move |request| {
            let listed = trees.lock().unwrap().clone();
            Ok(match request {
                Request::ProfileGet { .. } => ResponseData::Profile(kept.lock().unwrap().clone()),
                Request::Hello { .. } => ResponseData::Hello { status: status(projects), profile: kept.lock().unwrap().clone(), trees: listed, presence: Vec::new(), queued_notifications: Vec::new() },
                Request::DaemonStatus => ResponseData::DaemonStatus(status(projects)),
                Request::TreeList => ResponseData::Trees(listed),
                Request::AgentList { tree_id, .. } => ResponseData::Agents(agents.iter().filter(|a| tree_id.as_ref().is_none_or(|t| *t == a.tree_id)).cloned().collect()),
                Request::ProfileSave { profile } => {
                    *kept.lock().unwrap() = profile.clone();
                    ResponseData::Ok
                }
                Request::AgentUpsert { manifest, .. } => ResponseData::Agent(
                    serde_json::from_value(serde_json::json!({ "agent_id": manifest.handle, "handle": manifest.handle, "tree_id": manifest.tree_id, "cli": manifest.cli, "cwd": manifest.cwd, "state": AgentState::Starting, "updated_at": 0 }))
                        .unwrap(),
                ),
                _ => ResponseData::Ok,
            })
        })
    }

    fn window_on(hosts: Vec<HostEntry>, saved: Option<SavedWindowState>) -> WindowHandle<ArmadaApp> {
        let config = ClientConfig { active_host_id: hosts.first().map(|h| h.id.clone()), hosts, ..Default::default() };
        olo_kit::open_window(WindowOptions::new("Olo Agent Armada", 1060.0, 680.0), move |cx| ArmadaApp::with_config(saved, config, cx))
    }

    /// Whether the window comes to show `host`'s project `tree`, connected there, in time.
    fn comes_to(window: &WindowHandle<ArmadaApp>, host: &str, tree: Option<&str>) -> bool {
        let until = std::time::Instant::now() + WAIT;
        let (host, tree) = (host.to_owned(), tree.map(str::to_owned));
        while std::time::Instant::now() < until {
            let (host, tree) = (host.clone(), tree.clone());
            if ask(window, move |app, _| !app.connecting && app.connected_host_id.as_deref() == Some(host.as_str()) && app.active_tree == tree) {
                return true;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        false
    }

    fn opened(asked: &std::sync::mpsc::Receiver<Request>) -> Vec<(String, String)> {
        drained(asked)
            .into_iter()
            .filter_map(|r| match r {
                Request::AgentUpsert { manifest, .. } => Some((manifest.tree_id, manifest.cwd)),
                Request::FsList { path, .. } => Some(("listed".into(), path.unwrap_or_default())),
                _ => None,
            })
            .collect()
    }

    /// No terminal is opened and no lead launched with no project, the window saying what
    /// to do first (and offering it), on a host whose daemon is from before too, where the
    /// tree an older app made for terminals, empty, is no project; once one is made, a
    /// terminal opens in it, in its folder. (A terminal opened with no tree went into one
    /// the app made, "terminals", on every host.) On a daemon that makes projects, the
    /// "Terminals" it keeps with no agents is a project like any.
    #[test]
    fn no_terminal_or_lead_starts_without_a_project() {
        let _lint = olo_kit::lint::Lint::new();
        let dir = crate::test_dir::TestDir::new("no-project-test");
        let sock = dir.join("d.sock");
        let trees = Arc::new(Mutex::new(vec![project("terminals", "terminals", 0)]));
        let asked = host(&sock, trees.clone(), false, None);
        let window = window_on(vec![local_host("box", &sock)], None);
        assert!(comes_to(&window, "box", None), "the window isn't on the host, with no project");
        assert!(shows(&window, "No Projects Yet") && shows(&window, "New Project…"), "the window doesn't say to make a project first");
        assert!(shows(&window, "No Project"), "the empty tree of terminals is listed as a project");
        for command in ["terminal.new", "lead.launch", "terminal.new_in"] {
            ask(&window, move |app, cx| app.command(command, cx));
            assert!(comes_to_show(&window, "Create a project first: Project ▸ New Project…"), "{command} with no project said nothing");
            ask(&window, |app, _| app.toast = None);
        }
        assert_eq!(opened(&asked), [], "something was opened with no project");

        // A project made (by whoever, wherever): the window shows it, and a terminal opens there.
        *trees.lock().unwrap() = vec![project("site", "Site", 0)];
        ask(&window, |app, cx| app.message(Msg::Push(Box::new(ServerPush::TreesUpdated(vec![project("site", "Site", 0)]))), cx));
        assert!(comes_to(&window, "box", Some("site")));
        assert!(comes_to_show(&window, "Site") && comes_to_show(&window, "Launch Lead Agent…"));
        ask(&window, |app, cx| app.command("terminal.new", cx));
        let until = std::time::Instant::now() + WAIT;
        let mut seen = Vec::new();
        while seen.is_empty() && std::time::Instant::now() < until {
            seen = opened(&asked);
        }
        assert_eq!(seen, [("site".to_owned(), "/home/zoe/src/site".to_owned())]);
        window.close();

        // On a daemon that makes projects: a fork made the lead (Make This Fork the Lead) is
        // the one Launch Lead Agent… shows, as the daemon says who leads (the lead it forked
        // was shown, and with that one pruned, a second was offered).
        let kept_sock = dir.join("kept.sock");
        let site = TreeSummary { owner_role_handle: Some("lead-fork".into()), ..project("site", "Site", 2) };
        let in_site = |handle: &str, parent: Option<&str>| -> AgentView {
            serde_json::from_value(serde_json::json!({ "agent_id": handle, "handle": handle, "tree_id": "site", "cli": CliKind::Claude, "cwd": "/var/tmp", "state": AgentState::Idle, "updated_at": 0, "role": "lead", "parent_handle": parent, "lineage": { "is_fork": parent.is_some() } })).unwrap()
        };
        let _kept = host_of(&kept_sock, Arc::new(Mutex::new(vec![site, project("terminals", "Terminals", 0)])), vec![in_site("lead", None), in_site("lead-fork", Some("lead"))], true, None);
        let window = window_on(vec![local_host("kept", &kept_sock)], None);
        assert!(comes_to(&window, "kept", Some("site")));
        let until = std::time::Instant::now() + WAIT;
        while ask(&window, |app, _| app.agents.len()) < 2 && std::time::Instant::now() < until {
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        ask(&window, |app, cx| {
            app.selected_agent = None;
            app.command("lead.launch", cx);
        });
        assert!(comes_to_show(&window, "“Site” already has a lead, lead-fork: a project has one. For another lead, make another project."), "Launch Lead Agent… didn't show the fork made the lead");
        assert_eq!(ask(&window, |app, _| app.selected_agent.clone()).as_deref(), Some("lead-fork"));

        // And "Terminals" with no agents, listed only where the daemon kept it for what a
        // person keeps there (a Vault item, a pin): shown, and chosen. (It was left out on
        // every host, its Vault items out of the app's reach.)
        ask(&window, |app, cx| app.message(Msg::SelectTree(1), cx));
        assert!(comes_to(&window, "kept", Some("terminals")), "the Terminals its daemon kept can't be chosen");
        assert!(comes_to_show(&window, "Terminals"));
        window.close();
    }

    /// The project shown is the host's own: chosen on one host, never asked of another
    /// (which shows the one its person chose there), and back where it was chosen on
    /// returning, and after the window is saved and restored. (The window's last project
    /// was asked of every host it went to, and shown wherever an id matched.)
    #[test]
    fn the_project_chosen_is_kept_per_host_and_across_a_reload() {
        let _lint = olo_kit::lint::Lint::new();
        let dir = crate::test_dir::TestDir::new("per-host-test");
        let (sock_a, sock_b) = (dir.join("a.sock"), dir.join("b.sock"));
        let _a = host(&sock_a, Arc::new(Mutex::new(vec![project("shared", "Shared", 0), project("x", "X", 0)])), true, None);
        let _b = host(&sock_b, Arc::new(Mutex::new(vec![project("shared", "Shared", 0), project("y", "Y", 0)])), true, Some("y".into()));
        let hosts = vec![local_host("a", &sock_a), local_host("b", &sock_b)];
        let window = window_on(hosts.clone(), None);
        assert!(comes_to(&window, "a", Some("shared")), "a's first project isn't shown");
        ask(&window, |app, cx| app.message(Msg::SelectTree(1), cx));
        assert!(comes_to(&window, "a", Some("x")));
        ask(&window, |app, cx| app.message(Msg::SelectHost(1), cx));
        assert!(comes_to(&window, "b", Some("y")), "b shows a's project, not the one chosen there");
        ask(&window, |app, cx| app.message(Msg::SelectHost(0), cx));
        assert!(comes_to(&window, "a", Some("x")), "back on a, its project chosen there isn't shown");
        let saved: SavedWindowState = ask(&window, |app, cx| serde_json::from_str(&app.save_state(cx).unwrap()).unwrap());
        window.close();
        let window = window_on(hosts, Some(saved));
        assert!(comes_to(&window, "a", Some("x")), "the project shown isn't kept as the window is restored");
        window.close();
    }

    /// What the side list lists (an agent's handle, or "files" for a file manager), whether
    /// a file manager is shown, and the agent in front.
    fn rows_and_front(window: &WindowHandle<ArmadaApp>) -> (Vec<String>, bool, Option<String>) {
        ask(window, |app, _| {
            let rows = app.side_rows.iter().map(|r| match &r.key {
                crate::sidebar_filter::RowKey::Agent(handle) => handle.clone(),
                crate::sidebar_filter::RowKey::Files(_) => "files".to_owned(),
                crate::sidebar_filter::RowKey::Screen(id) => id.clone(),
            });
            (rows.collect(), app.shown_file_manager().is_some(), app.agent_in_front().map(str::to_owned))
        })
    }

    fn comes_to_rows(window: &WindowHandle<ArmadaApp>, rows: &[&str], files_shown: bool, front: Option<&str>) -> bool {
        let until = std::time::Instant::now() + WAIT;
        while std::time::Instant::now() < until {
            let (seen, shown, at) = rows_and_front(window);
            if seen == rows && shown == files_shown && at.as_deref() == front {
                return true;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        false
    }

    /// A host of two projects, Website (site-lead, site-builder under it) and Shop
    /// (shop-lead, shop-builder): while `held` is set, a project's agents are answered only
    /// as the test lets each go (`go`); every request is kept in `asked` as it comes.
    struct TwoProjects {
        held: Arc<std::sync::atomic::AtomicBool>,
        /// Its agents' listings refused while set.
        refusing: Arc<std::sync::atomic::AtomicBool>,
        go: std::sync::mpsc::Sender<()>,
        asked: Arc<Mutex<Vec<Request>>>,
    }

    fn in_project(tree: &str, handle: &str, parent: Option<&str>, state: AgentState, at: i64) -> AgentView {
        serde_json::from_value(
            serde_json::json!({ "agent_id": handle, "handle": handle, "tree_id": tree, "cli": CliKind::Claude, "cwd": "/var/tmp", "state": state, "updated_at": at, "parent_handle": parent }),
        )
        .unwrap()
    }

    fn two_projects(sock: &std::path::Path) -> TwoProjects {
        let agents = [
            in_project("website", "site-lead", None, AgentState::Idle, 1),
            in_project("website", "site-builder", Some("site-lead"), AgentState::Idle, 1),
            in_project("shop", "shop-lead", None, AgentState::Idle, 1),
            in_project("shop", "shop-builder", Some("shop-lead"), AgentState::Idle, 1),
        ];
        let trees = vec![project("website", "Website", 2), project("shop", "Shop", 2)];
        let held = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let refusing = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let (go, gate) = std::sync::mpsc::channel::<()>();
        let gate = Mutex::new(gate);
        let asked = Arc::new(Mutex::new(Vec::new()));
        let (holding, keeping, refuses) = (held.clone(), asked.clone(), refusing.clone());
        let profile = Mutex::new(UserProfile { handle: "zoe".into(), ..Default::default() });
        let _asked = serve(sock, move |request| {
            keeping.lock().unwrap().push(request.clone());
            if refuses.load(std::sync::atomic::Ordering::SeqCst) && matches!(request, Request::AgentList { .. }) {
                return Err(("busy".into(), "too many requests".into()));
            }
            Ok(match request {
                Request::Hello { .. } => ResponseData::Hello { status: status(true), profile: profile.lock().unwrap().clone(), trees: trees.clone(), presence: Vec::new(), queued_notifications: Vec::new() },
                Request::DaemonStatus => ResponseData::DaemonStatus(status(true)),
                Request::TreeList => ResponseData::Trees(trees.clone()),
                Request::AgentList { tree_id, .. } => {
                    // (Let go by the test, or by its end: `go` dropped.)
                    if holding.load(std::sync::atomic::Ordering::SeqCst) {
                        let _ = gate.lock().unwrap().recv();
                    }
                    ResponseData::Agents(agents.iter().filter(|a| tree_id.as_ref().is_none_or(|t| *t == a.tree_id)).cloned().collect())
                }
                Request::ProfileSave { profile: saved } => {
                    *profile.lock().unwrap() = saved.clone();
                    ResponseData::Ok
                }
                _ => ResponseData::Ok,
            })
        });
        TwoProjects { held, refusing, go, asked }
    }

    /// Whether anything `window` shows names something holding `words`.
    fn shows_any(window: &WindowHandle<ArmadaApp>, words: &str) -> bool {
        olo_kit::lint::nodes(window).into_iter().any(|n| n.name.is_some_and(|s| s.contains(words)) || n.value.is_some_and(|s| s.contains(words)))
    }

    /// The frame after a project is chosen shows that project and nothing of the last: none
    /// of its rows, nor its agent in front, the chosen one said to be read; news heard
    /// meanwhile of either project's agents puts only the chosen one's in its list; and
    /// going back shows the last one again at once, with the agent the person had in front
    /// there. (The last project's rows stayed under the chosen one's name till its listing
    /// came, over a tunnel a while, and news of the chosen one's agents was added to them:
    /// two projects in one list, 2026-12-10.)
    #[test]
    fn a_project_chosen_shows_nothing_of_the_last() {
        let _lint = olo_kit::lint::Lint::new();
        let dir = crate::test_dir::TestDir::new("project-switch-test");
        let sock = dir.join("d.sock");
        let host = two_projects(&sock);
        let window = window_on(vec![local_host("box", &sock)], None);
        assert!(comes_to_rows(&window, &["site-lead", "site-builder"], false, Some("site-lead")), "Website's agents aren't listed");
        ask(&window, |app, cx| {
            app.agent_list.state_mut().select(1);
            app.message(Msg::SelectAgentRow, cx);
        });
        assert_eq!(rows_and_front(&window).2.as_deref(), Some("site-builder"));

        // Shop chosen, its agents asked for and not answered yet.
        host.held.store(true, std::sync::atomic::Ordering::SeqCst);
        ask(&window, |app, cx| app.message(Msg::SelectTree(1), cx));
        assert_eq!(rows_and_front(&window), (Vec::new(), false, None), "the frame after Shop was chosen lists Website's agents, or shows one");
        assert!(!shows_any(&window, "site-"), "the frame after Shop was chosen shows something of Website's agents");
        assert!(shows(&window, "Shop") && shows(&window, "Reading Project…"), "the frame after Shop was chosen doesn't say it is read");

        // News of an agent of each, heard before Shop's listing.
        ask(&window, |app, cx| {
            app.message(Msg::Push(Box::new(ServerPush::AgentUpdated(in_project("website", "site-lead", None, AgentState::Working, 5)))), cx);
            app.message(Msg::Push(Box::new(ServerPush::AgentUpdated(in_project("shop", "shop-builder", Some("shop-lead"), AgentState::Working, 5)))), cx);
        });
        assert_eq!(rows_and_front(&window).0, ["shop-builder"], "news heard as Shop was read put Website's agents in its list");
        host.go.send(()).unwrap();
        assert!(comes_to_rows(&window, &["shop-lead", "shop-builder"], false, Some("shop-lead")), "Shop's listing isn't shown");

        // Back to Website, its listing held: shown as it was, the agent in front too.
        ask(&window, |app, cx| app.message(Msg::SelectTree(0), cx));
        assert_eq!(rows_and_front(&window), (vec!["site-lead".to_owned(), "site-builder".to_owned()], false, Some("site-builder".to_owned())), "Website isn't shown as it was on going back");
        assert!(!shows_any(&window, "shop-"), "the frame after Website was chosen again shows something of Shop's agents");
        host.held.store(false, std::sync::atomic::Ordering::SeqCst);
        host.go.send(()).unwrap();
        window.close();
    }

    /// A listing of the last project that comes after another is chosen (asked before it:
    /// by Refresh, or after something done there) changes nothing: the project chosen stays
    /// shown, with its rows. (Applied, it put the window back on the last project, under
    /// the person's choice.) And a project chosen is read by its own requests, none of the
    /// host's: over a tunnel, its fourteen, one after another, were the wait. Its jobs are
    /// asked with the archived, as the whole listing asks them.
    #[test]
    fn a_late_listing_of_the_last_project_changes_nothing() {
        let _lint = olo_kit::lint::Lint::new();
        let dir = crate::test_dir::TestDir::new("project-late-test");
        let sock = dir.join("d.sock");
        let host = two_projects(&sock);
        let window = window_on(vec![local_host("box", &sock)], None);
        assert!(comes_to_rows(&window, &["site-lead", "site-builder"], false, Some("site-lead")), "Website's agents aren't listed");
        // (Website listed again, read before Shop is chosen and come after.)
        let (conn, count) = ask(&window, |app, _| (app.conn.clone().unwrap(), app.pushed.count()));
        let late = fetch_snapshot(&conn, Some("website".into()), Some(count)).unwrap();
        let before = host.asked.lock().unwrap().len();
        ask(&window, |app, cx| app.message(Msg::SelectTree(1), cx));
        assert!(comes_to_rows(&window, &["shop-lead", "shop-builder"], false, Some("shop-lead")), "Shop's listing isn't shown");
        let from = Arc::downgrade(&conn);
        ask(&window, move |app, cx| app.message(Msg::Refreshed(from, Ok(Box::new(late))), cx));
        assert_eq!(rows_and_front(&window), (vec!["shop-lead".to_owned(), "shop-builder".to_owned()], false, Some("shop-lead".to_owned())), "Website's late listing changed what Shop shows");
        assert_eq!(ask(&window, |app, _| app.active_tree.clone()).as_deref(), Some("shop"), "Website's late listing put the window back on it");
        let hosts: Vec<String> = host.asked.lock().unwrap()[before..]
            .iter()
            .filter(|r| {
                matches!(
                    r,
                    Request::TreeList
                        | Request::DaemonStatus
                        | Request::SlotList
                        | Request::LockList
                        | Request::PoolStatus
                        | Request::ProviderList
                        | Request::AgyAuthStatus
                        | Request::ScreenList
                        | Request::PresenceList
                )
            })
            .map(|r| format!("{r:?}"))
            .collect();
        assert_eq!(hosts, Vec::<String>::new(), "choosing a project asked for the host's own parts again");
        // (Its jobs archived too, as the whole listing asks them: the Status filter's
        // Archived lists them. Asked without, a project chosen had none to list.)
        let jobs_asked: Vec<olo_armada_proto::JobsListed> = host.asked.lock().unwrap()[before..].iter().filter_map(|r| if let Request::JobList { tree_id, listed } = r { (tree_id == "shop").then_some(*listed) } else { None }).collect();
        assert_eq!(jobs_asked, [olo_armada_proto::JobsListed::Both], "Shop's jobs not asked for, or not with the archived");
        drop(host);
        window.close();
    }

    /// A project whose read fails says so, with Try Again, which reads it. (Its ring turned
    /// on, with nothing to press, till the host was changed.)
    #[test]
    fn a_project_not_read_says_so_and_is_read_again() {
        let _lint = olo_kit::lint::Lint::new();
        let dir = crate::test_dir::TestDir::new("project-unread-test");
        let sock = dir.join("d.sock");
        let host = two_projects(&sock);
        let window = window_on(vec![local_host("box", &sock)], None);
        assert!(comes_to_rows(&window, &["site-lead", "site-builder"], false, Some("site-lead")), "Website's agents aren't listed");
        host.refusing.store(true, std::sync::atomic::Ordering::SeqCst);
        ask(&window, |app, cx| app.message(Msg::SelectTree(1), cx));
        assert!(comes_to_show(&window, "Couldn’t Read Project"), "a read of Shop that failed isn't said");
        assert!(shows(&window, "Try Again") && !shows(&window, "Reading Project…"), "a read of Shop that failed is still said to be read, or has no Try Again");
        host.refusing.store(false, std::sync::atomic::Ordering::SeqCst);
        ask(&window, |app, cx| app.message(Msg::ReadProjectAgain, cx));
        assert!(comes_to_rows(&window, &["shop-lead", "shop-builder"], false, Some("shop-lead")), "Try Again didn't read Shop");
        assert!(!shows(&window, "Couldn’t Read Project"), "Shop read again is still said not read");
        window.close();
    }

    fn wait_for_row(window: &WindowHandle<ArmadaApp>, agent: &str) {
        let hang_guard = std::time::Instant::now() + WAIT;
        while !rows_and_front(window).0.iter().any(|row| row == agent) {
            assert!(std::time::Instant::now() < hang_guard, "project listing hang guard waiting for {agent}");
        }
    }

    fn amber_and_blue() -> Vec<TreeSummary> {
        vec![project("amber", "Amber", 1), project("blue", "Blue", 1)]
    }

    fn project_window(sock: &std::path::Path) -> (Vec<HostEntry>, WindowHandle<ArmadaApp>) {
        let agents = vec![in_project("amber", "ana", None, AgentState::Idle, 1), in_project("blue", "kim", None, AgentState::Idle, 1)];
        let _host = host_of(sock, Arc::new(Mutex::new(amber_and_blue())), agents, true, None);
        let hosts = vec![local_host("box", sock)];
        let window = window_on(hosts.clone(), None);
        assert!(comes_to(&window, "box", Some("amber")));
        (hosts, window)
    }

    #[test]
    fn file_managers_stay_with_the_opening_project_even_at_the_same_path() {
        let _lint = olo_kit::lint::Lint::new();
        let dir = crate::test_dir::TestDir::new("files-projects-test");
        let (hosts, window) = project_window(&dir.join("d.sock"));
        let amber = ask(&window, |app, cx| {
            app.command("files.new", cx);
            app.shown_file_manager().unwrap().id
        });
        assert_eq!(rows_and_front(&window), (vec!["ana".into(), "files".into()], true, None));

        ask(&window, |app, cx| app.message(Msg::SelectTree(1), cx));
        wait_for_row(&window, "kim");
        assert_eq!(rows_and_front(&window), (vec!["kim".into()], false, Some("kim".into())));
        let (stale, menu, blue) = ask(&window, move |app, cx| {
            app.show_file_manager(amber, cx);
            let stale = app.shown_file_manager().is_some();
            let menu = app.menus(cx).iter().any(|m| m.find_action("files.close").is_some());
            app.show_path(crate::terminal_view::FoundPath { path: "~".into(), folder: true }, cx);
            (stale, menu, app.shown_file_manager().unwrap().id)
        });
        assert!(!stale && !menu, "a stale row opened Amber's Files menu in Blue");
        assert_ne!(amber, blue, "opening the same path reused Amber's manager");
        // A folder opened from Amber can finish after Blue is in front in both windows.
        let other = SavedWindowState { host_id: Some("box".into()), tree_id: Some("blue".into()), ..Default::default() };
        let second = window_on(hosts.clone(), Some(other));
        assert!(comes_to(&second, "box", Some("blue")));
        olo_folder_view::holder().open_from(amber, crate::file_manager::view_path("box", "~/amber"), None);
        assert_eq!(rows_and_front(&window), (vec!["kim".into(), "files".into()], true, None));
        assert_eq!(rows_and_front(&second).0, ["kim"]);
        second.close();
        let saved = ask(&window, |app, cx| serde_json::from_str(&app.save_state(cx).unwrap()).unwrap());
        window.close();

        let window = window_on(hosts, Some(saved));
        assert!(comes_to(&window, "box", Some("blue")));
        assert_eq!(rows_and_front(&window), (vec!["kim".into(), "files".into()], true, None));
        ask(&window, |app, cx| app.command("files.close", cx));
        assert_eq!(rows_and_front(&window), (vec!["kim".into()], false, Some("kim".into())));
        ask(&window, |app, cx| app.message(Msg::SelectTree(0), cx));
        wait_for_row(&window, "ana");
        assert_eq!(rows_and_front(&window), (vec!["ana".into(), "files".into(), "files".into()], false, Some("ana".into())));
        window.close();
    }

    #[test]
    fn file_managers_without_a_project_join_one_only_once() {
        let _lint = olo_kit::lint::Lint::new();
        let dir = crate::test_dir::TestDir::new("files-legacy");
        let sock = dir.join("d.sock");
        let projects = Arc::new(Mutex::new(Vec::new()));
        let _host = host(&sock, projects.clone(), true, None);
        let hosts = vec![local_host("box", &sock)];
        let window = window_on(hosts.clone(), None);
        assert!(comes_to(&window, "box", None));
        ask(&window, |app, cx| app.command("files.new", cx));
        assert_eq!(rows_and_front(&window), (vec!["files".into()], true, None));
        *projects.lock().unwrap() = amber_and_blue();
        ask(&window, |app, cx| app.message(Msg::Push(Box::new(ServerPush::TreesUpdated(amber_and_blue()))), cx));
        assert_eq!(rows_and_front(&window).0, ["files"]);
        ask(&window, |app, cx| app.message(Msg::SelectTree(1), cx));
        assert!(rows_and_front(&window).0.is_empty(), "a manager opened before the first project followed the picker");

        // An older app kept the project on the window alone.
        let mut saved: serde_json::Value = ask(&window, |app, cx| serde_json::from_str(&app.save_state(cx).unwrap()).unwrap());
        saved["file_managers"][0].as_object_mut().unwrap().remove("tree_id");
        window.close();
        let window = window_on(hosts, Some(serde_json::from_value(saved).unwrap()));
        assert!(comes_to(&window, "box", Some("blue")));
        assert_eq!(rows_and_front(&window).0, ["files"]);
        ask(&window, |app, cx| app.message(Msg::SelectTree(0), cx));
        assert!(rows_and_front(&window).0.is_empty(), "an upgraded manager followed the picker");
        window.close();
    }

    #[test]
    fn removing_a_project_closes_its_file_managers_and_releases_their_watches() {
        let _lint = olo_kit::lint::Lint::new();
        let dir = crate::test_dir::TestDir::new("files-removed");
        let sock = dir.join("d.sock");
        let projects = Arc::new(Mutex::new(amber_and_blue()));
        let _host = host(&sock, projects.clone(), true, None);
        let hosts = vec![local_host("box", &sock)];
        let window = window_on(hosts.clone(), None);
        assert!(comes_to(&window, "box", Some("amber")));
        let blue = ask(&window, |app, cx| {
            app.message(Msg::SelectTree(1), cx);
            app.status.as_mut().unwrap().home_files = true;
            app.command("files.new", cx);
            app.shown_file_manager().unwrap().id
        });
        assert!(!olo_folder_view::info_of(blue).unwrap().watched.is_empty());
        let saved = ask(&window, |app, cx| {
            app.message(Msg::SelectTree(0), cx);
            // An old status reply can also omit a project whose manager is out of sight.
            let from = Arc::downgrade(app.conn.as_ref().unwrap());
            app.message(Msg::StatusLoaded(from, Some(Box::new((status(true), vec![project("amber", "Amber", 1)])))), cx);
            serde_json::from_str::<SavedWindowState>(&app.save_state(cx).unwrap()).unwrap()
        });
        assert_eq!(saved.file_managers.len(), 1, "a stale reply closed Blue’s manager");
        // Keep Blue in the fixture's replies so only the push can close its manager.
        let after = ask(&window, move |app, cx| {
            app.message(Msg::Push(Box::new(ServerPush::TreesUpdated(vec![project("amber", "Amber", 1)]))), cx);
            let kept: SavedWindowState = serde_json::from_str(&app.save_state(cx).unwrap()).unwrap();
            (app.file_managers.len(), kept.file_managers.len(), olo_folder_view::info_of(blue).is_some())
        });
        window.close();
        assert_eq!(after, (0, 0, false), "Blue left an open manager, a saved row or a folder watch");

        // The same removal can happen while the window is disconnected.
        *projects.lock().unwrap() = vec![project("amber", "Amber", 1)];
        let window = window_on(hosts, Some(saved));
        assert!(comes_to(&window, "box", Some("amber")));
        assert_eq!(ask(&window, |app, _| app.file_managers.len()), 0, "reconnecting brought back a removed project’s manager");
        window.close();
    }

    #[test]
    fn late_replies_leave_the_chosen_project_and_its_selection_alone() {
        let _lint = olo_kit::lint::Lint::new();
        let dir = crate::test_dir::TestDir::new("late-project");
        let (_, window) = project_window(&dir.join("d.sock"));
        let (from, opened) = ask(&window, |app, _| (Arc::downgrade(app.conn.as_ref().unwrap()), app.project_generation));
        let mut terminal = in_project("amber", "term-1", None, AgentState::Working, 1);
        terminal.role = Some(TERMINAL_ROLE.into());
        let lead = in_project("amber", "ana", None, AgentState::Working, 1);
        let old = vec![project("amber", "Amber", 1)];
        let mut made = amber_and_blue();
        made.push(project("jade", "Jade", 0));
        let replies = [
            ("terminal", Msg::TerminalOpened(from.clone(), Ok(Box::new(terminal)))),
            ("lead", Msg::LeadLaunched(from.clone(), Box::new(lead))),
            ("new project", Msg::ProjectMade(from.clone(), "jade".into(), made.clone(), Some(opened))),
            ("rename", Msg::ProjectMade(from.clone(), "amber".into(), old.clone(), None)),
            ("move", Msg::ProjectMoved(from.clone(), "amber".into(), Ok(old.clone()))),
            ("status", Msg::StatusLoaded(from.clone(), Some(Box::new((status(true), old))))),
        ];
        let mut moved = Vec::new();
        for (name, reply) in replies {
            ask(&window, |app, cx| app.message(Msg::SelectTree(1), cx));
            wait_for_row(&window, "kim");
            let kept = ask(&window, move |app, cx| {
                app.command("files.new", cx);
                let front = app.shown_file_manager().unwrap().id;
                app.message(reply, cx);
                app.active_tree.as_deref() == Some("blue") && app.shown_file_manager().is_some_and(|fm| fm.id == front) && app.selected_agent.as_deref() == Some("kim")
            });
            if !kept {
                moved.push(name);
            }
            ask(&window, |app, cx| {
                app.message(Msg::Push(Box::new(ServerPush::TreesUpdated(amber_and_blue()))), cx);
                app.message(Msg::SelectTree(0), cx);
            });
            wait_for_row(&window, "ana");
        }
        let after_return = ask(&window, move |app, cx| {
            app.message(Msg::ProjectMade(from, "jade".into(), made, Some(opened)), cx);
            app.active_tree.clone()
        });
        window.close();
        assert!(moved.is_empty(), "these replies took the window away from Blue: {moved:?}");
        assert_eq!(after_return.as_deref(), Some("amber"), "New Project overrode a switch away and back");

        // The first launch can beat the host’s project listing. Older daemons
        // report the first lead’s tree only after it has started.
        let mut missed = Vec::new();
        for (handle, makes_projects) in [("ana", false), ("term-1", true)] {
            let terminal = handle == "term-1";
            let sock = dir.join(format!("{handle}.sock"));
            let trees = Arc::new(Mutex::new(Vec::new()));
            let mut view = in_project("amber", handle, None, AgentState::Working, 1);
            if terminal {
                view.role = Some(TERMINAL_ROLE.into());
            }
            let _host = host_of(&sock, trees.clone(), vec![view.clone()], makes_projects, None);
            let window = window_on(vec![local_host("box", &sock)], None);
            assert!(comes_to(&window, "box", None));
            *trees.lock().unwrap() = vec![project("amber", "Amber", 1)];
            let shown = ask(&window, move |app, cx| {
                assert_eq!(app.host_makes_projects(), makes_projects);
                let from = Arc::downgrade(app.conn.as_ref().unwrap());
                let launch = if terminal { Msg::TerminalOpened(from, Ok(Box::new(view))) } else { Msg::LeadLaunched(from, Box::new(view)) };
                app.message(launch, cx);
                app.active_tree.as_deref() == Some("amber") && app.selected_agent.as_deref() == Some(handle)
            });
            if !shown {
                missed.push(handle);
            }
            window.close();
        }
        assert!(missed.is_empty(), "the first launches went unseen: {missed:?}");
    }
}

#[cfg(test)]
mod heard_while_listed {
    mod helm_tests { include!("helm_tests.rs"); }
    use super::*;
    use crate::projects::test_host::{WAIT, ask, project};
    use olo_armada_proto::{RpcEnvelope, RpcReply};
    use olo_kit::WindowHandle;
    use std::io::{BufRead, Write};
    use std::sync::Mutex;
    use std::time::Duration;

    /// Agent `handle` of project t, at work, saying `note` on its row, as of `at`.
    fn working(handle: &str, note: &str, at: i64) -> AgentView {
        serde_json::from_value(
            serde_json::json!({ "agent_id": handle, "handle": handle, "tree_id": "t", "cli": CliKind::Claude, "cwd": "/var/tmp", "state": AgentState::Working, "updated_at": at, "status_note": note }),
        )
        .unwrap()
    }

    /// A host's daemon at `sock`, today's (`today`: a presence channel, whose first word is
    /// `Present`, said once the host's pushes come to it, and views put in order by their
    /// times) or one from before both (a push stream). Its project t holds agents a and c,
    /// "as listed" the first time, "listed again" after. As its projects are first listed it
    /// pushes `first`, and as its board first is (after its agents) `then`, and as it is next
    /// `again`, to whoever hears it then, as a daemon pushes what changes while it is read.
    /// What it gives back pushes more. Its jobs, `migrate` and `seed`, run on terminals it
    /// shows to whoever attaches (on older hosts, only their logs). A `job_asking` event
    /// marks `migrate` as asking before the window hears it.
    fn host(sock: &std::path::Path, today: bool, first: Vec<ServerPush>, then: Vec<ServerPush>, again: Vec<ServerPush>) -> impl Fn(ServerPush) + use<> {
        observed_host(sock, today, first, then, again, None)
    }

    #[derive(Debug, PartialEq)]
    enum Seen {
        Hello,
        Profile,
        Hearing,
        Viewing(bool),
        Drawn(u64),
        Closed,
    }

    fn observed_host(
        sock: &std::path::Path,
        today: bool,
        first: Vec<ServerPush>,
        then: Vec<ServerPush>,
        again: Vec<ServerPush>,
        watch: Option<std::sync::mpsc::Sender<Seen>>,
    ) -> impl Fn(ServerPush) + use<> {
        let streams: Arc<Mutex<Vec<std::os::unix::net::UnixStream>>> = Arc::default();
        let asking = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let push = {
            let (streams, asking) = (streams.clone(), asking.clone());
            Arc::new(move |pushed: Vec<ServerPush>| {
                let mut streams = streams.lock().unwrap();
                for p in pushed {
                    if matches!(&p, ServerPush::Event(ev) if ev.kind == olo_armada_proto::EventKind::JobAsking) {
                        asking.store(true, std::sync::atomic::Ordering::SeqCst);
                    }
                    let line = format!("{}\n", serde_json::to_string(&p).unwrap());
                    streams.retain_mut(|s| s.write_all(line.as_bytes()).is_ok());
                }
            })
        };
        let status: DaemonStatus = serde_json::from_value(serde_json::json!({
            "version": "test", "protocol_version": olo_armada_proto::PROTOCOL_VERSION, "pid": 1, "user": "zoe", "home": "/home/zoe",
            "uptime_secs": 1, "trees": 1, "live_agents": 2, "connected_users": 1, "ordered_views": today, "projects": true, "presence_channel": today
        }))
        .unwrap();
        let listener = std::os::unix::net::UnixListener::bind(sock).unwrap();
        let taken_at = sock.with_extension("taken");
        let (served, first) = (push.clone(), Arc::new(Mutex::new(Some(first))));
        // (What it pushes as its board is read, each time: the first, the next.)
        let boards = Arc::new(Mutex::new(vec![again, then]));
        let listings = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        std::thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let (streams, push, first, boards, listings, status, asking, taken_at) =
                    (streams.clone(), served.clone(), first.clone(), boards.clone(), listings.clone(), status.clone(), asking.clone(), taken_at.clone());
                let watch = watch.clone();
                std::thread::spawn(move || {
                    let mut out = stream.try_clone().unwrap();
                    let mut lines = std::io::BufReader::new(stream).lines();
                    while let Some(line) = lines.next() {
                        let Ok(line) = line else { return };
                        // (Its pushes come to the stream from now, as a daemon's do; today's
                        // says so first.)
                        if line.starts_with("PRESENT ") || line == "SUBSCRIBE_PUSH" {
                            let mut streams = streams.lock().unwrap();
                            if line.starts_with("PRESENT ") {
                                let present = serde_json::to_string(&ServerPush::Present { conn: 1 }).unwrap();
                                let _ = out.write_all(format!("{present}\n").as_bytes());
                            }
                            streams.push(out);
                            drop(streams);
                            if let Some(watch) = watch {
                                use olo_armada_proto::presence::PresenceSays;
                                let _ = watch.send(Seen::Hearing);
                                for line in lines.map_while(Result::ok) {
                                    if let Ok(PresenceSays::Place { place } | PresenceSays::Viewing { place, .. }) = serde_json::from_str(&line) {
                                        let _ = watch.send(Seen::Viewing(place.tree_id.is_some()));
                                    }
                                }
                                let _ = watch.send(Seen::Closed);
                            }
                            return;
                        }
                        let job = |id: &str, name: &str, asks: bool| -> olo_armada_proto::JobRecord {
                            serde_json::from_value(serde_json::json!({ "job_id": id, "tree_id": "t", "requested_by": "@dana", "name": name, "command": ["sh", name], "cwd": "/var/tmp", "status": "running", "created_at": 1, "tty": today, "asking": asks }))
                                .unwrap()
                        };
                        if line.starts_with(olo_armada_proto::job_log::JOB_LOG_HEADER) {
                            let said = serde_json::json!({"job":job("j1", "migrate", false)});
                            let text = if listings.load(std::sync::atomic::Ordering::SeqCst) == 1 { "before" } else { "after" };
                            writeln!(out, "{said}\n{text}").unwrap();
                            return;
                        }
                        let Ok(env) = serde_json::from_str::<RpcEnvelope>(&line) else { continue };
                        let listed = || vec![project("t", "Site", 2)];
                        let data = match env.request {
                            Request::PinDrawn { ask, .. } => {
                                if let Some(watch) = &watch {
                                    let _ = watch.send(Seen::Drawn(ask));
                                }
                                ResponseData::Ok
                            }
                            Request::ProfileGet { handle } => {
                                if let Some(watch) = &watch {
                                    let _ = watch.send(Seen::Profile);
                                }
                                ResponseData::Profile(UserProfile { handle, ..Default::default() })
                            }
                            Request::Hello { .. } => {
                                if let Some(watch) = &watch {
                                    let _ = watch.send(Seen::Hello);
                                }
                                ResponseData::Hello { status: status.clone(), profile: Default::default(), trees: listed(), presence: Vec::new(), queued_notifications: Vec::new() }
                            }
                            Request::DaemonStatus => ResponseData::DaemonStatus(status.clone()),
                            Request::TreeList => {
                                listings.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                                push(first.lock().unwrap().take().unwrap_or_default());
                                ResponseData::Trees(listed())
                            }
                            Request::AgentList { .. } => {
                                let note = if listings.load(std::sync::atomic::Ordering::SeqCst) > 1 { "listed again" } else { "as listed" };
                                ResponseData::Agents(vec![working("a", note, 2), working("c", note, 2)])
                            }
                            Request::BoardGet { .. } => {
                                push(boards.lock().unwrap().pop().unwrap_or_default());
                                ResponseData::Board(Vec::new())
                            }
                            Request::JobList { .. } => {
                                let asks = asking.load(std::sync::atomic::Ordering::SeqCst);
                                ResponseData::Jobs(vec![job("j1", "migrate", asks), job("j2", "seed", false)])
                            }
                            Request::PtyAttach { handle, cols, rows, .. } => ResponseData::PtyAttached { pty_id: format!("pty-{handle}"), snapshot: b"Apply? [y/N] ".to_vec(), cols, rows, seq: None },
                            // (Each copy taken, by its number, beside the socket: `copy-N`.)
                            Request::PtyCopyTake { id, .. } => {
                                let mut taken = std::fs::OpenOptions::new().create(true).append(true).open(taken_at.clone()).unwrap();
                                taken.write_all(format!("{id}\n").as_bytes()).unwrap();
                                ResponseData::PtyCopy { text: base64::Engine::encode(&base64::engine::general_purpose::STANDARD, format!("copy-{id}")) }
                            }
                            _ => ResponseData::Ok,
                        };
                        if out.write_all(format!("{}\n", serde_json::to_string(&RpcReply::ok(env.id, data)).unwrap()).as_bytes()).is_err() {
                            return;
                        }
                    }
                });
            }
        });
        move |p| push(vec![p])
    }

    fn local(id: &str, sock: &std::path::Path) -> HostEntry {
        serde_json::from_value(serde_json::json!({ "id": id, "label": id, "address": "local", "socket_path": sock })).unwrap()
    }

    /// A window of person dana's on `hosts`, connecting to the first.
    fn window_of(hosts: Vec<HostEntry>) -> WindowHandle<ArmadaApp> {
        let mut config = ClientConfig { active_host_id: hosts.first().map(|h| h.id.clone()), hosts, ..Default::default() };
        config.user.handle = "dana".into();
        olo_kit::open_window(WindowOptions::new("Olo Agent Armada", 1060.0, 680.0), move |cx| ArmadaApp::with_config(None, config, cx))
    }

    /// Agent `handle`'s row as the window shows it now: none, where it has none.
    fn row(window: &WindowHandle<ArmadaApp>, handle: &str) -> Option<String> {
        ask(window, |_, _| ());
        olo_kit::lint::nodes(window).into_iter().filter(|n| n.role == "Row").filter_map(|n| n.name).find(|name| name.split(' ').next() == Some(handle))
    }

    /// Whether agent `handle`'s row comes to say `words`, in time, `meanwhile` done before
    /// each look.
    fn comes_saying(window: &WindowHandle<ArmadaApp>, handle: &str, words: &str, meanwhile: impl Fn()) -> bool {
        let until = std::time::Instant::now() + WAIT;
        while std::time::Instant::now() < until {
            meanwhile();
            if row(window, handle).is_some_and(|r| r.contains(words)) {
                return true;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        eprintln!("{handle}’s row never said “{words}”: {:?}", row(window, handle));
        false
    }

    /// Whether the window comes to list job `name` as `status`, in time: its row's first
    /// and last words, whatever columns the width gives between them.
    fn comes_to_list_job(window: &WindowHandle<ArmadaApp>, name: &str, status: &str) -> bool {
        let until = std::time::Instant::now() + WAIT;
        let (first, last) = (format!("{name}  "), format!("  {status}"));
        while std::time::Instant::now() < until {
            ask(window, |_, _| ());
            if olo_kit::lint::nodes(window).iter().any(|n| n.role == "Row" && n.name.as_deref().is_some_and(|row| row.starts_with(&first) && row.ends_with(&last))) {
                return true;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        false
    }

    /// Whether the window comes to show `words`, in time.
    fn comes_to_show(window: &WindowHandle<ArmadaApp>, words: &str) -> bool {
        let until = std::time::Instant::now() + WAIT;
        while std::time::Instant::now() < until {
            ask(window, |_, _| ());
            if olo_kit::lint::nodes(window).iter().any(|n| n.name.as_deref().is_some_and(|name| name.contains(words))) {
                return true;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        false
    }

    #[test]
    fn window_history_keeps_chords_and_mouse_buttons_out_of_both_terminals() {
        use olo_kit::NavigationDirection::{Back, Forward};
        use olo_protocol::shortcuts::{KeyboardProfile, Platform};
        if !crate::projects::test_host::alone_in("en", "heard_while_listed::window_history_keeps_chords_and_mouse_buttons_out_of_both_terminals") {
            return;
        }
        let _lint = olo_kit::lint::Lint::new();
        olo_kit_base::keys::set_app_id("olo.armada");
        let dir = crate::test_dir::TestDir::new("navigation");
        let a = dir.join("office.sock");
        let _host = host(&a, true, vec![], vec![], vec![]);
        let window = window_of(vec![local("Office", &a)]);
        assert!(comes_saying(&window, "a", "as listed", || ()));
        let (tx, typed) = std::sync::mpsc::channel();
        ask(&window, move |app, cx| {
            app.pty_tx = tx;
            app.message(Msg::SelectTab(MainTab::Board.index()), cx);
        });
        ask(&window, |app, cx| {
            app.jobs_pane.show_job("j1".into());
            app.message(Msg::Board(crate::board::BoardMsg::View(crate::board::BoardView::Jobs.index())), cx);
        });
        assert!(comes_to_list_job(&window, "migrate", "Running"));
        let key = |name: &str, held: bool| {
            if !held && olo_kit_base::keys::command_key() {
                let name = String::from(name);
                ask(&window, move |_, cx| cx.headless_command_key(&name)).recv_timeout(WAIT).unwrap();
                ask(&window, |_, _| ());
                return;
            }
            let keystroke = olo_kit::Keystroke::parse(name).unwrap();
            ask(&window, move |_, cx| cx.headless_key_event(olo_kit::KeyDownEvent { keystroke, is_held: held })).recv_timeout(WAIT).unwrap();
            ask(&window, |_, _| ());
        };
        let side = |dir, x| {
            for down in [true, false] {
                ask(&window, move |_, cx| cx.headless_button(point(px(x), px(280.0)), MouseButton::Navigate(dir), down)).recv_timeout(WAIT).unwrap();
                ask(&window, |_, _| ());
            }
        };
        let place = || ask(&window, |app, _| (app.tab, app.board_pane.view));
        let status = (MainTab::Board, crate::board::BoardView::List);
        let jobs = (MainTab::Board, crate::board::BoardView::Jobs);
        assert_eq!(place(), jobs);
        for platform in [Platform::Windows, Platform::Mac, Platform::Beos] {
            olo_kit_base::keys::set(&KeyboardProfile::builtin(platform));
            let (back, forward) = if platform == Platform::Windows { ("alt-left", "alt-right") } else { ("ctrl-shift-[", "ctrl-shift-]") };
            ask(&window, |app, cx| app.jobs_pane.output.focus(cx));
            key(forward, false);
            key(back, false);
            key(back, true);
            assert_eq!(place(), status);
            key(back, false);
            assert_eq!(place().0, MainTab::Agent, "{platform:?} back from an empty Status list");
            ask(&window, |app, cx| app.terminal.focus(cx));
            key(back, false);
            key(forward, false);
            key(forward, true);
            assert_eq!(place(), status);
            key(forward, false);
            assert_eq!(place(), jobs);
            assert_eq!(ask(&window, |app, _| app.jobs_pane.chosen.clone()).as_deref(), Some("j1"));
        }
        let mut remap = KeyboardProfile::builtin(Platform::Windows);
        remap.shortcuts.insert("app.back".into(), vec!["Alt+Up".into()]);
        olo_kit_base::keys::set(&remap);
        key("alt-up", false);
        assert_eq!(place(), status);
        side(Back, 120.);
        assert_eq!(place().0, MainTab::Agent);
        side(Forward, 800.);
        assert_eq!(place(), status);
        let button = olo_kit::lint::nodes(&window).into_iter().find(|n| n.role == "Button" && n.name.as_deref().is_some_and(|n| n.starts_with("Forward"))).unwrap();
        let at = point(px(button.x + 10.), px(button.y + 10.));
        ask(&window, move |_, cx| cx.headless_move(at, None, Default::default())).recv_timeout(WAIT).unwrap();
        for down in [true, false] {
            ask(&window, move |_, cx| cx.headless_button(at, MouseButton::Left, down)).recv_timeout(WAIT).unwrap();
        }
        ask(&window, |_, _| ());
        assert_eq!(place(), jobs);
        assert!(typed.try_recv().is_err(), "history input reached a terminal");
        window.close();
    }

    #[test]
    fn window_history_skips_deleted_pins_and_reused_handles() {
        let _lint = olo_kit::lint::Lint::new();
        let dir = crate::test_dir::TestDir::new("old-places");
        let a = dir.join("a.sock");
        let mut child = working("c", "child", 4);
        child.parent_handle = Some("a".into());
        let _host = host(&a, true, vec![ServerPush::AgentUpdated(child)], vec![], vec![]);
        let window = window_of(vec![local("A", &a)]);
        assert!(comes_saying(&window, "c", "child", || ()));
        ask(&window, |app, cx| app.message(Msg::SelectTab(MainTab::Board.index()), cx));
        ask(&window, |app, cx| app.message(Msg::ShowAgent("c".into()), cx));
        ask(&window, |app, cx| {
            let pin = serde_json::from_value(serde_json::json!({"tree_id":"t","name":"map","owner":"a","title":"Map","view":{},"data":{},"created_at":1,"updated_at":1,"data_updated_at":1})).unwrap();
            app.pins_came(vec![pin], cx);
            app.message(Msg::SelectTab(MainTab::Pins.index()), cx);
            app.pin_reveal("map".into(), cx);
        });
        ask(&window, |app, cx| app.message(Msg::ShowAgent("a".into()), cx));
        let go = |command: &'static str| ask(&window, move |app, cx| {
            assert!(app.command(command, cx));
            (app.tab, app.selected_agent.clone())
        });
        assert_eq!(go("back"), (MainTab::Pins, Some("c".into())));
        assert_eq!(go("back"), (MainTab::Agent, Some("c".into())));
        assert_eq!(go("forward").0, MainTab::Pins);
        assert_eq!(go("forward").0, MainTab::Agent);
        ask(&window, |app, cx| {
            app.pins_came(vec![], cx);
            app.agents.iter_mut().find(|a| a.handle == "c").unwrap().agent_id = "different".into();
            app.settings_notice = crate::settings_notice::SettingsNotice::Asking;
        });
        assert_eq!(go("back").0, MainTab::Agent);
        ask(&window, |app, _| app.settings_notice = Default::default());
        assert_eq!(go("back").0, MainTab::Board);
        ask(&window, |app, cx| app.message(Msg::SelectTab(MainTab::Activity.index()), cx));
        assert_eq!(go("forward").0, MainTab::Activity);
        window.close();
    }

    #[test]
    fn both_hosts_stay_subscribed_across_a_round_trip() {
        let _lint = olo_kit::lint::Lint::new();
        let dir = crate::test_dir::TestDir::new("both-hosts");
        let (a, b) = (dir.join("a.sock"), dir.join("b.sock"));
        let (ta, ra) = std::sync::mpsc::channel();
        let (tb, rb) = std::sync::mpsc::channel();
        let first = observed_host(&a, true, vec![], vec![], vec![], Some(ta));
        let second = observed_host(&b, true, vec![], vec![], vec![], Some(tb));
        let window = window_of(vec![local("A", &a), local("B", &b)]);
        for (events, first) in [(&ra, Seen::Hello), (&rb, Seen::Profile)] {
            assert_eq!(events.recv_timeout(WAIT), Ok(first), "only the selected host may drain notifications");
            assert_eq!(events.recv_timeout(WAIT), Ok(Seen::Hearing));
        }
        let expect = |events: &std::sync::mpsc::Receiver<Seen>, expected| loop {
            let event = events.recv_timeout(WAIT).unwrap();
            if event == expected {
                break;
            }
            assert!(matches!(event, Seen::Viewing(_)), "unexpected {event:?} before {expected:?}");
        };
        expect(&ra, Seen::Viewing(true));
        assert!(comes_saying(&window, "a", "first", || first(ServerPush::AgentUpdated(working("a", "first", 3)))));
        let before = ask(&window, |app, cx| {
            let before = Arc::downgrade(app.conn.as_ref().unwrap());
            app.message(Msg::SelectHost(1), cx);
            before
        });
        expect(&ra, Seen::Viewing(false));
        assert_eq!(rb.recv_timeout(WAIT), Ok(Seen::Viewing(true)), "B must have no place before selection");
        first(ServerPush::AgentUpdated(working("a", "background", 9)));
        assert!(comes_saying(&window, "a", "second", || second(ServerPush::AgentUpdated(working("a", "second", 5)))));
        assert!(ask(&window, |app, cx| app.command("back", cx)), "Go back to A without another dial");
        expect(&rb, Seen::Viewing(false));
        expect(&ra, Seen::Viewing(true));
        assert!(comes_saying(&window, "a", "background", || ()));
        ask(&window, move |app, cx| {
            app.message(
                Msg::Refreshed(before, Ok(Box::new(FullSnapshot { active_tree: Some("t".into()), asked_for: Some("t".into()), agents: vec![working("a", "late reply", 11)], ..Default::default() }))),
                cx,
            );
        });
        assert!(row(&window, "a").unwrap().contains("background"));
        window.close();
        expect(&ra, Seen::Closed);
        expect(&rb, Seen::Closed);
    }

    #[test]
    fn a_background_hosts_pin_goes_back_to_its_own_daemon() {
        let _lint = olo_kit::lint::Lint::new();
        let dir = crate::test_dir::TestDir::new("background-pin");
        let (a, b) = (dir.join("a.sock"), dir.join("b.sock"));
        let (tx, rx) = std::sync::mpsc::channel();
        let _first = host(&a, true, vec![], vec![], vec![]);
        let second = observed_host(&b, true, vec![], vec![], vec![], Some(tx));
        let window = window_of(vec![local("A", &a), local("B", &b)]);
        assert_eq!(rx.recv_timeout(WAIT), Ok(Seen::Profile));
        assert_eq!(rx.recv_timeout(WAIT), Ok(Seen::Hearing));
        assert!(comes_saying(&window, "a", "as listed", || ()));
        let original = ask(&window, |app, _| Arc::downgrade(app.conn.as_ref().unwrap()));
        let pin = serde_json::from_value(serde_json::json!({
            "tree_id": "t", "name": "work", "title": "Work", "owner": "a",
            "view": { "type": "text", "text": "Ready" }, "created_at": 1, "updated_at": 1, "data_updated_at": 1
        })).unwrap();
        second(ServerPush::PinDraw { ask: 42, pin });
        assert_eq!(rx.recv_timeout(WAIT), Ok(Seen::Drawn(42)));
        assert!(ask(&window, move |app, _| app.still_connected_by(&original)));
        window.close();
    }

    #[test]
    fn editing_removing_or_pausing_one_host_leaves_the_other_subscribed() {
        use host_dialog::Change;
        let _lint = olo_kit::lint::Lint::new();
        let dir = crate::test_dir::TestDir::new("two-edits");
        let (a, b, c) = (dir.join("a.sock"), dir.join("b.sock"), dir.join("c.sock"));
        let (tx, rx) = std::sync::mpsc::channel();
        let first = host(&a, true, vec![], vec![], vec![]);
        let _second = observed_host(&b, true, vec![], vec![], vec![], Some(tx.clone()));
        let _third = observed_host(&c, true, vec![], vec![], vec![], Some(tx));
        let window = window_of(vec![local("A", &a), local("B", &b)]);
        let connected = || {
            assert_eq!(rx.recv_timeout(WAIT), Ok(Seen::Profile));
            assert_eq!(rx.recv_timeout(WAIT), Ok(Seen::Hearing));
        };
        connected();
        assert!(comes_saying(&window, "a", "first", || first(ServerPush::AgentUpdated(working("a", "first", 3)))));
        let original = ask(&window, |app, _| Arc::downgrade(app.conn.as_ref().unwrap()));
        let change = |hosts, active: &'static str, change| {
            ask(&window, move |app, cx| {
                app.message(Msg::HostsUpdated(hosts, Some(active.into()), app.config.user.clone(), change), cx);
            })
        };
        change(vec![], "A", Change::Disconnect("B".into()));
        assert_eq!(rx.recv_timeout(WAIT), Ok(Seen::Closed));
        ask(&window, |app, cx| app.message(Msg::NetworkChanged(true), cx));
        change(vec![local("A", &a), local("B", &c)], "A", Change::Save);
        connected();
        change(vec![local("A", &a)], "A", Change::Save);
        assert_eq!(rx.recv_timeout(WAIT), Ok(Seen::Closed));
        assert!(ask(&window, move |app, _| app.still_connected_by(&original)));
        assert!(comes_saying(&window, "a", "still here", || first(ServerPush::AgentUpdated(working("a", "still here", 5)))));
        window.close();
    }

    #[test]
    fn closing_cancels_an_unanswered_background_status_request() {
        use std::io::{BufRead, BufReader};
        let _lint = olo_kit::lint::Lint::new();
        let dir = crate::test_dir::TestDir::new("closing-dial");
        let (a, b) = (dir.join("a.sock"), dir.join("b.sock"));
        let _first = host(&a, true, vec![], vec![], vec![]);
        let listener = std::os::unix::net::UnixListener::bind(&b).unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let mut stream = BufReader::new(listener.accept().unwrap().0);
            let mut line = String::new();
            let _ = tx.send(stream.read_line(&mut line).unwrap());
            let _ = tx.send(stream.read_line(&mut line).unwrap());
        });
        let window = window_of(vec![local("A", &a), local("B", &b)]);
        assert!(rx.recv_timeout(WAIT).unwrap() > 0);
        assert!(comes_saying(&window, "a", "as listed", || ()));
        window.close();
        assert_eq!(rx.recv_timeout(WAIT), Ok(0));
    }

    /// The network hook is absent in these windows. Six dials fail while the daemon
    /// is away. Once it answers again the same window must hear fresh pushes.
    #[test]
    fn reconnect_after_six_failed_dials_without_network_events() {
        use std::os::unix::net::UnixListener;
        let _lint = olo_kit::lint::Lint::new();
        let dir = crate::test_dir::TestDir::new("reconnect-outage");
        let sock = dir.join("d.sock");
        let push = host(&sock, true, vec![], vec![], vec![]);
        let window = window_of(vec![local("box", &sock)]);
        assert!(comes_saying(&window, "a", "as listed", || ()));
        let away = dir.join("away");
        std::fs::rename(&sock, &away).unwrap();
        let down = UnixListener::bind(&sock).unwrap();
        let back = std::thread::spawn(move || {
            for _ in 0..6 {
                let (stream, _) = down.accept().unwrap();
                drop(stream);
            }
            std::fs::rename(away, sock).unwrap();
        });
        ask(&window, |app, cx| {
            let old = Arc::downgrade(app.conn.as_ref().unwrap());
            app.message(Msg::PushEnded(old), cx);
        });
        assert!(comes_saying(&window, "a", "listed again", || ()), "the window stopped retrying before the host came back");
        back.join().unwrap();
        assert!(comes_saying(&window, "a", "back online", || push(ServerPush::AgentUpdated(working("a", "back online", 3)))));
        window.close();
    }

    /// Office's queued retry arrived while the manually chosen Studio was connecting.
    /// It rewrote the saved host and connected the window back to Office.
    #[test]
    fn reconnect_timer_cannot_replace_a_host_chosen_while_offline() {
        let _lint = olo_kit::lint::Lint::new();
        let dir = crate::test_dir::TestDir::new("reconnect-choice");
        let (office, studio) = (dir.join("office.sock"), dir.join("studio.sock"));
        let _first = host(&office, true, vec![], vec![], vec![]);
        let studio_push = host(&studio, true, vec![], vec![], vec![]);
        let window = window_of(vec![local("Office", &office), local("Studio", &studio)]);
        assert!(comes_saying(&window, "a", "as listed", || ()));
        ask(&window, |app, cx| {
            let old = Arc::downgrade(app.conn.as_ref().unwrap());
            app.message(Msg::PushEnded(old), cx);
            let queued = Msg::AutoReconnect("Office".into(), app.connections.generation("Office").unwrap());
            app.message(Msg::SelectHost(1), cx);
            app.message(queued, cx);
        });
        assert!(comes_saying(&window, "a", "from Studio", || studio_push(ServerPush::AgentUpdated(working("a", "from Studio", 3)))));
        window.close();
    }

    #[test]
    fn reconnect_reads_a_running_jobs_log_again_after_eof() {
        let _lint = olo_kit::lint::Lint::new();
        let dir = crate::test_dir::TestDir::new("reconnect-log");
        let sock = dir.join("d.sock");
        let _host = host(&sock, false, vec![], vec![], vec![]);
        let window = window_of(vec![local("box", &sock)]);
        assert!(comes_saying(&window, "a", "as listed", || ()));
        ask(&window, |app, cx| {
            app.command("tab.board", cx);
            app.board_pane.view = crate::board::BoardView::Jobs;
            app.jobs_pane.show_job("j1".into());
            cx.invalidate();
        });
        let shows = |text: &str| {
            let until = std::time::Instant::now() + WAIT;
            while std::time::Instant::now() < until {
                if ask(&window, |app, cx| app.jobs_pane.output.read(cx).copy_text()).contains(text) {
                    return true;
                }
                std::thread::sleep(Duration::from_millis(20));
            }
            false
        };
        assert!(shows("before"), "the job never showed its output");
        ask(&window, |app, cx| {
            let old = Arc::downgrade(app.conn.as_ref().unwrap());
            app.message(Msg::PushEnded(old), cx);
        });
        assert!(shows("after"), "the log stayed on the old connection");
        window.close();
    }

    /// What a host pushes while a window lists it as it connects is shown once the listing
    /// is: an agent's news, and an agent new to it. News of an agent older than what the
    /// listing says of it is not shown over it. (Heard only once the listing was back, what
    /// was pushed meanwhile was never shown: an agent refused a second after its start
    /// stood "starting" with no card, while the host said refused, 2026-12-09.) A daemon from
    /// before presence channels is listed, and heard after, as before.
    #[test]
    fn what_a_host_pushes_while_it_is_listed_is_shown() {
        let _lint = olo_kit::lint::Lint::new();
        let dir = crate::test_dir::TestDir::new("heard-listed-test");
        let sock = dir.join("d.sock");
        let older = vec![ServerPush::AgentUpdated(working("c", "older news", 1))];
        let meanwhile = vec![ServerPush::AgentUpdated(working("a", "told while listed", 3)), ServerPush::AgentUpdated(working("b", "made while listed", 3))];
        let _host = host(&sock, true, older, meanwhile, Vec::new());
        let window = window_of(vec![local("box", &sock)]);
        assert!(comes_saying(&window, "a", "told while listed", || ()), "an agent's news pushed while its host was listed was lost");
        assert!(comes_saying(&window, "b", "made while listed", || ()), "an agent pushed while its host was listed was lost");
        assert!(row(&window, "c").is_some_and(|r| r.contains("as listed")), "news older than the listing was shown over it: {:?}", row(&window, "c"));
        window.close();

        let sock = dir.join("older.sock");
        let push = host(&sock, false, Vec::new(), Vec::new(), Vec::new());
        let window = window_of(vec![local("older", &sock)]);
        assert!(comes_saying(&window, "a", "as listed", || ()), "a daemon from before presence channels wasn't listed");
        assert!(comes_saying(&window, "a", "told after", || push(ServerPush::AgentUpdated(working("a", "told after", 4)))), "a daemon from before presence channels wasn't heard");
        window.close();
    }

    /// A job that comes to ask at its terminal is shown asking as its host tells of it: the
    /// window asks for its jobs again at the `job_asking` event. (Before, its row said
    /// "Running" till some other job started or ended, its asking never seen in the Jobs
    /// view.)
    #[test]
    fn a_job_that_comes_to_ask_is_shown_asking() {
        let _lint = olo_kit::lint::Lint::new();
        let dir = crate::test_dir::TestDir::new("job-asks-test");
        let sock = dir.join("d.sock");
        let push = host(&sock, true, Vec::new(), Vec::new(), Vec::new());
        let window = window_of(vec![local("box", &sock)]);
        assert!(comes_saying(&window, "a", "as listed", || ()), "the host wasn't listed");
        ask(&window, |app, cx| {
            app.command("tab.board", cx);
            app.board_pane.view = crate::board::BoardView::Jobs;
            cx.invalidate();
        });
        assert!(comes_to_list_job(&window, "migrate", "Running"), "the job wasn't listed");
        let told: olo_armada_proto::ArmadaEvent = serde_json::from_value(serde_json::json!({
            "seq": 9, "ts": 2, "tree_id": "t", "handle": "@dana", "kind": "job_asking", "summary": "job `migrate` may be waiting at its terminal for an answer"
        }))
        .unwrap();
        push(ServerPush::Event(told));
        assert!(comes_to_list_job(&window, "migrate", "Asking"), "a job asking wasn't shown asking");
        window.close();
    }

    /// A running job's terminal is shown locked each time it is shown: unlocked by the
    /// person's own act (the question's Unlock), and locked again once another job has been
    /// shown, or it is shown again. (The fault: a pane left unlocked by a person's earlier
    /// answer, so a key meant for elsewhere, or a paste, reaches a job's prompt unasked.)
    #[test]
    fn a_jobs_terminal_is_shown_locked_each_time_and_unlocked_by_the_persons_act_alone() {
        let _lint = olo_kit::lint::Lint::new();
        let dir = crate::test_dir::TestDir::new("job-locked-test");
        let sock = dir.join("d.sock");
        let _host = host(&sock, true, Vec::new(), Vec::new(), Vec::new());
        let window = window_of(vec![local("box", &sock)]);
        assert!(comes_saying(&window, "a", "as listed", || ()), "the host wasn't listed");
        ask(&window, |app, cx| {
            app.command("tab.board", cx);
            app.board_pane.view = crate::board::BoardView::Jobs;
            cx.invalidate();
        });
        assert!(comes_to_list_job(&window, "seed", "Running"), "the jobs weren't listed");
        // (Shown: the pane's lock is that job's, whether it is locked.)
        let shown = |id: &'static str, name: &'static str| {
            ask(&window, move |app, cx| {
                app.jobs_pane.chosen = Some(id.to_owned());
                cx.invalidate();
            });
            let until = std::time::Instant::now() + WAIT;
            while std::time::Instant::now() < until {
                let lock = ask(&window, |app, cx| app.jobs_pane.output.read(cx).lock().clone());
                match lock {
                    Lock::Locked(say) if say.ask.contains(name) => return true,
                    Lock::Unlocked(say) if say.ask.contains(name) => return false,
                    _ => std::thread::sleep(Duration::from_millis(20)),
                }
            }
            panic!("job {name}'s terminal wasn't shown");
        };
        assert!(shown("j1", "migrate"), "a job's terminal was shown unlocked");
        // (The question's Unlock: what its alert sends the pane.)
        ask(&window, |app, cx| app.jobs_pane.output.update(cx, |t, cx| t.message(crate::terminal_view::TermMsg::Command("unlocked".into()), cx)));
        assert!(matches!(ask(&window, |app, cx| app.jobs_pane.output.read(cx).lock().clone()), Lock::Unlocked(_)), "the person's Unlock didn't unlock it");
        assert!(shown("j2", "seed"), "another job's terminal was shown unlocked, after the first was unlocked");
        assert!(shown("j1", "migrate"), "a job's terminal unlocked before was shown unlocked again");
        window.close();
    }

    /// A running job's terminal shown live follows an agent's terminal's rules for what its
    /// program copies and for links (ARMADA-HOST-1 B): a copy offered while it is locked is
    /// taken by nobody; unlocked, with this app the last to type there, it is taken and put
    /// on the clipboard; and an address of its host's own opens where the host is this
    /// computer. (Before: a job's program's copy was never taken, the app considering only
    /// the Agent tab's terminal, and the pane, never told where its host was, refused
    /// `localhost` on this computer too.)
    #[test]
    fn a_live_jobs_terminal_takes_copies_and_links_by_an_agents_rules() {
        let _lint = olo_kit::lint::Lint::new();
        let dir = crate::test_dir::TestDir::new("job-copies-test");
        let sock = dir.join("d.sock");
        let _push = host(&sock, true, Vec::new(), Vec::new(), Vec::new());
        let window = window_of(vec![local("box", &sock)]);
        assert!(comes_saying(&window, "a", "as listed", || ()), "the host wasn't listed");
        ask(&window, |app, cx| {
            app.command("tab.board", cx);
            app.board_pane.view = crate::board::BoardView::Jobs;
            app.jobs_pane.chosen = Some("j1".to_owned());
            cx.invalidate();
        });
        assert!(comes_to_list_job(&window, "migrate", "Running"), "the jobs weren't listed");
        let until = std::time::Instant::now() + WAIT;
        while ask(&window, |app, _| app.jobs_pane.live_terminal("t", "j1", "pty-job:j1").is_none()) {
            assert!(std::time::Instant::now() < until, "the job's terminal wasn't shown live");
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(ask(&window, |app, cx| app.jobs_pane.output.read(cx).opens_hosts_own()), "an address of this computer's own wouldn't open from a job's terminal on it");
        // (Offered as its push is handled, in the test's order: the push's own thread could
        // bring the first after the unlock.)
        let offer = |id: u64| ask(&window, move |app, cx| app.copy_offered("t".into(), "job:j1".into(), "pty-job:j1".into(), id, 6, false, Some(crate::keys_channel::writer_id().to_owned()), cx));
        let clipboard = || {
            let (tx, rx) = std::sync::mpsc::channel();
            olo_kit::clipboard::paste_item(move |item| {
                let _ = tx.send(item.and_then(|i| i.text()));
            });
            rx.recv_timeout(WAIT).expect("the clipboard answers")
        };
        offer(1);
        ask(&window, |app, cx| app.jobs_pane.output.update(cx, |t, cx| t.message(crate::terminal_view::TermMsg::Command("unlocked".into()), cx)));
        offer(2);
        let until = std::time::Instant::now() + WAIT;
        while clipboard().as_deref() != Some("copy-2") {
            assert!(std::time::Instant::now() < until, "an unlocked job's terminal's copy, this app its last typist, didn't reach the clipboard");
            std::thread::sleep(Duration::from_millis(20));
        }
        assert_eq!(std::fs::read_to_string(sock.with_extension("taken")).unwrap(), "2\n", "a copy offered while the job's terminal was locked was taken");
        window.close();
    }

    /// What a host pushes as the window lists it again (Refresh, and after each thing done
    /// in it) is shown once the listing is: the board told as it was read, an agent started
    /// then, and, of a daemon whose views can't be put in order, an agent's news. (Applied as
    /// it was read, the listing put back what was there before, till the next push: the
    /// board and the agent were gone again, and the news taken back.)
    #[test]
    fn what_a_host_pushes_while_it_is_listed_again_is_shown() {
        let _lint = olo_kit::lint::Lint::new();
        let dir = crate::test_dir::TestDir::new("heard-relisted-test");
        let told: BoardEntry =
            serde_json::from_value(serde_json::json!({ "id": "e1", "tree_id": "t", "section": "doing", "text": "Told while listed again", "updated_by": "a", "updated_at": 3 })).unwrap();
        for (name, today) in [("today", true), ("older", false)] {
            let sock = dir.join(format!("{name}.sock"));
            let again = vec![
                ServerPush::BoardUpdated { tree_id: "t".into(), entries: vec![told.clone()] },
                ServerPush::AgentUpdated(working("b", "started while listed again", 3)),
                ServerPush::AgentUpdated(working("a", "told while listed again", 3)),
            ];
            let _host = host(&sock, today, Vec::new(), Vec::new(), again);
            let window = window_of(vec![local(name, &sock)]);
            assert!(comes_saying(&window, "a", "as listed", || ()), "{name}: the host wasn't listed");
            ask(&window, |app, cx| app.command("refresh", cx));
            // (The listing applied: c, of which nothing was pushed, as it says.)
            assert!(comes_saying(&window, "c", "listed again", || ()), "{name}: the host wasn't listed again");
            assert!(comes_saying(&window, "a", "told while listed again", || ()), "{name}: an agent's news pushed as its host was listed again was taken back");
            assert!(comes_saying(&window, "b", "started while listed again", || ()), "{name}: an agent started as its host was listed again was lost");
            ask(&window, |app, cx| app.command("tab.board", cx));
            assert!(comes_to_show(&window, "Told while listed again"), "{name}: the board told as its host was listed again was put back as it was");
            window.close();
        }
    }

    /// An agent pruned (from this window, another app, or `oa prune`) leaves the window as
    /// its host says so, the row that takes its place shown where it was; and a listing of
    /// the agents read before it was pruned, back after, doesn't bring it back. (Before: it
    /// stayed in every other window till its host was listed again, and Remove Agent… of it
    /// there said, once Remove was pressed, that it was already removed.)
    #[test]
    fn an_agent_pruned_elsewhere_leaves_the_window_for_good() {
        let _lint = olo_kit::lint::Lint::new();
        let dir = crate::test_dir::TestDir::new("pruned-elsewhere-test");
        let sock = dir.join("d.sock");
        let removed = |handle: &str| ServerPush::AgentRemoved { tree_id: "t".into(), agent_id: handle.into(), handle: handle.into() };
        // (Once its agents, a and c, were read: b made, and c pruned.)
        let push = host(&sock, true, Vec::new(), vec![ServerPush::AgentUpdated(working("b", "made while listed", 3)), removed("c")], Vec::new());
        let window = window_of(vec![local("box", &sock)]);
        assert!(comes_saying(&window, "a", "as listed", || ()), "the host wasn't listed");
        assert!(comes_saying(&window, "b", "made while listed", || ()), "an agent made as its host was listed was lost");
        assert_eq!(row(&window, "c"), None, "an agent pruned after its host's agents were read was brought back by the listing");

        ask(&window, |app, cx| {
            app.choose_agent("a".into());
            cx.invalidate();
        });
        push(removed("a"));
        let until = std::time::Instant::now() + WAIT;
        while row(&window, "a").is_some() && std::time::Instant::now() < until {
            std::thread::sleep(Duration::from_millis(20));
        }
        assert_eq!(row(&window, "a"), None, "an agent its host said was pruned is still listed");
        assert_eq!(ask(&window, |app, _| app.selected_agent.clone()).as_deref(), Some("b"), "the row in the place of the agent shown and pruned isn't shown");
        window.close();
    }

    /// A host the window left for another tells it nothing more: an agent it pushes after
    /// is never shown among the next host's, nor what it posted as the window connected,
    /// which comes after the next host's listing. (A daemon from before presence channels
    /// kept the window's push stream open, and what it pushed went on being shown over the
    /// host chosen next, in the project of the same id; and a push of the host left, posted
    /// before the window let it go, was applied over the next host's listing.) The next host
    /// may be listed again before the test looks (connected again, or asked of a project
    /// the window didn't list), and the made-up host then says "listed again": either
    /// listing's words will do. The host left's push is newer than both, so where it was
    /// applied no listing puts row c right; it is looked for as soon as it is posted too.
    #[test]
    fn a_host_left_tells_the_window_nothing_more() {
        let _lint = olo_kit::lint::Lint::new();
        let dir = crate::test_dir::TestDir::new("heard-left-test");
        let (old, new) = (dir.join("left.sock"), dir.join("next.sock"));
        let left = host(&old, false, Vec::new(), Vec::new(), Vec::new());
        let next = host(&new, true, Vec::new(), Vec::new(), Vec::new());
        let window = window_of(vec![local("left", &old), local("next", &new)]);
        // (Heard first, so its stream is open.)
        assert!(comes_saying(&window, "a", "heard on the host left", || left(ServerPush::AgentUpdated(working("a", "heard on the host left", 3)))));
        let left_conn = ask(&window, |app, _| Arc::downgrade(app.conn.as_ref().expect("connected")));
        ask(&window, |app, cx| app.connect_host("next", cx));
        let until = std::time::Instant::now() + WAIT;
        let switched = || ask(&window, |app, _| !app.connecting && app.connected_host_id.as_deref() == Some("next"));
        while !switched() && std::time::Instant::now() < until {
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(switched(), "the window didn't connect to the host chosen next");
        // (Posted by the host left's stream as the window connected, before it let that go.)
        ask(&window, move |app, cx| app.message(Msg::Heard(left_conn, Box::new(ServerPush::AgentUpdated(working("c", "posted by the host left", 9)))), cx));
        let posted = |r: &String| r.contains("posted by the host left");
        assert!(!row(&window, "c").is_some_and(|r| posted(&r)), "a push the host left posted as the window connected was applied: {:?}", row(&window, "c"));
        left(ServerPush::AgentUpdated(working("x", "from the host left", 5)));
        assert!(comes_saying(&window, "y", "from the host now", || next(ServerPush::AgentUpdated(working("y", "from the host now", 5)))), "the host chosen next wasn't heard");
        assert_eq!(row(&window, "x"), None, "an agent the host left pushed was shown over the next host's");
        let listed = |r: &String| r.contains("as listed") || r.contains("listed again");
        let until = std::time::Instant::now() + WAIT;
        while !row(&window, "c").is_some_and(|r| listed(&r)) && std::time::Instant::now() < until {
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(row(&window, "c").is_some_and(|r| listed(&r)), "a push the host left posted as the window connected was applied over the next host's listing: {:?}", row(&window, "c"));
        window.close();
    }

    /// A window lists its host once as it connects, and the Token Pool's first answer,
    /// asked with that listing, doesn't list it again; Retry does. (Every connection to a
    /// host whose pool isn't the desktop's listed the host twice, the second time when the
    /// pool answered: a dozen requests more, and a listing that came under the asserts of
    /// tests where the machine had no `olo-pool` on PATH: heard-left-test.)
    #[test]
    fn a_host_is_listed_once_as_the_window_connects() {
        let _lint = olo_kit::lint::Lint::new();
        let dir = crate::test_dir::TestDir::new("listed-once-test");
        let sock = dir.join("d.sock");
        let _host = host(&sock, true, Vec::new(), Vec::new(), Vec::new());
        // (Its pool, asked through its shell: none there.)
        crate::transport::test_roads::shell_answers(&sock, |_| (true, "none\n".into()));
        let window = window_of(vec![local("box", &sock)]);
        // (Either listing's words: with the fault the second came before the first look.)
        let listed = |r: &String| r.contains("as listed") || r.contains("listed again");
        let until = std::time::Instant::now() + WAIT;
        while !row(&window, "a").is_some_and(|r| listed(&r)) && std::time::Instant::now() < until {
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(row(&window, "a").is_some_and(|r| listed(&r)), "the host wasn't listed");
        let until = std::time::Instant::now() + WAIT;
        while ask(&window, |app, _| app.pool_pane.stands.is_none()) && std::time::Instant::now() < until {
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(ask(&window, |app, _| app.pool_pane.stands.is_some()), "the host's pool wasn't asked how it stands");
        // (A second listing came within milliseconds of the pool's answer.)
        let until = std::time::Instant::now() + Duration::from_secs(1);
        while !row(&window, "a").is_some_and(|r| r.contains("listed again")) && std::time::Instant::now() < until {
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(row(&window, "a").is_some_and(|r| r.contains("as listed")), "the pool's first answer listed the host again: {:?}", row(&window, "a"));
        ask(&window, |app, cx| app.message(Msg::Providers(ProvidersMsg::Retry), cx));
        assert!(comes_saying(&window, "a", "listed again", || ()), "the pool's answer to Retry didn't list the host again");
        window.close();
    }

    /// Retry lists the host again even where the pool's answer to the connection comes
    /// after Retry was pressed: that answer, to an asking made again since, is passed over.
    /// (It was taken as the pane's answer, so Retry's own, the same, was no change, and
    /// Retry's listing was lost: retry-listing.)
    #[test]
    fn retry_lists_the_host_again_while_the_connections_answer_is_on_its_way() {
        let _lint = olo_kit::lint::Lint::new();
        let dir = crate::test_dir::TestDir::new("retry-listing-test");
        let sock = dir.join("d.sock");
        let _host = host(&sock, true, Vec::new(), Vec::new(), Vec::new());
        // (Its pool says none, each answer held till the test lets it go, in the order asked.)
        let (asked, asks) = std::sync::mpsc::channel::<()>();
        let (go, goes) = std::sync::mpsc::channel::<()>();
        let (asked, goes) = (Mutex::new(asked), Mutex::new(goes));
        crate::transport::test_roads::shell_answers(&sock, move |_| {
            let goes = goes.lock().unwrap();
            let _ = asked.lock().unwrap().send(());
            let _ = goes.recv();
            (true, "none\n".into())
        });
        let window = window_of(vec![local("box", &sock)]);
        let listed = |r: &String| r.contains("as listed") || r.contains("listed again");
        let until = std::time::Instant::now() + WAIT;
        while !row(&window, "a").is_some_and(|r| listed(&r)) && std::time::Instant::now() < until {
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(row(&window, "a").is_some_and(|r| r.contains("as listed")), "the host wasn't listed once: {:?}", row(&window, "a"));
        asks.recv_timeout(WAIT).expect("the host's pool wasn't asked how it stands as the window connected");
        ask(&window, |app, cx| app.message(Msg::Providers(ProvidersMsg::Retry), cx));
        go.send(()).unwrap();
        // (The connection's answer taken first, as where Retry's listing was lost.)
        std::thread::sleep(Duration::from_millis(200));
        go.send(()).unwrap();
        assert!(comes_saying(&window, "a", "listed again", || ()), "Retry's listing was lost to the connection's answer, which came after Retry was pressed");
        window.close();
    }
}

#[cfg(test)]
mod cant_reach {
    use super::*;

    /// The card saying the host can't be reached fits its page in every tile, on the
    /// smallest screen and on the layout lint's own, in every look at every scale, with the
    /// error of a socket in a long home folder (the layout lint's) or of a host over SSH that
    /// wraps to three lines: over the page's foot, and its buttons inside it and spaced as
    /// a row's are. (Faults: held at 520 points, it ran 5 to 19 points past the page's foot
    /// in a horizontal third, which the tiled check found whenever the seed's daemon
    /// answered late; its three buttons in one row ran Set Up Host… past a vertical third,
    /// and stood 20 and 17 points apart in a quarter: found-6.)
    #[test]
    fn the_card_saying_the_host_cant_be_reached_fits_every_tile() {
        crate::projects::test_host::alone_in("de", "cant_reach::the_card_saying_the_host_cant_be_reached_fits_every_tile");
        let mut lint = olo_kit::lint::Lint::new();
        // (Providers' tiles: the window's content in each, at 2× on 1280 × 800 and on the
        // lint's own 1512 × 982; a third of the height is where a page is shortest.)
        let tiles: &[(f32, f32)] = &[(1254.0, 226.0), (1486.0, 286.0), (618.0, 356.0), (734.0, 448.0), (406.0, 752.0), (484.0, 934.0)];
        let errors = [
            "cannot connect to /var/tmp/ui-lint-x7k2m9qd/home12/.armada-lint/armadad.sock: No such file or directory (os error 2)",
            "ssh sam@build-02.example.net:22: the connection was refused after the host's key was checked; it may not run sshd on that port, or a firewall between this computer and it turns connections away (os error 111)",
        ];
        let mut found = Vec::new();
        for error in errors {
            for &(w, h) in tiles {
                let options = WindowOptions::new("Olo Agent Armada", w, h);
                let shown = lint.window(&options, move |cx| {
                    // (No host in its config: with one, the window dials it as it opens, and the
                    // error it gets is shown in place of this one.)
                    let config = ClientConfig { hosts: Vec::new(), active_host_id: None, ..Default::default() };
                    let mut app = ArmadaApp::with_config(None, config, cx);
                    app.connection_error = Some(error.to_owned());
                    app
                });
                // (The window is the person's size, not its content's: its room at the foot
                // is its own. What runs out of its box or pane counts.)
                let shown = shown.into_iter().filter(|f| !(f.kind == "fit" && (f.text.contains("above its bottom") || f.text.contains("empty at the bottom"))));
                found.extend(shown.map(|f| olo_kit::lint::Found { text: format!("{w} × {h}, “{}…”: {}", &error[..24], f.text), ..f }));
            }
        }
        olo_kit::lint::assert_clean("the card saying the host can’t be reached", &found);
    }

    /// The card for a host whose key this computer has never seen fits its page in every
    /// tile, on the smallest screen and on the layout lint's own, in every look at every
    /// scale, in English and in German (its words longer: "Dieser Computer war noch nie mit
    /// … verbunden", "Diesem Host vertrauen"), for a host on SSH's port and for a long one
    /// on another: over the page's foot,
    /// its buttons inside it, and its fingerprint whole, wrapped where its line is too short
    /// (it is what is checked: cut, it can't be). (Faults: held at 560 points, in a
    /// horizontal third its buttons stood 41 points past the page's foot, 21 past the
    /// window's; in a vertical third its title ran past the window and its fingerprint was
    /// cut short: found-9.)
    #[test]
    fn the_card_for_a_host_never_met_fits_every_tile_its_fingerprint_whole() {
        use crate::projects::test_host::{alone_in, comes_to_show};
        // (In German, run alone in a process of its own, the language being the whole
        // process's; then here, in English.)
        let german = alone_in("de", "cant_reach::the_card_for_a_host_never_met_fits_every_tile_its_fingerprint_whole");
        let mut lint = olo_kit::lint::Lint::new();
        let tiles: &[(f32, f32)] = &[(1254.0, 226.0), (1486.0, 286.0), (618.0, 356.0), (734.0, 448.0), (406.0, 752.0), (484.0, 934.0)];
        let key = |host: &str, port: u16, kind: &str, fingerprint: &str| crate::transport::HostKey {
            host: host.into(),
            port,
            kind: kind.into(),
            fingerprint: fingerprint.into(),
            openssh: format!("ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAI{}", &fingerprint[7..]),
        };
        let keys = [
            key("build-02.example.net", 22, "ED25519", "SHA256:q3Vb7c1Ny0mXo8tKfW2pLr5dZgHs4aJe9uTiCvBnQkE"),
            key("ci-runner-west-17.lab.example.org", 2222, "ECDSA", "SHA256:Zx8mP2kR7vN4qL9sT1wY6bH3cJ5fD0gA8eU2iO4rK7m"),
        ];
        let (mut found, mut cut) = (Vec::new(), Vec::new());
        for key in &keys {
            for &(w, h) in tiles {
                let options = WindowOptions::new("Olo Agent Armada", w, h);
                let error = key.to_error();
                // (No host in its config: with one, the window dials it as it opens.)
                let build = move |cx: &mut Cx<ArmadaApp>| {
                    let config = ClientConfig { hosts: Vec::new(), active_host_id: None, ..Default::default() };
                    let mut app = ArmadaApp::with_config(None, config, cx);
                    app.connection_error = Some(error.clone());
                    app
                };
                // (The window is the person's size, not its content's: its room at the foot
                // is its own.)
                let shown = lint.window(&options, build.clone());
                let shown = shown.into_iter().filter(|f| !(f.kind == "fit" && (f.text.contains("above its bottom") || f.text.contains("empty at the bottom"))));
                found.extend(shown.map(|f| olo_kit::lint::Found { text: format!("{w} × {h}, {}: {}", key.host, f.text), ..f }));
                // (Its fingerprint as drawn: as many lines as its width needs.)
                let window = open_window(options, build);
                assert!(comes_to_show(&window, &key.fingerprint), "{w} × {h}: the card shows no fingerprint");
                // (The language is taken as the headless program starts, with the lint.)
                assert!(!german || olo_kit::words::tr("Trust This Host") != "Trust This Host", "not in German: no German catalog in Olo's data?");
                let nodes = olo_kit::lint::nodes(&window);
                let shown = nodes.iter().find(|n| n.name.as_deref() == Some(key.fingerprint.as_str())).expect("the fingerprint, by its words");
                let lines = (shown.height / (style::SMALL_SIZE * style::LINE_HEIGHT)).round().max(1.0);
                let needs = f32::from(style::text_width(SharedString::new(key.fingerprint.clone()), style::SMALL_SIZE, style::ui_font(FontWeight::NORMAL)));
                if shown.width * lines < needs - 0.5 {
                    cut.push(format!("{w} × {h}, {}: {lines} line(s) {:.1} wide for {needs:.1}", key.host, shown.width));
                }
                window.close();
            }
        }
        olo_kit::lint::assert_clean("the card for a host never met", &found);
        assert!(cut.is_empty(), "the fingerprint is cut: {cut:#?}");
    }
}

#[cfg(test)]
mod narrow_pages {
    use super::*;
    use crate::projects::test_host::{alone_in, ask, drawn_at, folded_shows};

    /// The Agent tab with no agent chosen (here as its host is reached) keeps its well's
    /// 48-point icon by the page's own width, its tabs folded into their pop-up or not: from
    /// 444 points of page, as unfolded, folded too. In Russian, as the other pages' parts
    /// are: run alone, in a process of its own. (Fault: folded, the page was told its own
    /// width and the well went compact, without its icon, 16 points of page later than
    /// unfolded: found-6.)
    #[test]
    fn the_agent_tabs_well_keeps_its_icon_at_the_pages_width_folded_or_not() {
        if !alone_in("ru", "narrow_pages::the_agent_tabs_well_keeps_its_icon_at_the_pages_width_folded_or_not") {
            return;
        }
        let _lint = olo_kit::lint::Lint::new();
        let title = olo_kit::words::tr("Connecting to Host…");
        let config = ClientConfig { hosts: Vec::new(), active_host_id: None, ..Default::default() };
        let window = olo_kit::open_window(WindowOptions::new("Olo Agent Armada", 640.0, 680.0), move |cx| ArmadaApp::with_config(None, config, cx));
        ask(&window, |app, cx| {
            app.connecting = true;
            app.tab = MainTab::Agent;
            cx.invalidate();
        });
        // (Where the well's title stands, with the icon over it: unfolded, in a page as tall.
        // Without the icon it stands its 52 points higher. The page's, right of the agents'
        // list, which says the same beside it.)
        let top = |nodes: &[olo_kit_base::commands::UiNode]| nodes.iter().filter(|n| n.name.as_deref() == Some(title)).max_by(|a, b| a.x.total_cmp(&b.x)).map(|n| n.y);
        let (wide, folded) = drawn_at(&window, 1060.0, |nodes| top(nodes).is_some());
        assert!(!folded, "the tabs are folded at 1060");
        let with_icon = top(&wide).unwrap();
        let keeps = |nodes: &[olo_kit_base::commands::UiNode]| top(nodes).is_some_and(|y| (y - with_icon).abs() < 20.0);
        folded_shows(&window, 680.0, &[(448.0, "the well's icon", &keeps)]);
        window.close();
    }
}

/// Chords pressed in the Agent tab's terminal, as a person presses them: what the menu bar
/// has goes by the terminal to the bar, what it keeps goes to its program as its lock lets it.
/// Each test runs alone, in a process of its own, as Olo Agent Armada (its id), once with a
/// Mac's keys (⌘, which app_server sends Olo's terminals as the right Ctrl with Shift) and
/// once with Windows' (Ctrl the command key): the keyboard's profile is the process's.
#[cfg(test)]
mod command_keys {
    use super::*;
    use crate::projects::test_host::ask;
    use olo_kit::{MouseButton, WindowHandle};
    use olo_protocol::shortcuts::{KeyboardProfile, Platform};
    use std::{sync::mpsc, time::Duration};

    const WAIT: Duration = Duration::from_secs(10);
    const KEYS: &str = "OLO_ARMADA_TEST_KEYS";

    /// The keys of the run of `test` this is, Olo Agent Armada's id and that platform's
    /// profile set; none in the run that starts them, once with a Mac's keys and once with
    /// Windows', each alone in a process of its own.
    fn keys_of_run(test: &str) -> Option<Platform> {
        if let Ok(keys) = std::env::var(KEYS) {
            let platform = if keys == "windows" { Platform::Windows } else { Platform::Mac };
            olo_kit_base::keys::set_app_id("olo.armada");
            olo_kit_base::keys::set(&KeyboardProfile::builtin(platform));
            return Some(platform);
        }
        for keys in ["mac", "windows"] {
            let out = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", test, "--nocapture", "--test-threads", "1"])
                .env(KEYS, keys)
                .env("OLO_LANGUAGE", "en")
                .output()
                .unwrap();
            let said = format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
            assert!(out.status.success() && said.contains("1 passed"), "with {keys}'s keys: {said}");
        }
        None
    }

    /// A window showing agent `a` (a `cli` one) in the Agent tab, no host connected (as
    /// while one connects), its terminal holding the keyboard; what is sent to its program,
    /// heard.
    fn on_agent(cli: CliKind) -> (WindowHandle<ArmadaApp>, mpsc::Receiver<PtyWrite>) {
        let config = ClientConfig { hosts: Vec::new(), active_host_id: None, ..Default::default() };
        let window = olo_kit::open_window(WindowOptions::new("Olo Agent Armada", 1060.0, 680.0), move |cx| ArmadaApp::with_config(None, config, cx));
        let (tx, typed) = mpsc::channel();
        ask(&window, move |app, cx| {
            app.connecting = true;
            app.pty_tx = tx;
            app.active_tree = Some("t".into());
            app.agents = vec![serde_json::from_value(serde_json::json!({ "agent_id": "a", "handle": "a", "tree_id": "t", "cli": cli, "cwd": "/var/tmp", "state": AgentState::Working, "updated_at": 0 })).unwrap()];
            app.choose_agent("a".into());
            app.sync_terminal_for_selected(cx);
            app.tab = MainTab::Agent;
            cx.invalidate();
        });
        to_terminal(&window);
        (window, typed)
    }

    /// The keyboard to the Agent tab's terminal, shown.
    fn to_terminal(window: &WindowHandle<ArmadaApp>) {
        ask(window, |app, cx| {
            app.tab = MainTab::Agent;
            app.terminal.focus(cx);
            cx.invalidate();
        });
        assert!(ask(window, |app, cx| app.terminal.is_focused(cx)), "the terminal hasn't the keyboard");
    }

    /// The command key's `chord` ("ctrl-shift-c", as the bar has it) pressed and let go as
    /// `platform`'s keys send it (a Mac's ⌘ comes with the right Ctrl, as app_server sends
    /// it), and the window still answering.
    fn press_command(window: &WindowHandle<ArmadaApp>, chord: &str, platform: Platform) {
        let chord = chord.to_owned();
        ask(window, move |_, cx| if platform == Platform::Mac { cx.headless_command_key(&chord) } else { cx.headless_key(&chord) })
            .recv_timeout(WAIT)
            .expect("the display thread takes the chord");
        ask(window, |_, _| ());
    }

    /// `chord` pressed and let go with the left Ctrl, the program's own on a Mac's keys.
    fn press(window: &WindowHandle<ArmadaApp>, chord: &'static str) {
        ask(window, move |_, cx| cx.headless_key(chord)).recv_timeout(WAIT).expect("the display thread takes the chord");
        ask(window, |_, _| ());
    }

    /// The chord a person presses for shortcut `s`.
    fn chord(s: &olo_kit_base::keys::Shortcut) -> String {
        let key = olo_kit::keys::key_name(s.key).expect("a key with a name");
        format!("{}{}{}{key}", if s.command { "ctrl-" } else { "" }, if s.alt { "alt-" } else { "" }, if s.shift { "shift-" } else { "" })
    }

    /// Each item of the window's menus that is on and has keys, by its chord, as the bar has
    /// them now (Close and Quit left out: they end the window, or the test).
    fn bar_chords(app: &mut ArmadaApp, cx: &mut Cx<ArmadaApp>) -> Vec<(String, String)> {
        fn walk(items: &[olo_kit::MenuItem], out: &mut Vec<(String, String)>) {
            for item in items {
                match item {
                    olo_kit::MenuItem::Action(a) if a.enabled && !matches!(a.command.as_str(), "close" | "quit") => {
                        if let Some(s) = a.shortcut {
                            out.push((chord(&s), a.command.to_string()));
                        }
                    }
                    olo_kit::MenuItem::Submenu(m) => walk(&m.items, out),
                    _ => {}
                }
            }
        }
        let mut menus = app.menus(cx);
        olo_kit::menu::resolve(&mut menus, true);
        let mut out = Vec::new();
        for m in &menus {
            walk(&m.items, &mut out);
        }
        out
    }

    /// The chord of the item for `command`, on now.
    fn chord_of(window: &WindowHandle<ArmadaApp>, command: &'static str) -> String {
        let chords = ask(window, bar_chords);
        chords.iter().find(|(_, c)| c == command).map(|(k, _)| k.clone()).unwrap_or_else(|| panic!("{command} isn't on: {chords:?}"))
    }

    /// The bytes sent to the program since last asked.
    fn sent(typed: &mpsc::Receiver<PtyWrite>) -> Vec<u8> {
        typed.try_iter().flat_map(|w| w.bytes).collect()
    }

    /// Each chord the bar has, pressed in the terminal, is the bar's, and its program is sent
    /// nothing of it; Ctrl+E, which no item has, is the program's where the lock lets it
    /// type: in each of the terminal's locks (an agent's locked and unlocked, a shell's, a
    /// fork's, an ended job's), the window living on. (Any chord pressed in the terminal ended
    /// the window's thread: the bar's menus, looked up from inside the terminal, read its
    /// lock while it was in use. Ben's report, v2026.12.10.2.)
    #[test]
    fn the_bars_chords_pressed_in_the_terminal_are_the_bars_in_each_lock() {
        let Some(platform) = keys_of_run("command_keys::the_bars_chords_pressed_in_the_terminal_are_the_bars_in_each_lock") else { return };
        let _lint = olo_kit::lint::Lint::new();
        let (window, typed) = on_agent(CliKind::Claude);
        let say = ask(&window, |app, _| match app.current_agent().map(|a| app.terminal_lock(&a)) {
            Some(Lock::Locked(say)) => say,
            other => panic!("an agent's terminal is locked: {other:?}"),
        });
        let locks = [
            ("locked", Lock::Locked(say.clone()), false),
            ("unlocked", Lock::Unlocked(say), true),
            ("a shell's", Lock::Open, true),
            ("a fork's", Lock::Fork, false),
            ("an ended job's", Lock::Ended { why: "The job has ended.".into(), was_live: true }, false),
        ];
        for (name, lock, types) in locks {
            let set = lock.clone();
            ask(&window, move |app, cx| app.terminal.update(cx, |t, cx| t.set_lock(set, cx)));
            to_terminal(&window);
            let chords = ask(&window, bar_chords);
            assert!(chords.iter().any(|(_, c)| c == "refresh"), "{name}: the bar's chords: {chords:?}");
            let _ = sent(&typed);
            for (chord, command) in &chords {
                press_command(&window, chord, platform);
                assert_eq!(sent(&typed), b"", "{name}: {command}'s {chord} was sent to the program");
                // (What it did undone where it moves the keyboard: another tab, a field.)
                let set = lock.clone();
                ask(&window, move |app, cx| app.terminal.update(cx, |t, cx| t.set_lock(set, cx)));
                to_terminal(&window);
            }
            assert!(!chords.iter().any(|(c, _)| c == "ctrl-e"), "Ctrl+E is an item's");
            press(&window, "ctrl-e");
            assert_eq!(sent(&typed), if types { b"\x05".to_vec() } else { Vec::new() }, "{name}: Ctrl+E");
        }
        window.close();
    }

    /// What `tools/dev/armada-copy-check` pressed by hand, until this: in a shell's terminal, Edit ▸
    /// Select All's and Copy's chords put its screen's words on the clipboard, and Paste's
    /// sends them to its program; Copy's with nothing selected is the program's Ctrl+C (its
    /// item off). With an agent's message field holding the keyboard, Edit ▸ Paste puts them
    /// in the field, and nothing in the terminal.
    #[test]
    fn the_terminals_edit_chords_copy_paste_and_interrupt() {
        let Some(platform) = keys_of_run("command_keys::the_terminals_edit_chords_copy_paste_and_interrupt") else { return };
        let _lint = olo_kit::lint::Lint::new();
        const WORD: &str = "copyme-123";
        let (window, typed) = on_agent(CliKind::Command);
        ask(&window, |app, cx| app.terminal.update(cx, |t, cx| t.write_vt(format!("$ echo {WORD}\r\n{WORD}\r\n$ ").as_bytes(), cx)));
        press_command(&window, &chord_of(&window, "terminal.select_all"), platform);
        let copy = chord_of(&window, "terminal.copy");
        press_command(&window, &copy, platform);
        let (tx, rx) = mpsc::channel();
        olo_kit::clipboard::paste_item(move |item| {
            let _ = tx.send(item.and_then(|i| i.text()));
        });
        let copied = rx.recv_timeout(WAIT).expect("the clipboard answers").unwrap_or_default();
        assert!(copied.contains(WORD), "copied {copied:?}");
        let _ = sent(&typed);
        press_command(&window, &chord_of(&window, "terminal.paste"), platform);
        let mut pasted = Vec::new();
        while !String::from_utf8_lossy(&pasted).contains(WORD) {
            match typed.recv_timeout(WAIT) {
                Ok(w) => pasted.extend(w.bytes),
                Err(_) => panic!("nothing pasted to the program: {:?}", String::from_utf8_lossy(&pasted)),
            }
        }
        // (A click in the terminal lets go of the selection.)
        let term = olo_kit::lint::nodes(&window).into_iter().find(|n| n.role == "Terminal").expect("its terminal is drawn");
        let at = point(px(term.x + term.width / 2.0), px(term.y + term.height / 2.0));
        ask(&window, move |_, cx| cx.headless_move(at, None, Default::default())).recv_timeout(WAIT).expect("the display thread takes the move");
        ask(&window, move |_, cx| cx.headless_button(at, MouseButton::Left, true)).recv_timeout(WAIT).expect("the display thread takes the press");
        ask(&window, move |_, cx| cx.headless_button(at, MouseButton::Left, false)).recv_timeout(WAIT).expect("the display thread takes the release");
        assert!(!ask(&window, |app, cx| app.terminal.read(cx).has_selection()), "a click lets go of the selection");
        let _ = sent(&typed);
        press_command(&window, &copy, platform);
        assert_eq!(sent(&typed), b"\x03", "Copy's chord with nothing selected: the program's Ctrl+C");
        window.close();
        // (An agent's message field with the keyboard: Edit ▸ Paste, as the menu gives it.)
        let (window, typed) = on_agent(CliKind::Claude);
        ask(&window, |app, cx| app.agent_message.field.focus(cx));
        assert!(ask(&window, |app, cx| app.agent_message.field.is_focused(cx)), "the message field hasn't the keyboard");
        ask(&window, |app, cx| app.command("terminal.paste", cx));
        let end = std::time::Instant::now() + WAIT;
        while !ask(&window, |app, cx| app.agent_message.field.read(cx).text().contains(WORD)) {
            assert!(std::time::Instant::now() < end, "Edit ▸ Paste put nothing in the message field");
            std::thread::sleep(Duration::from_millis(20));
        }
        assert_eq!(sent(&typed), b"", "Edit ▸ Paste with the field's keyboard sent the terminal's program something");
        window.close();
    }

    /// With an unlocked shell terminal shown in the Agent tab, Edit's Paste, Copy and Select All
    /// (both the app's shortcut chords on Mac and Windows profiles and the menu commands themselves)
    /// act on the focused search field (sidebar, Status ▸ Jobs, and Agent Screens), enable by the
    /// field's own selection and text, and never send a single byte to the terminal.
    #[test]
    fn edit_keys_and_menu_act_on_search_fields_and_never_reach_terminal() {
        let Some(platform) = keys_of_run("command_keys::edit_keys_and_menu_act_on_search_fields_and_never_reach_terminal") else { return };
        let _lint = olo_kit::lint::Lint::new();

        let put_clipboard = |text: &str| {
            olo_kit::clipboard::write(olo_kit::ClipboardItem::new_string(text.to_owned()));
            let (tx, rx) = mpsc::channel();
            olo_kit::clipboard::paste_item(move |item| {
                let _ = tx.send(item.and_then(|i| i.text()).unwrap_or_default());
            });
            assert_eq!(rx.recv_timeout(WAIT).expect("clipboard write settles"), text);
        };
        let read_clipboard = || -> String {
            let (tx, rx) = mpsc::channel();
            olo_kit::clipboard::paste_item(move |item| {
                let _ = tx.send(item.and_then(|i| i.text()).unwrap_or_default());
            });
            rx.recv_timeout(WAIT).expect("clipboard answers")
        };

        let config = ClientConfig { hosts: Vec::new(), active_host_id: None, ..Default::default() };
        let window = olo_kit::open_window(WindowOptions::new("Olo Agent Armada", 1060.0, 680.0), move |cx| ArmadaApp::with_config(None, config, cx));
        let (tx, typed) = mpsc::channel();
        let job: JobRecord = serde_json::from_value(serde_json::json!({
            "job_id": "lint",
            "tree_id": "t",
            "requested_by": "a",
            "name": "lint",
            "command": ["make", "lint"],
            "cwd": "/var/tmp",
            "status": "succeeded",
            "created_at": 1,
            "started_at": 1,
            "finished_at": 2
        }))
        .unwrap();
        let screens = vec![
            olo_rex_link::screen_wire::HostScreen {
                name: "web".into(),
                title: Some("web".into()),
                state: olo_rex_link::screen_wire::HostScreenState::Running,
                width: 1280,
                height: 800,
                scale: 1.0,
                sound: false,
                pid: None,
                started: Some(1),
                last_used: None,
                actions: None,
                controlled: false,
                owner: None,
                started_by: None,
            },
            olo_rex_link::screen_wire::HostScreen {
                name: "shop".into(),
                title: Some("shop".into()),
                state: olo_rex_link::screen_wire::HostScreenState::Running,
                width: 1280,
                height: 800,
                scale: 1.0,
                sound: false,
                pid: None,
                started: Some(1),
                last_used: None,
                actions: None,
                controlled: false,
                owner: None,
                started_by: None,
            },
        ];
        ask(&window, move |app, cx| {
            let user = UserIdentity { handle: "zoe".into(), email: String::new(), display_name: String::new(), auth_level: AuthLevel::LocalPeer { uid: 0 } };
            app.conn = Some(Arc::new(ArmadaConn::LocalUnix { sock_path: crate::test_dir::nowhere(), user, next_id: Default::default(), wait: crate::transport::ANSWER_WAIT }));
            app.status = Some(crate::projects::test_host::status(true));
            app.connecting = false;
            app.ever_connected = true;
            app.pty_tx = tx;
            app.active_tree = Some("t".into());
            app.trees = vec![TreeSummary {
                tree_id: "t".into(),
                name: "Website".into(),
                root_cwd: "/var/tmp".into(),
                owner_role_handle: None,
                lead: Some("a".into()),
                total_agents: 1,
                live_agents: 1,
                attention_count: 0,
                pins_wanting: 0,
            }];
            app.agents = vec![serde_json::from_value(serde_json::json!({
                "agent_id": "a", "handle": "a", "tree_id": "t", "cli": CliKind::Command, "role": TERMINAL_ROLE,
                "cwd": "/var/tmp", "state": AgentState::Working, "updated_at": 0
            }))
            .unwrap()];
            app.jobs = vec![job];
            app.screens_pane.seed_ready_for_test(screens);
            app.screens_listed(cx);
            app.choose_agent("a".into());
            app.sync_terminal_for_selected(cx);
            app.tab = MainTab::Agent;
            cx.invalidate();
        });
        ask(&window, |_, _| ());

        let menu_enabled = |cmd: &'static str| -> bool {
            ask(&window, move |app, cx| {
                app.menus(cx).iter().flat_map(|m| m.items.iter()).any(|item| matches!(item, olo_kit::MenuItem::Action(a) if a.command.as_str() == cmd && a.enabled))
            })
        };

        let check_search = |label: &'static str, read_text: fn(&ArmadaApp, &Cx<ArmadaApp>) -> String, read_sel: fn(&ArmadaApp, &Cx<ArmadaApp>) -> std::ops::Range<usize>| {
            let key_word = format!("{label}-key");
            let menu_word = format!("{label}-menu");
            let _ = sent(&typed);
            put_clipboard(&key_word);

            // Empty search field: Paste is enabled; Copy and Select All are disabled.
            assert!(menu_enabled("terminal.paste"), "{label}: Paste must be enabled when clipboard has text");
            assert!(!menu_enabled("terminal.copy"), "{label}: Copy must be disabled with no selection");
            assert!(!menu_enabled("terminal.select_all"), "{label}: Select All must be disabled when field is empty");

            // 1. App's Paste shortcut pastes into the field and sends nothing to the terminal.
            press_command(&window, &chord_of(&window, "terminal.paste"), platform);
            let end = std::time::Instant::now() + WAIT;
            while ask(&window, move |app, cx| read_text(app, cx)) != key_word {
                assert!(std::time::Instant::now() < end, "{label}: Paste chord put nothing in search field (got {:?})", ask(&window, move |app, cx| read_text(app, cx)));
                std::thread::sleep(Duration::from_millis(20));
            }
            assert_eq!(sent(&typed), b"", "{label}: Paste chord leaked bytes to the terminal");
            assert!(menu_enabled("terminal.select_all"), "{label}: Select All must enable once search has text");
            assert!(!menu_enabled("terminal.copy"), "{label}: Copy must stay disabled before selection");

            // 2. App's Select All shortcut selects the search field text and sends nothing to the terminal.
            press_command(&window, &chord_of(&window, "terminal.select_all"), platform);
            assert_eq!(ask(&window, move |app, cx| read_sel(app, cx)), 0..key_word.len(), "{label}: Select All chord did not select search text");
            assert!(menu_enabled("terminal.copy"), "{label}: Copy must enable once search text is selected");
            assert_eq!(sent(&typed), b"", "{label}: Select All chord leaked bytes to the terminal");

            // 3. App's Copy shortcut copies the search field's selection and sends nothing to the terminal.
            put_clipboard("overwrite-before-copy");
            press_command(&window, &chord_of(&window, "terminal.copy"), platform);
            assert_eq!(read_clipboard(), key_word, "{label}: Copy chord did not copy search text");
            assert_eq!(sent(&typed), b"", "{label}: Copy chord leaked bytes to the terminal");

            // 4. Edit menu commands directly: Select All, Copy, then Paste replacing the selection.
            put_clipboard("overwrite-before-menu-copy");
            ask(&window, |app, cx| {
                app.command("terminal.select_all", cx);
                app.command("terminal.copy", cx);
            });
            assert_eq!(read_clipboard(), key_word, "{label}: Edit ▸ Copy menu did not copy search text");
            put_clipboard(&menu_word);
            ask(&window, |app, cx| app.command("terminal.paste", cx));
            let end = std::time::Instant::now() + WAIT;
            while ask(&window, move |app, cx| read_text(app, cx)) != menu_word {
                assert!(std::time::Instant::now() < end, "{label}: Edit ▸ Paste menu did not replace search text (got {:?})", ask(&window, move |app, cx| read_text(app, cx)));
                std::thread::sleep(Duration::from_millis(20));
            }
            assert_eq!(sent(&typed), b"", "{label}: Edit menu commands leaked bytes to the terminal");
        };

        // Case 1: Sidebar search with unlocked Agent terminal shown.
        ask(&window, |app, cx| {
            app.tab = MainTab::Agent;
            app.message(Msg::RunCommand("edit.find".into()), cx);
        });
        ask(&window, |_, _| ());
        assert!(ask(&window, |app, cx| app.sidebar_search.read(cx).is_focused(cx)));
        check_search(
            "sidebar",
            |app, cx| app.sidebar_search.read(cx).text(cx).to_owned(),
            |app, cx| app.sidebar_search.read(cx).field().read(cx).selection(),
        );
        // Clear sidebar query before switching tabs.
        ask(&window, |app, cx| app.message(Msg::SidebarFiltered(String::new()), cx));

        // Case 2: Status -> Jobs search.
        ask(&window, |app, cx| {
            app.tab = MainTab::Board;
            app.board_pane.view = crate::board::BoardView::Jobs;
            cx.invalidate();
        });
        ask(&window, |_, _| ());
        ask(&window, |app, cx| app.message(Msg::RunCommand("edit.find".into()), cx));
        ask(&window, |_, _| ());
        assert!(ask(&window, |app, cx| app.jobs_pane.search_focused(cx)));
        check_search(
            "jobs",
            |app, cx| app.jobs_pane.search_view().read(cx).text(cx).to_owned(),
            |app, cx| app.jobs_pane.search_view().read(cx).field().read(cx).selection(),
        );

        // Case 3: Agent Screens search (Select All must select search text, not all screens).
        ask(&window, |app, cx| {
            app.tab = MainTab::Screens;
            cx.invalidate();
        });
        ask(&window, |_, _| ());
        ask(&window, |app, cx| app.message(Msg::RunCommand("edit.find".into()), cx));
        ask(&window, |_, _| ());
        assert!(ask(&window, |app, cx| app.screens_pane.search_focused(cx)));
        check_search(
            "screens",
            |app, cx| app.screens_pane.search_view().read(cx).text(cx).to_owned(),
            |app, cx| app.screens_pane.search_view().read(cx).field().read(cx).selection(),
        );
        assert!(ask(&window, |app, _| app.screens_pane.selected_count() <= 1), "Select All in Screens search must not select all screens in the list");
        window.close();
    }
}

/// Focused text or search field targeted by Edit ▸ Copy, Paste, and Select All.
enum EditTarget<'a> {
    Field(&'a Child<TextField>),
    Search(&'a Child<olo_kit::search::SearchField>),
}

impl EditTarget<'_> {
    fn edit_state(&self, cx: &Cx<ArmadaApp>) -> (bool, bool, bool) {
        let f = match self {
            Self::Field(field) => field.read(cx),
            Self::Search(search) => search.read(cx).field().read(cx),
        };
        (!f.selection().is_empty(), olo_kit::clipboard::has_text(), !f.text().is_empty())
    }

    fn copy(&self, cx: &mut Cx<ArmadaApp>) {
        match self {
            Self::Field(field) => field.update(cx, |f, _| f.copy_to_clipboard()),
            Self::Search(search) => search.update(cx, |s, cx| s.field().update(cx, |f, _| f.copy_to_clipboard())),
        }
    }

    fn paste(&self, cx: &mut Cx<ArmadaApp>) {
        match self {
            Self::Field(field) => field.update(cx, |f, cx| f.paste_from_clipboard(cx)),
            Self::Search(search) => search.update(cx, |s, cx| s.field().update(cx, |f, cx| f.paste_from_clipboard(cx))),
        }
    }

    fn select_all(&self, cx: &mut Cx<ArmadaApp>) {
        match self {
            Self::Field(field) => field.update(cx, |f, cx| f.select_all_text(cx)),
            Self::Search(search) => search.update(cx, |s, cx| s.field().update(cx, |f, cx| f.select_all_text(cx))),
        }
    }
}

#[cfg(test)]
mod terminal_typing_and_status_tests {
    use super::*;
    use std::sync::atomic::Ordering;
    use std::sync::mpsc;
    use std::time::Duration;

    /// Hang guard shared by every test in this module: bounds a broken build from hanging
    /// forever; no test passes or fails by elapsed wall time.
    const TEST_HANG_GUARD: Duration = Duration::from_secs(60);

    fn wait_acked(rx: &mpsc::Receiver<TypingTold>, target: u64) {
        let deadline = std::time::Instant::now() + TEST_HANG_GUARD;
        let mut max_acked = 0u64;
        while max_acked < target {
            let left = deadline.saturating_duration_since(std::time::Instant::now());
            assert!(!left.is_zero(), "timed out waiting for typed={target} to be answered (last={max_acked})");
            match rx.recv_timeout(left) {
                Ok(TypingTold::Answered(_, _, _, n)) => max_acked = max_acked.max(n),
                Ok(TypingTold::Lost(_)) => panic!("unexpected TypingTold::Lost before target={target}"),
                Ok(_) => {}
                Err(_) => panic!("timed out waiting for typed={target} to be answered (last={max_acked})"),
            }
        }
    }

    fn key_write(byte: u8, typed: u64) -> PtyWrite {
        PtyWrite {
            tree_id: "site".into(),
            handle: "term-1".into(),
            bytes: vec![byte],
            typed,
            pty_id: Some("pty-1".into()),
            host: "test-host".into(),
            revoked: None,
            keys: Vec::new(),
        }
    }

    /// The first key reached the old connection but has no reply.
    /// The second waits for a connection. Neither may go to the new one.
    #[test]
    fn a_denied_terminal_cannot_send_queued_or_retried_keys() {
        use crate::transport::test_rpc::{MockRpcController, local_conn};

        let dir = crate::test_dir::TestDir::new("keys-before");
        let before = MockRpcController::new();
        before.set_hold_replies(true);
        let slot = TypingSlot::new();
        slot.set(Some((local_conn(&dir, before.clone()), "test-host".into())));
        let (events, heard) = mpsc::channel();
        let tx = pty_writer_with(slot.clone(), "writer".into(), TEST_HANG_GUARD, move |ev| {
            let _ = events.send(ev);
        });
        let mut copy = term_sync::TermSync::default();
        let input = Some(copy.input());
        tx.send(PtyWrite { revoked: input.clone(), ..key_write(b'a', 1) }).unwrap();
        before.wait_until("the first key before any reply", TEST_HANG_GUARD, |c| c.bytes_on_stream(1) == b"a");
        slot.set(None);
        tx.send(PtyWrite { revoked: input, ..key_write(b'b', 2) }).unwrap();
        while !matches!(heard.recv_timeout(TEST_HANG_GUARD).unwrap(), TypingTold::Went(_, _, _, 2)) {}
        copy.deny();
        before.set_hold_replies(false);

        let next = crate::test_dir::TestDir::new("keys-after");
        let after = MockRpcController::new();
        slot.set(Some((local_conn(&next, after.clone()), "test-host".into())));
        let ask = copy.ask().unwrap();
        copy.answered(ask, term_sync::Answer::Snapshot { pty_id: "pty-1".into(), seq: Some(4), bytes: Vec::new() });
        tx.send(PtyWrite { revoked: Some(copy.input()), ..key_write(b'c', 3) }).unwrap();
        wait_acked(&heard, 3);
        assert_eq!(after.bytes_on_stream(1), b"c");
    }

    /// Exercises pipelining (all N keys on stream #1 before reply #1 is sent), mid-stream
    /// break recovery after K answers (remaining unacknowledged seqs resent once each in
    /// order on stream #2, daemon PTY deduplicates to exact N keys), and normal one-by-one
    /// typing reusing the open stream with zero resends.
    fn assert_pipeline_and_break_recovery(conn: Arc<ArmadaConn>, ctrl: Arc<crate::transport::test_rpc::MockRpcController>, first_word: &[u8], second_word: &[u8]) {
        assert_eq!(first_word.len(), 5);
        ctrl.set_hold_replies(true);
        ctrl.set_break_after_answers(2);

        let slot = TypingSlot::new();
        slot.set(Some((conn, "test-host".into())));
        let (told_tx, told_rx) = mpsc::channel();
        let tx = pty_writer_with(slot, "test-writer-146".into(), TEST_HANG_GUARD, move |ev| {
            let _ = told_tx.send(ev);
        });

        // Send N=5 keys one by one while ALL replies are held: every key must hit stream #1
        // before reply #1 is released (stop-and-wait blocks at key #2 and fails here).
        for (idx, &b) in first_word.iter().enumerate() {
            let want = idx + 1;
            tx.send(key_write(b, want as u64)).unwrap();
            ctrl.wait_until(&format!("pipelined key #{want} on stream #1 before any reply"), TEST_HANG_GUARD, |c| c.bytes_on_stream(1).len() >= want);
        }
        assert_eq!(ctrl.streams_opened.load(Ordering::SeqCst), 1, "all N pipelined keys must share 1 stream");
        assert_eq!(ctrl.bytes_on_stream(1), first_word, "all N keys must arrive in order before first answer");
        assert_eq!(ctrl.seqs_on_stream(1), vec![1, 2, 3, 4, 5]);

        // Release replies: stream #1 answers seq 1 & 2, then breaks. Writer opens stream #2
        // and resends seq 3, 4, 5 once each in order.
        ctrl.set_hold_replies(false);
        wait_acked(&told_rx, 5);
        assert_eq!(ctrl.streams_opened.load(Ordering::SeqCst), 2, "stream break must open stream #2");
        assert_eq!(ctrl.seqs_on_stream(2), vec![3, 4, 5], "only unacknowledged seqs 3..=5 may be resent on stream #2");
        assert_eq!(ctrl.pty_bytes(), first_word, "daemon PTY must receive exact N keys in order with zero duplicates");

        // Now send M keys one at a time normally: each answered as it comes, zero resends,
        // still reusing stream #2.
        for (idx, &b) in second_word.iter().enumerate() {
            let typed = (first_word.len() + idx + 1) as u64;
            tx.send(key_write(b, typed)).unwrap();
            wait_acked(&told_rx, typed);
        }
        assert_eq!(ctrl.streams_opened.load(Ordering::SeqCst), 2, "normal typing must keep reusing stream #2");
        let expected_stream2: Vec<u64> = (3..=(first_word.len() + second_word.len()) as u64).collect();
        assert_eq!(ctrl.seqs_on_stream(2), expected_stream2, "no key sent twice during normal typing");
        let mut all = first_word.to_vec();
        all.extend_from_slice(second_word);
        assert_eq!(ctrl.pty_bytes(), all);
    }

    /// Local Unix road: pipelining without waiting, stream break recovery after K answers,
    /// normal one-by-one typing with zero resends, and blackhole overdue recovery via the RTT
    /// rule (well under the old 10 s timeout).
    #[test]
    fn pty_writer_pipelines_over_local_unix_and_recovers_on_break_and_overdue() {
        let dir = crate::test_dir::TestDir::new("pty-pipe-local");
        let ctrl = crate::transport::test_rpc::MockRpcController::new();
        let conn = crate::transport::test_rpc::local_conn(&dir, ctrl.clone());
        assert_pipeline_and_break_recovery(conn, ctrl, b"abcde", b"fghi");

        // Check pipe_reply_wait formula bounds (floor 2 s steady / 4 s opening, cap 10 s).
        assert_eq!(pipe_reply_wait(Duration::from_millis(1), false), Duration::from_secs(2));
        assert_eq!(pipe_reply_wait(Duration::from_millis(100), false), Duration::from_secs(2));
        assert_eq!(pipe_reply_wait(Duration::from_millis(400), false), Duration::from_millis(2600));
        assert_eq!(pipe_reply_wait(Duration::from_millis(700), false), Duration::from_millis(4200));
        assert_eq!(pipe_reply_wait(Duration::from_secs(2), false), Duration::from_secs(10));
        assert_eq!(pipe_reply_wait(Duration::from_millis(10), true), Duration::from_secs(4));
        assert_eq!(pipe_reply_wait(Duration::from_secs(2), true), Duration::from_secs(10));

        // Overdue blackhole test: stream #1 answers seq 1, then drops seq 2's reply without
        // closing the socket. Writer detects overdue stream by pipe_reply_wait (2 s floor),
        // opens stream #2, and resends seq 2 once.
        let dir2 = crate::test_dir::TestDir::new("pty-pipe-overdue");
        let ctrl2 = crate::transport::test_rpc::MockRpcController::new();
        ctrl2.set_blackhole_after_answers(1);
        let conn2 = crate::transport::test_rpc::local_conn(&dir2, ctrl2.clone());
        let slot = TypingSlot::new();
        slot.set(Some((conn2, "test-host".into())));
        let (told_tx, told_rx) = mpsc::channel();
        let tx = pty_writer_with(slot, "test-writer-overdue".into(), TEST_HANG_GUARD, move |ev| {
            let _ = told_tx.send(ev);
        });
        tx.send(key_write(b'x', 1)).unwrap();
        wait_acked(&told_rx, 1);
        tx.send(key_write(b'y', 2)).unwrap();
        wait_acked(&told_rx, 2);
        assert_eq!(ctrl2.streams_opened.load(Ordering::SeqCst), 2, "overdue stream must open a fresh stream");
        assert_eq!(ctrl2.seqs_on_stream(1), vec![1, 2]);
        assert_eq!(ctrl2.seqs_on_stream(2), vec![2], "only overdue seq 2 resent on stream #2");
        assert_eq!(ctrl2.pty_bytes(), b"xy");
    }

    /// Remote SSH road (in-process `russh::server`, no `/usr/bin/sshd`, no `~/.ssh`):
    /// pipelines N keys onto one SSH channel before the first reply, recovers on mid-stream
    /// channel close after K answers, and reuses the channel with zero resends thereafter.
    #[test]
    fn pty_writer_pipelines_over_in_process_ssh_and_recovers_on_break() {
        let ctrl = crate::transport::test_rpc::MockRpcController::new();
        let conn = crate::transport::test_rpc::ssh_conn(ctrl.clone());
        assert_pipeline_and_break_recovery(conn, ctrl, b"hello", b"1234");
    }

    /// Remote QUIC road (in-process CNSA 2.0 `quinn` server): pipelines N keys onto one
    /// persistent bidirectional QUIC stream (`AUTH token RPC` sent once) before the first
    /// reply, recovers on stream finish after K answers, and reuses the stream thereafter.
    #[test]
    fn pty_writer_pipelines_over_in_process_quic_and_recovers_on_break() {
        let ctrl = crate::transport::test_rpc::MockRpcController::new();
        let conn = crate::transport::test_rpc::quic_conn(ctrl.clone());
        assert_pipeline_and_break_recovery(conn, ctrl, b"world", b"5678");
    }

    /// Request 147: every live state of a person's terminal (`role == TERMINAL_ROLE`) draws a
    /// green dot (`StatusMark::Healthy`, never the turning ring `StatusMark::Busy`), exited 0 /
    /// stopped / done / unknown draw grey (`StatusMark::Off`), non-zero exit draws red
    /// (`StatusMark::Error`), and its subtitle says "running" or "running in FOLDER" (never
    /// "working"), while a working agent still draws the turning ring and says "working".
    #[test]
    fn live_terminal_draws_green_dot_and_running_label_while_working_agent_turns() {
        let make_view = |handle: &str, role: Option<&str>, cli: CliKind, cwd: &str, state: AgentState| -> AgentView {
            serde_json::from_value(serde_json::json!({
                "agent_id": handle,
                "handle": handle,
                "tree_id": "site",
                "role": role,
                "cli": cli,
                "cwd": cwd,
                "state": state,
                "has_pty": true,
                "updated_at": 0,
            }))
            .unwrap()
        };

        let root = Some("/home/dana/src/site");
        let live_states = [
            AgentState::Starting,
            AgentState::Working,
            AgentState::Idle,
            AgentState::Draining { acked: false, requested_at: 0 },
            AgentState::Draining { acked: true, requested_at: 0 },
        ];
        for state in &live_states {
            let term = make_view("term-1", Some(TERMINAL_ROLE), CliKind::Command, "/home/dana/src/site", state.clone());
            assert_eq!(agent_state_mark(&term), StatusMark::Healthy, "live terminal in {state:?} must show green dot, never spinner");
            let (line, _) = agent_line_in(&term, root);
            assert!(!line.contains("working"), "terminal in {state:?} must never say working: {line:?}");
        }

        // Ended / unknown terminal states: grey for 0/stopped/done/unknown, red for non-zero exit.
        for state in [AgentState::Exited { code: 0 }, AgentState::Stopped, AgentState::Done, AgentState::Unknown { reason: "gone".into() }] {
            let term = make_view("term-1", Some(TERMINAL_ROLE), CliKind::Command, "/home/dana/src/site", state.clone());
            assert_eq!(agent_state_mark(&term), StatusMark::Off, "ended/unknown terminal in {state:?} must be grey");
        }
        let failed = make_view("term-1", Some(TERMINAL_ROLE), CliKind::Command, "/home/dana/src/site", AgentState::Exited { code: 1 });
        assert_eq!(agent_state_mark(&failed), StatusMark::Error);

        // Live terminal subtitle: "running" in project root, "running in FOLDER" in another folder.
        let term_root = make_view("term-1", Some(TERMINAL_ROLE), CliKind::Command, "/home/dana/src/site", AgentState::Working);
        assert_eq!(agent_subline_in(&term_root, root), "running");
        assert_eq!(agent_state_word(&term_root), "running");

        let term_sub = make_view("term-2", Some(TERMINAL_ROLE), CliKind::Command, "/home/dana/src/site/docs", AgentState::Working);
        assert_eq!(agent_subline_in(&term_sub, root), "running in docs");
        assert_eq!(agent_state_word(&term_sub), "running");

        let term_slash = make_view("term-3", Some(TERMINAL_ROLE), CliKind::Command, "/home/dana/src/site/crates/kit/", AgentState::Working);
        assert_eq!(agent_subline_in(&term_slash, root), "running in kit");

        // Non-terminal working agent still turns (`StatusMark::Busy`) and says "working".
        let working_agent = make_view("builder-1", None, CliKind::Claude, "/home/dana/src/site", AgentState::Working);
        assert_eq!(agent_state_mark(&working_agent), StatusMark::Busy);
        assert_eq!(agent_subline_in(&working_agent, root), "working");

        let idle_agent = make_view("lead", Some("lead"), CliKind::Claude, "/home/dana/src/site", AgentState::Idle);
        assert_eq!(agent_state_mark(&idle_agent), StatusMark::Healthy);

        // Verify live window rendering: sidebar labels and Fleet turning overlay exclusion.
        let _lint = olo_kit::lint::Lint::new();
        let dir = crate::test_dir::TestDir::new("term-mark-ui");
        let conn = crate::transport::test_rpc::local_conn(&dir, crate::transport::test_rpc::MockRpcController::new());
        let config = ClientConfig { hosts: Vec::new(), active_host_id: None, ..Default::default() };
        let window = olo_kit::open_window(WindowOptions::new("Olo Agent Armada", 1060.0, 680.0), move |cx| ArmadaApp::with_config(None, config, cx));
        let (done_tx, done_rx) = mpsc::channel();
        window.update(move |app, cx| {
            app.conn = Some(conn);
            app.trees = vec![TreeSummary {
                tree_id: "site".into(),
                name: "site".into(),
                root_cwd: "/home/dana/src/site".into(),
                owner_role_handle: Some("lead".into()),
                lead: Some("lead".into()),
                total_agents: 4,
                live_agents: 4,
                attention_count: 0,
                pins_wanting: 0,
            }];
            app.active_tree = Some("site".into());
            app.agents = vec![idle_agent.clone(), working_agent.clone(), term_root.clone(), term_sub.clone()];
            app.choose_agent("term-1".into());
            app.keep_agent_row();
            app.tab = MainTab::Agent;
            cx.invalidate();
            cx.after_flush(move |_| {
                let _ = done_tx.send(());
            });
        });
        done_rx.recv_timeout(TEST_HANG_GUARD).unwrap();

        let nodes = olo_kit::lint::nodes(&window);
        let labels: Vec<String> = nodes.iter().filter_map(|n| n.name.clone()).collect();
        assert!(labels.iter().any(|l| l.contains("term-1") && l.contains("running") && !l.contains("working")), "term-1 sidebar row wrong: {labels:?}");
        assert!(labels.iter().any(|l| l.contains("term-2") && l.contains("running in docs") && !l.contains("working")), "term-2 sidebar row wrong: {labels:?}");
        assert!(labels.iter().any(|l| l.contains("builder-1") && l.contains("working")), "builder-1 sidebar row wrong: {labels:?}");

        // Fleet turning list must include working_agent and exclude both live terminals.
        let (turn_tx, turn_rx) = mpsc::channel();
        window.update(move |app, cx| {
            let turning: Vec<String> = app.agents.iter().filter(|a| agent_state_mark(a) == StatusMark::Busy).map(|a| a.handle.clone()).collect();
            cx.after_flush(move |_| {
                let _ = turn_tx.send(turning);
            });
        });
        let turning = turn_rx.recv_timeout(TEST_HANG_GUARD).unwrap();
        assert_eq!(turning, vec!["builder-1".to_owned()], "live terminals must not appear in Fleet turning list");
        window.close();
    }
}
