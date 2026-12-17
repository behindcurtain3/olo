//! Saved hosts and the operator identity shared by all of them.

use std::sync::Arc;

use olo_kit::{
    Child, Cx, Element, FontWeight, InteractiveElement as _, IntoElement as _, Painter, ParentElement as _, SharedString, Styled as _, View, WindowOptions, div, metrics as m, open_window, px, style, theme,
    search::{SearchEvent, SearchField},
    widgets::{
        BBox, Button, Cell, CheckBox, Column, ColumnListView, ListModel, MenuField, StringView, TabView, TextControl, TextField, TextFieldEvent, button_row, button_width, divider_for, inline_error,
    },
};

use crate::config::{HostEntry, LocalUserConfig, SshAuth};
use crate::host_wizard::{HostDeprovisionWizard, HostSetupWizard};

#[derive(Clone)]
pub enum Change {
    Save,
    Connect,
    Disconnect(String),
    Deprovisioned(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HostState {
    Connected,
    Connecting,
    Unreachable(String),
    Disconnected,
}

pub type OnHostsUpdated = Arc<dyn Fn(Vec<HostEntry>, Option<String>, LocalUserConfig, Change) + Send + Sync>;

fn state_widths() -> (f32, f32) {
    let status = divider_for(&["Status", "Connecting…", "Connected", "Unreachable", "Disconnected"]) + m::SPACING;
    let containers = divider_for(&["Containers", "Unavailable", "Ready", "Unknown"]) + m::SPACING;
    (status, containers)
}

/// Leave room for both names when translated states take more space than the buttons.
fn dialog_width() -> f32 {
    let left = ["Set Up New Host…", "Edit Host…", "Disconnect"].iter().map(|label| button_width(label, false)).sum::<f32>();
    let right = Button::new("More Actions").menu().natural_width();
    let actions = left + right + 2.0 * m::TIGHT + m::SPACING;
    let (status, containers) = state_widths();
    let names = divider_for(&["Host", "Connection", "Local socket", "This Computer"]).max(168.0);
    let list = names * 2.0 + status + containers + olo_kit::widgets::SCROLL_BAR + 4.0;
    (actions.max(list) + 4.0 * m::WINDOW_INSET).max(624.0).ceil()
}

/// The heading and rule used between groups of fields in Armada dialogs.
pub(super) fn group_title(label: impl Into<SharedString>) -> Element {
    let title = olo_kit::words::of(label);
    let width = f32::from(style::text_width(title.clone(), style::PLAIN_SIZE, style::ui_font(FontWeight::BOLD))).ceil();
    div().w_full().flex().flex_row().items_center().gap(px(m::SPACING))
        .child(div().w(px(width)).min_w_0().child(StringView::new(title).bold(true).cut(true)))
        .child(div().flex_1().min_w_0().child(crate::shell::rule())).into_element()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum EditAuthKind {
    Auto,
    Agent,
    OpRef,
    KeyFile,
}

impl EditAuthKind {
    const ALL: [EditAuthKind; 4] = [EditAuthKind::Auto, EditAuthKind::Agent, EditAuthKind::OpRef, EditAuthKind::KeyFile];

    fn labels() -> Vec<SharedString> {
        vec![olo_kit::words::tr("Auto (SSH Agent or ~/.ssh)").into(), olo_kit::words::tr("SSH Agent (Olo Passwords / 1Password)").into(), olo_kit::words::tr("1Password / Olo Passwords (op://)").into(), olo_kit::words::tr("Private Key File").into()]
    }

    fn from_auth(auth: &SshAuth) -> Self {
        match auth {
            SshAuth::Auto => Self::Auto,
            SshAuth::Agent { .. } => Self::Agent,
            SshAuth::OpRef { .. } => Self::OpRef,
            SshAuth::KeyFile { .. } => Self::KeyFile,
        }
    }

    fn index(self) -> usize {
        Self::ALL.iter().position(|k| *k == self).unwrap_or(0)
    }
}

#[derive(Clone)]
enum DialogMode {
    List,
    Edit { host_id: String, auth_kind: EditAuthKind, ssh_keys: bool },
}

#[derive(Clone)]
pub enum ManageHostsMsg {
    Tab(usize),
    Filter,
    Selected,
    /// A file panel for the key file of the host being edited, and the file chosen in it.
    ChooseKeyFile,
    KeyFileChosen(String),
    OpenSetupWizard,
    /// The wizard for the host selected: updated, mended or set up anew.
    SetUpAgain,
    /// The wizard for the host selected, Take Back ticked: the passwordless sudo an earlier
    /// Set Up gave its agents' account.
    TakeBackSudo,
    WizardSaved(Box<HostEntry>, LocalUserConfig),
    OpenDeprovisionWizard,
    WizardDeprovisioned(String),
    StartEdit,
    EditAuthChanged(usize),
    /// Whether the host's programs may ask for the person's SSH keys ([`HostEntry::ssh_keys`]).
    EditSshKeys(bool),
    SaveEdit,
    CancelEdit,
    AskRemove,
    ConfirmRemove,
    CancelRemove,
    ConnectSelected,
    DisconnectSelected,
    SaveIdentityAndClose,
    FieldChanged,
    Close,
}

pub struct ManageHostsDialog {
    /// Its width ([`dialog_width`]).
    width: f32,
    hosts: Vec<HostEntry>,
    active_host_id: Option<String>,
    connected_host_id: Option<String>,
    states: std::collections::HashMap<String, HostState>,
    /// The connected host's daemon says agents there can't run containers: the account's
    /// podman service isn't on (Set Up Again offers it, and only what is missing).
    containers: Option<bool>,
    /// The window's settings file didn't read, and nothing is saved over it until the person
    /// starts fresh (found-7): Save and Save Changes are off, and not the default, and say
    /// why.
    settings_held: bool,
    list: ListModel,
    identity_tab: bool,
    saved: LocalUserConfig,
    search: Child<SearchField>,
    // Row numbers refer to this filtered index, never directly to hosts.
    visible: Vec<usize>,
    mode: DialogMode,
    pending_remove: Option<String>,

    // Edit-host fields
    edit_label: Child<TextField>,
    edit_address: Child<TextField>,
    edit_op_ref: Child<TextField>,
    edit_key_file: Child<TextField>,

    // Operator identity fields
    handle: Child<TextField>,
    email: Child<TextField>,
    display_name: Child<TextField>,

    error: Option<String>,
    on_updated: OnHostsUpdated,
}

/// The connection as Manage Hosts shows it: the host the app is on, the one it is
/// connected to, whether it is connecting, what stood in the way, and whether its daemon
/// says agents there can't run containers.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct HostsConnection {
    pub active_host_id: Option<String>,
    pub connected_host_id: Option<String>,
    pub states: std::collections::HashMap<String, HostState>,
    pub containers: Option<bool>,
    pub settings_held: bool,
}

/// Only the visible page, selection and edits go through the window handoff.
/// The new process reads the saved hosts and identity from its settings.
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub(super) struct Draft {
    identity_tab: bool,
    search: String,
    selected: Option<String>,
    handle: Option<String>,
    email: Option<String>,
    display_name: Option<String>,
}

struct ManageHostsInit {
    width: f32,
    hosts: Vec<HostEntry>,
    connection: HostsConnection,
    user: LocalUserConfig,
}

impl ManageHostsDialog {
    pub fn open(hosts: Vec<HostEntry>, connection: HostsConnection, user: LocalUserConfig, on_updated: OnHostsUpdated) -> olo_kit::WindowHandle<Self> {
        let width = dialog_width();
        let init = ManageHostsInit { width, hosts, connection, user };
        // (Fixed: it follows what it shows down as well as up, the list and the form of a
        // host being of two heights.)
        let opts = WindowOptions { fixed: true, ..WindowOptions::new("Manage Hosts", width, 120.0).dialog().child() };
        open_window(opts, move |cx| Self::new(init, on_updated, cx))
    }

    /// The connection is another than the list shows: which host the app is on, whether it
    /// is connected to it or still connecting, and what stood in the way. The app tells an
    /// open dialog (the list said what was so when it was opened: "Connecting…" for good
    /// when opened a moment early, "Connected" after the host was gone).
    pub fn connection_changed(&mut self, connection: HostsConnection, cx: &mut Cx<Self>) {
        let HostsConnection { active_host_id, connected_host_id, states, containers, settings_held } = connection;
        self.containers = containers;
        self.settings_held = settings_held;
        self.active_host_id = active_host_id;
        self.connected_host_id = connected_host_id;
        self.states = states;
        cx.invalidate();
    }

    fn new(init: ManageHostsInit, on_updated: OnHostsUpdated, cx: &mut Cx<Self>) -> Self {
        let ManageHostsInit { width, hosts, connection: HostsConnection { active_host_id, connected_host_id, states, containers, settings_held }, user } = init;
        let list = ListModel::new(false);
        let sel_idx = active_host_id.as_deref().and_then(|id| hosts.iter().position(|h| h.id == id)).unwrap_or(0);
        if !hosts.is_empty() {
            list.state_mut().select(sel_idx);
        }

        let search = olo_kit::search::search_field(cx, "Find a host…");
        cx.subscribe(&search, |this, ev: &SearchEvent, cx| match ev {
            SearchEvent::Changed => this.message(ManageHostsMsg::Filter, cx),
            SearchEvent::Entered if this.pending_remove.is_none() => this.message(ManageHostsMsg::ConnectSelected, cx),
            _ => {}
        });
        let saved = user.clone();
        let edit_label = cx.new_view(|_| TextField::new().name("Host Label").hint("e.g. Build Server"));
        let edit_address = cx.new_view(|_| TextField::new().name("SSH Address").hint("local or olo-agent-armada@host:22"));
        let edit_op_ref = cx.new_view(|_| TextField::new().name("SSH Key Reference").hint("op://VAULT/ITEM/private key"));
        let edit_key_file = cx.new_view(|_| TextField::new().name("Key File").hint("~/.ssh/id_ed25519"));

        let handle = cx.new_view(|_| TextField::new().name("Handle").hint("What agents and others on the host know you by").with_text(user.handle));
        let email = cx.new_view(|_| TextField::new().name("Email").hint("you@example.com").with_text(user.email));
        let display_name = cx.new_view(|_| TextField::new().name("Display Name").hint("Your name").with_text(user.display_name));

        for field in [&edit_label, &edit_address, &edit_op_ref, &edit_key_file, &handle, &email, &display_name] {
            cx.subscribe(field, |this, ev: &TextFieldEvent, cx| match ev {
                TextFieldEvent::Changed | TextFieldEvent::Typed(_) => this.message(ManageHostsMsg::FieldChanged, cx),
                TextFieldEvent::Entered => match this.mode {
                    DialogMode::Edit { .. } => this.message(ManageHostsMsg::SaveEdit, cx),
                    DialogMode::List => this.message(ManageHostsMsg::SaveIdentityAndClose, cx),
                },
            });
        }

        Self {
            width,
            visible: (0..hosts.len()).collect(),
            identity_tab: false,
            saved,
            search,
            hosts,
            active_host_id,
            connected_host_id,
            states,
            containers,
            settings_held,
            list,
            mode: DialogMode::List,
            pending_remove: None,
            edit_label,
            edit_address,
            edit_op_ref,
            edit_key_file,
            handle,
            email,
            display_name,
            error: None,
            on_updated,
        }
    }

    pub(super) fn restore(&mut self, draft: Draft, cx: &mut Cx<Self>) {
        for (field, text) in [(&self.handle, draft.handle), (&self.email, draft.email), (&self.display_name, draft.display_name)] {
            if let Some(text) = text {
                field.update(cx, |f, cx| f.set_text(text, cx));
            }
        }
        self.search.update(cx, |f, cx| f.set_text(draft.search, cx));
        self.filter(draft.selected.as_deref(), cx);
        self.message(ManageHostsMsg::Tab(usize::from(draft.identity_tab)), cx);
    }

    fn selected_host(&self) -> Option<&HostEntry> {
        self.hosts.get(*self.visible.get(self.list.state().single()?)?)
    }

    fn filter(&mut self, keep: Option<&str>, cx: &mut Cx<Self>) {
        let query = self.search.read(cx).text(cx).trim().to_lowercase();
        self.visible = self.hosts.iter().enumerate().filter_map(|(index, h)| {
            (query.is_empty() || h.shown_label().to_lowercase().contains(&query) || h.address.to_lowercase().contains(&query)).then_some(index)
        }).collect();
        self.pending_remove = None;
        let at = self.visible.iter().position(|&i| Some(self.hosts[i].id.as_str()) == keep).unwrap_or(0);
        if self.visible.is_empty() {
            *self.list.state_mut() = Default::default();
        } else {
            self.list.state_mut().select(at);
            self.list.reveal(cx, at);
        }
        cx.invalidate();
    }

    fn read_identity(&self, cx: &Cx<Self>) -> Result<LocalUserConfig, String> {
        let handle = self.handle.read(cx).text().trim().to_owned();
        if handle.is_empty() {
            return Err(olo_kit::words::tr("Enter your handle so hosts can identify your operator session.").into());
        }
        let email = self.email.read(cx).text().trim().to_owned();
        let display_name = self.display_name.read(cx).text().trim().to_owned();
        Ok(LocalUserConfig { handle: handle.clone(), email, display_name: if display_name.is_empty() { handle } else { display_name } })
    }

    fn emit_update(&self, change: Change) {
        (self.on_updated)(self.hosts.clone(), self.active_host_id.clone(), self.saved.clone(), change);
    }

    fn hosts_page(&self, cx: &mut Cx<Self>) -> Element {
        let p = theme::palette();
        let sel_host = self.selected_host();
        let idle = self.pending_remove.is_none();
        let active = sel_host.is_some_and(|h| self.active_host_id.as_deref() == Some(h.id.as_str()));
        let can_disconnect = idle && sel_host.is_some_and(|h| matches!(self.states.get(&h.id), Some(HostState::Connected | HostState::Connecting | HostState::Unreachable(_))));
        let width = self.width - 4.0 * m::WINDOW_INSET - olo_kit::widgets::SCROLL_BAR - 4.0;
        let (status, containers) = state_widths();
        let room = (width - status - containers) / 2.0;
        let columns = vec![Column::new("Host", room), Column::new("Connection", room), Column::new("Status", status), Column::new("Containers", containers)];
        let mut list = ColumnListView::new(cx, "manage-hosts-list", &self.list, columns, self.visible.len(), |this: &Self, cell: &mut Cell, g: &mut Painter| {
            let Some(host) = this.visible.get(cell.row).and_then(|&i| this.hosts.get(i)) else { return };
            let p = theme::palette();
            let quiet = if cell.selected { cell.text_color } else { style::secondary_text(&p) };
            let font = style::ui_font(FontWeight::NORMAL);
            match cell.column {
                0 => cell.name_with(g, host.shown_label(), style::ui_font(if cell.selected { FontWeight::BOLD } else { FontWeight::NORMAL }), cell.text_color),
                1 => {
                    let address = if host.is_local() { olo_kit::words::tr("Local socket") } else { &host.address };
                    cell.name_with(g, address.to_owned(), font, quiet);
                    cell.say(host.auth_summary());
                    if let Some(HostState::Unreachable(reason)) = this.states.get(&host.id) {
                        cell.say(olo_kit::words::of_said(reason).to_string());
                    }
                }
                2 => {
                    let (tag, ink) = match this.states.get(&host.id) {
                        Some(HostState::Connected) => ("Connected", cell.text_color),
                        Some(HostState::Connecting) => ("Connecting…", quiet),
                        Some(HostState::Unreachable(_)) => ("Unreachable", style::c(p.failure)),
                        _ => ("Disconnected", quiet),
                    };
                    cell.text_with(g, olo_kit::words::tr(tag), font, ink);
                }
                _ => {
                    let status = match this.containers.filter(|_| this.connected_host_id.as_ref() == Some(&host.id)) {
                        Some(true) => "Ready",
                        Some(false) => "Unavailable",
                        None => "Unknown",
                    };
                    cell.text_with(g, olo_kit::words::tr(status), font, quiet);
                }
            }
        }).row_height(m::LIST_ROW + m::TIGHT).on_select(cx.msg(ManageHostsMsg::Selected));
        if idle {
            list = list.on_open(cx.msg_with(|_: &usize| ManageHostsMsg::ConnectSelected));
        }

        let actions = olo_kit::Menu::new("More Actions")
            .item(if active && can_disconnect { "Reconnect" } else { "Connect" }, "connect")
            .item("Set Up Again…", "setup")
            .separator()
            .item("Deprovision…", "deprovision")
            .item("Remove Host", "remove").enabled(self.hosts.len() > 1);
        let view = cx.view_ref();
        let more = Button::new("More Actions").menu().enabled(idle && sel_host.is_some()).on_click(move |_: &olo_kit::ClickEvent, wcx| {
            let bounds = wcx.listener_bounds();
            olo_kit::menu::popup(wcx, actions.clone(), bounds, olo_kit::Corner::BottomLeft, move |cmd, win| {
                view.send(win, match cmd {
                    "connect" => ManageHostsMsg::ConnectSelected,
                    "setup" => ManageHostsMsg::SetUpAgain,
                    "deprovision" => ManageHostsMsg::OpenDeprovisionWizard,
                    "remove" => ManageHostsMsg::AskRemove,
                    _ => return,
                });
            });
        });
        let list_actions = div().w_full().flex().flex_row().items_center().gap(px(m::TIGHT))
            .child(Button::new("Set Up New Host…").id("manage-setup-host").enabled(idle).on_click(cx.msg(ManageHostsMsg::OpenSetupWizard)))
            .child(Button::new("Edit Host…").enabled(idle && sel_host.is_some()).on_click(cx.msg(ManageHostsMsg::StartEdit)))
            .child(Button::new("Disconnect").enabled(can_disconnect).on_click(cx.msg(ManageHostsMsg::DisconnectSelected)))
            .child(div().flex_1()).child(more);
        let mut hosts_box = div().w_full().flex().flex_col().gap(px(m::SPACING))
            .child(&self.search)
            .child(div().w_full().h(px(5.0 * (m::LIST_ROW + m::TIGHT))).child(if self.visible.is_empty() {
                olo_kit::widgets::EmptyState::new("No matches").compact(true).into_element()
            } else {
                list.into_element()
            }))
            .child(list_actions);

        if let Some(host) = sel_host.filter(|_| idle) {
            let unavailable = self.containers == Some(false) && self.connected_host_id.as_ref() == Some(&host.id);
            let error = match self.states.get(&host.id) {
                Some(HostState::Unreachable(reason)) => Some(if let Some(key) = crate::transport::HostKey::in_error(reason) {
                    olo_kit::tr!("This Computer Hasn’t Connected to {} Before", key.host)
                } else if reason.trim().is_empty() {
                    olo_kit::words::tr("Unreachable").to_owned()
                } else {
                    olo_kit::words::of_said(reason).to_string()
                }),
                _ => None,
            };
            if unavailable || error.is_some() {
                hosts_box = hosts_box.child(group_title(host.shown_label()));
                if let Some(reason) = error {
                    hosts_box = hosts_box.child(inline_error(reason));
                }
                if unavailable {
                    hosts_box = hosts_box.child(StringView::new("Podman is off. Agents can’t run containers here.").small(true).dim(true).wrap(true));
                }
                hosts_box = hosts_box.child(Button::new("Set Up Again…").on_click(cx.msg(ManageHostsMsg::SetUpAgain)));
            } else if !host.is_local() {
                hosts_box = hosts_box.child(StringView::new(format!("{} · {}", host.address, host.auth_summary())).small(true).dim(true).cut(true));
            }
        }

        // (The passwordless sudo an earlier Set Up gave the chosen host's agents' account, as
        // this app's Set Up found it: said, in warning ink, with its Take Back…; one written
        // by hand named.)
        if let Some(host) = sel_host.as_ref().filter(|_| self.pending_remove.is_none())
            && let Some(said) = host.agents_sudo.said()
        {
            let line = StringView::new(said).small(true).color(crate::warning_ink_on(p.panel_background, &p)).wrap(true);
            let mut row = div().w_full().flex().flex_row().items_start().gap(px(m::TIGHT)).pt(px(m::TIGHT));
            // (Its first line on the button's label: a small line's row centred in the
            // button's height, as the sidebar's warnings are.)
            row = row.child(div().flex_1().min_w_0().pt(px((olo_kit::widgets::SMALL_BUTTON_HEIGHT - m::LABEL_ROW) / 2.0)).child(line));
            if host.agents_sudo.set_ups() {
                row = row.child(Button::new("Take Back…").small().id("manage-take-back-sudo").on_click(cx.msg(ManageHostsMsg::TakeBackSudo)));
            }
            hosts_box = hosts_box.child(row);
        }
        if let Some(rm_id) = &self.pending_remove
            && let Some(target) = self.hosts.iter().find(|h| &h.id == rm_id)
        {
            // (Cancel the default, Return's and Escape's, on the right: Return removed the host
            // from the list, found-3.)
            let confirm_actions = crate::keep_or_go(cx, Button::new("Remove Host").on_click(cx.msg(ManageHostsMsg::ConfirmRemove)), "Cancel", ManageHostsMsg::CancelRemove);
            let keep_msg = if target.is_local() {
                "This removes the saved host from your list. The local daemon and its projects’ agents keep running."
            } else {
                "This removes the saved host from this computer. The remote daemon and its projects’ agents keep running."
            };
            let alert = crate::beos_alert_card(
                "manage-hosts-rm-confirm",
                "warning",
                p.warning,
                olo_kit::tr!("Remove “{}”?", target.shown_label()),
                vec![StringView::new(keep_msg).small(true).dim(true).wrap(true).into_element()],
                confirm_actions,
            );
            hosts_box = hosts_box.child(div().pt(px(m::TIGHT)).child(alert));
        }

        hosts_box.into_element()
    }

    fn render_list_mode(&self, cx: &mut Cx<Self>) -> Element {
        let page = if self.identity_tab {
            let x = divider_for(&["Handle:", "Email:", "Display Name:"]);
            div().w_full().flex().flex_col().gap(px(m::SPACING))
                .child(StringView::new("This identity appears in activity and audit logs on every host.").wrap(true))
                .child(TextControl::new(cx, &self.handle).label("Handle:").divider(x))
                .child(TextControl::new(cx, &self.email).label("Email:").divider(x))
                .child(TextControl::new(cx, &self.display_name).label("Display Name:").divider(x)).into_element()
        } else {
            self.hosts_page(cx)
        };
        let tabs = TabView::new("manage-host-tabs", vec!["Hosts".into(), "Operator Identity".into()], usize::from(self.identity_tab))
            .grows().on_select(cx.msg_with(|i: &usize| ManageHostsMsg::Tab(*i))).child(page);
        // A growing TabView fills at least its parent. Give the footer its own space.
        let mut col = div().w_full().flex().flex_col().gap(px(m::WINDOW_INSET)).p(px(m::WINDOW_INSET))
            .child(div().w_full().flex_shrink_0().child(tabs));
        if let Some(err) = &self.error {
            col = col.child(inline_error(err.clone()));
        }
        let mut buttons = button_row().child(Button::new("Close").on_click(cx.msg(ManageHostsMsg::Close)));
        if self.identity_tab {
            let save = !self.settings_held && self.read_identity(cx).is_ok_and(|user| user != self.saved);
            buttons = buttons.child(Button::new("Save").default(save).enabled(save).on_click(cx.msg(ManageHostsMsg::SaveIdentityAndClose)));
        }
        col.child(held_beside(self.settings_held, buttons)).into_element()
    }

    fn render_edit_mode(&mut self, auth_kind: EditAuthKind, ssh_keys: bool, cx: &mut Cx<Self>) -> Element {
        let div_x = divider_for(&["Host Label:", "SSH Address:", "SSH Key:", "Key Reference:", "Key File:"]);
        let control_w = self.width - 2.0 * m::WINDOW_INSET - 2.0 * m::BOX_INSET;
        let is_local = self.edit_address.read(cx).text().trim().eq_ignore_ascii_case("local");

        let mut host_box = BBox::new("Edit Host Connection")
            .child(TextControl::new(cx, &self.edit_label).label("Host Label:").divider(div_x))
            .child(TextControl::new(cx, &self.edit_address).label("SSH Address:").divider(div_x));

        if !is_local {
            host_box = host_box.child(
                MenuField::new("edit-host-auth", EditAuthKind::labels(), auth_kind.index())
                    .label("SSH Key:")
                    .divider(div_x)
                    .width(control_w)
                    .on_change(cx.msg_with(|i: &usize| ManageHostsMsg::EditAuthChanged(*i))),
            );
            if auth_kind == EditAuthKind::OpRef {
                host_box = host_box.child(TextControl::new(cx, &self.edit_op_ref).label("Key Reference:").divider(div_x));
            } else if auth_kind == EditAuthKind::KeyFile {
                host_box = host_box.child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(m::SPACING))
                        .w_full()
                        .child(div().flex_1().min_w_0().child(TextControl::new(cx, &self.edit_key_file).label("Key File:").divider(div_x)))
                        .child(Button::new("Choose…").on_click(cx.msg(ManageHostsMsg::ChooseKeyFile))),
                );
            }
            // (A note under what it explains, as close as a note is to its field.)
            let note = |words: &'static str| StringView::new(words).small(true).dim(true).wrap(true);
            host_box = host_box
                .child(div().pl(px(div_x)).mt(px(m::TIGHT - m::STACK)).child(note("Connects over post-quantum CNSA 2.0 QUIC with automatic SSH tunnel fallback if UDP is blocked.")))
                // The agent forwarded, as Olo Rex Client gives a host it, in its words: what
                // the box lets the host do under it, lined up with its label, and the trust
                // caution, with its mark in the check box's column, as Preferences ▸ Rex has
                // it. ("this host": under the host's own address and SSH key, "Sign in to
                // other hosts" alone read as how the app signs in to it.)
                .child(
                    div()
                        .pl(px(div_x))
                        .pt(px(m::TIGHT))
                        .flex()
                        .flex_col()
                        .gap(px(m::TIGHT))
                        .child(CheckBox::new("Let this host sign in to other hosts with your SSH keys", ssh_keys).on_toggle(cx.msg_with(|on: &bool| ManageHostsMsg::EditSshKeys(*on))))
                        .child(
                            div()
                                .pl(px(m::MARK_SIZE + m::MARK_GAP))
                                .child(note("When on, programs on this host, its agents included, can sign in with your keys through the terminals you type in, while you’re connected. Passwords on this computer asks you first; once you allow it, they can use your keys until Passwords locks, or for 10 minutes after their last use. Off for a new host.")),
                        )
                        .child(
                            div()
                                .flex()
                                .flex_row()
                                .items_start()
                                .gap(px(m::MARK_GAP))
                                .child(olo_kit::widgets::caution_mark())
                                .child(div().flex_1().min_w_0().child(note("Give your SSH keys only to a host you trust as much as this computer."))),
                        ),
                );
        }

        let mut col = div().w_full().flex().flex_col().gap(px(m::SECTION)).p(px(m::WINDOW_INSET)).child(host_box);
        if let Some(err) = &self.error {
            col = col.child(inline_error(err.clone()));
        }
        let buttons = held_beside(
            self.settings_held,
            button_row()
                .child(Button::new("Back").on_click(cx.msg(ManageHostsMsg::CancelEdit)))
                .child(Button::new("Save Changes").default(!self.settings_held).enabled(!self.settings_held).on_click(cx.msg(ManageHostsMsg::SaveEdit))),
        );

        col.child(buttons).into_element()
    }
}

/// A footer's `buttons`, with why they don't save at their left where the settings are
/// held.
fn held_beside(held: bool, buttons: Element) -> Element {
    if !held {
        return buttons;
    }
    div()
        .flex()
        .flex_row()
        .items_center()
        .gap(px(m::SPACING))
        .child(div().flex_1().min_w_0().child(StringView::new("Nothing is saved while Armada can’t read its settings.").small(true).dim(true).wrap(true)))
        .child(div().flex_shrink_0().child(buttons))
        .into_element()
}

impl View for ManageHostsDialog {
    type Message = ManageHostsMsg;

    fn save_state(&mut self, cx: &mut Cx<Self>) -> Option<String> {
        let edited = |field: &Child<TextField>, saved: &str| {
            let value = field.read(cx).text();
            (value != saved).then(|| value.to_owned())
        };
        serde_json::to_string(&Draft {
            identity_tab: self.identity_tab,
            search: self.search.read(cx).text(cx).to_owned(),
            selected: self.selected_host().map(|host| host.id.clone()),
            handle: edited(&self.handle, &self.saved.handle),
            email: edited(&self.email, &self.saved.email),
            display_name: edited(&self.display_name, &self.saved.display_name),
        }).ok()
    }

    fn message(&mut self, msg: ManageHostsMsg, cx: &mut Cx<Self>) {
        match msg {
            ManageHostsMsg::Tab(tab) => {
                self.identity_tab = tab == 1;
                self.pending_remove = None;
                self.error = None;
                if self.identity_tab {
                    self.handle.focus(cx);
                } else {
                    self.search.update(cx, |s, cx| s.focus(cx));
                }
                cx.invalidate();
            }
            ManageHostsMsg::Filter => {
                let keep = self.selected_host().map(|host| host.id.clone());
                self.filter(keep.as_deref(), cx);
            }
            ManageHostsMsg::Selected => {
                self.pending_remove = None;
                cx.invalidate();
            }
            ManageHostsMsg::OpenSetupWizard => {
                let user = self.saved.clone();
                let messenger = cx.messenger();
                HostSetupWizard::open(
                    user,
                    false,
                    self.settings_held,
                    Arc::new(move |entry, updated_user| {
                        messenger.send(ManageHostsMsg::WizardSaved(Box::new(entry), updated_user));
                    }),
                );
            }
            ManageHostsMsg::SetUpAgain | ManageHostsMsg::TakeBackSudo => {
                let Some(host) = self.selected_host().cloned() else { return };
                let user = self.saved.clone();
                let messenger = cx.messenger();
                let saved: crate::host_wizard::OnWizardComplete = Arc::new(move |entry, updated_user| {
                    messenger.send(ManageHostsMsg::WizardSaved(Box::new(entry), updated_user));
                });
                if matches!(msg, ManageHostsMsg::TakeBackSudo) {
                    HostSetupWizard::open_to_take_back(host, user, self.settings_held, saved);
                } else {
                    HostSetupWizard::open_for(host, user, self.settings_held, saved);
                }
            }
            ManageHostsMsg::WizardSaved(entry, updated_user) => {
                let entry = *entry;
                // Setup may finish while an identity edit is still open.
                for (field, old, new) in [
                    (&self.handle, &self.saved.handle, &updated_user.handle),
                    (&self.email, &self.saved.email, &updated_user.email),
                    (&self.display_name, &self.saved.display_name, &updated_user.display_name),
                ] {
                    if old != new && field.read(cx).text() == old.as_str() {
                        field.update(cx, |f, cx| f.set_text(new, cx));
                    }
                }
                self.saved = updated_user.clone();
                if let Some(existing) = self.hosts.iter_mut().find(|h| h.id == entry.id || (entry.is_local() && h.is_local())) {
                    *existing = entry.clone();
                } else {
                    self.hosts.push(entry.clone());
                }
                self.search.update(cx, |f, cx| f.set_text("", cx));
                self.filter(Some(&entry.id), cx);
                self.active_host_id = Some(entry.id.clone());
                // Wait for the connection report before showing container availability.
                self.containers = None;
                self.connected_host_id = None;
                (self.on_updated)(self.hosts.clone(), self.active_host_id.clone(), updated_user, Change::Connect);
                cx.invalidate();
            }
            ManageHostsMsg::OpenDeprovisionWizard => {
                let Some(host) = self.selected_host().cloned() else { return };
                let can_remove_entry = !host.is_local() && self.hosts.len() > 1;
                let messenger = cx.messenger();
                HostDeprovisionWizard::open(
                    host,
                    can_remove_entry,
                    Arc::new(move |host_id| {
                        messenger.send(ManageHostsMsg::WizardDeprovisioned(host_id));
                    }),
                );
            }
            ManageHostsMsg::WizardDeprovisioned(host_id) => {
                let keep = self.selected_host().map(|host| host.id.clone());
                let is_local = self.hosts.iter().find(|h| h.id == host_id).is_some_and(HostEntry::is_local);
                if !is_local && self.hosts.len() > 1 {
                    self.hosts.retain(|h| h.id != host_id);
                }
                if self.connected_host_id.as_deref() == Some(host_id.as_str()) {
                    self.connected_host_id = None;
                }
                let removed_active = self.active_host_id.as_deref() == Some(host_id.as_str());
                if removed_active && !is_local {
                    self.active_host_id = self.hosts.first().map(|h| h.id.clone());
                }
                self.filter(keep.as_deref(), cx);
                self.emit_update(Change::Deprovisioned(host_id));
                cx.invalidate();
            }
            ManageHostsMsg::StartEdit => {
                let Some(host) = self.selected_host().cloned() else { return };
                let eff = host.effective_ssh_auth();
                let auth_kind = EditAuthKind::from_auth(&eff);
                self.edit_label.update(cx, |f, cx| f.set_text(host.shown_label(), cx));
                self.edit_address.update(cx, |f, cx| f.set_text(&host.address, cx));
                let op_val = match &eff {
                    SshAuth::OpRef { reference } => reference.clone(),
                    _ => host.ssh_key_op_ref.clone().unwrap_or_default(),
                };
                let kf_val = match &eff {
                    SshAuth::KeyFile { path } => path.clone(),
                    _ => "~/.ssh/id_ed25519".into(),
                };
                self.edit_op_ref.update(cx, |f, cx| f.set_text(&op_val, cx));
                self.edit_key_file.update(cx, |f, cx| f.set_text(&kf_val, cx));
                self.pending_remove = None;
                self.error = None;
                self.mode = DialogMode::Edit { host_id: host.id, auth_kind, ssh_keys: host.ssh_keys };
                self.edit_label.focus(cx);
                cx.invalidate();
            }
            ManageHostsMsg::ChooseKeyFile => {
                let to = cx.messenger();
                crate::host_setup::choose_key_file(move |path| {
                    to.send(ManageHostsMsg::KeyFileChosen(path));
                });
            }
            ManageHostsMsg::KeyFileChosen(path) => {
                self.edit_key_file.update(cx, |f, cx| f.set_text(path, cx));
                self.error = None;
                cx.invalidate();
            }
            ManageHostsMsg::EditAuthChanged(i) => {
                if let DialogMode::Edit { auth_kind, .. } = &mut self.mode {
                    *auth_kind = EditAuthKind::ALL.get(i).copied().unwrap_or(EditAuthKind::Auto);
                    self.error = None;
                    cx.invalidate();
                }
            }
            ManageHostsMsg::EditSshKeys(on) => {
                if let DialogMode::Edit { ssh_keys, .. } = &mut self.mode {
                    *ssh_keys = on;
                    cx.invalidate();
                }
            }
            // (Return in a field too: nothing is saved while the settings are held.)
            ManageHostsMsg::SaveEdit | ManageHostsMsg::SaveIdentityAndClose if self.settings_held => {}
            ManageHostsMsg::SaveEdit => {
                let DialogMode::Edit { host_id, auth_kind, ssh_keys } = self.mode.clone() else { return };
                let label = self.edit_label.read(cx).text().trim().to_owned();
                let address = self.edit_address.read(cx).text().trim().to_owned();
                if address.is_empty() {
                    self.error = Some(olo_kit::words::tr("Enter “local” or an SSH address such as olo-agent-armada@host.").into());
                    // (The field the error is about takes the keyboard: after Save, none had it.)
                    self.edit_address.focus(cx);
                    cx.invalidate();
                    return;
                }
                let is_local = address.eq_ignore_ascii_case("local");
                let ssh_auth = if is_local {
                    SshAuth::Auto
                } else {
                    match auth_kind {
                        EditAuthKind::Auto => SshAuth::Auto,
                        EditAuthKind::Agent => SshAuth::Agent { key_fingerprint: None },
                        EditAuthKind::OpRef => {
                            let r = self.edit_op_ref.read(cx).text().trim().to_owned();
                            if !r.starts_with("op://") {
                                self.error = Some(olo_kit::words::tr("SSH key reference must start with op://.").into());
                                self.edit_op_ref.focus(cx);
                                cx.invalidate();
                                return;
                            }
                            SshAuth::OpRef { reference: r }
                        }
                        EditAuthKind::KeyFile => {
                            let p = self.edit_key_file.read(cx).text().trim().to_owned();
                            if p.is_empty() {
                                self.error = Some(olo_kit::words::tr("Enter the path to your SSH private key file.").into());
                                self.edit_key_file.focus(cx);
                                cx.invalidate();
                                return;
                            }
                            SshAuth::KeyFile { path: p }
                        }
                    }
                };
                let legacy_op = match &ssh_auth {
                    SshAuth::OpRef { reference } => Some(reference.clone()),
                    _ => None,
                };
                if let Some(h) = self.hosts.iter_mut().find(|h| h.id == host_id) {
                    // (The local host's name left as it was shown, ours in the person's language,
                    // is kept as ours: stored in English, as every other app reads it.)
                    let ours = address.trim().eq_ignore_ascii_case("local") && label == olo_kit::words::tr(crate::config::THIS_COMPUTER);
                    h.label = if label.is_empty() || ours { crate::transport::default_host_label(&address) } else { label };
                    h.address = address;
                    h.ssh_auth = ssh_auth;
                    h.ssh_key_op_ref = legacy_op;
                    h.ssh_keys = ssh_keys;
                }
                self.error = None;
                self.mode = DialogMode::List;
                self.filter(Some(&host_id), cx);
                self.list.focus(cx);
                self.emit_update(Change::Save);
                cx.invalidate();
            }
            ManageHostsMsg::CancelEdit => {
                self.list.focus(cx);
                self.error = None;
                self.mode = DialogMode::List;
                cx.invalidate();
            }
            ManageHostsMsg::AskRemove => {
                if let Some(h) = self.selected_host()
                    && self.hosts.len() > 1
                {
                    self.pending_remove = Some(h.id.clone());
                    cx.invalidate();
                }
            }
            ManageHostsMsg::CancelRemove => {
                self.pending_remove = None;
                cx.invalidate();
            }
            ManageHostsMsg::ConfirmRemove => {
                let Some(rm_id) = self.pending_remove.take() else { return };
                if self.hosts.len() <= 1 {
                    return;
                }
                self.hosts.retain(|h| h.id != rm_id);
                let removed_active = self.active_host_id.as_deref() == Some(rm_id.as_str());
                if removed_active {
                    self.active_host_id = self.hosts.first().map(|h| h.id.clone());
                }
                self.filter(self.active_host_id.clone().as_deref(), cx);
                self.emit_update(Change::Save);
                cx.invalidate();
            }
            ManageHostsMsg::DisconnectSelected => {
                if let Some(host) = self.selected_host() {
                    self.emit_update(Change::Disconnect(host.id.clone()));
                }
            }
            ManageHostsMsg::ConnectSelected => {
                let Some(h) = self.selected_host().cloned() else { return };
                if self.pending_remove.is_some() {
                    return;
                }
                self.active_host_id = Some(h.id);
                self.emit_update(Change::Connect);
                cx.close_window();
            }
            ManageHostsMsg::SaveIdentityAndClose if !self.identity_tab => {}
            ManageHostsMsg::SaveIdentityAndClose => match self.read_identity(cx) {
                Ok(user) if user == self.saved => {}
                Ok(user) => {
                    (self.on_updated)(self.hosts.clone(), self.active_host_id.clone(), user, Change::Save);
                    cx.close_window();
                }
                Err(e) => {
                    self.error = Some(e);
                    cx.invalidate();
                }
            },
            ManageHostsMsg::FieldChanged => {
                self.error = None;
                cx.invalidate();
            }
            ManageHostsMsg::Close => cx.close_window(),
        }
    }

    fn body(&mut self, cx: &mut Cx<Self>) -> Element {
        let content = match self.mode.clone() {
            DialogMode::List => self.render_list_mode(cx),
            DialogMode::Edit { auth_kind, ssh_keys, .. } => self.render_edit_mode(auth_kind, ssh_keys, cx),
        };
        let content = div().w_full().flex().flex_col().child(content).capture_key_down(cx.listener(|this: &mut Self, e: &olo_kit::KeyDownEvent, cx| {
            if !matches!(this.mode, DialogMode::List) || this.identity_tab || this.pending_remove.is_some() {
                return;
            }
            if olo_kit::keys::pressed(&olo_kit_base::keys::Shortcut::command(olo_kit::keys::evdev("f")), &e.keystroke) {
                this.search.update(cx, |s, cx| s.focus(cx));
            } else if e.keystroke.key == "escape" && !this.search.read(cx).text(cx).is_empty() {
                this.search.update(cx, |field, cx| field.set_text("", cx));
                this.message(ManageHostsMsg::Filter, cx);
            } else if this.search.read(cx).is_focused(cx) && matches!(e.keystroke.key.as_str(), "down" | "up") && !this.visible.is_empty() {
                this.list.focus(cx);
                let row = this.list.state().single().unwrap_or(0);
                let next = if e.keystroke.key == "up" { row.saturating_sub(1) } else { (row + 1).min(this.visible.len() - 1) };
                this.list.state_mut().select(next);
                this.list.reveal(cx, next);
                cx.invalidate();
            } else {
                return;
            }
            cx.stop_propagation();
        })).into_element();
        crate::dialog_csd_wrap(olo_kit::words::tr("Manage Hosts"), "manage-hosts-border", content, cx)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::projects::test_host::{alert_buttons, alert_says, ask, press_key};

    fn host(id: &str, label: &str) -> HostEntry {
        HostEntry {
            id: id.into(),
            label: label.into(),
            address: format!("dana@{label}"),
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

    #[test]
    fn a_filtered_host_action_uses_the_visible_host_and_the_saved_identity() {
        let _lint = olo_kit::lint::Lint::new();
        let (tx, rx) = std::sync::mpsc::channel();
        let window = ManageHostsDialog::open(
            vec![host("a", "build-box"), host("b", "test-box")],
            HostsConnection { active_host_id: Some("a".into()), ..Default::default() },
            LocalUserConfig { handle: "dana".into(), email: String::new(), display_name: "Dana".into() },
            Arc::new(move |_, id, user, change| {
                if matches!(change, Change::Connect) {
                    tx.send((id, user.handle)).unwrap();
                }
            }),
        );
        let footer_fits = |label: &str| {
            let nodes = olo_kit::lint::nodes(&window);
            let height = nodes.iter().find(|n| n.role == "Window").unwrap().height;
            assert!(nodes.iter().any(|n| n.role == "Button" && n.name.as_deref() == Some(label) && n.y + n.height <= height), "{label} outside the window");
        };
        ask(&window, |_, _| ());
        footer_fits("Close");
        ask(&window, |d, cx| d.message(ManageHostsMsg::Tab(1), cx));
        footer_fits("Save");
        ask(&window, |d, cx| {
            d.handle.update(cx, |f, cx| f.set_text("unsaved", cx));
            let updated = LocalUserConfig { handle: "alex".into(), email: String::new(), display_name: "Alex".into() };
            d.message(ManageHostsMsg::WizardSaved(Box::new(host("a", "build-box")), updated), cx);
            assert_eq!(d.handle.read(cx).text(), "unsaved");
            assert_eq!(d.display_name.read(cx).text(), "Alex");
            d.message(ManageHostsMsg::Tab(0), cx);
            d.search.update(cx, |f, cx| f.set_text("missing", cx));
            d.message(ManageHostsMsg::Filter, cx);
        });
        assert_eq!(rx.recv_timeout(crate::projects::test_host::WAIT).unwrap(), (Some("a".into()), "alex".into()));
        assert!(olo_kit::lint::nodes(&window).iter().any(|n| n.name.as_deref() == Some("Edit Host…") && !n.enabled));
        ask(&window, |d, cx| {
            d.search.update(cx, |f, cx| f.set_text("TEST", cx));
            d.message(ManageHostsMsg::Filter, cx);
            d.list.focus(cx);
        });
        press_key(&window, "escape");
        assert!(olo_kit::lint::nodes(&window).iter().any(|n| n.name.as_deref().is_some_and(|name| name.contains("build-box"))));
        window.update(|d, cx| d.message(ManageHostsMsg::ConnectSelected, cx));
        assert_eq!(rx.recv_timeout(crate::projects::test_host::WAIT).unwrap(), (Some("b".into()), "alex".into()));
    }

    /// Remove Host defaults to Cancel. Return and Escape keep the host with the list holding the
    /// keyboard; Remove Host pressed removes it. (Fault: Remove Host was the default, and a
    /// Return took the host from the list; from the list, Return connected to it and closed
    /// the window: found-3.)
    #[test]
    fn removing_a_host_keeps_at_return_and_at_escape() {
        let _lint = olo_kit::lint::Lint::new();
        let width = dialog_width();
        let init = ManageHostsInit {
            width,
            hosts: vec![host("a", "build-box"), host("b", "test-box")],
            connection: HostsConnection { active_host_id: Some("a".into()), ..Default::default() },
            user: LocalUserConfig { handle: "dana".into(), email: String::new(), display_name: "Dana".into() },
        };
        let on_updated: OnHostsUpdated = Arc::new(|_, _, _, _| {});
        let window = olo_kit::open_window(WindowOptions::new("Manage Hosts", width, 600.0), move |cx| ManageHostsDialog::new(init, on_updated, cx));
        let title = "Remove “test-box”?";
        let held = |window: &olo_kit::WindowHandle<ManageHostsDialog>| ask(window, |d, _| d.hosts.iter().map(|h| h.id.clone()).collect::<Vec<_>>());
        for key in ["enter", "escape"] {
            ask(&window, |d, cx| {
                d.list.state_mut().select(1);
                d.list.focus(cx);
                d.message(ManageHostsMsg::AskRemove, cx);
            });
            assert_eq!(alert_says(&window, title), ["Remove Host", "Cancel"], "Cancel isn't on the right");
            press_key(&window, key);
            assert!(!olo_kit::lint::nodes(&window).iter().any(|n| n.role == "Alert" && n.name.as_deref() == Some(title)), "still asked after {key}");
            assert_eq!(held(&window), ["a", "b"], "{key} removed the host");
        }
        ask(&window, |d, cx| d.message(ManageHostsMsg::AskRemove, cx));
        let go = alert_buttons(&window, title).into_iter().next().unwrap();
        let at = olo_kit::point(olo_kit::px(go.x + go.width / 2.0), olo_kit::px(go.y + go.height / 2.0));
        ask(&window, move |_, cx| cx.headless_move(at, None, Default::default())).recv_timeout(crate::projects::test_host::WAIT).unwrap();
        ask(&window, move |_, cx| cx.headless_button(at, olo_kit::MouseButton::Left, true)).recv_timeout(crate::projects::test_host::WAIT).unwrap();
        ask(&window, move |_, cx| cx.headless_button(at, olo_kit::MouseButton::Left, false)).recv_timeout(crate::projects::test_host::WAIT).unwrap();
        assert_eq!(held(&window), ["a"], "Remove Host pressed kept the host");
        window.close();
    }
}
