//! A project's Vault table, sharing controls and Set Up offer.

use super::*;
use chrono::{DateTime, Local, NaiveDateTime, TimeZone};

#[derive(Clone, Copy, Debug)]
pub(crate) enum ShareChoice {
    On,
    Off,
    Minutes(i64),
    Tomorrow,
    Custom,
}

impl ShareChoice {
    fn from_command(command: &str) -> Option<Self> {
        match command {
            "on" => Some(Self::On),
            "off" => Some(Self::Off),
            "15m" => Some(Self::Minutes(15)),
            "1h" => Some(Self::Minutes(60)),
            "4h" => Some(Self::Minutes(240)),
            "tomorrow" => Some(Self::Tomorrow),
            "custom" => Some(Self::Custom),
            _ => None,
        }
    }
}

fn share_menu() -> Menu {
    Menu::new("Share")
        .item("Share", "on")
        .item("Stop Sharing", "off")
        .submenu(
            Menu::new("Share For")
                .item("For 15 Minutes", "15m")
                .item("For 1 Hour", "1h")
                .item("For 4 Hours", "4h")
                .item("Until Tomorrow", "tomorrow")
                .item("Choose…", "custom"),
        )
}

/// Keep the labels and their measured widths between draws.
pub struct VaultPane {
    items: ListModel,
    /// The item selected is to be brought into view at the next drawing (one just added,
    /// selected where it stands by name).
    reveal: bool,
    /// Each item's place (the host of its address) and when it was added, as the table says
    /// them, in the items' order.
    places: Vec<String>,
    added: Vec<String>,
    /// Who added each, in words that tell an agent from a person.
    bys: Vec<String>,
    sharing: Vec<String>,
    /// The language, clock and local day used for Added and Shared.
    format: Option<(&'static str, bool, i32)>,
    next_expiry: Option<i64>,
    /// How wide the short columns ask to be: as wide as the widest of what they hold.
    user_w: f32,
    place_w: f32,
    by_w: f32,
    added_w: f32,
    share_w: f32,
}

impl VaultPane {
    /// The tab's main control: what takes the keyboard as it is shown.
    pub(crate) fn main_list(&self) -> &ListModel {
        &self.items
    }
}

impl Default for VaultPane {
    fn default() -> Self {
        VaultPane {
            items: ListModel::new(true), reveal: false, places: Vec::new(), added: Vec::new(), bys: Vec::new(), sharing: Vec::new(),
            format: None, next_expiry: None,
            user_w: 90.0, place_w: 80.0, by_w: 80.0, added_w: 70.0, share_w: 74.0,
        }
    }
}

/// Who uses what is put in a project's Vault, as its host says: the one source of every
/// sentence that says it (the empty Vault, the line under its heading, Add and Import, what
/// is said once an item is in, the Screens tab, Fill Password…'s tip and its sheet). An older host's Vault
/// is still its lead's: an item added there is the lead's alone, and this app has no way to
/// share it, so "every agent" there had a person wait for a builder that never got it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum VaultReach {
    Selective,
    /// Every agent of the project: a host since a project's Vault became all of its agents'.
    Project,
    /// Its lead alone until the host is set up again: an older host.
    Lead,
    /// Not known yet (no project's Vault has come): nothing is said of who uses it.
    Unknown,
}

impl VaultReach {
    /// As the host's word on a project's Vault says (a daemon since says
    /// `shared_with_project`; an older one says nothing of it).
    pub(crate) fn of(vault: &VaultSnapshot) -> Self {
        if vault.storage == VaultStorage::Service {
            return Self::Selective;
        }
        match (vault.shared_with_project, vault.tree_id.is_empty()) {
            (true, _) => Self::Project,
            (false, false) => Self::Lead,
            (false, true) => Self::Unknown,
        }
    }

    /// Under "The Vault Is Empty".
    pub(crate) fn empty(self) -> &'static str {
        match self {
            Self::Selective => olo_kit::tr!("Add items for yourself or share them with this project’s agents."),
            Self::Project => olo_kit::tr!("What you put here, every agent of this project can read and use."),
            Self::Lead => olo_kit::tr!("What you put here, only this project’s lead can use until this host is set up again."),
            Self::Unknown => olo_kit::tr!("Passwords and SSH keys you put here are kept for this project."),
        }
    }

    /// Under the heading of a Vault with items, where no notice says it.
    pub(crate) fn listed(self) -> Option<&'static str> {
        (self == Self::Project).then_some(olo_kit::tr!("Every agent of this project can read and use what is here."))
    }

    /// At the top of Add to the Vault, said before anything is typed.
    pub(crate) fn adding(self) -> Option<&'static str> {
        match self {
            Self::Selective => Some(olo_kit::tr!("New items are shared with this project’s agents.")),
            Self::Project => Some(olo_kit::tr!("Every agent of this project can read and use what you add here.")),
            Self::Lead => Some(olo_kit::tr!("Only this project’s lead can use what you add here, until this host is set up again.")),
            Self::Unknown => None,
        }
    }

    /// At the top of Import into the Vault, said before anything is chosen.
    pub(crate) fn importing(self) -> &'static str {
        match self {
            Self::Selective => olo_kit::tr!("Imported items stay in your password store."),
            Self::Project => olo_kit::tr!("Every agent of this project can read and use what you import here. It stays in your password store as it is."),
            Self::Lead => olo_kit::tr!("Only this project’s lead can use what you import here, until this host is set up again. It stays in your password store as it is."),
            Self::Unknown => olo_kit::tr!("What you import here stays in your password store as it is."),
        }
    }

    /// Said once `title` is in (`imported` from a password store, or added by hand): whole
    /// sentences, each through the words layer.
    pub(crate) fn landed(self, item: &VaultItemSummary, imported: bool) -> String {
        let title = &item.title;
        match (self, imported) {
            (Self::Selective, true) => olo_kit::tr!("Imported “{}” into the Vault.", title),
            (Self::Selective, false) => olo_kit::tr!("Added “{}” to the Vault.", title),
            (Self::Project, true) => olo_kit::tr!("Imported “{}” into the Vault: every agent of this project can use it.", title),
            (Self::Project, false) => olo_kit::tr!("Added “{}” to the Vault: every agent of this project can use it.", title),
            (Self::Lead, true) => olo_kit::tr!("Imported “{}” into the Vault: only this project’s lead can use it until this host is set up again.", title),
            (Self::Lead, false) => olo_kit::tr!("Added “{}” to the Vault: only this project’s lead can use it until this host is set up again.", title),
            (Self::Unknown, true) => olo_kit::tr!("Imported “{}” into the Vault.", title),
            (Self::Unknown, false) => olo_kit::tr!("Added “{}” to the Vault.", title),
        }
    }

    /// The Screens tab's word on where a screen's passwords come from.
    pub(crate) fn screens(self) -> &'static str {
        match self {
            Self::Selective => olo_kit::tr!("Agent Screens can use items shared with their project."),
            Self::Project => olo_kit::tr!("Every agent’s screens have every item in its project’s Vault."),
            Self::Lead => olo_kit::tr!("On this host a lead’s screens have every item in its project’s Vault, and another agent’s only what its lead shares with it, until the host is set up again."),
            Self::Unknown => olo_kit::tr!("An agent’s screens are filled from its project’s Vault."),
        }
    }

    /// Where Fill Password…'s sheet types from, as the screen's project's Vault came for it.
    pub(crate) fn filling(self) -> &'static str {
        match self {
            Self::Selective => olo_kit::tr!("Choose a password from this project’s Vault."),
            Self::Project => olo_kit::tr!("From this project’s Vault, which every agent of it can use."),
            Self::Lead => olo_kit::tr!("From this project’s Vault as this older host gives it: every item to its lead’s screens, and to another agent’s only what the lead shares with it."),
            Self::Unknown => olo_kit::tr!("From this project’s Vault."),
        }
    }

    /// Fill Password…'s tip for an agent's screen, its project's Vault empty.
    pub(crate) fn nothing_to_fill(self) -> &'static str {
        match self {
            Self::Lead => olo_kit::tr!("This project’s Vault has no password to type yet. On this host only its lead’s screens are filled from what you add, until the host is set up again."),
            Self::Project | Self::Selective | Self::Unknown => olo_kit::tr!("This project’s Vault has no password to type yet: add one in the Vault tab."),
        }
    }
}

fn column_width<'a>(labels: impl Iterator<Item = &'a str>) -> f32 {
    let widths = labels.map(|text| f32::from(style::text_width(text.to_owned(), style::PLAIN_SIZE, style::ui_font(FontWeight::NORMAL))));
    (widths.fold(0.0, f32::max) + 14.0).ceil()
}

/// The least room an item's title is given before a short column goes: an ordinary title's.
const TITLE_ROOM: f32 = 160.0;

impl VaultPane {
    /// The item selected is brought into view when the tab is next drawn.
    pub(crate) fn show_selected(&mut self) {
        self.reveal = true;
    }
}

/// Whether `item` is an SSH key (to sign with, never typed): of that kind, or holding nothing
/// but a private key and what is said of it.
pub(crate) fn is_ssh_key(item: &olo_armada_proto::VaultItemSummary) -> bool {
    matches!(item.category.to_ascii_uppercase().replace([' ', '-'], "_").as_str(), "SSH_KEY" | "SSHKEY")
        || (item.field_keys.iter().any(|k| k == "private_key") && item.field_keys.iter().all(|k| matches!(k.as_str(), "private_key" | "public_key" | "fingerprint" | "key_type" | "notesPlain")))
}

/// What removing `item` does, as Remove's question says it: what it can do (no agent reads
/// it or signs with it any more), and what it can't (a password an agent read, it may keep).
pub(crate) fn removal_said(item: &olo_armada_proto::VaultItemSummary) -> &'static str {
    if item.source_op_ref.is_some() {
        "Agents stop being able to read it from the Vault, and an SSH key in it stops signing. An agent that has already read a password may still have it: change it where it is used. It stays in the password store it was imported from."
    } else {
        "Agents stop being able to read it from the Vault, and an SSH key in it stops signing. An agent that has already read a password may still have it: change it where it is used."
    }
}

/// Where `url` signs in, as the table says it: its host ("https://staging.example.com/login"
/// → "staging.example.com").
fn place_of(url: &str) -> String {
    let rest = url.trim().split_once("://").map_or(url.trim(), |(_, rest)| rest);
    let host = rest.split(['/', '?', '#']).next().unwrap_or(rest);
    host.rsplit_once('@').map_or(host, |(_, host)| host).to_owned()
}

impl ArmadaApp {
    fn can_install_vault(&self) -> bool {
        matches!(self.vault.storage, VaultStorage::Legacy | VaultStorage::Unavailable) || self.vault.service_update
    }

    pub(crate) fn vault_set_up(&mut self, cx: &mut Cx<Self>) {
        if !self.can_install_vault() || self.vault_setting_up.is_some() {
            return;
        }
        match self.elevation_host().cloned() {
            Some(host) if !host.is_local() => {
                if let Some(admin) = host.admin_address.clone() {
                    let keys = crate::elevation::Credentials { admin, auth: host.effective_ssh_auth() };
                    self.run_vault_setup(Some(keys), cx);
                } else {
                    let key = self.host_key();
                    let tell = cx.messenger();
                    crate::elevation::select_admin(host, move |keys| {
                        tell.send(Msg::VaultSetUpWith(key.clone(), keys));
                    });
                }
            }
            _ => self.run_vault_setup(None, cx),
        }
    }

    pub(crate) fn run_vault_setup(&mut self, admin: Option<crate::elevation::Credentials>, cx: &mut Cx<Self>) {
        if !self.can_install_vault() || self.vault_setting_up.is_some() {
            return;
        }
        let Some(status) = self.status.clone() else { return };
        let host = self.elevation_host().cloned();
        let key = self.host_key();
        self.vault_setting_up = Some(key.clone());
        cx.work(move || crate::host_setup::set_up_vault(host.as_ref(), admin.as_ref(), &status), move |result| Msg::VaultSetUpDone(key, result));
        cx.invalidate();
    }

    pub(crate) fn choose_vault_share(&mut self, choice: ShareChoice, cx: &mut Cx<Self>) {
        if self.vault.storage != VaultStorage::Service || self.selected_vault_items.is_empty() || self.pending_confirm.is_some() {
            return;
        }
        let Some(tree) = self.active_tree.clone() else { return };
        let host = self.host_key();
        let items = self.selected_vault_items.clone();
        let now = Local::now();
        let share = match choice {
            ShareChoice::On => VaultShare::On,
            ShareChoice::Off => VaultShare::Off,
            ShareChoice::Minutes(minutes) => VaultShare::Until(now.timestamp_millis() + minutes * 60_000),
            ShareChoice::Tomorrow => {
                let tomorrow = now.date_naive().succ_opt().and_then(|d| d.and_hms_opt(0, 0, 0));
                let end = tomorrow.and_then(|midnight| Local.from_local_datetime(&midnight).earliest())
                    .unwrap_or_else(|| now + chrono::Duration::days(1));
                VaultShare::Until(end.timestamp_millis())
            }
            ShareChoice::Custom => {
                let tell = cx.messenger();
                CustomShare::open(now, move |end| {
                    tell.send(Msg::VaultShareAt { host: host.clone(), tree: tree.clone(), items: items.clone(), share: VaultShare::Until(end) });
                });
                return;
            }
        };
        self.message(Msg::VaultShareAt { host, tree, items, share }, cx);
    }

    /// The Vault changed (the host's word on it, or an item just added): its items by name,
    /// what the table says of each, and the widths its short columns ask.
    pub(crate) fn vault_changed(&mut self) {
        crate::vault_by_name(&mut self.vault.items);
        self.integrations.vault_changed(&self.vault);
        if !matches!(self.vault.storage, VaultStorage::Moving | VaultStorage::Unavailable) {
            let ids: HashSet<_> = self.vault.items.iter().map(|item| &item.item_id).collect();
            self.selected_vault_items.retain(|id| ids.contains(id));
        }
        let pane = &mut self.vault_pane;
        pane.places = self.vault.items.iter().map(|i| i.url.as_deref().map(place_of).unwrap_or_default()).collect();
        pane.user_w = column_width(self.vault.items.iter().filter_map(|i| i.username.as_deref())).clamp(90.0, 180.0);
        pane.place_w = column_width(pane.places.iter().map(String::as_str)).clamp(80.0, 180.0);
        pane.format = None;
    }

    fn refresh_vault_labels(&mut self, now: i64) {
        let pane = &mut self.vault_pane;
        let language = olo_kit::words::current().code;
        let h24 = olo_kit::when::twenty_four_hour();
        let format = (language, h24, olo_kit::when::day_number(now));
        if pane.format == Some(format) && pane.next_expiry.is_none_or(|end| end > now * 1000) {
            return;
        }
        if pane.format.is_none_or(|old| old.0 != language) {
            pane.bys = self.vault.items.iter().map(|i| if i.added_by_agent { olo_kit::tr!("agent {}", i.created_by) } else { i.created_by.clone() }).collect();
            pane.by_w = column_width(pane.bys.iter().map(String::as_str)).clamp(80.0, 160.0);
        }
        pane.format = Some(format);
        pane.next_expiry = None;
        pane.added = self.vault.items.iter().map(|i| olo_kit::when::short(i.created_at / 1000, now, h24)).collect();
        pane.sharing = self.vault.items.iter().map(|i| match i.share {
            VaultShare::On => olo_kit::words::tr("Shared").to_owned(),
            VaultShare::Until(end) if end > now * 1000 => {
                pane.next_expiry = Some(pane.next_expiry.map_or(end, |earlier| earlier.min(end)));
                olo_kit::tr!("Until {}", olo_kit::when::ahead(end / 1000, now, h24))
            }
            _ => olo_kit::words::tr("Not Shared").to_owned(),
        }).collect();
        // The widest dates at 1× are Spanish. With the cell insets, Added needs 118 points and Shared needs 226.
        pane.added_w = column_width(pane.added.iter().map(String::as_str)).clamp(70.0, 120.0);
        pane.share_w = column_width(pane.sharing.iter().map(String::as_str)).clamp(74.0, 228.0);
    }

    /// The table's selection is made to say what is selected (by id), as the table is
    /// ordered now.
    fn sync_vault_selection(&self) {
        let list = &self.vault_pane.items;
        let ids: HashSet<_> = self.selected_vault_items.iter().collect();
        let selected: BTreeSet<_> = (0..self.vault.items.len())
            .filter(|shown| self.vault.items.get(list.app_row(*shown)).is_some_and(|item| ids.contains(&item.item_id))).collect();
        let mut state = list.state_mut();
        if state.selected != selected {
            let first = selected.first().copied();
            state.anchor = first;
            state.cursor = first;
            state.selected = selected;
        }
    }

    /// The table's selection changed.
    pub(crate) fn vault_picked(&mut self, cx: &mut Cx<Self>) {
        self.selected_vault_items = self.vault_pane.items.selected_rows().into_iter()
            .filter_map(|row| self.vault.items.get(row).map(|item| item.item_id.clone())).collect();
        cx.invalidate();
    }

    /// A row's own menu: what the foot's buttons do for it, there too where the window is
    /// too narrow for them.
    pub(crate) fn vault_context(&mut self, row: usize, at: olo_kit::Point<olo_kit::Pixels>, cx: &mut Cx<Self>) {
        let Some(item) = self.vault.items.get(self.vault_pane.items.app_row(row)) else { return };
        if !self.selected_vault_items.contains(&item.item_id) {
            self.selected_vault_items = vec![item.item_id.clone()];
        }
        let idle = self.pending_confirm.is_none() && self.sheet == InlineSheet::None;
        let mut menu = Menu::new("Item");
        if self.vault.storage == VaultStorage::Service && idle {
            menu = menu.submenu(share_menu());
        }
        let menu = menu.item(self.remove_vault_label(), "remove").enabled(idle);
        let view = cx.view_ref();
        olo_kit::menu::context_menu(cx, menu, at, move |command, wcx| {
            match command {
                "remove" => view.send(wcx, Msg::RemoveSelectedVaultItem),
                other => {
                    if let Some(choice) = ShareChoice::from_command(other) {
                        view.send(wcx, Msg::VaultShareChoice(choice));
                    }
                }
            }
        });
        cx.invalidate();
    }

    fn remove_vault_label(&self) -> &'static str {
        if self.selected_vault_items.len() > 1 { "Remove Items…" } else { "Remove Item…" }
    }

    /// Where the update that shared the Vault with every agent is said, as this person closed
    /// it: by host, project and the update's time.
    pub(crate) fn vault_notice_key(&self) -> Option<String> {
        let became = self.vault.became_shared.as_ref()?;
        Some(format!("{}\n{}\n{}", self.connected_host_id.as_deref().unwrap_or_default(), self.vault.tree_id, became.at))
    }

    /// What the update that shared the Vault changed, as its notice says it: when, and how
    /// many items only the lead could use before (the SSH keys among them apart: every agent
    /// now signs with them).
    fn vault_became_shared_said(became: &olo_armada_proto::BecameShared) -> String {
        let h24 = olo_kit::when::twenty_four_hour();
        let when = olo_kit::when::day_at(became.at / 1000, olo_kit::when::now(), h24);
        let items = olo_kit::words::count(u64::from(became.items), "1 item", "{n} items");
        match (became.items, became.keys) {
            (0, _) => olo_kit::tr!("Since this host was updated {}, every agent of this project can use what is here.", when),
            (_, 0) => olo_kit::tr!("Since this host was updated {}, every agent of this project can use what is here: {} only its lead could use before.", when, items),
            (1, _) => olo_kit::tr!("Since this host was updated {}, every agent of this project can use what is here: 1 item only its lead could use before, an SSH key every agent can now sign in with.", when),
            (_, keys) => {
                let keys = olo_kit::words::count(u64::from(keys), "1 of them an SSH key", "{n} of them SSH keys");
                olo_kit::tr!("Since this host was updated {}, every agent of this project can use what is here: {} only its lead could use before, {} every agent can now sign in with.", when, items, keys)
            }
        }
    }

    /// The notices over the table: an older host's (its Vault is still its lead's), or the
    /// update's, until this person closes it.
    fn vault_notice(&self, cx: &mut Cx<Self>) -> Option<Element> {
        let p = theme::palette();
        if VaultReach::of(&self.vault) == VaultReach::Lead {
            let said = "This host runs an older Olo Agent Armada: there, other agents of a project use only what its lead shares with them. Set the host up again to update it and share its Vault with every agent.";
            let actions = button_row().child(Button::new("Set Up This Host Again…").on_click(cx.msg(Msg::UpdateHost)));
            return Some(beos_alert_card("vault-older-host", "warning", WARNING_AMBER, "This Host’s Vault Is Its Lead’s", vec![StringView::new(said).small(true).dim(true).wrap(true).into_element()], actions));
        }
        let became = self.vault.became_shared.as_ref()?;
        let key = self.vault_notice_key()?;
        if self.config.vault_notices_closed.contains(&key) {
            return None;
        }
        let said = Self::vault_became_shared_said(became);
        let actions = button_row().child(Button::new("Close").on_click(cx.msg(Msg::CloseVaultNotice)));
        Some(beos_alert_card(
            "vault-became-shared",
            "info",
            p.keyboard_navigation,
            "Every Agent of This Project Can Use Its Vault",
            vec![StringView::new(said).small(true).dim(true).wrap(true).into_element()],
            actions,
        ))
    }

    pub(crate) fn build_vault_tab(&mut self, cx: &mut Cx<Self>, avail_w: f32, avail_h: f32) -> Element {
        let has_project = self.active_tree.is_some();
        let storage = self.vault.storage;
        let ready = !matches!(storage, VaultStorage::Moving | VaultStorage::Unavailable);
        let can_add = self.conn.is_some() && has_project && ready;

        // The columns: the title has the room first; the short columns are as wide as what
        // they hold asks, each going whole where there isn't room for it (where it signs in
        // first, then when it was added, then who added it, then its username).
        let table_w = avail_w - self.page_insets() - 4.0 - olo_kit::widgets::SCROLL_BAR;
        self.refresh_vault_labels(olo_kit::when::now());
        let pane = &self.vault_pane;
        // (Kept in the order they are shown; dropped in the order named. Each as wide as its
        // title in the person's language too before the title's room is worked out: German's
        // "Hinzugefügt von" and "Hinzugefügt" grew after, and the last went out of the well.)
        let mut short: Vec<(&'static str, Column)> =
            [("Shared", pane.share_w), ("Username", pane.user_w), ("Site", pane.place_w), ("Added By", pane.by_w), ("Added", pane.added_w)]
                .into_iter()
                .filter(|(name, _)| *name != "Shared" || storage == VaultStorage::Service)
                .map(|(name, w)| (name, Column::new(name, w).fits_title()))
                .collect();
        for drop in ["Site", "Added", "Added By", "Username"] {
            if TITLE_ROOM + short.iter().map(|c| c.1.width).sum::<f32>() <= table_w {
                break;
            }
            short.retain(|c| c.0 != drop);
        }
        let shown: Vec<&'static str> = short.iter().map(|c| c.0).collect();
        // (Its rows in the order the person sorted them, the item chosen kept by its id; then
        // its selection made to say so, in that order.)
        let titles: Vec<&'static str> = std::iter::once("Title").chain(shown.iter().copied()).collect();
        let items = &self.vault.items;
        self.sorted(cx, "vault-items", &self.vault_pane.items, &titles, items.len(), |row, title| match title {
            "Title" => sort_text(&items[row].title),
            "Shared" => SortKey::Time(match items[row].share { VaultShare::Off => 0, VaultShare::On => i64::MAX, VaultShare::Until(end) => end }),
            "Username" => sort_text(items[row].username.as_deref().unwrap_or_default()),
            "Site" => sort_text(self.vault_pane.places.get(row).map_or("", String::as_str)),
            "Added By" => sort_text(self.vault_pane.bys.get(row).map_or("", String::as_str)),
            _ => SortKey::Time(items[row].created_at),
        });
        self.sync_vault_selection();
        if std::mem::take(&mut self.vault_pane.reveal)
            && let Some(shown) = self.selected_vault_items.first().and_then(|id| self.vault.items.iter().position(|i| &i.item_id == id)).and_then(|row| self.vault_pane.items.shown_row(row))
        {
            self.vault_pane.items.reveal(cx, shown);
        }
        let title_w = (table_w - short.iter().map(|c| c.1.width).sum::<f32>()).max(90.0);
        let mut cols = vec![Column::new("Title", title_w)];
        cols.extend(short.into_iter().map(|(_, column)| column));
        let table = ColumnListView::new(cx, "vault-items", &self.vault_pane.items, cols, self.vault.items.len(), move |this: &Self, cell: &mut Cell, g: &mut Painter| {
            let row = this.vault_pane.items.app_row(cell.row);
            let Some(item) = this.vault.items.get(row) else { return };
            let p = theme::palette();
            let quiet = if cell.selected { cell.text_color } else { style::secondary_text(&p) };
            let or_none = |text: &str| if text.trim().is_empty() { "—".to_owned() } else { text.to_owned() };
            let said = match cell.column.checked_sub(1).and_then(|c| shown.get(c)) {
                // (No key before each: every row had the same one, which says nothing.)
                None => return cell.text(g, item.title.clone()),
                Some(&"Shared") => or_none(this.vault_pane.sharing.get(row).map_or("", String::as_str)),
                Some(&"Username") => or_none(item.username.as_deref().unwrap_or_default()),
                Some(&"Site") => or_none(this.vault_pane.places.get(row).map_or("", String::as_str)),
                Some(&"Added By") => or_none(this.vault_pane.bys.get(row).map_or("", String::as_str)),
                Some(_) => or_none(this.vault_pane.added.get(row).map_or("", String::as_str)),
            };
            cell.text_with(g, said, style::ui_font(FontWeight::NORMAL), quiet);
        })
        .type_select(|this: &Self, row| this.vault.items.get(this.vault_pane.items.app_row(row)).map(|i| SharedString::from(i.title.clone())).unwrap_or_default())
        .on_select(cx.msg(Msg::VaultPicked))
        .on_context(cx.msg_with(|(row, at): &(usize, olo_kit::Point<olo_kit::Pixels>)| Msg::VaultContext(*row, *at)));
        let table = sorts(table, cx, "vault-items", &self.vault_pane.items, &titles);
        let items: Element = if storage == VaultStorage::Moving {
            armada_empty_well_with("passwords", "Moving the Vault", "", true, avail_w.min(360.0), vec![olo_kit::widgets::turning_of(READING_RING)])
        } else if storage == VaultStorage::Unavailable {
            let retry = Button::new("Try Again").on_click(cx.msg(Msg::VaultRetry)).into_element();
            armada_empty_well_with("passwords", "Vault Service Unavailable", "Try the Vault again after the host’s service is running.", true, avail_w.min(360.0), vec![retry])
        } else if !has_project {
            armada_empty_well_for("passwords", "No Project Yet", "A Vault is a project’s. Launch a lead agent to make this host’s first project.", avail_h)
        } else if self.vault.items.is_empty() {
            armada_empty_well_for("passwords", "The Vault Is Empty", VaultReach::of(&self.vault).empty(), avail_h)
        } else {
            div().size_full().on_key_down(cx.listener(|this, e: &olo_kit::KeyDownEvent, cx| {
                if matches!(e.keystroke.key.as_str(), "delete" | "backspace") && !e.keystroke.modifiers.modified() {
                    this.message(Msg::RemoveSelectedVaultItem, cx);
                }
            })).child(table).into_element()
        };

        // Its heading, beside the way back to the agents where a page has that in its head.
        // (No count over the empty well, which says it.)
        let count = if has_project && !self.vault.items.is_empty() { olo_kit::words::count(self.vault.items.len() as u64, "1 item", "{n} items") } else { String::new() };
        let mut heading = div().flex().flex_row().items_center().justify_between().w_full().flex_shrink_0().child(StringView::new("Vault").bold(true).height(m::LABEL_ROW));
        if !count.is_empty() {
            heading = heading.child(StringView::new(count).small(true).beside(style::PLAIN_SIZE).dim(true).height(m::LABEL_ROW));
        }
        let heading = if self.back_in_page() {
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(m::TIGHT))
                .w_full()
                .flex_shrink_0()
                .child(ArrowButton::back("Show Agents").on_click(cx.msg(Msg::ShowSidebar)))
                .child(div().flex_1().min_w_0().child(heading))
                .into_element()
        } else {
            heading.into_element()
        };

        let mut page = div().size_full().flex().flex_col().gap(px(m::STACK)).child(heading);
        if self.can_install_vault() {
            let (label, description) = match storage {
                VaultStorage::Legacy => ("Set Up…", "Give the Vault its own account to protect the files that hold its passwords and keys."),
                VaultStorage::Unavailable => ("Install Again…", "Install the Vault service again if it doesn’t start."),
                _ => ("Update…", "Update the Vault service to match this host’s Armada daemon."),
            };
            let setting_up = self.vault_setting_up.as_ref() == Some(&self.host_key());
            let said = if setting_up { "Setting up the Vault service…" } else { description };
            let mut install = Button::new(label).enabled(!setting_up && self.conn.is_some()).on_click(cx.msg(Msg::VaultSetUp));
            if storage == VaultStorage::Legacy {
                install = install.tip("Armada will move the Vault. Backups made before the move may still contain the old key.");
            }
            page = page.child(
                div().w_full().flex().flex_row().items_center().gap(px(m::SPACING)).flex_shrink_0()
                    .child(div().flex_1().min_w_0().child(StringView::new(said).small(true).dim(true).wrap(true)))
                    .child(install),
            );
        }
        // (Whose it all is, said once: under the heading while there is anything in it and no
        // notice is shown. The update's notice says it; an older host's says otherwise, where
        // it would be false; the empty well says it in its own words. It stays while an alert
        // is open, the table giving the room, so nothing above it moves. In a window as short
        // as a horizontal third it gives way to the list, which kept a row and a half beside
        // it: the heading and the count stay.)
        let notice = self.vault_notice(cx);
        if let Some(said) = VaultReach::of(&self.vault).listed().filter(|_| storage != VaultStorage::Legacy && !self.vault.items.is_empty() && notice.is_none() && avail_h >= 200.0) {
            page = page.child(StringView::new(said).small(true).dim(true).wrap(true));
        }
        if let Some(notice) = notice {
            page = page.child(notice);
        }
        page = page.child(div().flex_1().min_h_0().w_full().child(items));
        if let Some(alert) = self.build_confirm_alert_for_tab(MainTab::Vault, cx) {
            page = page.child(alert);
        }

        // The footer: put one in by hand or from a person's store, take one out; when it was
        // last asked, and asking again. (Each button whole or not there, the last to go
        // first: what goes is in the row's menu, and the app's.)
        let has_item = !self.selected_vault_items.is_empty() && !self.vault.items.is_empty() && ready;
        let idle = self.pending_confirm.is_none() && self.sheet == InlineSheet::None;
        let tip = |button: Button| if has_project { button } else { button.tip("A Vault is a project’s: launch a lead agent to make this host’s first project.") };
        let mut footer = div()
            .flex()
            .flex_row()
            .flex_wrap()
            .items_center()
            .gap(px(m::TIGHT))
            .w_full()
            .flex_shrink_0()
            .child(tip(Button::new("Add Item…").default(has_project && self.vault.items.is_empty() && self.page_default()).enabled(can_add).on_click(cx.msg(Msg::OpenVaultAddDialog))));
        if avail_w >= 380.0 {
            footer = footer.child(tip(Button::new("Import from Passwords…").enabled(can_add).on_click(cx.msg(Msg::OpenVaultImportDialog))));
        }
        if storage == VaultStorage::Service {
            let view = cx.view_ref();
            footer = footer.child(Button::new("Share").menu().enabled(has_item && idle).on_click(move |_, wcx| {
                let bounds = wcx.listener_bounds();
                olo_kit::menu::popup(wcx, share_menu(), bounds, olo_kit::Corner::BottomLeft, move |command, wcx| {
                    if let Some(choice) = ShareChoice::from_command(command) {
                        view.send(wcx, Msg::VaultShareChoice(choice));
                    }
                });
            }));
        }
        if avail_w >= 620.0 {
            footer = footer.child(Button::new(self.remove_vault_label()).enabled(has_item && idle).on_click(cx.msg(Msg::RemoveSelectedVaultItem)));
        }
        footer = footer.child(div().flex_1().min_w_0());
        if avail_w >= 820.0 && let Some(at) = self.last_updated {
            footer = footer.child(StringView::new(olo_kit::tr!("Updated {}", crate::hhmm(at))).small(true).beside(style::PLAIN_SIZE).dim(true).height(m::LABEL_ROW));
        }
        if avail_w >= 700.0 {
            footer = footer.child(Button::new("Refresh").on_click(cx.listener(|this, _, cx| this.refresh_live(cx))));
        }
        page.child(footer).into_element()
    }
}

struct CustomShare {
    date: Child<TextField>,
    apply: Arc<dyn Fn(i64) + Send + Sync>,
    error: bool,
}

impl CustomShare {
    fn open(now: DateTime<Local>, apply: impl Fn(i64) + Send + Sync + 'static) {
        let text = (now + chrono::Duration::hours(1)).format("%Y-%m-%d %H:%M").to_string();
        let apply = Arc::new(apply);
        open_window(WindowOptions::new("End Vault Share", 390.0, 1.0).dialog().child().fits_content(), move |cx| {
            let date = cx.new_view(|_| TextField::new().name("End Date and Time").with_text(text.clone()));
            cx.subscribe(&date, |this: &mut Self, event: &TextFieldEvent, cx| {
                if matches!(event, TextFieldEvent::Entered) {
                    this.message(true, cx);
                }
            });
            date.focus(cx);
            Self { date, apply: apply.clone(), error: false }
        });
    }
}

impl View for CustomShare {
    type Message = bool;

    fn message(&mut self, save: bool, cx: &mut Cx<Self>) {
        if save {
            let end = NaiveDateTime::parse_from_str(self.date.read(cx).text().trim(), "%Y-%m-%d %H:%M").ok()
                .and_then(|date| Local.from_local_datetime(&date).single()).filter(|end| *end > Local::now());
            let Some(end) = end else {
                self.error = true;
                cx.invalidate();
                return;
            };
            (self.apply)(end.timestamp_millis());
        }
        cx.close_window();
    }

    fn body(&mut self, cx: &mut Cx<Self>) -> Element {
        let body = div().flex().flex_col().gap(px(m::SPACING)).p(px(m::WINDOW_INSET)).w_full()
            .child(StringView::new("Enter the local date and time as YYYY-MM-DD HH:MM.").wrap(true))
            .child(TextControl::new(cx, &self.date).label("End Date and Time"))
            .children(self.error.then(|| olo_kit::widgets::inline_error("Enter a valid date and time in the future.")))
            .child(button_row().child(Button::new("Cancel").on_click(cx.msg(false))).child(Button::new("Set").default(true).on_click(cx.msg(true))));
        crate::dialog_csd_wrap(olo_kit::words::tr("End Vault Share"), "vault-share", body.into_element(), cx)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::projects::test_host::{ask, columns, folded_and_not};

    /// The Vault's columns are laid out for the page's own width, its tabs folded into their
    /// pop-up or not: a page as wide either way has the same columns, each as wide. (Fault:
    /// folded, no panel is round the page and it is told its own width, but the panel's 16
    /// points were taken off it all the same: the last column drew 16 points wider than
    /// given and the Title 16 narrower, and a short column went where it fitted: builder-6,
    /// folded-width.)
    #[test]
    fn the_vaults_columns_have_the_pages_width_folded_or_not() {
        let _lint = olo_kit::lint::Lint::new();
        let config = crate::config::ClientConfig { hosts: Vec::new(), active_host_id: None, ..Default::default() };
        let window = olo_kit::open_window(olo_kit::WindowOptions::new("Olo Agent Armada", 640.0, 680.0), move |cx| ArmadaApp::with_config(None, config, cx));
        let item = |id: &str, title: &str| serde_json::json!({ "item_id": id, "tree_id": "t", "title": title, "category": "login", "username": "sam", "created_by": "sam", "created_at": 0, "updated_at": 0 });
        let vault: VaultSnapshot = serde_json::from_value(serde_json::json!({ "tree_id": "t", "owner_handle": "", "items": [item("v1", "Stripe"), item("v2", "Staging database")] })).unwrap();
        ask(&window, move |app, cx| {
            app.connecting = true;
            app.active_tree = Some("t".into());
            app.vault = vault;
            app.vault_changed();
            app.tab = MainTab::Vault;
            cx.invalidate();
        });
        let (folded, unfolded) = folded_and_not(&window, |nodes| columns(nodes).iter().any(|(title, _)| title == "Title"));
        assert_eq!(columns(&folded), columns(&unfolded), "the Vault's columns folded, and unfolded in a page as wide");
        window.close();
    }
}
