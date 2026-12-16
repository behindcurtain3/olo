use olo_armada_proto::{CliKind, Request, integrations::*};
use std::collections::BTreeMap;

fn binding(s: &str) -> Result<Binding, String> {
    if s.contains('=') {
        let mut by_project = BTreeMap::new();
        for pair in s.split(',') {
            let (tree, field) = pair.split_once('=').ok_or("Use PROJECT=ITEM_ID:FIELD.")?;
            let (id, key) = field.split_once(':').ok_or("Use ITEM_ID:FIELD.")?;
            if tree.is_empty() || id.is_empty() || key.is_empty() || by_project.insert(tree.into(), (id.into(), key.into())).is_some() {
                return Err("Choose one field per project.".into());
            }
        }
        return Ok(Binding { item_id: String::new(), field: String::new(), by_project });
    }
    let (item, field) = s.split_once(':').filter(|(i, f)| !i.is_empty() && !f.is_empty()).ok_or("Use ITEM_ID:FIELD.")?;
    Ok(Binding { item_id: item.into(), field: field.into(), by_project: Default::default() })
}

pub(super) fn parse(args: &[String]) -> Result<Request, String> {
    let [kind, verb, rest @ ..] = args else { return Err("Give a command and a project or --host.".into()) };
    let (words_before, args) = super::before_flags(rest);
    // Stop at the separator. A stdio server can have its own --host.
    let mut projects = vec![];
    let mut global = false;
    let mut words = vec![];
    let mut args_before = words_before.iter();
    while let Some(word) = args_before.next() {
        match word.as_str() {
            "--global" if global => return Err("Give --global only once.".into()),
            "--global" => global = true,
            "--project" => projects.push(args_before.next().filter(|p| !p.starts_with('-')).ok_or("Give a project.")?.clone()),
            other => {
                words.push(word.clone());
                if matches!(other, "--command" | "--env" | "--header" | "--url" | "--auth" | "--from" | "--harnesses" | "--harness") {
                    words.push(args_before.next().ok_or("Missing option value.")?.clone());
                }
            }
        }
    }
    if global && !projects.is_empty() {
        return Err("Choose Global or select projects.".into());
    }
    let selection = if global {
        Some(Selection::Global)
    } else if projects.is_empty() {
        None
    } else {
        Some(Selection::Projects(projects.clone()))
    };
    let wrap = |r| match selection {
        Some(target) => target.request(r),
        None => r,
    };

    let scope = if let Some(at) = words.iter().position(|w| w == "--host") {
        words.remove(at);
        Scope::Host
    } else if global && !(matches!(verb.as_str(), "edit" | "assign") && words.iter().take_while(|w| !w.starts_with('-')).count() == 2) {
        Scope::Host
    } else {
        Scope::Project
    };
    let n = words.iter().take_while(|w| !w.starts_with('-')).count();
    let (tree_id, name) = match (verb.as_str(), &words[..n]) {
        ("list", []) if scope == Scope::Host => (String::new(), String::new()),
        ("list", []) if projects.len() == 1 => (projects[0].clone(), String::new()),
        ("list", [tree]) => (tree.clone(), String::new()),
        ("list", _) => return Err("Give a project or --host.".into()),
        (_, [name]) if scope == Scope::Host => (String::new(), name.clone()),
        (_, [name]) if !projects.is_empty() => (projects[0].clone(), name.clone()),
        (_, [tree, name]) => (tree.clone(), name.clone()),
        _ => return Err("Give a project or --host and a name.".into()),
    };
    let options = &words[n..];
    let (valued, repeated, bare): (&[&str], &[&str], &[&str]) = match (kind.as_str(), verb.as_str()) {
        ("mcp", "add" | "edit") => (&["--harnesses", "--url", "--auth", "--header", "--command"], &["--env"], &[]),
        ("mcp", "enable" | "disable") => (&["--harnesses"], &[], &[]),
        ("mcp", "sign-in") => (&["--harness"], &[], &[]),
        ("skill", "import") => (&["--from", "--harnesses"], &[], &["--preview"]),
        ("skill", "assign") => (&["--harnesses"], &[], &[]),
        ("skill", "update") => (&[], &[], &["--preview"]),
        _ => (&[], &[], &[]),
    };
    let super::Given { mut once, mut many } = super::options_given(options, valued, repeated, bare).map_err(|_| "Missing, repeated or unknown option. See oa --help.")?;
    if args.is_some() && !once.contains_key("--command") {
        return Err("Only stdio takes server arguments.".into());
    }
    let preview = once.remove("--preview").is_some();
    let mut harnesses = Vec::new();
    if let Some(names) = once.remove("--harnesses") {
        for item in names.split(',') {
            let cli = CliKind::parse(item).filter(|c| *c != CliKind::Command).ok_or("Unknown program.")?;
            if !harnesses.contains(&cli) {
                harnesses.push(cli);
            }
        }
    } else if valued.contains(&"--harnesses") {
        return Err("Give --harnesses and a comma-separated list of programs.".into());
    }
    let mut env_bindings = BTreeMap::new();
    for pair in many.remove("--env").unwrap_or_default() {
        let (key, field) = pair.split_once('=').ok_or("Use --env KEY=ITEM_ID:FIELD.")?;
        if env_bindings.insert(key.into(), binding(field)?).is_some() {
            return Err("Duplicate variable.".into());
        }
    }
    let mut flags = once.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect::<BTreeMap<_, _>>();
    let argv = args.unwrap_or_default().to_vec();
    if kind == "skill" {
        let change = match verb.as_str() {
            "list" => Skill::List,
            "show" => Skill::Show { name },
            "import" => Skill::Import { name, source: flags.remove("--from").ok_or("Give --from FOLDER.")?.into(), harnesses, preview },
            "assign" => Skill::Assign { name, harnesses },
            "update" => Skill::Update { name, preview },
            "remove" => Skill::Remove { name },
            "reload" => Skill::Reload { name },
            _ => return Err("Use oa skill list, show, import, assign, update, remove or reload.".into()),
        };
        return Ok(wrap(Request::Skill { tree_id, scope, change }));
    }
    let change = match verb.as_str() {
        "list" => Mcp::List,
        "show" => Mcp::Show { name },
        "add" | "edit" => {
            let transport = match (flags.remove("--command"), flags.remove("--url")) {
                (Some(command), None) if flags.is_empty() => Transport::Stdio { command: command.into(), args: argv, env_bindings },
                (None, Some(url)) if argv.is_empty() && env_bindings.is_empty() => {
                    let auth = match (flags.remove("--auth"), flags.remove("--header")) {
                        (None | Some("none"), None) => Auth::None,
                        (Some("oauth"), None) => Auth::OAuth,
                        (Some("vault") | None, Some(field)) => {
                            let (header, val) = field.split_once('=').ok_or("Use --header NAME=ITEM_ID:FIELD.")?;
                            Auth::VaultHeader { header: header.into(), binding: binding(val)? }
                        }
                        _ => return Err("Use --auth none, --auth oauth or --header NAME=ITEM_ID:FIELD.".into()),
                    };
                    Transport::Http { url: url.into(), auth }
                }
                _ => return Err("Use --command for stdio or --url for HTTP.".into()),
            };
            if verb == "add" { Mcp::Add { name, transport, harnesses } } else { Mcp::Edit { name, transport, harnesses } }
        }
        "remove" => Mcp::Remove { name },
        "enable" => Mcp::Enable { name, harnesses },
        "disable" => Mcp::Disable { name, harnesses },
        "test" => Mcp::Test { name },
        "sign-in" => Mcp::SignIn { name, harness: CliKind::parse(flags.remove("--harness").ok_or("Give --harness codex.")?).ok_or("Unknown program.")? },
        "cancel" => Mcp::Cancel { name },
        "finish" => {
            use std::io::{BufRead, IsTerminal, Read};
            let input = std::io::stdin().lock();
            if input.is_terminal() {
                return Err("Pipe the callback URL to standard input to keep it off the screen.".into());
            }
            let mut line = String::new();
            input.take(8193).read_line(&mut line).map_err(|_| "Cannot read the callback from standard input.")?;
            if line.len() > 8192 || line.trim().is_empty() {
                return Err("Supply one callback URL on standard input.".into());
            }
            Mcp::Finish { name, callback: Callback(line.trim().to_owned()) }
        }
        _ => return Err("Unknown MCP command. See oa --help.".into()),
    };
    Ok(wrap(Request::Mcp { tree_id, scope, change }))
}

pub(super) fn pipe(socket: &str, revision: &str) -> std::io::Result<()> {
    use std::io::{self, Write};
    use std::os::unix::net::UnixStream;
    if !olo_armada_proto::is_full_id(revision) {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    let mut input = UnixStream::connect(socket)?;
    writeln!(input, "MCP_PIPE {revision}")?;
    let mut output = input.try_clone()?;
    std::thread::spawn(move || {
        let _ = io::copy(&mut io::stdin().lock(), &mut input);
        let _ = input.shutdown(std::net::Shutdown::Write);
    });
    io::copy(&mut output, &mut io::stdout().lock())?;
    Ok(())
}
