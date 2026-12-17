//! The picker owns the selection. The renderer gets read-only handles
//! for the chosen files, with no directory paths or ambient file access.

use crate::{Browser, Msg, next_id};
use olo_browser_engine::{Action, FileDrop, Identity, MAX_UPLOADS};
use olo_kit::{
    Cx, DragAction, DropAccept, DropOffer, Dropped, LocalWindow, Pixels, Point, agent,
    file_panel::{self, FilePanel, Filter, PanelResult, PanelView},
    words::tr,
};
use std::{
    fs::{File, OpenOptions},
    io::{self, Read},
    os::{
        fd::AsRawFd,
        unix::fs::{MetadataExt, OpenOptionsExt},
    },
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};

pub struct Upload {
    tab: Identity,
    document: u64,
    request: u64,
    drop_at: Option<FileDrop>,
    panel: Option<LocalWindow<PanelView>>,
    cancelled: Arc<AtomicBool>,
    progress: Option<u8>,
}

impl Drop for Upload {
    fn drop(&mut self) {
        self.cancelled.store(true, Ordering::Release);
    }
}

fn selected(paths: Vec<PathBuf>, drop_at: Option<FileDrop>, scratch: impl Fn() -> io::Result<File>, mut progress: impl FnMut(u64, u64) -> io::Result<()>) -> io::Result<Action> {
    if paths.len() > MAX_UPLOADS {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    let mut sources = Vec::new();
    let mut names = Vec::new();
    let mut bytes = 0;
    let mut total = 0u64;
    for path in paths {
        let name = path.file_name().and_then(|name| name.to_str()).ok_or(io::ErrorKind::InvalidInput)?;
        bytes += name.len();
        if bytes > 30_000 || name.chars().any(char::is_control) {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        let flags = rustix::fs::OFlags::NONBLOCK | rustix::fs::OFlags::NOFOLLOW;
        let file = OpenOptions::new().read(true).custom_flags(flags.bits() as i32).open(&path)?;
        let info = file.metadata()?;
        if !info.is_file() {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        total = total.checked_add(info.len()).ok_or(io::ErrorKind::InvalidInput)?;
        sources.push((file, info));
        names.push(name.to_owned());
    }

    // The renderer can map this snapshot even if another program later
    // truncates the original. Keep the write handle here on the worker.
    let mut handles = Vec::new();
    let mut done = 0;
    for (mut source, info) in sources {
        progress(done, total)?;
        let mut copy = scratch()?;
        let mut remaining = info.len();
        while remaining > 0 {
            let chunk = remaining.min(1024 * 1024);
            if io::copy(&mut source.by_ref().take(chunk), &mut copy)? != chunk {
                return Err(io::ErrorKind::UnexpectedEof.into());
            }
            remaining -= chunk;
            done += chunk;
            progress(done, total)?;
        }
        let after = source.metadata()?;
        if (info.len(), info.ctime(), info.ctime_nsec()) != (after.len(), after.ctime(), after.ctime_nsec()) {
            return Err(io::ErrorKind::InvalidData.into());
        }
        copy.set_modified(info.modified()?)?;
        let read = File::open(format!("/proc/self/fd/{}", copy.as_raw_fd()))?;
        handles.push(read.into());
    }
    Ok(Action::Files { names, handles, drop_at })
}

fn panel(accepts: Vec<String>, multiple: bool) -> FilePanel {
    let home = std::env::home_dir().unwrap_or_default();
    let mut open = FilePanel::open(olo_xdg::user_dir("DOCUMENTS").unwrap_or(home));
    let mut allowed = Filter::new(tr("Requested files"));
    for item in accepts {
        let item = item.to_ascii_lowercase();
        if let Some((group, kind)) = item.split_once('/') {
            if group.bytes().all(|b| b.is_ascii_alphanumeric()) && kind.bytes().all(|b| b.is_ascii_alphanumeric() || b".*+-".contains(&b)) {
                allowed.types.push(item);
            }
        } else {
            let extension = item.trim_start_matches('.');
            if !extension.is_empty() && extension.bytes().all(|b| b.is_ascii_alphanumeric() || b"_-.".contains(&b)) {
                allowed.globs.push(format!("*.{extension}"));
            }
        }
    }
    if !allowed.globs.is_empty() || !allowed.types.is_empty() {
        open = open.filters(vec![allowed, Filter::new(tr("All files")).glob("*")], 0);
    }
    if multiple { open.multiple() } else { open }
}

impl Browser {
    pub fn preparing_files(&self) -> Option<u8> {
        self.upload.as_ref()?.progress
    }

    pub fn cancel_upload(&mut self, cx: &mut Cx<Self>) {
        if let Some(mut upload) = self.upload.take() {
            if let Some(panel) = upload.panel.take() {
                panel.close(cx);
            }
            if upload.drop_at.is_none()
                && let Some(tab) = self.tabs.iter().find(|tab| tab.id == upload.tab)
            {
                let _ = tab.post(&self.profile, upload.request, Action::Files { names: Vec::new(), handles: Vec::new(), drop_at: None });
            }
            cx.invalidate();
        }
    }

    fn drop_target(&self) -> Option<String> {
        let tab = self.tab();
        if !self.showing_page()
            || !tab.visible_frame
            || tab.state.loading
            || self.upload.is_some()
            || crate::capture::locked()
            || tab.state.error_document
            || tab.pending_url.is_some()
            || tab.state.document_serial == 0
            || !(tab.committed.starts_with("https://") || tab.committed.starts_with("http://"))
        {
            return None;
        }
        Some(format!("{}:{}:{}:{}", tab.surface, tab.generation, tab.state.document_space, tab.state.document_serial))
    }

    pub fn file_offer(&self, offer: &DropOffer, at: Point<Pixels>) -> Option<DropAccept> {
        if !offer.copy || !offer.has("text/uri-list") {
            return None;
        }
        self.drop_position(at)?;
        Some(DropAccept { target: self.drop_target()?, mime: "text/uri-list".into(), action: DragAction::Copy, allow_copy: false })
    }

    pub fn offer_files(&mut self, dropped: Dropped, cx: &mut Cx<Self>) {
        if dropped.action != DragAction::Copy
            || dropped.mime != "text/uri-list"
            || dropped.data.len() > 128 * 1024
            || self.drop_target().as_ref() != Some(&dropped.target)
            || self.tab().origin().is_empty()
        {
            return;
        }
        let Some((x, y)) = self.drop_position(dropped.position) else { return };
        // A URI list is a suggestion from another client. Only Open in
        // Browser's own panel can give this document access to a file.
        let Ok(text) = std::str::from_utf8(&dropped.data) else { return };
        let mut paths = Vec::new();
        for line in text.lines().map(str::trim).filter(|l| !l.is_empty() && !l.starts_with('#')) {
            let Some(path) = url::Url::parse(line).ok().and_then(|url| url.to_file_path().ok()) else { return };
            if paths.len() >= MAX_UPLOADS || path.file_name().and_then(|name| name.to_str()).is_none() {
                return;
            }
            paths.push(path);
        }
        let Some(dir) = paths.first().and_then(|path| path.parent()).map(ToOwned::to_owned) else { return };
        if paths.iter().any(|path| path.parent() != Some(&dir)) {
            return;
        }
        let state = &self.tab().state;
        let target = FileDrop { space: state.document_space, serial: state.document_serial, x, y };
        cx.activate_window();
        self.start_upload(next_id(), self.tab().origin(), Some(target), move || FilePanel::open(dir).multiple().preselect(paths), cx);
    }

    pub fn choose_files(&mut self, index: usize, request: u64, origin: String, multiple: bool, accepts: Vec<String>, cx: &mut Cx<Self>) {
        if self.selected != index || !self.showing_page() || !cx.is_window_active() || self.upload.is_some() || self.file_panel_open(cx) || crate::capture::locked() {
            let _ = self.tabs[index].post(&self.profile, request, Action::Files { names: Vec::new(), handles: Vec::new(), drop_at: None });
            return;
        }
        self.start_upload(request, origin, None, move || panel(accepts, multiple), cx);
    }

    fn start_upload(&mut self, request: u64, origin: String, drop_at: Option<FileDrop>, open: impl FnOnce() -> FilePanel + Send + 'static, cx: &mut Cx<Self>) {
        let tab = self.tab().id;
        self.upload = Some(Upload { tab, document: self.tab().generation, request, drop_at, panel: None, cancelled: Arc::default(), progress: None });
        // The site comes from the active document in Hub. Never shorten
        // the host or hide the port to make a recipient fit the panel.
        if origin.len() > 270 || (origin != "file://" && !url::Url::parse(&origin).is_ok_and(|url| matches!(url.scheme(), "http" | "https") && url.origin().ascii_serialization() == origin)) {
            return self.cancel_upload(cx);
        }
        let message = olo_kit::tr!("Share files with {}", origin);
        cx.work(move || open().message(message), move |panel| Msg::FilePanel(tab, request, Box::new(panel)));
    }

    pub fn show_files(&mut self, tab: Identity, request: u64, panel: FilePanel, cx: &mut Cx<Self>) {
        let Some(upload) = self.upload.as_ref().filter(|u| (u.tab, u.request) == (tab, request)) else { return };
        if self.file_panel_open(cx)
            || !self.showing_page()
            || (self.tab().id, self.tab().generation) != (tab, upload.document)
            || crate::capture::locked()
            || (upload.drop_at.is_none() && !cx.is_window_active())
        {
            return self.cancel_upload(cx);
        }
        let target = cx.messenger();
        let Some(handle) = file_panel::show_here(cx, tr("Choose Files"), panel, move |answer| {
            let paths = match answer.result {
                PanelResult::Chosen(file) => vec![file],
                PanelResult::Several(files) => files,
                PanelResult::Cancelled => vec![],
            };
            target.send(Msg::ChosenFiles(tab, request, paths));
        }) else {
            return self.cancel_upload(cx);
        };
        if self.profile.private || !self.profile.agent {
            handle.with(cx, |window| agent::protect(window, true));
        }
        self.upload.as_mut().unwrap().panel = Some(handle);
    }

    pub fn files(&mut self, tab: Identity, request: u64, paths: Vec<PathBuf>, cx: &mut Cx<Self>) {
        let Some(upload) = self.upload.as_mut().filter(|u| (u.tab, u.request) == (tab, request)) else { return };
        upload.panel = None;
        if paths.is_empty() {
            return self.cancel_upload(cx);
        }
        if paths.len() > MAX_UPLOADS {
            self.status = olo_kit::tr!("Choose up to {} files at a time.", MAX_UPLOADS);
            self.cancel_upload(cx);
            cx.invalidate();
            return;
        }
        upload.progress = Some(0);
        let at = upload.drop_at;
        let cancelled = upload.cancelled.clone();
        let target = cx.messenger();
        cx.invalidate();
        cx.work(
            move || {
                let mut last = 0;
                selected(paths, at, olo_xdg::scratch_file, |done, total| {
                    if cancelled.load(Ordering::Acquire) || crate::capture::locked() {
                        return Err(io::ErrorKind::Interrupted.into());
                    }
                    let percent = ((done as u128 * 100) / total.max(1) as u128) as u8;
                    if percent > last && percent < 100 {
                        last = percent;
                        target.send(Msg::PreparingFiles(tab, request, percent));
                    }
                    Ok(())
                })
            },
            move |result| Msg::Upload(tab, request, result),
        );
    }

    pub fn upload_progress(&mut self, tab: Identity, request: u64, percent: u8, cx: &mut Cx<Self>) {
        if let Some(upload) = self.upload.as_mut().filter(|u| (u.tab, u.request) == (tab, request)) {
            upload.progress = Some(percent);
            cx.invalidate();
        }
    }

    pub fn upload_ready(&mut self, tab: Identity, request: u64, selected: io::Result<Action>, cx: &mut Cx<Self>) {
        let Some(upload) = self.upload.as_ref().filter(|u| (u.tab, u.request) == (tab, request)) else { return };
        if !self.showing_page() || (self.tab().id, self.tab().generation) != (tab, upload.document) || crate::capture::locked() {
            return self.cancel_upload(cx);
        }
        let Ok(action) = selected else {
            self.status = tr("Browser couldn’t open the selected files.").into();
            self.cancel_upload(cx);
            cx.invalidate();
            return;
        };
        self.upload = None;
        cx.invalidate();
        let _ = self.tab().post(&self.profile, request, action);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs, os::unix::fs::symlink};

    #[test]
    fn cancelling_an_upload_while_copying_withholds_every_file() {
        let dir = tempfile::tempdir().unwrap();
        let first = dir.path().join("note.txt");
        let second = dir.path().join("survey.csv");
        fs::write(&first, b"note").unwrap();
        File::create(&second).unwrap().set_len(2 << 20).unwrap();
        let result = selected(
            vec![first, second],
            None,
            || tempfile::tempfile_in(dir.path()),
            |done, total| {
                if done > 4 && done < total {
                    return Err(io::ErrorKind::Interrupted.into());
                }
                Ok(())
            },
        );
        assert!(matches!(result, Err(error) if error.kind() == io::ErrorKind::Interrupted));
    }

    #[test]
    fn upload_delivers_only_the_chosen_file_even_if_its_path_changes() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("report.txt");
        fs::write(&path, b"selected").unwrap();
        let pick = |path| selected(vec![path], None, || tempfile::tempfile_in(dir.path()), |_, _| Ok(()));
        let Action::Files { names, mut handles, .. } = pick(path.clone()).unwrap() else { unreachable!() };
        fs::write(&path, b"changed").unwrap();
        fs::rename(&path, dir.path().join("moved")).unwrap();
        fs::write(&path, b"replacement").unwrap();
        let mut file = fs::File::from(handles.pop().unwrap());
        let mut content = String::new();
        file.read_to_string(&mut content).unwrap();
        assert_eq!(content, "selected");
        assert_eq!(names, ["report.txt"]);
        assert!(file.set_len(0).is_err());
        let link = dir.path().join("link");
        symlink(&path, &link).unwrap();
        assert!(pick(link).is_err());
        assert!(pick(dir.path().into()).is_err());
    }
}
