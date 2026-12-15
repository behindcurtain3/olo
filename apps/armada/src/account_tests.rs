use super::*;
use crate::projects::test_host::{ask, comes_to_show, drawn_sized, serve, shows, status};
use olo_armada_proto::provider_accounts::{Command, REVISION};
use serde_json::json;

fn codex() -> ProviderConfigInfo {
    serde_json::from_value(json!({
        "cli":"codex","display_name":"Codex","supports_pool":true,"use_token_pool":false,
        "cli_available":true,"direct_signed_in":false
    })).unwrap()
}

#[test]
fn providers_keeps_the_stop_offer_in_a_quarter_tile_and_older_hosts_keep_sign_in() {
    let _lint = olo_kit::lint::Lint::new();
    let home = crate::test_dir::TestDir::new("providers");
    let sock_path = home.join("peer");
    let requests = serve(&sock_path, |request| match request {
        Request::ProviderAccounts(Command::List { revision: REVISION }) => {
            let snapshot = serde_json::from_value(json!({"revision":REVISION,"programs":[{
                "cli":"codex","mode":"account_pool","phase":"pausing","generation":2,"change_id":null,
                "counts":{"runs":4,"paused":3,"missing":1,"projects":1,"jobs":2,"pending":0,"saved":0,"stopped":0},
                "waiting":[{"tree":"tools","handle":"kim"}],"actions":["stop_now","retry"],"fault":false,"accounts":[]
            }]})).unwrap();
            Ok(ResponseData::ProviderAccounts(snapshot))
        }
        _ => Err(("unexpected".into(), String::new())),
    });
    let window = open_window(WindowOptions::new("Olo Agent Armada", 630., 350.), move |cx| {
        let config = ClientConfig { hosts: Vec::new(), active_host_id: None, ..Default::default() };
        let mut app = ArmadaApp::with_config(None, config, cx);
        let user = UserIdentity { handle: "ana".into(), email: String::new(), display_name: String::new(), auth_level: olo_armada_proto::AuthLevel::LocalPeer { uid: 0 } };
        app.conn = Some(Arc::new(ArmadaConn::LocalUnix { sock_path, user, next_id: Default::default(), wait: crate::transport::ANSWER_WAIT }));
        app.status = Some(status(true));
        app.providers = vec![codex()];
        app.program_list.select_row(1);
        app.side_pane.show_rest();
        app.message(Msg::SelectTab(MainTab::TokenPool.index()), cx);
        app
    });
    ask(&window, |_, _| ());
    assert!(shows(&window, "Sign In…"));
    assert!(!shows(&window, "Stop Now…"));
    ask(&window, |app, cx| {
        app.status.as_mut().unwrap().account_pool_revision = Some(REVISION);
        app.message(Msg::SelectTab(MainTab::TokenPool.index()), cx);
    });
    assert!(comes_to_show(&window, "Stop Now…"), "a pending handoff must offer Stop Now");
    for (w, h) in [(1060., 680.), (630., 350.), (412., 690.), (1254., 226.), (MIN_WIDTH, MIN_HEIGHT)] {
        let (nodes, _) = drawn_sized(&window, w, h, |_| true);
        if h <= 350. {
            assert!(nodes.iter().any(|n| !n.offscreen && n.role == "ComboBox" && n.value.as_deref() == Some("Codex")),
                "{w} × {h} lost the selected program");
        }
        for words in ["3 of 4 paused", "Stop Now…"] {
            assert!(nodes.iter().any(|n| !n.offscreen && n.name.as_deref() == Some(words) && n.y + n.height <= h), "{w} × {h} lost {words}");
        }
        assert!(!shows(&window, "Sign In…"));
    }
    assert!(olo_kit::lint::nodes(&window).iter().any(|n| n.name.as_deref() == Some("Retry") && !n.enabled),
        "Retry must name the operation that failed");
    assert_eq!(requests.try_iter().filter(|r| matches!(r, Request::ProviderAccounts(_))).count(), 1);
    window.close();
}

#[test]
fn clearing_one_pin_asks_for_a_new_preview_without_accepting_either_change() {
    use crate::{account_dialog::{Choice, review}, projects::test_host::WAIT};
    use olo_armada_proto::provider_accounts::Mode;
    let _lint = olo_kit::lint::Lint::new();
    let home = crate::test_dir::TestDir::new("approval");
    let sock_path = home.join("peer");
    let requests = serve(&sock_path, |request| match request {
        Request::ProviderAccounts(Command::ClearPin { .. }) => Ok(ResponseData::Ok),
        _ => Err(("busy".into(), "private peer text".into())),
    });
    let window = open_window(WindowOptions::new("Olo Agent Armada", 870., 600.), move |cx| {
        let config = ClientConfig { hosts: Vec::new(), active_host_id: None, ..Default::default() };
        let mut app = ArmadaApp::with_config(None, config, cx);
        let user = UserIdentity { handle: "ana".into(), email: String::new(), display_name: String::new(), auth_level: olo_armada_proto::AuthLevel::LocalPeer { uid: 0 } };
        app.conn = Some(Arc::new(ArmadaConn::LocalUnix { sock_path, user, next_id: Default::default(), wait: crate::transport::ANSWER_WAIT }));
        app.status = Some(status(true));
        app.status.as_mut().unwrap().account_pool_revision = Some(REVISION);
        app
    });
    let (visit, to) = ask(&window, |app, cx| (app.connect_generation, cx.messenger()));
    let missing_target = serde_json::from_value(json!({
        "revision":REVISION,"cli":"codex","action":"mode","operation":"partial","generation":2,"missing":0,"affected":[]
    })).unwrap();
    assert!(review(missing_target, None, visit, to).is_none());
    let card = ask(&window, |app, cx| {
        let preview = serde_json::from_value(json!({
            "revision":REVISION,"cli":"codex","action":"mode","operation":"first","generation":2,"target":"account_pool","missing":0,
            "affected":[
                {"tree":"studio","handle":"kim","running":true,"jobs":["Check docs"],"conflicts":["pin"]},
                {"tree":"tools","handle":"kim","running":true,"jobs":[],"conflicts":["pin"]}
            ]
        })).unwrap();
        review(preview, None, app.connect_generation, cx.messenger()).unwrap()
    });
    ask(&card, |dialog, cx| {
        dialog.message(Choice::Accept, cx);
        dialog.message(Choice::Clear("tools".into(), "kim".into()), cx);
    });
    assert!(shows(&card, "Clear Pin"));
    card.update(|dialog, cx| dialog.message(Choice::Clear("studio".into(), "kim".into()), cx));
    assert!(matches!(requests.recv_timeout(WAIT).unwrap(), Request::ProviderAccounts(Command::ClearPin {
        cli: CliKind::Codex, tree, handle, operation, ..
    }) if tree=="studio" && handle=="kim" && operation=="first"));
    assert!(matches!(requests.recv_timeout(WAIT).unwrap(), Request::ProviderAccounts(Command::Mode {
        cli: CliKind::Codex, target: Mode::AccountPool, ..
    })));
    window.close();
}
