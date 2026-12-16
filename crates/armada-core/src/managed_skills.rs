//! The registry owns one immutable directory per imported revision.
//! Only migration reads paths written by the old checkout installer.
use super::{ArmadaEngine, CallerContext, CliKind, Path, Reply, ResponseData, Result, db, error, new_id, project, valid_name};
use olo_armada_proto::integrations::{AgentSkill, CopyAt, Installed, Origin, Reload, Scope, Selection, Skill, Skills};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    fs, io,
    os::unix::{ffi::OsStrExt, fs::PermissionsExt},
    path::PathBuf,
};

#[path = "skill_launch.rs"]
mod launch;

const LIMIT: usize = 4 * 1024 * 1024;
type Files = BTreeMap<String, (Vec<u8>, bool)>;

fn unreadable() -> super::Error {
    error("Choose a readable skill folder with SKILL.md and ordinary files, without links.")
}
fn conflict() -> super::Error {
    error("The saved skill has changed. Import it again.")
}

fn read(root: &Path) -> Result<Files> {
    fn walk(root: &Path, sub: &Path, files: &mut Files, left: &mut usize) -> Result<()> {
        let here = root.join(sub);
        if sub.components().count() > 12 || !fs::symlink_metadata(&here).is_ok_and(|m| m.is_dir()) {
            return Err(unreadable());
        }
        for item in fs::read_dir(here).map_err(|_| unreadable())? {
            let item = item.map_err(|_| unreadable())?;
            let path = sub.join(item.file_name());
            if item.file_name() == ".git" || files.len() >= 256 {
                return Err(unreadable());
            }
            let ty = item.file_type().map_err(|_| unreadable())?;
            if ty.is_dir() {
                walk(root, &path, files, left)?;
            } else if ty.is_file() {
                let bytes = crate::agy_auth::read_regular_bounded(&item.path(), *left as u64).ok_or_else(unreadable)?;
                *left = left.checked_sub(bytes.len()).ok_or_else(unreadable)?;
                let executable = item.metadata().map_err(|_| unreadable())?.permissions().mode() & 0o111 != 0;
                files.insert(path.to_str().ok_or_else(unreadable)?.to_owned(), (bytes, executable));
            } else {
                return Err(unreadable());
            }
        }
        Ok(())
    }
    let mut files = Files::new();
    let mut left = LIMIT;
    walk(root, Path::new(""), &mut files, &mut left)?;
    let text = contents(&files)?;
    if text.trim().is_empty() {
        return Err(unreadable());
    }
    Ok(files)
}

fn contents(files: &Files) -> Result<&str> {
    std::str::from_utf8(&files.get("SKILL.md").ok_or_else(unreadable)?.0).map_err(|_| unreadable())
}

fn digest(files: &Files) -> String {
    let mut h = Sha256::new();
    for (path, (bytes, executable)) in files {
        h.update((path.len() as u64).to_be_bytes());
        h.update(path.as_bytes());
        h.update([*executable as u8]);
        h.update((bytes.len() as u64).to_be_bytes());
        h.update(bytes);
    }
    hex(h.finalize())
}

fn hex(bytes: impl IntoIterator<Item = u8>) -> String {
    use std::fmt::Write;
    let mut hex = String::with_capacity(64);
    for byte in bytes {
        write!(hex, "{byte:02x}").unwrap();
    }
    hex
}

fn object(state: &Path, row: &Installed) -> PathBuf {
    state.join("skills/objects").join(&row.revision).join(&row.name)
}

fn check(row: &Installed, path: &Path) -> Result<Files> {
    let files = read(path)?;
    if digest(&files) != row.revision {
        return Err(conflict());
    }
    Ok(files)
}

fn publish(dest: &Path, make: impl FnOnce(&Path) -> io::Result<()>) -> Result<()> {
    let parent = dest.parent().ok_or_else(unreadable)?;
    let stage = parent.join(format!(".import-{}", new_id()));
    fs::create_dir_all(parent).and_then(|_| fs::create_dir(&stage)).map_err(|_| unreadable())?;
    let result = make(&stage).and_then(|_| fs::rename(&stage, dest));
    if result.is_err() {
        let _ = fs::remove_dir_all(&stage);
    }
    result.map_err(|_| unreadable())
}

fn save(state: &Path, row: &Installed, files: &Files) -> Result<()> {
    let dest = object(state, row);
    if !dest.exists() {
        publish(&dest, |stage| {
            for (name, (bytes, exec)) in files {
                let path = stage.join(name);
                fs::create_dir_all(path.parent().unwrap())?;
                fs::write(&path, bytes)?;
                fs::set_permissions(path, fs::Permissions::from_mode(if *exec { 0o500 } else { 0o400 }))?;
            }
            Ok(())
        })?;
    }
    check(row, &dest).map(|_| ())
}

fn readers(row: &Installed) -> Vec<CliKind> {
    let mut result = vec![];
    for cli in row.copies.iter().flat_map(|c| &c.harnesses) {
        if !result.contains(cli) {
            result.push(*cli);
        }
    }
    result
}

fn location(state: &Path, row: &Installed, harnesses: Vec<CliKind>) -> CopyAt {
    CopyAt { folder: object(state, row).parent().unwrap().to_string_lossy().into_owned(), harnesses, conflict: false }
}

// Check both the index and HEAD. A user may have staged a formerly
// untracked file, or staged its removal and kept a working copy.
fn untracked(dir: &Path) -> bool {
    let repo = match git2::Repository::discover(dir) {
        Ok(repo) => repo,
        Err(e) => return e.code() == git2::ErrorCode::NotFound && !dir.ancestors().any(|a| a.join(".git").exists()),
    };
    let Some(relative) = repo.workdir().and_then(|p| p.canonicalize().ok()).and_then(|p| dir.strip_prefix(p).ok()) else { return false };
    let Ok(index) = repo.index() else { return false };
    if index.iter().any(|e| Path::new(std::ffi::OsStr::from_bytes(&e.path)).starts_with(relative)) {
        return false;
    }
    match repo.head().and_then(|h| h.peel_to_tree()) {
        Ok(tree) => tree.get_path(relative).is_err_and(|e| e.code() == git2::ErrorCode::NotFound),
        Err(e) => e.code() == git2::ErrorCode::UnbornBranch,
    }
}

impl ArmadaEngine {
    fn project_folders(&self, tree: &str) -> Result<Vec<PathBuf>> {
        let manifest = self.db.get_tree(tree).map_err(db)?;
        Ok(std::iter::once(manifest.root_cwd)
            .chain(manifest.agents.into_iter().map(|a| a.cwd))
            .filter_map(|p| fs::canonicalize(p).ok())
            .filter(|p| p.parent().is_some() && p != &self.home_dir && !p.starts_with(&self.state_dir))
            .collect())
    }

    pub(in crate::engine) fn migrate_skills(&self) -> Result<()> {
        for row in self.db.all_skills().map_err(db)? {
            if let Err((_, reason)) = self.migrate_skill(&row) {
                tracing::warn!(id = %row.id, %reason, "could not migrate an imported skill");
            }
        }
        Ok(())
    }

    fn migrate_skill(&self, old: &Installed) -> Result<()> {
        let mut row = old.clone();
        let Origin::Imported { source } = &row.origin else { return Ok(()) };
        if !valid_name(&row.name) || row.revision.len() != 64 || !row.revision.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Ok(());
        }
        let tree = row.projects.first().map_or("", String::as_str);
        let location = location(&self.state_dir, &row, readers(&row));
        if !row.copies.is_empty() && row.copies.iter().all(|c| c.folder == location.folder) {
            return Ok(());
        }
        let roots = if tree.is_empty() { vec![self.home_dir.clone()] } else { self.project_folders(tree)? };
        let paths: Vec<_> = row
            .copies
            .iter()
            .filter_map(|c| {
                let path = Path::new(&c.folder).join(&row.name);
                (roots.iter().any(|r| [".agents/skills", ".claude/skills"].iter().any(|d| r.join(d) == Path::new(&c.folder))) && fs::canonicalize(&path).as_ref().ok() == Some(&path)).then_some(path)
            })
            .collect();
        // If every copy was edited, recover the original revision from
        // its source only when its digest still matches.
        let source = Path::new(source);
        let original = || {
            if source.canonicalize().as_deref().ok() != Some(source) {
                return None;
            }
            check(&row, source).ok()
        };
        let Some(files) = paths.iter().find_map(|p| check(&row, p).ok()).or_else(original) else { return Ok(()) };
        save(&self.state_dir, &row, &files)?;
        row.copies = vec![location];
        self.db.save_integration(&row.id, &row.projects, "skill", &row.name, Some(&row)).map_err(db)?;
        // Host entries live in personal folders. Only retire checkout copies.
        if tree.is_empty() {
            return Ok(());
        }
        for path in paths {
            if !untracked(&path) || check(&row, &path).is_err() {
                continue;
            }
            let retired = path.with_file_name(format!(".retired-{}", new_id()));
            if fs::rename(&path, &retired).is_ok() {
                if check(&row, &retired).is_ok() {
                    let _ = fs::remove_dir_all(&retired);
                } else if !path.exists() {
                    let _ = fs::rename(&retired, &path);
                }
            }
        }
        Ok(())
    }

    pub(in crate::engine) fn skill(&self, caller: &CallerContext, tree: &str, scope: Scope, change: Skill, selection: Option<Selection>) -> Reply {
        if scope == Scope::Project && tree.trim().is_empty() {
            return Err(error("Give the project name."));
        }
        let _guard = self.integrations.files.lock().unwrap();
        let owner = project(tree, scope);
        let agent = self.resolve_caller_agent(caller)?.is_some();
        let mut rows = self.db.integrations::<Installed>(owner, "skill").map_err(db)?;
        if agent && matches!(change, Skill::List) {
            rows.retain(|r| r.projects.len() == 1);
        }
        for row in &mut rows {
            let mut loc = location(&self.state_dir, row, readers(row));
            loc.conflict = check(row, &object(&self.state_dir, row)).is_err();
            row.copies = vec![loc];
        }
        let view = |skills, agents, preview| Ok(ResponseData::ManagedSkills(Skills { skills, agents, preview }));
        let name = match &change {
            Skill::List => return view(rows, vec![], None),
            Skill::Import { name, .. } | Skill::Update { name, .. } | Skill::Remove { name } | Skill::Show { name } | Skill::Assign { name, .. } | Skill::Reload { name } => name.clone(),
        };
        if !valid_name(&name) || crate::skills::carried(true).iter().any(|s| s.name == name) {
            return Err(error("Choose a short skill name without path separators."));
        }
        let previous = rows.into_iter().find(|r| r.name == name);
        if previous.as_ref().is_some_and(|r| r.projects.len() > 1) && (agent || (selection.is_none() && !matches!(change, Skill::Show { .. } | Skill::Reload { .. }))) {
            return Err(error("Select the projects for this shared entry."));
        }
        let mut row = match (&change, previous) {
            (Skill::Import { source, .. }, None) => {
                let base = if owner.is_empty() { self.home_dir.clone() } else { self.db.get_tree(owner).map_err(db)?.root_cwd.into() };
                let path = fs::canonicalize(base.join(source)).map_err(|_| unreadable())?;
                Installed {
                    id: new_id(),
                    name: name.clone(),
                    scope,
                    projects: vec![],
                    origin: Origin::Imported { source: path.to_str().ok_or_else(unreadable)?.into() },
                    revision: String::new(),
                    files: vec![],
                    copies: vec![],
                }
            }
            (Skill::Import { .. }, _) => return Err(error("That name is already in use in this scope.")),
            (_, Some(row)) => row,
            _ => return Err(error("Only imported skills can be changed here.")),
        };
        let remove = matches!(change, Skill::Remove { .. });
        let mut preview = false;
        let mut text = None;
        if matches!(change, Skill::Import { .. } | Skill::Assign { .. }) {
            (row.scope, row.projects) = self.placement(owner, selection)?;
        } else if selection.is_some() && self.placement(owner, selection)? != (row.scope, row.projects.clone()) {
            return Err(conflict());
        }
        let mut programs = readers(&row);
        if let Skill::Import { harnesses, .. } | Skill::Assign { harnesses, .. } = &change {
            if harnesses.is_empty() || harnesses.contains(&CliKind::Command) {
                return Err(error("Choose programs that read skills."));
            }
            programs.clone_from(harnesses);
        }
        match change {
            Skill::Show { .. } => {
                if !row.copies[0].conflict {
                    text = Some(contents(&check(&row, &object(&self.state_dir, &row))?)?.to_owned());
                }
                return view(vec![row], vec![], text);
            }
            Skill::Reload { .. } => {
                let mut agents = vec![];
                for a in self.db.list_stored_agents(None).map_err(db)? {
                    let m = a.manifest;
                    if m.cli == CliKind::Command || row.scope == Scope::Project && !row.projects.contains(&m.tree_id) {
                        continue;
                    }
                    let applies = if !programs.contains(&m.cli) || a.lineage.is_fork || a.lineage.read_only_fork {
                        Reload::Missing
                    } else if row.copies[0].conflict {
                        Reload::Conflict
                    } else {
                        Reload::NextStart
                    };
                    agents.push(AgentSkill { tree_id: m.tree_id, handle: m.handle, harness: m.cli, revision: row.revision.clone(), applies });
                }
                return view(vec![row], agents, None);
            }
            Skill::Remove { .. } => {}
            Skill::Update { preview: p, .. } | Skill::Import { preview: p, .. } => {
                let Origin::Imported { source } = &row.origin else { return Err(conflict()) };
                let from = Path::new(source);
                if from.canonicalize().as_deref().ok() != Some(from) || agent && !self.project_folders(tree)?.iter().any(|r| from.starts_with(r)) {
                    return Err(unreadable());
                }
                let files = read(from)?;
                row.revision = digest(&files);
                row.files = files.keys().cloned().collect();
                preview = p;
                if preview {
                    text = Some(contents(&files)?.to_owned());
                } else {
                    save(&self.state_dir, &row, &files)?;
                }
            }
            Skill::Assign { .. } => {
                check(&row, &object(&self.state_dir, &row))?;
            }
            Skill::List => unreachable!(),
        }
        row.copies = vec![location(&self.state_dir, &row, programs)];
        if !preview {
            self.db.save_integration(&row.id, &row.projects, "skill", &name, (!remove).then_some(&row)).map_err(db)?;
            let _ = self.db.record_audit(caller.user.as_ref(), "skill", &row.id, serde_json::json!({"tree":tree,"removed":remove}));
        }
        if remove { Ok(ResponseData::Ok) } else { view(vec![row], vec![], text) }
    }
}
