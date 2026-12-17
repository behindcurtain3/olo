//! The Conversation section of an agent's Advanced… window (ARMADA-HOST-20): which of its
//! conversations its next start resumes, as the daemon lists them (`oa session list`): the
//! one it resumes first, the one its harness said it is in where that couldn't be proven its
//! own, then those it left, the newest first, and those its harness's records say were begun
//! from any of them. A person chooses another, or none, while it is stopped (`oa session
//! use`): a person's alone, never an agent's. Where its conversation is unsure, the pane
//! says so first, and its next start asks until a person has chosen; Activity's item for
//! it leads here.
//!
//! Listed when the section is shown, and again when the agent's record of its conversations
//! changes as the main window was told it: nothing is asked while nothing changes. A listing
//! that failed is not asked again for the same record ([`ConversationPane::asks_for`]): only
//! when the record changes, the section is shown again, or the host is heard again after it
//! didn't answer.

use olo_armada_proto::{CliKind, ConversationChange, ConversationInfo, Request, ResponseData};
use olo_kit::widgets::{Button, Cell, Column, ColumnListView, ListModel, StringView};
use olo_kit::{Cx, Element, FontWeight, IntoElement as _, Painter, ParentElement as _, Styled as _, div, metrics as m, px, style};

use super::{AdvancedMsg, AdvancedWindow, Failure, Section, is_older, now_secs};

/// What the section keeps: the conversations as last listed, and what they were listed for.
pub struct ConversationPane {
    /// None until listed.
    listed: Option<Vec<ConversationInfo>>,
    list: ListModel,
    /// The agent's record of its conversations when they were listed: listed again when it
    /// changes ([`said_of`]).
    listed_for: Option<String>,
    /// The record a listing failed for, and what was said of it: not asked again for it.
    failed: Option<(String, String)>,
    /// A listing is out, for this record.
    asking: Option<String>,
    /// The daemon has no list of conversations (one older than it).
    older: bool,
}

impl Default for ConversationPane {
    fn default() -> Self {
        Self { listed: None, list: ListModel::new(false), listed_for: None, failed: None, asking: None, older: false }
    }
}

impl ConversationPane {
    /// Whether the conversations are asked for now, the agent's record being `key`
    /// ([`said_of`]): never while one listing is out or of a daemon that has none, nor again
    /// for a record whose listing failed, nor for one already listed.
    fn asks_for(&self, key: &str) -> bool {
        self.asking.is_none() && !self.older && self.failed.as_ref().is_none_or(|(k, _)| k != key) && !(self.listed.is_some() && self.listed_for.as_deref() == Some(key))
    }

    /// A listing asked for the agent's record `key`.
    fn asking_for(&mut self, key: String) {
        self.asking = Some(key);
    }

    /// The listing out answered with `list`: what is shown is for the record it was asked for.
    fn listed(&mut self, list: Vec<ConversationInfo>) {
        self.listed_for = self.asking.take();
        self.failed = None;
        self.listed = Some(list);
    }

    /// The listing out failed, `said` of it: not asked again for that record. (A list shown
    /// stays, and stays what it was listed for.)
    fn failed(&mut self, said: String) {
        self.failed = self.asking.take().map(|key| (key, said));
    }

    /// Shown again, or its host heard again after it didn't answer: a listing that failed is
    /// asked again.
    pub(super) fn ask_again(&mut self) {
        self.failed = None;
    }
}

#[derive(Clone)]
pub enum ConversationMsg {
    /// Shown from elsewhere (Activity's item): the section chosen, in front.
    Show,
    Listed(Result<Vec<ConversationInfo>, Failure>),
    /// The one selected, resumed at its next start.
    Resume,
    /// None resumed: its next start begins afresh.
    Fresh,
    /// What became of [`Self::Resume`] or [`Self::Fresh`] (`true`: afresh).
    Used(Result<(), Failure>, bool),
}

/// The agent's record of its conversations, as a key: what it resumes, what it left, and
/// whether it is unsure and of what.
fn said_of(agent: &olo_armada_proto::AgentView) -> String {
    let l = &agent.lineage;
    let left: Vec<&str> = l.left.iter().map(|c| c.id.as_str()).collect();
    let unsure = l.unsure.as_ref().map(|u| format!("{}@{}", u.reported.as_deref().unwrap_or("-"), u.at_ms)).unwrap_or_default();
    format!("{}|{:?}|{}|{unsure}", agent.cli.as_str(), l.conversation_id, left.join(","))
}

/// The list and the selection detail describe the same record.
fn standing(c: &ConversationInfo, unsure: bool, now: i64, h24: bool) -> String {
    let at = |ms: i64| olo_kit::when::day_at(ms / 1000, now, h24);
    let how = if c.current && unsure {
        olo_kit::tr!("Recorded conversation").to_owned()
    } else if c.current {
        olo_kit::tr!("Resumes at its next start").to_owned()
    } else if c.reported {
        olo_kit::tr!("Its harness says it is in this one").to_owned()
    } else if let (Some(by), Some(ms)) = (c.left_by, c.left_at_ms) {
        match by {
            ConversationChange::Clear => olo_kit::tr!("Left at /clear {}", at(ms)).to_owned(),
            ConversationChange::Resume => olo_kit::tr!("Left at /resume {}", at(ms)).to_owned(),
            ConversationChange::New => olo_kit::tr!("Left at /new {}", at(ms)).to_owned(),
            ConversationChange::Fork => olo_kit::tr!("Left for a branch {}", at(ms)).to_owned(),
            ConversationChange::Person => olo_kit::tr!("Left as a person chose another {}", at(ms)).to_owned(),
            ConversationChange::Import => olo_kit::tr!("Left for an imported one {}", at(ms)).to_owned(),
            ConversationChange::Harness => olo_kit::tr!("Left {}", at(ms)).to_owned(),
            ConversationChange::Other => olo_kit::tr!("Left {}", at(ms)).to_owned(),
        }
    } else if c.derived_via.as_deref() == Some("clear") {
        olo_kit::tr!("Begun by /clear from one of these").to_owned()
    } else {
        olo_kit::tr!("Begun from one of these").to_owned()
    };
    let state = match c.last_written_ms {
        Some(ms) if c.there => format!("{how} · {} · {}", olo_kit::tr!("written {}", at(ms)), olo_armada_proto::files::size_said(c.bytes)),
        _ => format!("{how} · {}", olo_kit::tr!("its record isn’t there")),
    };
    c.cli.map_or_else(|| state.clone(), |cli| format!("{} · {state}", cli.display_name()))
}

impl AdvancedWindow {
    /// The section shown: its conversations listed, where they aren't for the agent as it
    /// is now.
    pub(super) fn conversation_shown(&mut self, cx: &mut Cx<Self>) {
        let now = said_of(&self.agent);
        if self.section != Section::Conversation || !self.conversation.asks_for(&now) {
            return;
        }
        self.conversation.asking_for(now);
        let request = Request::SessionList { tree_id: self.agent.tree_id.clone(), handle: self.agent.handle.clone() };
        let conn = self.conn.clone();
        let messenger = cx.messenger();
        olo_kit::app_kit::pool::run(move || {
            let got = match conn.call_reply(request) {
                Ok(reply) if reply.ok => match reply.data {
                    Some(ResponseData::Conversations(list)) => Ok(list),
                    _ => Ok(Vec::new()),
                },
                Ok(reply) if is_older(&reply) => Err(Failure::Older),
                Ok(reply) => Err(Failure::Said(reply.error.unwrap_or_else(|| olo_kit::words::tr("The daemon refused.").into()))),
                Err(e) => Err(Failure::Unanswered(e)),
            };
            messenger.send(AdvancedMsg::Conversation(ConversationMsg::Listed(got)));
        })
        .detach();
    }

    /// The conversation selected, where one is.
    fn conversation_selected(&self) -> Option<&ConversationInfo> {
        let row = self.conversation.list.state().single()?;
        self.conversation.listed.as_ref()?.get(row)
    }

    /// The conversations listed: the one selected stays so; else the one its harness named
    /// where it is unsure, else the one it resumes.
    fn conversations_taken(&mut self, list: Vec<ConversationInfo>) {
        let selected = self.conversation_selected().map(|c| (c.id.clone(), c.cli));
        let at = selected.and_then(|(id, cli)| list.iter().position(|c| c.id == id && c.cli == cli)).or_else(|| list.iter().position(|c| c.reported)).or_else(|| list.iter().position(|c| c.current));
        self.conversation.listed(list);
        let mut state = self.conversation.list.state_mut();
        match at {
            Some(row) => state.select(row),
            None => state.selected.clear(),
        }
    }

    /// `oa session use`, as a person: `chosen`, or none (afresh).
    fn conversation_use(&mut self, chosen: Option<(String, Option<CliKind>)>, cx: &mut Cx<Self>) {
        if self.busy {
            return;
        }
        self.busy = true;
        self.said = None;
        let afresh = chosen.is_none();
        let (conversation_id, conversation_cli) = chosen.map_or((None, None), |(id, cli)| (Some(id), cli));
        let request = Request::SessionUse { tree_id: self.agent.tree_id.clone(), handle: self.agent.handle.clone(), conversation_id, conversation_cli };
        let conn = self.conn.clone();
        let messenger = cx.messenger();
        olo_kit::app_kit::pool::run(move || {
            let got = match conn.call_reply(request) {
                Ok(reply) if reply.ok => Ok(()),
                Ok(reply) if is_older(&reply) => Err(Failure::Older),
                Ok(reply) => Err(Failure::Said(reply.error.unwrap_or_else(|| olo_kit::words::tr("The daemon refused.").into()))),
                Err(e) => Err(Failure::Unanswered(e)),
            };
            messenger.send(AdvancedMsg::Conversation(ConversationMsg::Used(got, afresh)));
        })
        .detach();
        cx.invalidate();
    }

    pub(super) fn conversation_message(&mut self, msg: ConversationMsg, cx: &mut Cx<Self>) {
        match msg {
            ConversationMsg::Show => {
                self.section = Section::Conversation;
                self.said = None;
                self.removing = None;
                self.conversation.ask_again();
                self.conversation_shown(cx);
            }
            ConversationMsg::Listed(got) => {
                // (With no list yet, the well says what failed; over one, the old list stays
                // and the line under it says so.)
                let over_a_list = self.conversation.listed.is_some();
                match got {
                    Ok(list) => {
                        self.conversations_taken(list);
                        self.host_heard(cx);
                    }
                    Err(Failure::Older) => {
                        self.conversation.asking = None;
                        self.conversation.older = true;
                    }
                    Err(Failure::Said(e)) => {
                        self.conversation.failed(e.clone());
                        if over_a_list {
                            self.said = Some((e, true));
                        }
                    }
                    Err(Failure::Unanswered(e)) => {
                        let said = self.host_label.trouble(&e);
                        self.conversation.failed(said.clone());
                        if over_a_list {
                            self.said = Some((said.clone(), true));
                        }
                        // (So the window knows its host hasn't answered: heard again, it lists.)
                        self.said_tip = Some((said, e));
                    }
                }
                // (The agent changed again while it was listed: listed again.)
                self.conversation_shown(cx);
            }
            ConversationMsg::Resume => {
                if let Some(chosen) = self.conversation_selected().filter(|c| !c.current && c.there && c.cli.is_none_or(|cli| cli == self.agent.cli)).map(|c| (c.id.clone(), c.cli)) {
                    self.conversation_use(Some(chosen), cx);
                }
            }
            ConversationMsg::Fresh => self.conversation_use(None, cx),
            ConversationMsg::Used(got, afresh) => {
                self.busy = false;
                match got {
                    // (The daemon tells the agent as it is now: listed again by that.)
                    Ok(()) => {
                        self.host_heard(cx);
                        let said = if afresh {
                            olo_kit::tr!("{} begins a new conversation at its next start.", self.agent.handle)
                        } else {
                            olo_kit::tr!("Chosen: {} takes it up at its next start.", self.agent.handle)
                        };
                        self.said = Some((said.to_owned(), false));
                    }
                    Err(Failure::Older) => self.conversation.older = true,
                    Err(Failure::Said(e)) => self.said = Some((e, true)),
                    Err(Failure::Unanswered(e)) => {
                        let said = self.host_label.trouble(&e);
                        self.said = Some((said.clone(), true));
                        self.said_tip = Some((said, e));
                    }
                }
            }
        }
        cx.invalidate();
    }

    pub(super) fn conversation_pane(&mut self, width: f32, cx: &mut Cx<Self>) -> Element {
        let handle = self.agent.handle.clone();
        let running = self.agent.state.is_live();
        let mut pane = div().w_full().flex().flex_col().gap(px(m::SPACING));
        if self.conversation.older {
            return pane.h(px(super::WELL_H))
                .child(crate::armada_empty_well(
                    "software-update",
                    match self.host_label.in_sentence() {
                        Some(host) => olo_kit::tr!("Update Olo on {}", host),
                        None => olo_kit::tr!("Update Olo on this computer").to_owned(),
                    },
                    olo_kit::tr!("{}’s conversation is chosen here once the host has this version of Olo Agent Armada.", handle),
                    false,
                ))
                .into_element();
        }
        // (Unsure: said first, as a warning is, and what its start does until it is chosen.)
        if let Some(unsure) = &self.agent.lineage.unsure {
            let body = vec![
                StringView::new(olo_kit::tr!("It may be in another conversation than the one recorded, and that couldn’t be proven: {}.", unsure.why)).wrap(true).into_element(),
                StringView::new(olo_kit::tr!("Its next start asks until you choose one below, or start afresh.")).dim(true).wrap(true).into_element(),
            ];
            pane = pane.child(crate::beos_alert_card_opt("conversation-unsure", "warning", crate::WARNING_AMBER, olo_kit::tr!("Its conversation may have changed"), body, None));
        } else if let Some(list) = self.conversation.listed.as_ref().filter(|l| !l.is_empty()) {
            // (Said over a list: over none, the well says what its next start does. With none
            // of them its own, afresh chosen, it begins a new one: it said "resumes the first
            // of these" over a list with none first.)
            let said = if list.iter().any(|c| c.current) {
                olo_kit::tr!("{} resumes the marked conversation at its next start.", handle)
            } else {
                olo_kit::tr!("{} begins a new conversation at its next start.", handle)
            };
            pane = pane.child(StringView::new(said).wrap(true));
        }
        let count = self.conversation.listed.as_ref().map_or(0, Vec::len);
        let body = match &self.conversation.listed {
            None => match &self.conversation.failed {
                // (Try Again is the section shown again. Not the default: Close is the window's.)
                Some((_, said)) => {
                    let again = Button::new(olo_kit::tr!("Try Again")).on_click(cx.msg(AdvancedMsg::Conversation(ConversationMsg::Show))).into_element();
                    let said = olo_kit::tr!("{}. Try again in a moment.", said.trim_end_matches(['.', '。']));
                    crate::armada_empty_well_with("logs", olo_kit::tr!("Its Conversations Couldn’t Be Listed"), &said, false, 300.0, vec![again])
                }
                None => crate::armada_blank_well(),
            },
            Some(list) if list.is_empty() => crate::armada_empty_well("logs", olo_kit::tr!("No Conversation Yet"), olo_kit::tr!("{} begins a new conversation at its next start.", handle), false),
            Some(_) => {
                let col_w = width - 4.0 - olo_kit::widgets::SCROLL_BAR;
                let now = now_secs();
                let h24 = olo_kit::when::twenty_four_hour();
                let status = olo_kit::widgets::divider_for(&["Next start", "Resume"]) + m::WINDOW_INSET;
                let columns = vec![Column::new("Conversation", col_w - status), Column::new("Next start", status)];
                let unsure = self.agent.lineage.unsure.is_some();
                ColumnListView::new(cx, "armada-conversations", &self.conversation.list, columns, count, move |this: &Self, cell: &mut Cell, g: &mut Painter| {
                    let Some(c) = this.conversation.listed.as_ref().and_then(|l| l.get(cell.row)) else { return };
                    if cell.column == 1 {
                        if c.current && !unsure {
                            cell.text(g, olo_kit::tr!("Resume"));
                        }
                        return;
                    }
                    let words = match (&c.first_words, c.there) {
                        (Some(w), _) => w.split_whitespace().collect::<Vec<_>>().join(" "),
                        (None, true) => olo_kit::tr!("Nothing typed in it yet").to_owned(),
                        (None, false) => c.id.clone(),
                    };
                    let weight = if cell.selected { FontWeight::BOLD } else { FontWeight::NORMAL };
                    cell.text_with(g, words, style::ui_font(weight), cell.text_color);
                    cell.say(format!("{} · {}", standing(c, unsure, now, h24), c.id));
                })
                .row_height(m::LIST_ROW + m::SPACING)
                .into_element()
            }
        };
        pane = pane.child(div().w_full().h(px(super::WELL_H)).child(body));
        if let Some(c) = self.conversation_selected() {
            pane = pane.child(StringView::new(standing(c, self.agent.lineage.unsure.is_some(), now_secs(), olo_kit::when::twenty_four_hour())).small(true).dim(true).wrap(true));
        }
        let foreign = self.conversation_selected().and_then(|c| c.cli).filter(|cli| *cli != self.agent.cli);
        let chosen = foreign.is_none() && self.conversation_selected().is_some_and(|c| !c.current && c.there);
        let recorded = self.agent.lineage.conversation_id.is_some() || self.agent.lineage.unsure.is_some();
        let can = !running && !self.busy && !self.older;
        let mut buttons = div()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(m::SPACING))
            .w_full()
            .child(Button::new(olo_kit::tr!("Resume This One")).enabled(can && chosen).on_click(cx.msg(AdvancedMsg::Conversation(ConversationMsg::Resume))));
        if let Some(cli) = foreign {
            pane = pane.child(StringView::new(olo_kit::tr!("This conversation belongs to {}. {} cannot resume it.", cli.display_name(), self.agent.cli.display_name())).dim(true).wrap(true));
            if let Some(path) = self.conversation_selected().and_then(|c| c.plain_copy.as_ref().or(c.transcript_path.as_ref())).cloned() {
                buttons = buttons.child(Button::new("Copy Path").on_click(move |_, _| {
                    olo_kit::clipboard::write(olo_kit::ClipboardItem::new_string(path.clone()));
                }));
            }
        }
        if running {
            pane = pane.child(StringView::new(olo_kit::tr!("Stop {} to choose its conversation.", handle)).dim(true).wrap(true));
        }
        buttons = buttons.child(Button::new(olo_kit::tr!("Start Afresh")).enabled(can && recorded).on_click(cx.msg(AdvancedMsg::Conversation(ConversationMsg::Fresh))));
        pane.child(buttons).into_element()
    }
}

#[cfg(test)]
mod tests {
    use super::ConversationPane;

    /// A listing that fails isn't asked again for the same record, as fast as the daemon
    /// refuses or once a time-out for as long as the window stands: only when the record
    /// changes, or it is shown again (or its host heard again); never while one is out, nor
    /// of a daemon that has none; a record listed isn't asked again.
    #[test]
    fn a_listing_that_failed_is_asked_again_only_when_something_changed() {
        let mut pane = ConversationPane::default();
        assert!(pane.asks_for("record 1"), "never listed");
        pane.asking_for("record 1".into());
        assert!(!pane.asks_for("record 1"), "one is out");
        pane.failed("The daemon refused.".into());
        assert!(!pane.asks_for("record 1"), "failed for this record");
        assert!(pane.asks_for("record 2"), "the record changed");
        pane.ask_again();
        assert!(pane.asks_for("record 1"), "shown again");
        pane.asking_for("record 1".into());
        pane.listed(Vec::new());
        assert!(!pane.asks_for("record 1"), "listed for this record");
        assert!(pane.asks_for("record 2"), "listed for another");
        // (A later listing that fails over the list shown: not again for its record, and
        // asked again once shown again, though a list is shown.)
        pane.asking_for("record 2".into());
        pane.failed("The daemon refused.".into());
        assert!(!pane.asks_for("record 2"), "failed for this record, over a list");
        pane.ask_again();
        assert!(pane.asks_for("record 2"), "shown again, over a list");
        pane.older = true;
        assert!(!pane.asks_for("record 2"), "a daemon with no list");
    }
}
