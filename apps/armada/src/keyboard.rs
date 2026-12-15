//! Where the keyboard goes as the person moves about the window. A terminal is what a
//! person types into, so the Agent tab's terminal has the keyboard whenever it is what
//! they look at: the tab shown (by its tab, the Window menu, its shortcut, the section
//! menu of a narrow window), an agent's row pressed or opened (Return, a double click),
//! the host connected to with an agent shown; and back once a sheet or a confirmation
//! in the page is put away. The arrow keys walking the tree keep it in the tree. Each
//! other tab gives it to its main control where it has one (Status's table in
//! its List view, the Vault's passwords, the screens' list); Agent Pins and Providers
//! have none. Never on a push from the daemon, and never from a field being typed in:
//! only on what the person did, and on a connection or a return only where no field has
//! it. (Not "where nothing has it": the window gives the keyboard to its first control as
//! it opens, so something always had it by the time the app connected, and the terminal
//! never did.)
//!
//! A locked terminal (an agent's, until the person unlocks it: `terminal_view::Lock`)
//! gives its keyboard to the message bar instead, where what is typed goes in any case
//! (`TerminalEvent::Redirected`): the same moments, the bar's field.

use super::*;

impl ArmadaApp {
    /// The tab shown takes the keyboard: a tab chosen, by whatever means.
    pub(crate) fn give_tab_keyboard(&mut self, cx: &mut Cx<Self>) {
        // A child can keep focus after its tab leaves the window. Give
        // the window the keyboard first, in case the new page is empty.
        self.navigation.fallback.focus(cx);
        match self.tab {
            MainTab::Agent => self.give_agent_keyboard(cx),
            MainTab::Board => {
                if let Some(list) = self.board_pane.main_list() {
                    list.focus(cx);
                } else if self.board_pane.view == crate::board::BoardView::Jobs {
                    self.jobs_pane.main_list().focus(cx);
                }
            }
            MainTab::Integrations => self.integrations.list.focus(cx),
            MainTab::Vault => self.vault_pane.main_list().focus(cx),
            MainTab::Screens => self.screens_pane.main_list().focus(cx),
            MainTab::Activity => self.activity.list.focus(cx),
            MainTab::Pins | MainTab::TokenPool => {}
        }
    }

    /// The tab's main control takes the keyboard back, unless a field has it: what had it
    /// (a sheet's field, a confirmation's button) is gone, or was the button that asked.
    fn keyboard_back(&mut self, cx: &mut Cx<Self>) {
        if self.edit_field(cx).is_none() && !self.any_search_focused(cx) {
            self.give_tab_keyboard(cx);
        }
    }

    /// Whether a sheet or a confirmation is open in the page, or the notice that the
    /// settings didn't read asks whether to start fresh.
    pub(crate) fn asking_in_page(&self) -> bool {
        self.sheet != InlineSheet::None || self.pending_confirm.is_some() || !self.page_default()
    }

    /// Whether a page's own default button is the window's: not while the notice across
    /// the window asks whether to start fresh (one default to a window, the question's
    /// Cancel: Return goes to the first one made, and a page's was made before it).
    pub(crate) fn page_default(&self) -> bool {
        self.settings_notice != crate::settings_notice::SettingsNotice::Asking && self.fork_question().is_none()
    }

    /// After each message: one that put a sheet or a confirmation away (by any of the
    /// many ways one goes) gives the keyboard back.
    pub(crate) fn keyboard_after(&mut self, asked_before: bool, cx: &mut Cx<Self>) {
        if asked_before && !self.asking_in_page() {
            self.keyboard_back(cx);
        }
    }

    /// Connected with an agent shown on the Agent tab: its terminal has the keyboard,
    /// unless a field being typed in has it. Only for the window's first connection and
    /// one the person asked for (`connect_host`): a connection made again by itself after
    /// a drop leaves the keyboard where it is (a person walking the tree with the arrows
    /// had the next arrow sent to the agent's program).
    pub(crate) fn keyboard_on_connect(&mut self, cx: &mut Cx<Self>) {
        if self.tab == MainTab::Agent && self.current_agent().is_some() && self.edit_field(cx).is_none() && !self.any_search_focused(cx) {
            self.give_agent_keyboard(cx);
        }
    }

    /// The Agent tab's keyboard to where the person writes: the terminal, or the message
    /// bar where the terminal is locked.
    pub(crate) fn give_agent_keyboard(&mut self, cx: &mut Cx<Self>) {
        // (A file manager shown in the agent's place: its view has it, where it would take it
        // itself, its list. Its view as a whole was its root's: the list never had it.)
        if let Some(fm) = self.shown_file_manager() {
            fm.view.update(cx, |v, cx| v.take_keyboard(cx));
            return;
        }
        if self.terminal.read(cx).is_locked() && self.current_agent().is_some_and(|a| a.cli != CliKind::Command) {
            self.agent_message.field.focus(cx);
        } else {
            self.terminal.update(cx, |t, cx| t.take_keyboard(cx));
        }
    }
}
