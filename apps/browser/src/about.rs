//! The About panel checks the signed copy selected for the next launch.
//! Closing the panel drops the ticket and stops the worker at its next read.

use crate::{Browser, Msg, Panel, profile};
use olo_browser_engine::package::Installation;
use olo_kit::Cx;
use std::{
    io,
    sync::{Arc, Weak},
};

pub struct Check {
    ticket: Arc<()>,
    pub status: Status,
}

#[derive(Clone, Copy)]
pub enum Status {
    Checking(u8),
    Ready,
    Missing,
    Failed,
}

impl Browser {
    pub fn about_engine(&mut self, cx: &mut Cx<Self>) {
        if self.engine_check.as_ref().is_some_and(|c| matches!(c.status, Status::Checking(_))) {
            return;
        }
        if self.finding {
            self.finding = false;
            self.action(olo_browser_engine::Action::EndFind, cx);
        }
        self.editing = false;
        self.sync_address(cx);
        self.show_panel(Some(Panel::Engine), cx);
        let ticket = Arc::new(());
        let finish = Arc::downgrade(&ticket);
        let progress = finish.clone();
        self.engine_check = Some(Check { ticket, status: Status::Checking(0) });
        let target = cx.messenger();
        cx.work(
            move || {
                let mut last = 0;
                let checked = Installation::check_for_browser(&profile::engine_directory(), |done, total| {
                    if progress.strong_count() == 0 {
                        return false;
                    }
                    let percent = (done.saturating_mul(100) / total.max(1)).min(100) as u8;
                    if percent >= last + 2 {
                        target.send(Msg::EngineCheck(progress.clone(), Status::Checking(percent)));
                        last = percent;
                    }
                    true
                });
                match checked {
                    Ok(()) => Status::Ready,
                    Err(e) if e.kind() == io::ErrorKind::NotFound => Status::Missing,
                    Err(_) => Status::Failed,
                }
            },
            move |status| Msg::EngineCheck(finish, status),
        );
    }

    pub fn checked_engine(&mut self, ticket: Weak<()>, status: Status, cx: &mut Cx<Self>) {
        if let Some(check) = self.engine_check.as_mut()
            && ticket.ptr_eq(&Arc::downgrade(&check.ticket))
        {
            check.status = status;
            cx.invalidate();
        }
    }
}
