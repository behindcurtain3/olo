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
        let argv = started_argv(&eng, "cc", CliKind::Claude, &work, |_| {});
        let flags = started_argv(&eng, "cx", CliKind::Codex, &work, |m| {
            m.env.insert("CODEX_HOME".into(), account.display().to_string());
        });
        for handle in ["cc", "cx"] {
            assert!(ask(&eng, &cli, Request::AgentStop { tree_id: "site".into(), handle: handle.into(), tree_subtree: false }).ok);
        }
        assert_eq!(fs::read_to_string(account.join("config.toml")).unwrap(), previous);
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
    fn a_shared_parent_and_absent_worktree_leave_only_the_private_checkout() {
        let (eng, dir) = engine_without_projects();
        let src = dir.join("src");
        let work = src.join("checkout");
        let sibling = src.join("sibling");
        let rules = dir.join("state/agents/lead/rules");
        let gone = src.join("removed");
        let temporary = src.join("temporary");
        fs::create_dir_all(&temporary).unwrap();
        for path in [&rules, &sibling, &work] {
            fs::create_dir_all(path.join("source")).unwrap();
            fs::write(path.join("source/SKILL.md"), "one").unwrap();
        }
        let person = CallerContext::operator();
        let mut other = TreeManifest { tree_id: "other".into(), name: "other".into(), root_cwd: sibling.display().to_string(), ..Default::default() };
        other.agents.push(AgentManifest::minimal("other", "editor", CliKind::Claude, sibling.to_str().unwrap()));
        assert!(ask(&eng, &person, Request::TreeCreate { manifest: other }).ok);
        let mut m = TreeManifest { tree_id: "web".into(), name: "web".into(), owner_role_handle: Some("lead".into()), root_cwd: src.display().to_string(), ..Default::default() };
        for (handle, path) in [("lead", &rules), ("writer", &work), ("old", &gone), ("temp", &temporary)] {
            let mut agent = AgentManifest::minimal("web", handle, CliKind::Codex, path.to_str().unwrap());
            if handle != "lead" {
                agent.parent_handle = Some("lead".into());
            }
            m.agents.push(agent);
        }
        assert!(ask(&eng, &person, Request::TreeCreate { manifest: m }).ok);
        let lead = agent_caller(&eng, "web", "lead");
        let run = |change| ask(&eng, &lead, Request::Skill { tree_id: "web".into(), scope: Scope::Project, change });
        let install = |path: &std::path::Path| run(Skill::Import { name: "demo".into(), source: path.join("source").display().to_string(), harnesses: vec![CliKind::Codex], preview: false });
        assert!(!install(&sibling).ok);
        let result = install(std::path::Path::new("checkout"));
        assert!(result.ok, "{:?}", result.error);
        assert!(temporary.join(".agents/skills/demo/SKILL.md").is_file());
        fs::rename(&temporary, dir.join("retired")).unwrap();
        eng.db.update_tree("other", |t| t.root_cwd = src.display().to_string()).unwrap();
        let Some(ResponseData::ManagedSkills(list)) = run(Skill::List).data else { panic!() };
        assert_eq!(list.skills[0].copies.len(), 1);
        assert!(run(Skill::Show { name: "demo".into() }).ok);
        fs::write(work.join("source/SKILL.md"), "two").unwrap();
        assert!(run(Skill::Update { name: "demo".into(), preview: false }).ok);
        let dest = work.join(".agents/skills/demo");
        assert_eq!(fs::read_to_string(dest.join("SKILL.md")).unwrap(), "two");
        let Some(ResponseData::ManagedSkills(report)) = run(Skill::Reload { name: "demo".into() }).data else { panic!() };
        assert_eq!(report.agents.iter().filter(|a| matches!(a.applies, Reload::NextStart)).count(), 1);
        assert!([&src, &rules, &sibling].iter().all(|p| !p.join(".agents").exists()));
        assert!(!gone.exists() && !temporary.exists());
        assert!(run(Skill::Remove { name: "demo".into() }).ok);
        assert!(!dest.exists());
    }

    #[test]
    fn a_skill_keeps_local_edits_in_every_checkout_and_never_types_reload() {
        let (eng, dir) = engine_without_projects();
        let root = dir.join("repo");
        let work = dir.join("checkout");
        let src = root.join("source");
        fs::create_dir_all(&src).unwrap();
        fs::create_dir(&work).unwrap();
        fs::write(src.join("SKILL.md"), "---\nname: notes\ndescription: Example\n---\nRead notes.").unwrap();
        fs::write(src.join("notes.txt"), "one").unwrap();
        let tree = "website";
        let mut m = TreeManifest { tree_id: tree.into(), name: tree.into(), owner_role_handle: Some("lead".into()), root_cwd: root.display().to_string(), ..Default::default() };
        m.agents.push(AgentManifest::minimal(tree, "lead", CliKind::Codex, work.to_str().unwrap()));
        assert!(ask(&eng, &CallerContext::operator(), Request::TreeCreate { manifest: m }).ok);
        let lead = agent_caller(&eng, tree, "lead");
        let run = |change| ask(&eng, &lead, Request::Skill { tree_id: tree.into(), scope: Scope::Project, change });
        let import = |preview| Skill::Import { name: "notes".into(), source: "source".into(), harnesses: vec![CliKind::Codex, CliKind::Claude], preview };
        let out = work.join(".agents/skills/notes/notes.txt");
        let result = run(import(true));
        assert!(result.ok, "{:?}", result.error);
        assert!(!out.exists());
        let reply = run(import(false));
        assert!(reply.ok, "{:?}", reply.error);
        let copy = root.join(".claude/skills/notes/notes.txt");
        fs::write(src.join("notes.txt"), "two").unwrap();
        fs::write(&out, "local").unwrap();
        let update = || Skill::Update { name: "notes".into(), preview: false };
        assert!(!run(update()).ok);
        assert!(!run(Skill::Remove { name: "notes".into() }).ok);
        assert_eq!(fs::read_to_string(&copy).unwrap(), "one");
        assert_eq!(fs::read_to_string(&out).unwrap(), "local");
        fs::write(&out, "one").unwrap();
        assert!(run(update()).ok);
        assert_eq!(fs::read_to_string(&copy).unwrap(), "two");
        let Some(ResponseData::ManagedSkills(report)) = run(Skill::Reload { name: "notes".into() }).data else { panic!() };
        assert!(matches!(report.agents[0].applies, Reload::NextStart));
        assert_eq!(report.agents[0].revision, report.skills[0].revision);
        assert!(run(Skill::Remove { name: "notes".into() }).ok);
        assert!(!out.exists() && !copy.exists());
        assert!(src.exists());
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
            let binding = Binding { item_id: item.clone(), field: "password".into() };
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
        let binding = Binding { item_id: item.clone(), field: "password".into() };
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
