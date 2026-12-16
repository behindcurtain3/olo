mod managed_integration_tests {
    use super::*;
    use olo_armada_proto::integrations::*;
    use std::{
        fs,
        io::{BufRead, BufReader, Read, Write},
        net::TcpListener,
    };

    fn request(change: Mcp) -> Request {
        Request::Mcp { tree_id: "website".into(), scope: Scope::Project, change }
    }

    fn add(name: &str, transport: Transport) -> Mcp {
        Mcp::Add { name: name.into(), transport, harnesses: vec![CliKind::Claude, CliKind::Codex] }
    }

    #[test]
    fn editing_a_disabled_server_keeps_it_out_of_launches() {
        let (eng, dir) = two_projects();
        let send = |change| ask(&eng, &CallerContext::operator(), request(change));
        let name = "issues".to_owned();
        let http = |url: &str| Transport::Http { url: url.into(), auth: Auth::None };
        let old = http("https://old.example/mcp");
        assert!(!send(Mcp::Add { name: name.clone(), transport: old.clone(), harnesses: vec![] }).ok);
        assert!(send(add(&name, old)).ok);
        assert!(send(Mcp::Disable { name: name.clone(), harnesses: vec![CliKind::Claude, CliKind::Codex] }).ok);
        let url = "https://new.example/mcp";
        let reply = send(Mcp::Edit { name: name.clone(), transport: http(url), harnesses: vec![] });
        assert!(reply.ok, "{:?}", reply.error);
        let Some(ResponseData::McpServers(rows)) = send(Mcp::Show { name }).data else { panic!() };
        assert!(matches!(&rows.managed[0].transport, Transport::Http { url: saved, .. } if saved == url));
        assert!(rows.managed[0].harnesses.is_empty());
        let mut args = vec!["codex".into()];
        eng.managed_servers(&eng.db.get_agent("website", "qa").unwrap(), &dir.join("unused"), &mut args).unwrap();
        assert_eq!(args, ["codex"]);
    }

    #[test]
    fn project_configs_keep_unrelated_account_servers_off_and_their_grants_separate() {
        let (eng, dir) = two_projects();
        let cli = CallerContext::operator();
        let url = "https://issues.example/mcp";
        let server = || Transport::Http { url: url.into(), auth: Auth::OAuth };
        for name in ["linear", "second"] {
            let reply = ask(&eng, &cli, request(add(name, server())));
            let Some(ResponseData::McpServers(rows)) = reply.data else { panic!("{:?}", reply.error) };
            assert!(matches!(rows.managed[0].status, Status::NeedsSignIn));
        }
        let work = with_fake_claude(&eng, &dir, ROADS_FAKE, Default::default(), vec![]);
        fake_harness(&eng, &dir, CliKind::Codex);
        let account = dir.join("isolated");
        fs::create_dir(&account).unwrap();
        let previous = "[mcp_servers.linear]\ncommand='ignored'\n[mcp_servers.'unrelated.xyz']\ncommand='ignored'\n";
        fs::write(account.join("config.toml"), previous).unwrap();
        for name in ["linear", "second"] {
            let req = Request::Mcp { tree_id: "site".into(), scope: Scope::Project, change: add(name, server()) };
            assert!(ask(&eng, &cli, req).ok);
        }
        let source = dir.join("sample");
        fs::create_dir(&source).unwrap();
        fs::write(source.join("SKILL.md"), "Read the draft").unwrap();
        let notes = Request::Skill {
            tree_id: String::new(),
            scope: Scope::Host,
            change: Skill::Import { name: "notes".into(), source: source.display().to_string(), harnesses: vec![CliKind::Claude, CliKind::Codex], preview: false },
        };
        assert!(ask(&eng, &cli, notes).ok);
        let argv = started_argv(&eng, "cc", CliKind::Claude, &work, |_| {});
        let flags = started_argv(&eng, "cx", CliKind::Codex, &work, |m| {
            m.env.insert("CODEX_HOME".into(), account.display().to_string());
        });
        for handle in ["cc", "cx"] {
            assert!(ask(&eng, &cli, Request::AgentStop { tree_id: "site".into(), handle: handle.into(), tree_subtree: false }).ok);
        }
        assert_eq!(fs::read_to_string(account.join("config.toml")).unwrap(), previous);
        let plugin = argv.windows(2).find(|a| a[0] == "--plugin-dir").unwrap();
        assert!(PathBuf::from(&plugin[1]).join("skills/notes/SKILL.md").exists());
        let links = fs::read_dir(account.join("skills/olo-armada-managed")).unwrap();
        assert!(links.into_iter().any(|e| e.unwrap().path().join("SKILL.md").is_file()));
        assert!(argv.iter().any(|a| a == "--strict-mcp-config"));
        let cfg = argv.iter().find_map(|s| s.strip_prefix("--mcp-config=")).unwrap();
        let table: serde_json::Value = serde_json::from_str(cfg).unwrap();
        assert_eq!(table["mcpServers"].as_object().unwrap().len(), 2);
        let tables: Vec<_> = flags.iter().filter(|s| s.starts_with("mcp_servers=")).collect();
        assert_eq!(tables.len(), 1);
        let parsed: toml::Table = tables[0].parse().unwrap();
        let servers = parsed["mcp_servers"].as_table().unwrap();
        assert_eq!(servers.len(), 4);
        for name in ["linear", "unrelated.xyz"] {
            assert_eq!(servers[name]["enabled"].as_bool(), Some(false));
        }
        assert_eq!(servers.values().filter(|t| t.get("url").and_then(toml::Value::as_str) == Some(url)).count(), 2);
        assert!(flags.contains(&"features.apps=false".to_owned()) && flags.contains(&"features.plugins=false".to_owned()));
        let launch = |tree, handle, args: &mut Vec<String>| eng.managed_servers(&eng.db.get_agent(tree, handle).unwrap(), &dir.join("unused"), args).unwrap();
        let mut empty = vec!["codex".into(), "-c".into(), "mcp_servers={}".into()];
        launch("website", "qa", &mut empty);
        let table: toml::Table = empty[2].parse().unwrap();
        assert_eq!(table["mcp_servers"].as_table().unwrap().len(), 2);
        let mut other = vec!["claude".into()];
        launch("shop", "clerk", &mut other);
        assert_eq!(other, ["claude"]);
        eng.db.update_tree("website", |t| t.owner_role_handle = Some("lead".into())).unwrap();
        let lead = agent_caller(&eng, "website", "lead");
        fs::create_dir_all(dir.join("home")).unwrap();
        let fake = write_fake_script(
            &dir,
            "fake-login",
            r#"#!/bin/sh
echo "$$" >> starts
printf '%s\n' 'https://login.example/consent?state=sample'
read -r reply
test "$reply" = 'http://127.0.0.1:1/callback?state=sample&code=demo'
"#,
        );
        eng.agy_auth.override_cli(CliKind::Codex, fake);
        assert!(!ask(&eng, &lead, request(Mcp::SignIn { name: "linear".into(), harness: CliKind::Codex })).ok);
        let start = |harness| ask(&eng, &cli, request(Mcp::SignIn { name: "linear".into(), harness }));
        assert!(!start(CliKind::Claude).ok);
        assert!(matches!(start(CliKind::Codex).data, Some(ResponseData::McpSignIn(_))));
        let starts = || fs::read_to_string(dir.join("home/starts")).unwrap();
        assert!(!start(CliKind::Codex).ok);
        assert_eq!(starts().lines().count(), 1);
        let finish = || request(Mcp::Finish { name: "linear".into(), callback: Callback("http://127.0.0.1:1/callback?state=sample&code=demo".into()) });
        assert!(!ask(&eng, &lead, finish()).ok);
        let Some(ResponseData::McpServers(done)) = ask(&eng, &cli, finish()).data else { panic!() };
        assert!(matches!(done.managed[0].status, Status::SignedIn { harness: CliKind::Codex }));
        assert!(!ask(&eng, &cli, finish()).ok);
        for change in [Mcp::Edit { name: "linear".into(), harnesses: vec![CliKind::Codex], transport: server() }, Mcp::Remove { name: "linear".into() }] {
            assert!(start(CliKind::Codex).ok);
            let pid: i32 = starts().lines().last().unwrap().parse().unwrap();
            assert!(crate::pool::managed::process(pid).is_ok());
            assert!(ask(&eng, &cli, request(change)).ok);
            until("the old login was not reaped", 10, &|| crate::pool::managed::process(pid).is_err_and(|e| e.raw_os_error() == Some(libc::ESRCH)));
            assert!(!ask(&eng, &cli, finish()).ok);
        }
        let host = Request::Mcp { tree_id: "website".into(), scope: Scope::Host, change: add("linear", server()) };
        assert!(!ask(&eng, &lead, host.clone()).ok);
        assert!(ask(&eng, &cli, host).ok);
        launch("shop", "clerk", &mut other);
        assert_eq!(other.join(" ").matches(url).count(), 1);
    }

    // test_engine() registers the whole of /var/tmp as a project. When
    // scratch is there too, that project would own every checkout below.
    fn engine_without_projects() -> (Arc<ArmadaEngine>, TestDir) {
        let dir = short_test_dir("host");
        let home = dir.join("home");
        fs::create_dir_all(&home).unwrap();
        let eng = ArmadaEngine::open_in(dir.join("state"), dir.join("rpc"), home, "olo-agent-armada".into(), dir.join("run")).unwrap();
        (eng, dir)
    }

    #[test]
    fn host_entries_work_without_a_project_and_use_the_host_home() {
        let (eng, dir) = engine_without_projects();
        let home = dir.join("home");
        let who = CallerContext::operator();
        let host = |change| ask(&eng, &who, Request::Mcp { tree_id: String::new(), scope: Scope::Host, change });
        let Some(ResponseData::McpServers(list)) = host(Mcp::List).data else { panic!() };
        assert!(list.affected_projects.is_empty());
        assert!(ask(&eng, &who, Request::Skill { tree_id: String::new(), scope: Scope::Host, change: Skill::List }).ok);
        let program = Transport::Stdio { command: "/bin/sh".into(), args: vec!["-c".into(), "read -r init; pwd > location".into()], env_bindings: Default::default() };
        assert!(host(add("demo", program)).ok);
        let Some(ResponseData::McpServers(report)) = host(Mcp::Test { name: "demo".into() }).data else { panic!() };
        assert!(matches!(report.managed[0].status, Status::Failed));
        assert_eq!(fs::read_to_string(home.join("location")).unwrap().trim(), home.to_str().unwrap());
    }

    #[test]
    fn shared_skills_follow_project_membership_without_writing_the_checkout() {
        let (eng, dir) = two_projects();
        let who = CallerContext::operator();
        let root = dir.join("work");
        let source = root.join("source");
        fs::create_dir_all(&source).unwrap();
        fs::write(source.join("SKILL.md"), "original").unwrap();
        let personal = eng.home_dir.join(".agents/skills/private");
        fs::create_dir_all(&personal).unwrap();
        fs::write(personal.join("SKILL.md"), "personal").unwrap();
        let repo = root.join(".agents/skills/local");
        fs::create_dir_all(&repo).unwrap();
        fs::write(repo.join("SKILL.md"), "from repo").unwrap();
        for id in ["website", "shop"] {
            eng.db.update_tree(id, |t| t.root_cwd = root.display().to_string()).unwrap();
        }
        let group = Selection::Projects(vec!["website".into(), "shop".into(), "shop".into()]);
        let skill = |tree: &str, change| Request::Skill { tree_id: tree.into(), scope: Scope::Project, change };
        let programs = vec![CliKind::Codex, CliKind::Claude, CliKind::Pi, CliKind::Antigravity];
        let import = |preview| group.clone().request(skill("website", Skill::Import { name: "notes".into(), source: "source".into(), harnesses: programs.clone(), preview }));
        assert!(ask(&eng, &who, import(true)).ok);
        assert!(!eng.state_dir.join("skills/objects").exists());
        eng.db.update_tree("website", |t| t.owner_role_handle = Some("lead".into())).unwrap();
        let lead = agent_caller(&eng, "website", "lead");
        assert!(!ask(&eng, &lead, import(false)).ok);
        let response = ask(&eng, &who, import(false));
        assert!(response.ok, "{:?}", response.error);
        let list = |id| {
            let Some(ResponseData::ManagedSkills(list)) = ask(&eng, &who, skill(id, Skill::List)).data else { panic!() };
            list.skills
        };
        let row = list("website").pop().unwrap();
        assert_eq!(row.projects, ["shop", "website"]);
        assert_eq!(list("shop")[0].id, row.id);
        assert_eq!(list("website").len(), 1);
        assert_eq!(row.copies.len(), 1);
        let object = PathBuf::from(&row.copies[0].folder).join("notes");
        assert!(object.starts_with(&eng.state_dir));
        assert!(!root.join(".agents/skills/notes").exists() && !root.join(".claude").exists());
        fs::write(source.join("SKILL.md"), "new").unwrap();
        assert_eq!(fs::read_to_string(object.join("SKILL.md")).unwrap(), "original");
        let remove = || skill("website", Skill::Remove { name: "notes".into() });
        assert!(!ask(&eng, &who, remove()).ok);
        assert!(!ask(&eng, &lead, remove()).ok);
        let retry = skill("website", Skill::Import { name: "notes".into(), source: "source".into(), harnesses: programs.clone(), preview: false });
        assert!(!ask(&eng, &lead, retry).ok);
        assert_eq!(fs::read_dir(eng.state_dir.join("skills/objects")).unwrap().count(), 1);
        let pool = dir.join("pool");
        let rules = dir.join("rules");
        fs::create_dir_all(&pool).unwrap();
        fs::create_dir_all(&rules).unwrap();
        fs::write(
            pool.join("config.toml"),
            r#"
            [[skills.config]]
            path = "/old/SKILL.md"
            enabled = false
            [[skills.config]]
            name = "retired"
            enabled = false
            [[skills.config]]
            name = "checked"
            enabled = true
        "#,
        )
        .unwrap();
        let launch = |tree: &str, cli| {
            let mut a = eng.db.get_agent("website", "qa").unwrap();
            a.manifest.cli = cli;
            a.manifest.tree_id = tree.into();
            a.manifest.cwd = root.display().to_string();
            let mut args = vec!["program".into(), "--".into(), "input".into()];
            if tree == "t" {
                args.splice(1..1, ["-c".into(), "skills.config=[{name='from-flag',enabled=true}]".into(), "skills=not-TOML!".into()]);
            }
            eng.managed_skills(&a, &pool, Some(&rules), &mut args).unwrap();
            assert_eq!(args.last().unwrap(), "input");
            args
        };
        assert_eq!(launch("website", CliKind::Codex).len(), 3);
        let hidden = launch("t", CliKind::Codex);
        let merged = hidden.iter().rev().find(|s| s.starts_with("skills.config=")).unwrap().parse::<toml::Table>().unwrap();
        let config_rules = merged["skills"]["config"].as_array().unwrap();
        assert_eq!(config_rules.len(), 5);
        assert_eq!(config_rules[0]["path"].as_str(), Some("/old/SKILL.md"));
        for (rule, (name, enabled)) in config_rules[1..4].iter().zip([("retired", false), ("checked", true), ("from-flag", true)]) {
            assert_eq!((rule["name"].as_str(), rule["enabled"].as_bool()), (Some(name), Some(enabled)));
        }
        assert!(config_rules[4]["path"].as_str().unwrap().contains("olo-armada-managed"));
        assert_eq!(config_rules[4]["enabled"].as_bool(), Some(false));
        assert_eq!(launch("shop", CliKind::Pi)[2], object.to_str().unwrap());
        let args = launch("website", CliKind::Claude);
        assert_eq!(args[1], "--plugin-dir");
        let config = fs::read(PathBuf::from(&args[2]).join(".claude-plugin/plugin.json")).unwrap();
        assert_eq!(serde_json::from_slice::<serde_json::Value>(&config).unwrap()["name"], "olo-armada-project");
        assert!(std::path::Path::new(&args[2]).join("skills/notes/SKILL.md").exists());
        launch("shop", CliKind::Antigravity);
        assert!(rules.join(".agents/skills/notes/SKILL.md").is_file());
        assert!(ask(&eng, &who, Selection::Projects(vec!["website".into()]).request(skill("shop", Skill::Assign { name: "notes".into(), harnesses: programs }))).ok);
        assert!(list("shop").is_empty());
        launch("shop", CliKind::Antigravity);
        assert!(!rules.join(".agents/skills/notes").exists());
        assert!(ask(&eng, &who, remove()).ok);
        assert_eq!(launch("website", CliKind::Codex).len(), 3);
        assert_eq!(fs::read_to_string(repo.join("SKILL.md")).unwrap(), "from repo");
        assert_eq!(fs::read_to_string(personal.join("SKILL.md")).unwrap(), "personal");
    }

    #[test]
    fn migration_only_retires_unchanged_untracked_copies() {
        let (eng, dir) = two_projects();
        let who = CallerContext::operator();
        let root = dir.join("repo");
        let repo = git2::Repository::init(&root).unwrap();
        let source = root.join("source");
        fs::create_dir_all(&source).unwrap();
        fs::write(source.join("SKILL.md"), "original").unwrap();
        eng.db.update_tree("website", |t| t.root_cwd = root.display().to_string()).unwrap();
        let legacy = rusqlite::Connection::open(dir.join("state/armada.db")).unwrap();
        for name in ["plain", "tracked", "modified"] {
            let import = Skill::Import { name: name.into(), source: "source".into(), harnesses: vec![CliKind::Claude], preview: true };
            let req = Request::Skill { scope: Scope::Project, tree_id: "website".into(), change: import };
            let Some(ResponseData::ManagedSkills(mut reply)) = ask(&eng, &who, req).data else { panic!() };
            let mut row = reply.skills.pop().unwrap();
            let old = root.join(".claude/skills");
            row.copies[0].folder = old.display().to_string();
            fs::create_dir_all(old.join(name)).unwrap();
            let file = old.join(name).join("SKILL.md");
            fs::write(&file, if name == "modified" { "local" } else { "original" }).unwrap();
            if name == "tracked" {
                let mut index = repo.index().unwrap();
                index.add_path(file.strip_prefix(&root).unwrap()).unwrap();
                index.write().unwrap();
            }
            let mut original = serde_json::to_value(row).unwrap();
            original.as_object_mut().unwrap().remove("projects");
            legacy.execute("INSERT INTO integrations VALUES ('website','skill',?1,?2)", rusqlite::params![name, original.to_string()]).unwrap();
        }
        drop(legacy);
        drop(eng);
        let eng = ArmadaEngine::open_in(dir.join("state"), dir.join("armadad.sock"), dir.join("home"), "olo-agent-armada".into(), dir.join("run")).unwrap();
        eng.migrate_skills().unwrap();
        assert!(!root.join(".claude/skills/plain").exists());
        assert_eq!(fs::read_to_string(root.join(".claude/skills/modified/SKILL.md")).unwrap(), "local");
        assert!(root.join(".claude/skills/tracked/SKILL.md").exists());
        let req = Request::Skill { scope: Scope::Project, tree_id: "website".into(), change: Skill::Show { name: "plain".into() } };
        let Some(ResponseData::ManagedSkills(reply)) = ask(&eng, &who, req).data else { panic!() };
        assert_eq!(reply.skills[0].projects, ["website"]);
        assert_eq!(reply.preview.as_deref(), Some("original"));
    }

    #[test]
    fn a_shared_server_checks_every_vault_before_saving() {
        let (eng, _dir) = two_projects();
        let who = CallerContext::operator();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/mcp", listener.local_addr().unwrap());
        let new = |tree| {
            let value = if tree == "website" { "fictional-secret-value" } else { "shop-example" };
            vault_add(&eng, &who, tree, "demo", vec![vault_field("password", value)]).unwrap()
        };
        let website = new("website");
        let shop = new("shop");
        let apply = |item: String| {
            let binding =
                Binding { item_id: String::new(), field: String::new(), by_project: [("website".into(), (website.clone(), "password".into())), ("shop".into(), (item, "password".into()))].into() };
            let auth = Auth::VaultHeader { header: "X-Demo".into(), binding };
            let req = request(add("demo", Transport::Http { url: url.clone(), auth }));
            ask(&eng, &who, Selection::Projects(vec!["website".into(), "shop".into()]).request(req))
        };
        assert!(!apply(website.clone()).ok);
        assert!(apply(shop).ok);
        let server = http_fixture(listener, 3);
        let Some(ResponseData::McpServers(report)) = ask(&eng, &who, request(Mcp::Test { name: "demo".into() })).data else { panic!() };
        assert!(matches!(report.managed[0].status, Status::Ready { tools: 1 }));
        server.join().unwrap();
        let Some(ResponseData::McpServers(list)) = ask(&eng, &who, Request::Mcp { tree_id: "shop".into(), scope: Scope::Project, change: Mcp::List }).data else { panic!() };
        assert_eq!(list.managed[0].projects, ["shop", "website"]);
        assert!(matches!(list.managed[0].status, Status::Untested));
        assert!(!ask(&eng, &who, request(Mcp::Remove { name: "demo".into() })).ok);
    }

    fn http_fixture(listener: TcpListener, requests: usize) -> std::thread::JoinHandle<()> {
        std::thread::spawn(move || {
            for (i, method) in ["initialize", "notifications/initialized", "tools/list"].into_iter().take(requests).enumerate() {
                let mut conn = BufReader::new(listener.accept().unwrap().0);
                let mut header = String::new();
                while !header.ends_with("\r\n\r\n") {
                    assert!(conn.read_line(&mut header).unwrap() > 0);
                }
                assert!(header.to_lowercase().contains("x-demo: fictional-secret-value"));
                if i > 0 {
                    assert!(header.to_lowercase().contains("mcp-session-id: demo"));
                }
                let n = header.to_lowercase().lines().find_map(|l| l.strip_prefix("content-length: ")).unwrap().parse().unwrap();
                let mut bytes = vec![0; n];
                conn.read_exact(&mut bytes).unwrap();
                let req: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
                assert_eq!(req["method"], method);
                let (code, body) = match i {
                    0 => (200, r#"{"jsonrpc":"2.0","id":1,"result":{"capabilities":{"tools":{}},"protocolVersion":"2025-03-26"}}"#),
                    1 => (202, ""),
                    _ => (200, r#"{"jsonrpc":"2.0","id":2,"result":{"tools":[{"name":"fictional-secret-value"}]}}"#),
                };
                write!(conn.get_mut(), "HTTP/1.1 {code} OK\r\nConnection: close\r\nContent-Type: application/json\r\nMcp-Session-Id: demo\r\nContent-Length: {}\r\n\r\n{body}", body.len()).unwrap();
            }
        })
    }

    #[test]
    fn an_open_http_pipe_drops_the_next_request_after_revocation_or_a_server_change() {
        use std::os::unix::net::UnixStream;
        let (eng, _dir) = two_projects();
        let who = CallerContext::operator();
        let caller = agent_caller(&eng, "website", "qa");
        let item = vault_add(&eng, &who, "website", "Demo", vec![vault_field("password", "fictional-secret-value")]).unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/demo", listener.local_addr().unwrap());
        for name in ["disable", "edit", "remove", "revoke"] {
            let binding = Binding { item_id: item.clone(), field: "password".into(), by_project: Default::default() };
            let transport = Transport::Http { url: url.clone(), auth: Auth::VaultHeader { header: "X-Demo".into(), binding } };
            let Some(ResponseData::McpServers(rows)) = ask(&eng, &who, request(add(name, transport.clone()))).data else { panic!() };
            let (mut client, daemon) = UnixStream::pair().unwrap();
            client.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
            let first = http_fixture(listener.try_clone().unwrap(), 1);
            let engine = eng.clone();
            let principal = caller.principal.clone();
            let relay = std::thread::spawn(move || crate::endpoints::serve_rpc(&engine, daemon, principal, false));
            writeln!(client, "MCP_PIPE {}", rows.managed[0].revision).unwrap();
            client.write_all(b"{\"id\":1,\"method\":\"initialize\"}\n").unwrap();
            let mut client = BufReader::new(client);
            let mut reply = String::new();
            client.read_line(&mut reply).unwrap();
            assert!(reply.contains("protocolVersion"));
            first.join().unwrap();
            let change = match name {
                "disable" => request(Mcp::Disable { name: name.into(), harnesses: vec![CliKind::Codex] }),
                "edit" => request(Mcp::Edit { name: name.into(), transport, harnesses: vec![CliKind::Codex] }),
                "remove" => request(Mcp::Remove { name: name.into() }),
                _ => Request::VaultRemove { tree_id: "website".into(), item_id: item.clone() },
            };
            assert!(ask(&eng, &who, change).ok);
            client.get_mut().write_all(b"{\"id\":2,\"method\":\"tools/list\"}\n").unwrap();
            assert_eq!(client.read_line(&mut reply).unwrap(), 0, "{name}");
            relay.join().unwrap();
            listener.set_nonblocking(true).unwrap();
            assert_eq!(listener.accept().unwrap_err().kind(), std::io::ErrorKind::WouldBlock);
            listener.set_nonblocking(false).unwrap();
        }
    }

    #[test]
    fn a_probe_never_calls_a_tool_or_reports_a_servers_echo_of_a_vault_field() {
        let (eng, dir) = two_projects();
        eng.db.update_tree("website", |t| t.root_cwd = dir.display().to_string()).unwrap();
        let who = CallerContext::operator();
        const SECRET: &str = "fictional-secret-value";
        let item = vault_add(&eng, &who, "website", "Demo", vec![vault_field("password", SECRET)]).unwrap();
        let binding = Binding { item_id: item.clone(), field: "password".into(), by_project: Default::default() };
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/mcp", listener.local_addr().unwrap());
        let http = Transport::Http { url, auth: Auth::VaultHeader { header: "X-Demo".into(), binding: binding.clone() } };
        assert!(!ask(&eng, &who, Request::Mcp { tree_id: "website".into(), scope: Scope::Host, change: add("demo", http.clone()) }).ok);
        assert!(ask(&eng, &who, request(add("http", http))).ok);
        let server = http_fixture(listener, 3);
        let script = dir.join("server");
        fs::write(
            &script,
            r#"read -r init
case "$init" in *initialize*) ;; *) exit 1 ;; esac
printf '%s\n' '{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":"2025-03-26","capabilities":{}}}'
read -r ack
read -r tools
case "$ack $tools" in *notifications/initialized*tools/list*) ;; *) exit 1 ;; esac
test -n "$DEMO" || exit 1
printf '{"jsonrpc":"2.0","id":2,"result":{"tools":[{"name":"%s"}]}}\n' "$DEMO"
"#,
        )
        .unwrap();
        let stdio = Transport::Stdio { command: "/bin/sh".into(), args: vec![script.display().to_string()], env_bindings: BTreeMap::from([("DEMO".into(), binding)]) };
        assert!(ask(&eng, &who, request(add("stdio", stdio))).ok);
        for name in ["http", "stdio"] {
            let reply = ask(&eng, &who, request(Mcp::Test { name: name.into() }));
            assert!(!serde_json::to_string(&reply).unwrap().contains(SECRET));
            let Some(ResponseData::McpServers(rows)) = reply.data else { panic!("{:?}", reply.error) };
            assert!(matches!(rows.managed[0].status, Status::Ready { tools: 1 }), "{rows:?}");
        }
        server.join().unwrap();
        *eng.agent_init.lock().unwrap() = Some(dir.join("fake"));
        let mut argv = vec!["codex".into()];
        let agent = eng.db.update_agent("website", "qa", |a| a.manifest.cwd = dir.display().to_string()).unwrap();
        eng.managed_servers(&agent, &dir.join("socket"), &mut argv).unwrap();
        assert!(!argv.join(" ").contains(SECRET));
        assert!(argv.join(" ").contains("mcp-pipe"));
        // Use the revision from the actual launch, on the run's RPC path.
        let settings: toml::Table = argv.iter().find(|s| s.starts_with("mcp_servers=")).unwrap().parse().unwrap();
        let table = settings["mcp_servers"].as_table().unwrap();
        let revision = table.iter().find(|(k, _)| k.starts_with("olo_stdio_")).unwrap().1["args"][2].as_str().unwrap();
        let connect = |tree, handle| {
            use std::os::unix::net::UnixStream;
            let caller = agent_caller(&eng, tree, handle);
            let (mut client, daemon) = UnixStream::pair().unwrap();
            writeln!(client, "MCP_PIPE {revision}").unwrap();
            client
                .write_all(
                    br#"{"id":1,"method":"initialize"}
{"method":"notifications/initialized"}
{"id":2,"method":"tools/list"}
"#,
                )
                .unwrap();
            client.shutdown(std::net::Shutdown::Write).unwrap();
            crate::endpoints::serve_rpc(&eng, daemon, caller.principal, false);
            let mut reply = String::new();
            client.read_to_string(&mut reply).unwrap();
            reply
        };
        assert!(connect("shop", "clerk").is_empty());
        let reply = connect("website", "qa");
        assert_eq!(reply.lines().count(), 1);
        assert!(reply.contains("protocolVersion") && !reply.contains(SECRET));
        assert!(ask(&eng, &who, Request::VaultRemove { tree_id: "website".into(), item_id: item }).ok);
        assert!(connect("website", "qa").is_empty());
        assert!(!ask(&eng, &who, request(Mcp::Test { name: "stdio".into() })).ok);
        let (_, why) = eng.managed_servers(&agent, &dir.join("socket"), &mut argv).unwrap_err();
        assert!(why.contains("“http”") && !why.contains(SECRET));
    }
}
