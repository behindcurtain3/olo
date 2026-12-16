//! What a program copies in a terminal on the host (OSC 52), from the host's offer to the
//! clipboard of the person at that terminal (ARMADA-HOST-1 B; the view's part is
//! `terminal_view::copied`).
//!
//! The host offers each copy (`ServerPush::PtyCopied`: its terminal, number, size and who
//! last typed there, never its text) to every app connected (a job's terminal's, to the
//! channels attached to it alone). This app considers it only for a terminal it shows: an
//! agent's on the Agent tab, or a job's shown live in Jobs, by the same rule (B-2); the
//! view says whether its person asked for it; and only then is its text taken from the
//! host (`Request::PtyCopyTake`, a person's alone), on a worker, and given to the view if
//! that terminal is still the one shown.

use std::sync::Arc;

use olo_armada_proto::{Request, ResponseData};
use olo_kit::Child;

use crate::terminal_view::TerminalView;
use crate::transport::ArmadaConn;
use crate::{ArmadaApp, MainTab, Msg};

impl ArmadaApp {
    /// Whether terminal `pty_id` (`handle`'s in `tree_id`) is the one shown, on the Agent tab.
    pub(crate) fn shows_terminal(&self, tree_id: &str, handle: &str, pty_id: &str) -> bool {
        self.tab == MainTab::Agent
            && !self.term_sync.denied()
            && self.active_tree.as_deref() == Some(tree_id)
            && self.current_agent().is_some_and(|agent| agent.handle == handle && agent.pty_id.as_deref() == Some(pty_id))
    }

    /// Where terminal `pty_id` (`handle`'s in `tree_id`) is shown, where it is: an agent's on
    /// the Agent tab, a job's (`job:ID`) shown live in Jobs; with whose it is, for what is
    /// said (the agent's name, the job's), and the connection a copy of its program's is
    /// taken on.
    fn shown_terminal(&self, tree_id: &str, handle: &str, pty_id: &str) -> Option<(Shown, String, Arc<ArmadaConn>)> {
        match olo_armada_proto::job_of(handle) {
            Some(job_id) => {
                let shown = self.tab == MainTab::Board && self.board_pane.view == crate::board::BoardView::Jobs;
                let (name, conn) = self.jobs_pane.live_terminal(tree_id, job_id, pty_id).filter(|_| shown)?;
                Some((Shown::Job, name, conn))
            }
            None => {
                let conn = self.conn.clone().filter(|_| self.shows_terminal(tree_id, handle, pty_id))?;
                Some((Shown::Agent, handle.to_owned(), conn))
            }
        }
    }

    /// The view `shown` is.
    fn view_of(&self, shown: Shown) -> &Child<TerminalView> {
        match shown {
            Shown::Agent => &self.terminal,
            Shown::Job => &self.jobs_pane.output,
        }
    }

    /// A program copied something in terminal `pty_id`: taken for the person at it, if they
    /// asked for it.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn copy_offered(&mut self, tree_id: String, handle: String, pty_id: String, id: u64, bytes: u64, too_long: bool, typist: Option<String>, cx: &mut olo_kit::Cx<Self>) {
        let Some((view, whose, conn)) = self.shown_terminal(&tree_id, &handle, &pty_id) else { return };
        let typed_last = typist.as_deref() == Some(crate::keys_channel::writer_id());
        if !self.view_of(view).update(cx, |t, cx| t.copy_offered(bytes, too_long, typed_last, &whose, cx)) {
            return;
        }
        let to = self.messenger.clone();
        olo_kit::app_kit::pool::run(move || {
            // (Gone meanwhile, another copy in its place: that one's offer comes, and
            // nothing is said of this.)
            let taken = conn.call(Request::PtyCopyTake { tree_id: tree_id.clone(), handle: handle.clone(), pty_id: pty_id.clone(), id });
            let text = match taken {
                Ok(ResponseData::PtyCopy { text }) => base64::Engine::decode(&base64::engine::general_purpose::STANDARD, text).ok(),
                _ => None,
            };
            if let Some(text) = text {
                to.send(Msg::PtyCopied { tree_id, handle, pty_id, text: String::from_utf8_lossy(&text).into_owned() });
            }
        })
        .detach();
    }

    /// What a program copied in terminal `pty_id`, taken from its host: given to the view
    /// that still shows it.
    pub(crate) fn program_copied(&mut self, tree_id: &str, handle: &str, pty_id: &str, text: String, cx: &mut olo_kit::Cx<Self>) {
        if let Some((view, whose, _)) = self.shown_terminal(tree_id, handle, pty_id) {
            self.view_of(view).update(cx, |t, cx| t.program_copied(text, &whose, cx));
        }
    }
}

/// Which of the app's terminal views shows a terminal ([`ArmadaApp::shown_terminal`]).
#[derive(Clone, Copy)]
enum Shown {
    Agent,
    Job,
}
