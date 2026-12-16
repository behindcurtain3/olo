mod vault_service_tests {
    use super::*;
    use crate::vault_store::VaultStore;
    use crate::vault_wire;
    use olo_armada_proto::{VaultPrivateImport, VaultShare, VaultStorage};
    use std::io::{BufRead, BufReader, Write};
    use std::os::unix::net::{UnixListener, UnixStream};
    use std::sync::atomic::{AtomicI64, Ordering};

    const HANG_GUARD: Duration = Duration::from_secs(30);

    fn login(source: Option<&str>) -> VaultPrivateImport {
        VaultPrivateImport {
            tree_id: "website".into(), title: "Private login".into(), category: "LOGIN".into(), url: None, username: None,
            source_op_ref: source.map(str::to_owned), fields: vec![vault_field("password", "fixture")],
        }
    }

    #[test]
    fn managed_integration_stops_using_a_field_when_its_share_ends() {
        use olo_armada_proto::integrations::{Auth, Binding, Mcp, Scope, Transport};
        let (eng, dir) = two_projects();
        let _service = Service::start(&eng, false);
        let person = CallerContext::operator();
        let Some(ResponseData::VaultItem(item)) = ask(&eng, &person, Request::VaultImportPrivate(login(None))).data else { panic!() };
        let call = |change| ask(&eng, &person, Request::Mcp { tree_id:"website".into(), scope:Scope::Project, change });
        let bind = |field: &str| call(Mcp::Add {
            name:"local".into(), harnesses:vec![CliKind::Codex],
            transport: Transport::Http { url:"http://127.0.0.1:1/demo".into(),
                auth:Auth::VaultHeader {header:"X-Demo".into(),binding:Binding {item_id:item.item_id.clone(),field:field.into(),by_project:Default::default()}} },
        });
        let share = |share| assert!(ask(&eng,&person,Request::VaultShare {tree_id:"website".into(),item_ids:vec![item.item_id.clone()],share}).ok);
        assert!(!bind("password").ok);
        share(VaultShare::On);
        assert!(!bind("missing").ok);
        assert!(bind("password").ok);
        share(VaultShare::Off);
        assert!(!call(Mcp::Test { name:"local".into() }).ok);
        let agent = eng.db.get_agent("website","qa").unwrap();
        let mut args = vec!["codex".into()];
        assert!(eng.managed_servers(&agent,&dir.join("unused"),&mut args).is_err());
        assert_eq!(args,["codex"]);
    }

    #[test]
    fn agents_cannot_administer_the_vault_or_choose_how_to_share_an_import() {
        let (eng, _dir) = two_projects();
        let qa = agent_caller(&eng, "website", "qa");
        let refused = |req| ask(&eng, &qa, req).error_code.unwrap_or_default();
        assert_eq!(refused(Request::VaultShare { tree_id: "website".into(), item_ids: vec!["a".into()], share: VaultShare::Off }), "vault_share_is_a_persons");
        assert_eq!(refused(Request::VaultImportPrivate(login(None))), "forbidden");
        assert_eq!(refused(Request::VaultRemoveMany { tree_id: "website".into(), item_ids: vec!["a".into()] }), "forbidden");
        let reserve = Request::VaultReserve { tree_id: "website".into(), item_id: "a".into(), role: olo_armada_proto::VaultReleaseRole::Crx };
        assert_eq!(refused(reserve), "forbidden");
        assert_eq!(refused(Request::VaultActivate), "forbidden");
        for how in [VaultShare::Off, VaultShare::Until(i64::MAX)] {
            assert_eq!(refused(login(None).with_share(how)), "vault_forbidden");
        }
    }

    #[test]
    fn a_legacy_host_warns_that_it_cannot_keep_release_keys_out_of_ssh() {
        let (eng, _dir) = two_projects();
        let person = person("sam");
        let reserve = Request::VaultReserve { tree_id: "website".into(), item_id: "key".into(), role: olo_armada_proto::VaultReleaseRole::Crx };
        let clear = Request::VaultAllowSsh { fingerprint: "SHA256:sample".into() };
        for request in [reserve, clear] {
            let reply = ask(&eng, &person, request);
            assert_eq!(reply.error_code.as_deref(), Some("vault_setup_required"));
            let why = reply.error.unwrap();
            assert!(why.contains("Vault service") && why.contains("release key") && why.contains("SSH"), "{why}");
        }
    }

    struct Service {
        socket: PathBuf,
        clock: Arc<AtomicI64>,
        thread: Option<std::thread::JoinHandle<()>>,
    }

    impl Service {
        fn start(eng: &Arc<ArmadaEngine>, miss_first: bool) -> Self {
            let socket = eng.state_dir.join("v.sock");
            let listener = UnixListener::bind(&socket).unwrap();
            let store = VaultStore::open(&eng.state_dir.join("service")).unwrap();
            let clock = Arc::new(AtomicI64::new(now_ms()));
            let time = clock.clone();
            let thread = std::thread::spawn(move || {
                if miss_first {
                    // The daemon reached the socket before the service was ready.
                    drop(listener.accept().unwrap());
                }
                for incoming in listener.incoming() {
                    let stream = incoming.unwrap();
                    if time.load(Ordering::Acquire) == -1 {
                        break;
                    }
                    if miss_first {
                        vault_wire::serve_one(&store, stream).unwrap();
                    } else {
                        vault_wire::serve_with_move_limit(&store, stream, usize::MAX, || time.load(Ordering::Acquire)).unwrap();
                    }
                }
            });
            let service = Self { socket, clock, thread: Some(thread) };
            let pushes = eng.subscribe_push();
            assert!(ask(eng, &CallerContext::operator(), Request::VaultActivate).ok);
            let mut failures = 0;
            loop {
                // A guard against a hung worker. The assertion counts failed starts.
                if let ServerPush::VaultUpdated(snapshot) = pushes.recv_timeout(HANG_GUARD).unwrap()
                    && snapshot.tree_id == "website"
                {
                    match snapshot.storage {
                        VaultStorage::Unavailable => failures += 1,
                        VaultStorage::Service => {
                            assert!(!snapshot.service_update);
                            break;
                        }
                        _ => {}
                    }
                }
            }
            assert_eq!(failures, usize::from(miss_first));
            service
        }
    }

    impl Drop for Service {
        fn drop(&mut self) {
            self.clock.store(-1, Ordering::Release);
            let _ = UnixStream::connect(&self.socket);
            let _ = self.thread.take().unwrap().join();
            let _ = std::fs::remove_file(&self.socket);
        }
    }

    #[test]
    fn the_vault_recovers_if_the_service_answers_only_at_the_second_check() {
        let (eng, _dir) = two_projects();
        let person = CallerContext::operator();
        let id = vault_add(&eng, &person, "website", "Staging", vec![vault_field("password", "fixture")]).unwrap();
        let _service = Service::start(&eng, true);
        let snapshot = eng.build_vault_snapshot("website", false).unwrap();
        assert_eq!(snapshot.items[0].item_id, id);
    }

    #[test]
    fn an_agent_socket_cannot_subscribe_to_a_persons_vault_summaries() {
        let (eng, _dir) = two_projects();
        let _service = Service::start(&eng, false);
        let its = FromItsRun::start(&eng, "website", "qa");
        let mut agent = its.daemon();
        agent.set_read_timeout(Some(HANG_GUARD)).unwrap();
        agent.write_all(b"SUBSCRIBE_PUSH\n").unwrap();
        let person = CallerContext::operator();
        for source in [None, Some("op://Private/Private login")] {
            assert!(ask(&eng, &person, Request::VaultImportPrivate(login(source))).ok);
        }
        let mut line = String::new();
        BufReader::new(agent).read_line(&mut line).unwrap();
        assert!(!line.contains("Private login"));
        assert!(!serde_json::from_str::<RpcReply>(&line).unwrap().ok);
        for action in ["vault_add", "vault_import"] {
            let entries = eng.db.audit_details(action);
            assert_eq!(entries.len(), 1);
            assert!(!entries[0].to_string().contains("Private login"));
        }
    }

    fn release_material() -> [zeroize::Zeroizing<Vec<u8>>; 3] {
        use aws_lc_rs::{
            encoding::{AsDer, Pkcs8V1Der},
            rsa::KeySize,
            signature::{Ed25519KeyPair, ML_DSA_87_SIGNING, PqdsaKeyPair, RsaKeyPair},
        };
        use zeroize::Zeroizing;

        let rsa: Pkcs8V1Der<'_> = RsaKeyPair::generate(KeySize::Rsa4096).unwrap().as_der().unwrap();
        let ed = Ed25519KeyPair::generate().unwrap().to_pkcs8v1().unwrap();
        let ml = PqdsaKeyPair::generate(&ML_DSA_87_SIGNING).unwrap().to_pkcs8v1().unwrap();
        [rsa.as_ref(), ed.as_ref(), ml.as_ref()].map(|k| Zeroizing::new(k.to_vec()))
    }

    fn release_keys(eng: &Arc<ArmadaEngine>, person: &CallerContext) -> [String; 3] {
        use base64::{Engine as _, engine::general_purpose::STANDARD};
        use zeroize::Zeroizing;

        release_material().map(|der| {
            let body = Zeroizing::new(STANDARD.encode(&*der));
            let pem = Zeroizing::new(format!("-----BEGIN PRIVATE KEY-----\n{}\n-----END PRIVATE KEY-----\n", body.as_str()));
            vault_add(eng, person, "website", "Release", vec![vault_field("private_key", &pem)]).unwrap()
        })
    }

    #[test]
    fn only_the_named_run_can_sign_the_granted_release() {
        use aws_lc_rs::signature::{ED25519, ML_DSA_87, RSA_PKCS1_2048_8192_SHA256, UnparsedPublicKey, VerificationAlgorithm};
        use base64::{Engine as _, engine::general_purpose::{STANDARD, STANDARD_NO_PAD}};
        use olo_armada_proto::VaultReleaseRole::{Crx, Ed25519, MlDsa87};
        use olo_armada_proto::{ReleaseSigning, SigningGrant, release_manifest::MAX_MANIFEST};
        use sha2::{Digest, Sha256};

        let (eng, _dir) = two_projects();
        let service = Service::start(&eng, false);
        let person = person("sam");
        let tree = "website";
        let repo = "sam/site";
        let tag = "v2026.12.12";
        let keys = release_keys(&eng, &person);
        let manifest = serde_json::to_vec_pretty(&serde_json::json!({
            "format": "olo-release-v1", "repo": repo, "tag": tag, "commit": "a".repeat(40), "version": "2026.12.12-aaaaaaaa", "architecture": "x86_64",
            "extension_id": "b".repeat(32), "extension_version": "1.0",
            "files": [{"name":"sample.tar.zst", "size":42, "sha512":"1".repeat(128)}]
        })).unwrap();
        let crx = b"Cr24 test package";
        let other = agent_caller(&eng, "shop", "clerk");
        let sibling = agent_caller(&eng, tree, "b-2");
        for (item, role) in keys.iter().zip([Crx, Ed25519, MlDsa87]) {
            let agent = agent_caller(&eng, tree, "qa");
            let share = |share| ask(&eng, &person, Request::VaultShare { tree_id: tree.into(), item_ids: vec![item.clone()], share });
            let grant = |who: &CallerContext, on: bool| {
                let grant = on.then(|| SigningGrant { handle: "qa".into(), repo: repo.into(), tag: tag.into() });
                ask(&eng, who, Request::VaultSigningGrant { tree_id: tree.into(), item_id: Some(item.clone()), grant })
            };
            let public = || Request::VaultPublicKey { tree_id: tree.into(), item_id: item.clone() };
            assert!(!ask(&eng, &person, public()).ok);
            assert!(share(VaultShare::Off).ok);
            assert!(ask(&eng, &person, Request::VaultReserve { tree_id: tree.into(), item_id: item.clone(), role }).ok);
            assert!(!ask(&eng, &agent, public()).ok);
            let Some(ResponseData::VaultPublicKey { fingerprint, spki, role: found }) = ask(&eng, &person, public()).data else { panic!("public key missing") };
            assert_eq!(found, role);
            let der = STANDARD.decode(spki).unwrap();
            assert_eq!(fingerprint, format!("SHA256:{}", STANDARD_NO_PAD.encode(Sha256::digest(&der))));
            assert!(!grant(&person, true).ok);
            let end = service.clock.load(Ordering::Acquire) + 60_000;
            assert!(share(VaultShare::Until(end)).ok);
            let signing = ReleaseSigning { role, repo: repo.into(), tag: tag.into(), fingerprint, input: None };
            let use_key = |who: &CallerContext, request: ReleaseSigning| ask(&eng, who, Request::VaultSign { tree_id: tree.into(), item_id: item.clone(), signing: request });
            let sign = |who: &CallerContext, input: &[u8]| use_key(who, ReleaseSigning { input: Some(STANDARD.encode(input)), ..signing.clone() });
            let (message, verifier): (&[u8], &'static dyn VerificationAlgorithm) = match role {
                Crx => (crx, &RSA_PKCS1_2048_8192_SHA256),
                Ed25519 => (&manifest, &ED25519),
                MlDsa87 => (&manifest, &ML_DSA_87),
            };
            let hash = Sha256::digest(message);
            let input = if role == Crx { hash.as_slice() } else { message };
            assert!(!grant(&agent, true).ok);
            assert!(!sign(&agent, input).ok);
            assert!(grant(&person, true).ok);
            assert!(use_key(&agent, signing.clone()).ok);
            assert!(!sign(&person, input).ok);
            assert!(!sign(&other, input).ok);
            assert!(!sign(&sibling, input).ok);
            assert!(!use_key(&agent, ReleaseSigning { fingerprint: "wrong".into(), ..signing.clone() }).ok);
            assert!(!use_key(&agent, ReleaseSigning { repo: "sam/other".into(), ..signing.clone() }).ok);
            assert!(!use_key(&agent, ReleaseSigning { tag: "v2".into(), ..signing.clone() }).ok);
            let wrong = if role == Crx { Ed25519 } else { Crx };
            assert!(!use_key(&agent, ReleaseSigning { role: wrong, ..signing.clone() }).ok);
            assert!(!sign(&agent, b"not a release").ok);
            if role != Crx {
                let mut changed = serde_json::from_slice::<serde_json::Value>(&manifest).unwrap();
                changed["repo"] = "sam/other".into();
                assert!(!sign(&agent, changed.to_string().as_bytes()).ok);
                changed["repo"] = repo.into();
                changed["tag"] = "v2".into();
                assert!(!sign(&agent, changed.to_string().as_bytes()).ok);
                let mut large = manifest.clone();
                large.resize(MAX_MANIFEST + 1, b' ');
                assert!(!sign(&agent, &large).ok);
            }
            let Some(ResponseData::VaultSignature { signature, digest }) = sign(&agent, input).data else { panic!("signature missing") };
            let check = UnparsedPublicKey::new(verifier, &der);
            let bytes = STANDARD.decode(signature).unwrap();
            check.verify(message, &bytes).unwrap();
            assert!(check.verify(b"changed", &bytes).is_err());
            assert_eq!(digest, hash.iter().map(|b| format!("{b:02x}")).collect::<String>());
            eng.endpoints.retire(tree, "qa");
            let next = agent_caller(&eng, tree, "qa");
            assert!(!sign(&next, input).ok, "the grant followed the handle");
            assert!(grant(&person, true).ok);
            assert!(grant(&person, false).ok);
            assert!(!sign(&next, input).ok);
            assert!(grant(&person, true).ok);
            service.clock.store(end, Ordering::Release);
            assert!(!sign(&next, input).ok);
            assert!(share(VaultShare::On).ok);
            assert!(!sign(&next, input).ok, "sharing again revived the grant");
            assert!(ask(&eng, &person, public()).ok, "the reservation ended with the grant");
        }
        // Grant a snapshot of the project. Re-sharing the third key does
        // not add it. Revoking one key leaves the other one in use.
        let agent = agent_caller(&eng, tree, "qa");
        let change = |who: &CallerContext, item_id: Option<String>, on: bool| {
            let grant = on.then(|| SigningGrant { handle: "qa".into(), repo: repo.into(), tag: tag.into() });
            ask(&eng, who, Request::VaultSigningGrant { tree_id: tree.into(), item_id, grant })
        };
        let check = |i: usize| {
            let item_id = keys[i].clone();
            let public = Request::VaultPublicKey { tree_id: tree.into(), item_id: item_id.clone() };
            let Some(ResponseData::VaultPublicKey { fingerprint, role, .. }) = ask(&eng, &person, public).data else { panic!("missing pin") };
            let signing = ReleaseSigning { role, repo: repo.into(), tag: tag.into(), fingerprint, input: None };
            ask(&eng, &agent, Request::VaultSign { tree_id: tree.into(), item_id, signing }).ok
        };
        let share_last = |share| ask(&eng, &person, Request::VaultShare { tree_id: tree.into(), item_ids: vec![keys[2].clone()], share });
        assert!(share_last(VaultShare::Off).ok);
        assert!(!change(&agent, None, true).ok);
        let Some(ResponseData::VaultSigningGrants(granted)) = change(&person, None, true).data else { panic!("grant failed") };
        assert_eq!(granted.len(), 2);
        for (item_id, role) in keys.iter().zip([Crx, Ed25519]) {
            let public = Request::VaultPublicKey { tree_id: tree.into(), item_id: item_id.clone() };
            let Some(ResponseData::VaultPublicKey { fingerprint, .. }) = ask(&eng, &person, public).data else { panic!("missing pin") };
            assert!(granted.iter().any(|k| &k.item_id == item_id && k.role == role && k.fingerprint == fingerprint));
        }
        assert!(share_last(VaultShare::On).ok);
        assert!(!change(&agent, None, false).ok);
        assert!(check(0) && check(1) && !check(2));
        assert!(change(&person, Some(keys[0].clone()), false).ok);
        assert!(!check(0) && check(1));
        assert!(change(&person, None, false).ok);
        assert!(!check(1));
        assert!(change(&person, None, true).ok);
        assert!(check(2));
        let replace = SigningGrant { handle: "b-2".into(), repo: repo.into(), tag: tag.into() };
        assert!(ask(&eng, &person, Request::VaultSigningGrant { tree_id: tree.into(), item_id: Some(keys[1].clone()), grant: Some(replace) }).ok);
        assert!(!check(1) && check(2));
        drop(service);
        let _restarted = Service::start(&eng, false);
        assert!(!check(2));
        let records = eng.db.audit_details("release_signed");
        assert_eq!(records.len(), 3);
        let notices = eng.db.list_events_since(tree, 0, &[EventKind::DaemonNotice], 100).unwrap();
        let audit = rusqlite::Connection::open(eng.state_dir.join("service/vault.db")).unwrap();
        for record in records {
            assert_eq!(record["actor"], "qa");
            assert_eq!(record["granted_by"], "sam");
            let event = notices.iter().find(|e| e.payload == record).unwrap();
            assert!(olo_armada_proto::activity::activity_of(event.kind, Some("qa"), &record).is_some());
            let raw: String = audit.query_row("SELECT field FROM audit WHERE operation = 'release_signed' AND reported_actor = 'qa' AND item = ?1", [record["item_id"].as_str().unwrap()], |r| r.get(0)).unwrap();
            let kept: serde_json::Value = serde_json::from_str(&raw).unwrap();
            for field in ["role", "sha256", "grant"] {
                assert_eq!(kept[field], record[field]);
            }
            for text in [raw, record.to_string(), event.summary.clone()] {
                assert!(!text.contains("PRIVATE KEY") && !text.contains("sample.tar.zst"));
            }
        }
    }

    #[test]
    fn release_keys_stop_signing_for_ssh_even_on_an_open_agent_connection() {
        use crate::agent_keys::{FAILURE, REQUEST_IDENTITIES, SIGN_REQUEST, SIGN_RESPONSE, listed, put};
        use aws_lc_rs::signature::Ed25519KeyPair;
        use base64::{Engine as _, engine::general_purpose::STANDARD};
        use olo_armada_proto::VaultReleaseRole::{Crx, Ed25519, MlDsa87};
        use zeroize::Zeroizing;

        let (eng, _dir) = two_projects();
        let person = person("sam");
        let service = Service::start(&eng, false);
        let add = |tree: &str, title: &str, der: &[u8]| {
            let body = Zeroizing::new(STANDARD.encode(der));
            let pem = Zeroizing::new(format!("-----BEGIN PRIVATE KEY-----\n{}\n-----END PRIVATE KEY-----\n", body.as_str()));
            vault_add(&eng, &person, tree, title, vec![vault_field("private_key", &pem)]).unwrap()
        };
        let [rsa, ed, ml] = release_material();
        let crx = add("website", "Extension", rsa.as_ref());
        let release = add("website", "Release", ed.as_ref());
        let pq = add("website", "Release PQ", ml.as_ref());
        let deploy = add("website", "Deploy", Ed25519KeyPair::generate().unwrap().to_pkcs8v1().unwrap().as_ref());
        let mut ssh = ssh_agent_of(&eng, "website", "qa");
        let cached = listed(&ssh(&[REQUEST_IDENTITIES])).unwrap();
        assert_eq!(cached.len(), 3);
        let request = |title: &str, flags: u32| {
            let mut msg = vec![SIGN_REQUEST];
            put(&mut msg, &cached.iter().find(|(_, name)| name == title).unwrap().0);
            put(&mut msg, b"session");
            msg.extend_from_slice(&flags.to_be_bytes());
            msg
        };
        let share = |share| {
            let item_ids = vec![crx.clone(), release.clone(), pq.clone()];
            assert!(ask(&eng, &person, Request::VaultShare { tree_id: "website".into(), item_ids, share }).ok);
        };
        let reserve = |item: &str, role| ask(&eng, &person, Request::VaultReserve { tree_id: "website".into(), item_id: item.into(), role });
        assert!(!reserve(&release, Ed25519).ok, "still shared");
        share(VaultShare::Off);
        assert!(!reserve(&release, Crx).ok, "the role must match the key");
        assert!(reserve(&crx, Crx).ok);
        let Some(ResponseData::VaultReserved { ssh_fingerprint: Some(id) }) = reserve(&release, Ed25519).data else { panic!("missing SSH fingerprint") };
        assert!(reserve(&pq, MlDsa87).ok);
        let clear = || Request::VaultAllowSsh { fingerprint: id.clone() };
        assert!(!ask(&eng, &person, clear()).ok, "the item is still reserved");
        let end = service.clock.load(Ordering::Acquire) + 60_000;
        share(VaultShare::Until(end));

        // Do not request a new list before using the old identities.
        assert_eq!(ssh(&request("Release", 0)), vec![FAILURE]);
        assert_eq!(ssh(&request("Extension", olo_ssh_sign::RSA_SHA2_256)), vec![FAILURE]);
        assert_eq!(ssh(&request("Deploy", 0))[0], SIGN_RESPONSE);
        add("website", "Extension copy", rsa.as_ref());
        add("website", "Release copy", ed.as_ref());
        let offered = listed(&ssh(&[REQUEST_IDENTITIES])).unwrap();
        assert_eq!(offered.len(), 1);
        assert_eq!(offered[0].1, "Deploy");
        drop(ssh);
        drop(service);

        let dir = eng.state_dir.join("service");
        let store = VaultStore::open(&dir).unwrap();
        assert_eq!(store.expire(end).unwrap().0.len(), 3);
        let reserved = [crx, release, pq];
        store.share_many("website", &reserved, VaultShare::On, "Sam", end).unwrap();
        let keys = store.ssh_keys("website", end).unwrap();
        assert_eq!(keys.len(), 1);
        assert_eq!(keys[0].2, deploy);
        store.remove_many("website", &reserved, None).unwrap();
        assert_eq!(store.ssh_keys("website", end).unwrap(), keys, "removing a release item made a copy available to SSH");
        drop(store);
        let _restarted = Service::start(&eng, false);
        add("shop", "Another copy", ed.as_ref());
        let mut other = ssh_agent_of(&eng, "shop", "clerk");
        assert!(listed(&other(&[REQUEST_IDENTITIES])).unwrap().is_empty());
        assert_eq!(ask(&eng, &agent_caller(&eng, "shop", "clerk"), clear()).error_code.as_deref(), Some("forbidden"));
        assert!(ask(&eng, &person, clear()).ok);
        assert_eq!(listed(&other(&[REQUEST_IDENTITIES])).unwrap().len(), 1);
        let audit = rusqlite::Connection::open(dir.join("vault.db")).unwrap();
        let who: String = audit.query_row("SELECT reported_actor FROM audit WHERE operation = 'release_ssh_allowed' AND field = ?1", [id], |r| r.get(0)).unwrap();
        assert_eq!(who, "sam");
        let denied: i64 = audit.query_row("SELECT COUNT(DISTINCT item) FROM audit WHERE operation = 'ssh_sign_refused' AND reported_actor = 'qa'", [], |r| r.get(0)).unwrap();
        assert_eq!(denied, 2);
    }

    #[test]
    fn unshared_items_disappear_from_agent_lists_reads_fills_and_ssh_and_expiry_is_announced() {
        use crate::agent_keys::{FAILURE, REQUEST_IDENTITIES, SIGN_REQUEST, put};
        let (eng, _dir) = two_projects();
        let service = Service::start(&eng, false);
        let person = CallerContext::operator();
        let qa = agent_caller(&eng, "website", "qa");
        let Some(ResponseData::VaultItem(login)) = ask(&eng, &person, Request::VaultImportPrivate(login(None))).data else { panic!("private import failed") };
        let id = login.item_id;
        let list = Request::VaultList { tree_id: "website".into(), agent_handle: None, from_shell: false };
        let Some(ResponseData::VaultSnapshot(snapshot)) = ask(&eng, &qa, list).data else { panic!("agent list failed") };
        assert!(snapshot.items.is_empty());
        let read = Request::VaultRead { tree_id: "website".into(), item_id: id.clone(), field: Some("password".into()), screen_id: None, screen_token: None };
        assert_eq!(ask(&eng, &qa, read.clone()).error_code.as_deref(), Some("vault_unshared"));
        assert!(matches!(ask(&eng, &person, read).data, Some(ResponseData::VaultSecret(s)) if s.value == "fixture"));
        let access = VaultAccess { reported_actor: "qa".into(), agent: true };
        assert_eq!(eng.read_vault("website", &id, Some("password"), &access, FieldUse::Fill).unwrap_err().0, "vault_unshared");
        let notices = eng.db.list_events_since("website", 0, &[EventKind::DaemonNotice], 100).unwrap();
        assert_eq!(notices.iter().filter(|e| e.payload["vault_share_refused"] == id).count(), 2);

        let key = vault_add(&eng, &person, "website", "Deploy", vec![vault_field("private_key", olo_ssh_sign::test_keys::RSA_KEY)]).unwrap();
        let mut ssh = ssh_agent_of(&eng, "website", "qa");
        let listed = crate::agent_keys::listed(&ssh(&[REQUEST_IDENTITIES])).unwrap();
        let mut sign = vec![SIGN_REQUEST];
        put(&mut sign, &listed[0].0);
        put(&mut sign, b"session");
        sign.extend_from_slice(&olo_ssh_sign::RSA_SHA2_256.to_be_bytes());
        let share = |item: &str, share| assert!(ask(&eng, &person, Request::VaultShare { tree_id: "website".into(), item_ids: vec![item.into()], share }).ok);
        share(&key, VaultShare::Off);
        assert!(crate::agent_keys::listed(&ssh(&[REQUEST_IDENTITIES])).unwrap().is_empty());
        assert_eq!(ssh(&sign), vec![FAILURE]);

        let pushes = eng.subscribe_push();
        let end = service.clock.load(Ordering::Acquire) + 3_600_000;
        share(&id, VaultShare::Until(end));
        service.clock.store(end, Ordering::Release);
        eng.vault.wake();
        loop {
            if let ServerPush::Event(event) = pushes.recv_timeout(HANG_GUARD).unwrap()
                && event.payload["vault_share_expired"] == id
            {
                assert!(!event.summary.contains("Private login"));
                break;
            }
        }
    }
}
