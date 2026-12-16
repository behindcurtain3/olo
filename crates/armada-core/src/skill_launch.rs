//! Add only what a program reads at startup. The account, sessions and
//! the repository's own skill search paths stay with the program.
use super::*;
use crate::db::StoredAgent;
use std::os::unix::fs::symlink;

fn private_folder(path: &Path) -> Result<()> {
    if let Err(e) = fs::create_dir(path)
        && e.kind() != io::ErrorKind::AlreadyExists
    {
        return Err(unreadable());
    }
    if !fs::symlink_metadata(path).is_ok_and(|m| m.is_dir()) {
        return Err(unreadable());
    }
    Ok(())
}

fn add(argv: &mut Vec<String>, flag: &str, value: String) {
    let at = argv.iter().position(|v| v == "--").unwrap_or(argv.len());
    argv.splice(at..at, [flag.to_owned(), value]);
}

fn copy_inside(files: &Files, dir: &Path) -> io::Result<()> {
    for (name, (bytes, exec)) in files {
        let path = dir.join(name);
        fs::create_dir_all(path.parent().unwrap())?;
        fs::write(&path, bytes)?;
        if *exec {
            fs::set_permissions(&path, fs::Permissions::from_mode(0o700))?;
        }
    }
    Ok(())
}

fn agy(rules: &Path, rows: &[Installed], state: &Path) -> Result<()> {
    let parent = rules.join(".agents");
    let dest = parent.join("skills");
    if rows.is_empty() && !dest.exists() {
        return Ok(());
    }
    private_folder(&parent)?;
    if dest.try_exists().map_err(|_| unreadable())? && (!fs::symlink_metadata(&dest).is_ok_and(|m| m.is_dir()) || !dest.join(".olo-armada").is_file()) {
        return Err(conflict());
    }
    // Only this agent's rules folder is rebuilt. Work in a sibling so the
    // program never sees half a revision if staging fails.
    let next = parent.join(format!(".next-{}", new_id()));
    let mut copies = vec![];
    for row in rows {
        copies.push((&row.name, check(row, &object(state, row))?));
    }
    publish(&next, |stage| {
        fs::write(stage.join(".olo-armada"), b"")?;
        for (name, files) in copies {
            copy_inside(&files, &stage.join(name))?;
        }
        Ok(())
    })?;
    let old = parent.join(format!(".old-{}", new_id()));
    if dest.exists() {
        fs::rename(&dest, &old).map_err(|_| unreadable())?;
    }
    if fs::rename(&next, &dest).is_err() {
        let _ = fs::rename(&old, &dest);
        return Err(unreadable());
    }
    if old.exists() {
        fs::remove_dir_all(old).map_err(|_| unreadable())?;
    }
    Ok(())
}

fn keep_rules(table: &toml::Table, rules: &mut Vec<toml::Value>) -> Result<()> {
    if let Some(entries) = table.get("skills").and_then(|v| v.get("config")) {
        rules.extend_from_slice(entries.as_array().ok_or_else(conflict)?);
    }
    Ok(())
}

fn codex(home: &Path, cwd: &Path, state: &Path, rows: &[Installed], selected: &[Installed], argv: &mut Vec<String>) -> Result<()> {
    let skills = home.join("skills");
    let dir = skills.join("olo-armada-managed");
    if rows.is_empty() && !dir.try_exists().map_err(|_| unreadable())? {
        return Ok(());
    }
    if !home.is_absolute() || home.starts_with(cwd) || home.join(".git").exists() {
        return Err(conflict());
    }
    fs::create_dir_all(home).map_err(|_| unreadable())?;
    private_folder(&skills)?;
    private_folder(&dir)?;
    // Two imports of the same revision can point at the same object.
    // Use one link so an exclusion never hides the selected copy.
    let link = |r: &Installed| dir.join(format!("{}-{}", r.name, r.revision));
    let known = rows.iter().map(|r| (link(r), object(state, r))).collect::<BTreeMap<_, _>>();
    for entry in fs::read_dir(&dir).map_err(|_| unreadable())? {
        let path = entry.map_err(|_| unreadable())?.path();
        let dest = path.read_link().map_err(|_| conflict())?;
        if !dest.starts_with(state.join("skills/objects")) {
            return Err(conflict());
        }
        if known.get(&path) != Some(&dest) {
            fs::remove_file(&path).map_err(|_| unreadable())?;
        }
    }
    // Also exclude links a later launch in the same account might add.
    let mut disabled = vec![];
    for (path, dest) in known {
        if selected.iter().any(|r| link(r) == path) {
            if !path.exists() {
                symlink(dest, path).map_err(|_| unreadable())?;
            }
        } else {
            disabled.push(path.join("SKILL.md").to_string_lossy().into_owned());
        }
    }
    if disabled.is_empty() {
        return Ok(());
    }
    // A second skills.config array replaces the first. Keep the user's
    // explicit rules, including those in the project's own config.
    let mut rules = vec![];
    let mut bases = vec![];
    for parent in cwd.ancestors() {
        bases.push(parent.join(".codex"));
        if parent.join(".git").exists() {
            break;
        }
    }
    bases.push(home.to_owned());
    for base in bases.into_iter().rev() {
        match crate::harness::CodexAccount::of(&base) {
            crate::harness::CodexAccount::Read(t) => keep_rules(&t, &mut rules)?,
            crate::harness::CodexAccount::NoFile => {}
            _ => return Err(conflict()),
        }
    }
    let mut args = argv.iter().skip(1).take_while(|s| s.as_str() != "--");
    while let Some(arg) = args.next() {
        let setting = match arg.as_str() {
            "-c" | "--config" => args.next().map(String::as_str),
            s => s.strip_prefix("--config=").or_else(|| s.strip_prefix("-c")),
        };
        let Some(setting) = setting else { continue };
        if matches!(setting.split_once('=').map(|(k, _)| k.trim()), Some("skills.config" | "skills")) {
            keep_rules(&setting.parse::<toml::Table>().map_err(|_| conflict())?, &mut rules)?;
        }
    }
    for path in disabled {
        rules.push(toml::Value::Table(toml::Table::from_iter([("path".into(), toml::Value::String(path)), ("enabled".into(), toml::Value::Boolean(false))])));
    }
    add(argv, "-c", format!("skills.config={}", toml::Value::Array(rules)));
    Ok(())
}

impl ArmadaEngine {
    pub(in crate::engine) fn managed_skills(&self, agent: &StoredAgent, codex_home: &Path, rules: Option<&Path>, argv: &mut Vec<String>) -> Result<()> {
        let m = &agent.manifest;
        if m.cli == CliKind::Command {
            return Ok(());
        }
        let _guard = self.integrations.files.lock().unwrap();
        let all = self.db.all_skills().map_err(db)?;
        let rows: Vec<_> = all
            .into_iter()
            .filter(|r| readers(r).contains(&m.cli) && valid_name(&r.name) && r.copies.first().is_some_and(|c| Path::new(&c.folder).join(&r.name) == object(&self.state_dir, r)))
            .collect();
        let mut picked = BTreeMap::new();
        if !agent.lineage.is_fork && !agent.lineage.read_only_fork {
            for r in &rows {
                if r.projects.contains(&m.tree_id) {
                    picked.insert(r.name.clone(), r.clone());
                } else if r.scope == Scope::Host {
                    picked.entry(r.name.clone()).or_insert_with(|| r.clone());
                }
            }
        }
        let selected: Vec<_> = picked.into_values().collect();
        let state = &self.state_dir;
        for row in &selected {
            check(row, &object(state, row))?;
        }
        match m.cli {
            CliKind::Codex => codex(codex_home, Path::new(&m.cwd), state, &rows, &selected, argv)?,
            CliKind::Pi => {
                for row in &selected {
                    add(argv, "--skill", object(state, row).to_string_lossy().into_owned());
                }
            }
            CliKind::Antigravity => {
                if let Some(folder) = rules {
                    agy(folder, &selected, state)?;
                } else if !selected.is_empty() {
                    return Err(unreadable());
                }
            }
            CliKind::Claude => {
                for scope in [Scope::Host, Scope::Project] {
                    let group: Vec<_> = selected.iter().filter(|r| r.scope == scope).collect();
                    if group.is_empty() {
                        continue;
                    }
                    let key = group.iter().map(|r| (&r.name, &r.revision)).collect::<Vec<_>>();
                    let plugin = if scope == Scope::Host { "olo-armada-global" } else { "olo-armada-project" };
                    let hash = hex(Sha256::digest(serde_json::to_vec(&(plugin, key)).unwrap()));
                    let bundle = state.join("skills/bundles").join(&hash);
                    if !bundle.exists() {
                        publish(&bundle, |stage| {
                            fs::create_dir(stage.join(".claude-plugin"))?;
                            fs::write(stage.join(".claude-plugin/plugin.json"), format!(r#"{{"name":"{plugin}"}}"#))?;
                            fs::create_dir(stage.join("skills"))?;
                            for row in group {
                                symlink(object(state, row), stage.join("skills").join(&row.name))?;
                            }
                            Ok(())
                        })?;
                    }
                    add(argv, "--plugin-dir", bundle.to_string_lossy().into_owned());
                }
            }
            CliKind::Command => {}
        }
        Ok(())
    }
}
