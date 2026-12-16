//! The O menu keeps the list it opened with. A rename while the menu is
//! open must never send the same click to a different folder.

use std::{
    path::{Path, PathBuf},
    sync::{Arc, mpsc},
};

use olo_kit::{Menu, Proxy, files::natural_cmp};

use super::{Msg, named_item};

#[derive(Clone, Default)]
pub(super) struct Home {
    root: Option<PathBuf>,
    names: Arc<[String]>,
}

impl Home {
    pub(super) fn follow(proxy: Proxy) -> Self {
        let Some(root) = std::env::home_dir().filter(|p| p.is_absolute() && p.to_str().is_some()) else {
            return Self::default();
        };
        let initial = Self { root: Some(root.clone()), ..Self::default() };
        // Subscribe before listing. One pending rescan covers all the
        // changes that arrive while a slow home directory is being read.
        if let Err(e) = std::thread::Builder::new().name("deskbar-home".into()).spawn(move || {
            let (tx, rx) = mpsc::sync_channel(1);
            let _watch = olo_kit::watch::watch_dir_entries([root.clone()], &[], move |_| {
                let _ = tx.try_send(());
            });
            loop {
                proxy.send(Msg::Home(Self::read(&root)));
                if rx.recv().is_err() {
                    break;
                }
            }
        }) {
            tracing::warn!("Couldn’t list the folders in Home: {e}");
        }
        initial
    }

    fn read(root: &Path) -> Self {
        let mut names = Vec::new();
        if let Ok(entries) = root.read_dir() {
            for entry in entries.flatten() {
                // Tracker takes UTF-8 paths. Never open a different folder
                // whose name happens to match a lossy conversion.
                let Ok(name) = entry.file_name().into_string() else { continue };
                if !name.starts_with('.') && entry.path().is_dir() {
                    names.push(name);
                }
            }
        }
        names.sort_by(|a, b| natural_cmp(a, b).then_with(|| a.cmp(b)));
        Self { root: Some(root.to_owned()), names: names.into() }
    }

    pub(super) fn menu(&self) -> Menu {
        let mut menu = Menu::new("Home").item("Open Home", "home:root").icon("home").enabled(self.root.is_some());
        if !self.names.is_empty() {
            menu = menu.separator();
            for (i, name) in self.names.iter().enumerate() {
                named_item(&mut menu, name, format!("home:{i}"), Some("folder"));
            }
        }
        menu
    }

    fn folder(&self, selection: &str) -> Option<PathBuf> {
        let root = self.root.as_ref()?;
        match selection {
            "root" => Some(root.clone()),
            _ => Some(root.join(self.names.get(selection.parse::<usize>().ok()?)?)),
        }
    }

    pub(super) fn open(&self, selection: &str) {
        if let Some(path) = self.folder(selection) {
            std::thread::spawn(move || {
                if path.is_dir()
                    && let Err(e) = olo_kit::tracker::open(&path)
                {
                    tracing::warn!("Couldn’t open the folder in Tracker: {e}");
                }
            });
        }
    }
}
