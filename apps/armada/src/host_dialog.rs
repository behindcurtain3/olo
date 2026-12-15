//! Native BeOS **Manage Hosts** dialog for `Olo Agent Armada`.
//!
//! Displays all saved hosts in a sunken list (zero per-row permanent buttons),
//! launches the zero-manual-steps **Set Up New Host Wizard** (`HostSetupWizard`),
//! supports editing any host's connection & SSH auth method (`Auto`, `SSH Agent`,
//! `op://`, or `Private Key File`), supports removing hosts with BeOS inline
//! confirmation, and manages the local operator's `{ handle, email, display_name }`.

use std::sync::Arc;

use olo_kit::{
    Child, Cx, Element, FontWeight, IntoElement as _, Painter, ParentElement as _, SharedString, Styled as _, View, WindowOptions, div, metrics as m, open_window, point, px, style, theme,
    widgets::{
        BBox, Button, Cell, CheckBox, Column, ColumnListView, Light, ListModel, MenuField, StringView, TextControl, TextField, TextFieldEvent, button_row, button_width, divider_for, inline_error,
        paint_light,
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

/// The dialog's width: the list's row of buttons, seven of them, side by side in its box, in
/// the person's language, and never less than 720. (At 620 the last ran out of the window in
/// English; at 720 German's ran it 12 pt into the box's inset.) Measured once, as it opens:
/// it is fixed.
fn dialog_width() -> f32 {
    // (The row's labels, as render_list_mode shows them; the last, on its own to the right,
    // is Reconnect or Connect.)
    const LEFT: [&str; 5] = ["Set Up New Host…", "Set Up Again…", "Edit Host…", "Deprovision…", "Remove Host"];
    let left = LEFT.iter().map(|label| button_width(label, false)).sum::<f32>() + m::TIGHT * (LEFT.len() - 1) as f32;
    let right = button_width("Reconnect", false).max(button_width("Connect", false)) + m::TIGHT + button_width("Disconnect", false);
    (left + m::SPACING + right + 2.0 * (m::WINDOW_INSET + m::BOX_INSET)).max(720.0).ceil()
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
    containers_off: bool,
    /// The window's settings file didn't read, and nothing is saved over it until the person
    /// starts fresh (found-7): Save and Save Changes are off, and not the default, and say
    /// why.
    settings_held: bool,
    list: ListModel,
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
    pub containers_off: bool,
    pub settings_held: bool,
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
        let HostsConnection { active_host_id, connected_host_id, states, containers_off, settings_held } = connection;
        self.containers_off = containers_off;
        self.settings_held = settings_held;
        self.active_host_id = active_host_id;
        self.connected_host_id = connected_host_id;
        self.states = states;
        cx.invalidate();
    }

    fn new(init: ManageHostsInit, on_updated: OnHostsUpdated, cx: &mut Cx<Self>) -> Self {
        let ManageHostsInit { width, hosts, connection: HostsConnection { active_host_id, connected_host_id, states, containers_off, settings_held }, user } = init;
        let list = ListModel::new(false);
        let sel_idx = active_host_id.as_deref().and_then(|id| hosts.iter().position(|h| h.id == id)).unwrap_or(0);
        if !hosts.is_empty() {
            list.state_mut().select(sel_idx);
        }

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
            hosts,
            active_host_id,
            connected_host_id,
            states,
            containers_off,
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

    fn selected_host(&self) -> Option<&HostEntry> {
        let idx = self.list.state().single().unwrap_or(0);
        self.hosts.get(idx)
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

    fn emit_update(&self, cx: &Cx<Self>, change: Change) {
        if let Ok(user) = self.read_identity(cx) {
            (self.on_updated)(self.hosts.clone(), self.active_host_id.clone(), user, change);
        }
    }

    fn render_list_mode(&mut self, cx: &mut Cx<Self>) -> Element {
        let p = theme::palette();
        let row_count = self.hosts.len();
        let sel_host = self.selected_host().cloned();
        let can_remove = self.hosts.len() > 1 && sel_host.is_some() && self.pending_remove.is_none();
        let is_selected_active = sel_host.as_ref().is_some_and(|h| self.active_host_id.as_deref() == Some(h.id.as_str()));

        let list_w = self.width - 2.0 * m::WINDOW_INSET - 2.0 * m::BOX_INSET - 22.0;
        let cols = vec![Column::new("Hosts", list_w)];
        let hosts_list = ColumnListView::new(cx, "manage-hosts-list", &self.list, cols, row_count, move |this: &Self, cell: &mut Cell, g: &mut Painter| {
            let Some(host) = this.hosts.get(cell.row) else { return };
            let p = theme::palette();
            let b = cell.bounds;
            let text_col = if cell.selected { style::c(p.list_selected_item_text) } else { style::c(p.document_text) };
            let sub_col = if cell.selected { style::c(p.list_selected_item_text).opacity(0.85) } else { style::secondary_text(&p) };

            let state = this.states.get(&host.id);
            let is_connected = matches!(state, Some(HostState::Connected));
            let is_connecting = matches!(state, Some(HostState::Connecting));
            let is_unreachable = matches!(state, Some(HostState::Unreachable(_)));

            let dot_x = b.left() + px(12.0);
            let dot_y = b.top() + px(14.0);
            if is_connecting {
                // (Being connected to: work seen happening, the kit's turning ring.)
                olo_kit::widgets::paint_turning(g, point(dot_x, dot_y), 8.0);
            } else {
                let st_light = if is_connected {
                    Light::On
                } else if is_unreachable {
                    Light::Down
                } else {
                    Light::Off
                };
                paint_light(g, point(dot_x, dot_y), 8.0, st_light);
            }

            let text_x = b.left() + px(24.0);
            let title_room = (b.size.width - px(24.0 + 96.0)).max(px(40.0));
            style::label_fit(g, text_x, dot_y, style::Align::Left, host.shown_label(), style::PLAIN_SIZE, style::ui_font(FontWeight::BOLD), text_col, title_room);

            // Colour role purity: green belongs to the health dot only; Connected uses primary ink,
            // Connecting and Disconnected use secondary ink, and Unreachable keeps error ink regardless of selection.
            // (Painted here, so asked for here: in the person's language.)
            let (tag, tag_col) = if is_connected {
                (olo_kit::words::tr("Connected"), text_col)
            } else if is_connecting {
                (olo_kit::words::tr("Connecting…"), sub_col)
            } else if is_unreachable {
                (olo_kit::words::tr("Unreachable"), style::c(p.failure))
            } else {
                (olo_kit::words::tr("Disconnected"), sub_col)
            };
            style::label(g, b.right() - px(10.0), dot_y, style::Align::Right, tag, style::SMALL_SIZE, style::ui_font(FontWeight::MEDIUM), tag_col);
            // (What an agent reads of the row, which is drawn by hand: the host, its state,
            // and the line under it. The rows had no name at all.)
            cell.say(host.shown_label());
            cell.say(tag);

            let sub_y = b.top() + px(31.0);
            let sub_room = (b.size.width - px(34.0)).max(px(40.0));
            let sub = if let Some(HostState::Unreachable(reason)) = state {
                if let Some(key) = crate::transport::HostKey::in_error(reason) {
                    olo_kit::tr!("This Computer Hasn’t Connected to {} Before", key.host)
                } else if !reason.trim().is_empty() {
                    // (The connection's words, kept in English where they are matched: in the
                    // person's language here.)
                    format!("{} — {}", host.address, olo_kit::words::of_said(reason))
                } else {
                    olo_kit::tr!("{} — Couldn’t connect to host daemon", host.address)
                }
            } else {
                format!("{} · {}", host.address, host.auth_summary())
            };
            cell.say(sub.clone());
            style::label_fit(g, text_x, sub_y, style::Align::Left, sub, style::SMALL_SIZE, style::ui_font(FontWeight::NORMAL), sub_col, sub_room);
        })
        .no_header()
        .row_height(44.0)
        .on_select(cx.msg(ManageHostsMsg::Selected));
        // (Not while Remove Host asks: Return is its question's, Cancel's. With the list's
        // keyboard it connected to the host and closed the window instead, found-3.)
        let hosts_list = if self.pending_remove.is_none() { hosts_list.on_open(cx.msg_with(|_: &usize| ManageHostsMsg::ConnectSelected)) } else { hosts_list };

        let can_disconnect =
            self.pending_remove.is_none() && sel_host.as_ref().is_some_and(|host| matches!(self.states.get(&host.id), Some(HostState::Connected | HostState::Connecting | HostState::Unreachable(_))));
        let list_actions = div()
            .w_full()
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .pt(px(4.0))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(m::TIGHT))
                    .child(Button::new("Set Up New Host…").id("manage-setup-host").on_click(cx.msg(ManageHostsMsg::OpenSetupWizard)))
                    .child(Button::new("Set Up Again…").enabled(sel_host.is_some() && self.pending_remove.is_none()).on_click(cx.msg(ManageHostsMsg::SetUpAgain)))
                    .child(Button::new("Edit Host…").enabled(sel_host.is_some() && self.pending_remove.is_none()).on_click(cx.msg(ManageHostsMsg::StartEdit)))
                    .child(Button::new("Deprovision…").enabled(sel_host.is_some() && self.pending_remove.is_none()).on_click(cx.msg(ManageHostsMsg::OpenDeprovisionWizard)))
                    .child(Button::new("Remove Host").enabled(can_remove).on_click(cx.msg(ManageHostsMsg::AskRemove))),
            )
            .child(
                div().flex().flex_row().items_center().gap(px(m::TIGHT)).child(Button::new("Disconnect").enabled(can_disconnect).on_click(cx.msg(ManageHostsMsg::DisconnectSelected))).child(
                    Button::new(if is_selected_active && can_disconnect { "Reconnect" } else { "Connect" })
                        .enabled(sel_host.is_some() && self.pending_remove.is_none())
                        .on_click(cx.msg(ManageHostsMsg::ConnectSelected)),
                ),
            );

        let mut hosts_box = BBox::new("Configured Hosts").child(div().w_full().h(px(148.0)).child(hosts_list)).child(list_actions);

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
        if let Some(host) = sel_host.as_ref().filter(|_| self.pending_remove.is_none())
            && self.containers_off
            && self.connected_host_id.as_deref() == Some(host.id.as_str())
        {
            hosts_box = hosts_box.child(
                div()
                    .w_full()
                    .pt(px(m::TIGHT))
                    .child(StringView::new("Agents here can\u{2019}t run containers: the account\u{2019}s podman service isn\u{2019}t on. Set Up Again… offers to turn it on, and redoes nothing that is already done.").small(true).dim(true).wrap(true)),
            );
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

        let id_div_x = divider_for(&["Handle:", "Email:", "Display Name:"]);
        let user_box = BBox::new("Your Operator Identity")
            .child(TextControl::new(cx, &self.handle).label("Handle:").divider(id_div_x))
            .child(TextControl::new(cx, &self.email).label("Email:").divider(id_div_x))
            .child(TextControl::new(cx, &self.display_name).label("Display Name:").divider(id_div_x))
            .child(div().pl(px(id_div_x)).child(StringView::new("Shared across hosts for audit logs and live operator presence.").small(true).dim(true).wrap(true)));

        let mut col = div().w_full().flex().flex_col().gap(px(m::SECTION)).p(px(m::WINDOW_INSET)).child(hosts_box).child(user_box);

        if let Some(err) = &self.error {
            col = col.child(inline_error(err.clone()));
        }

        // (Not the default while Remove Host asks: one default to a window, the question's.)
        let footer = held_beside(
            self.settings_held,
            button_row()
                .child(Button::new("Close").on_click(cx.msg(ManageHostsMsg::Close)))
                .child(Button::new("Save").default(self.pending_remove.is_none() && !self.settings_held).enabled(!self.settings_held).on_click(cx.msg(ManageHostsMsg::SaveIdentityAndClose))),
        );

        col.child(footer).into_element()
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

    fn message(&mut self, msg: ManageHostsMsg, cx: &mut Cx<Self>) {
        match msg {
            ManageHostsMsg::Selected => {
                self.pending_remove = None;
                cx.invalidate();
            }
            ManageHostsMsg::OpenSetupWizard => {
                let user = self.read_identity(cx).unwrap_or_default();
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
                let Some(host) = self.list.state().single().and_then(|i| self.hosts.get(i)).cloned() else { return };
                let user = self.read_identity(cx).unwrap_or_default();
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
                self.handle.update(cx, |f, cx| f.set_text(&updated_user.handle, cx));
                self.email.update(cx, |f, cx| f.set_text(&updated_user.email, cx));
                self.display_name.update(cx, |f, cx| f.set_text(&updated_user.display_name, cx));
                if let Some(existing) = self.hosts.iter_mut().find(|h| h.id == entry.id || (entry.is_local() && h.is_local())) {
                    *existing = entry.clone();
                } else {
                    self.hosts.push(entry.clone());
                }
                if let Some(idx) = self.hosts.iter().position(|h| h.id == entry.id) {
                    self.list.state_mut().select(idx);
                }
                self.active_host_id = Some(entry.id.clone());
                self.connected_host_id = Some(entry.id.clone());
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
                let next_idx = self.list.state().single().unwrap_or(0).min(self.hosts.len().saturating_sub(1));
                self.list.state_mut().select(next_idx);
                self.emit_update(cx, Change::Deprovisioned(host_id));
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
                self.emit_update(cx, Change::Save);
                cx.invalidate();
            }
            ManageHostsMsg::CancelEdit => {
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
                let next_idx = self.list.state().single().unwrap_or(0).min(self.hosts.len().saturating_sub(1));
                self.list.state_mut().select(next_idx);
                self.emit_update(cx, Change::Save);
                cx.invalidate();
            }
            ManageHostsMsg::DisconnectSelected => {
                if let Some(host) = self.selected_host() {
                    self.emit_update(cx, Change::Disconnect(host.id.clone()));
                }
            }
            ManageHostsMsg::ConnectSelected => {
                let Some(h) = self.selected_host().cloned() else { return };
                match self.read_identity(cx) {
                    Ok(user) => {
                        self.active_host_id = Some(h.id.clone());
                        (self.on_updated)(self.hosts.clone(), self.active_host_id.clone(), user, Change::Connect);
                        cx.close_window();
                    }
                    Err(e) => {
                        self.error = Some(e);
                        cx.invalidate();
                    }
                }
            }
            ManageHostsMsg::SaveIdentityAndClose => match self.read_identity(cx) {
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
                if self.error.is_some() {
                    self.error = None;
                    cx.invalidate();
                }
            }
            ManageHostsMsg::Close => cx.close_window(),
        }
    }

    fn body(&mut self, cx: &mut Cx<Self>) -> Element {
        let content = match self.mode.clone() {
            DialogMode::List => self.render_list_mode(cx),
            DialogMode::Edit { auth_kind, ssh_keys, .. } => self.render_edit_mode(auth_kind, ssh_keys, cx),
        };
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

    /// Remove Host asks with Cancel on the right, the default (the window's Save giving way
    /// meanwhile): a Return and an Escape keep the host, the hosts' list having the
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
