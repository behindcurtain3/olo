//! Activity as the kit lays it out. A scroll view can hide a clipped
//! cell from the layout review. Check what is left in the agent tree.
use olo_kit::{Cx, FontWeight, WindowOptions, commands::UiNode, lint::Lint, style, words};
use olo_pool_ui::{
    aggregate::{Tab, demo_data},
    ui::{Of, PoolWindow},
};
use olo_token_pool::{
    activity::{Direct, DirectUse},
    gateway::{Pool, Shared},
    model::Provider,
    upstream::Upstreams,
};
use std::rc::Rc;

fn activity_window(prepare: fn(&mut Pool)) -> impl Fn(&mut Cx<PoolWindow>) -> PoolWindow {
    move |cx| {
        let shared = Shared::new(Default::default(), None, Upstreams::fake("http://127.0.0.1:9"), || {});
        let mut demo = demo_data();
        demo.pool.activity = demo.activity;
        prepare(&mut demo.pool);
        *shared.pool.lock().unwrap() = demo.pool;
        PoolWindow::new(shared, Of { host: None, act: Rc::new(|_| {}) }, Default::default(), Tab::Activity, cx)
    }
}

fn activity_tree(lint: &mut Lint, language: &str, width: f32, height: f32, prepare: fn(&mut Pool)) -> Vec<UiNode> {
    words::set(language);
    lint.tree_after(&WindowOptions::new("Token Pool", width, height), activity_window(prepare), |_, _| {})
}

fn name(n: &UiNode) -> &str {
    n.name.as_deref().unwrap_or_default()
}

#[test]
fn the_time_column_fits_a_sign_in_notice_wider_than_the_requests() {
    use chrono::{Local, TimeZone};

    let mut lint = Lint::new();
    let nodes = activity_tree(&mut lint, "en", 992., 777., |pool| {
        // Future dates keep both rows above the Last Hour cutoff. Only the
        // notice has a long weekday and a two-digit hour.
        pool.open.clear();
        pool.served.truncate(1);
        pool.served[0].request.at = Local.with_ymd_and_hms(2099, 12, 25, 13, 0, 0).unwrap().timestamp();
        let at = Local.with_ymd_and_hms(2099, 12, 30, 23, 58, 0).unwrap().timestamp();
        pool.activity.direct = vec![DirectUse { at, provider: Provider::Codex, reason: Direct::Off, keepers: vec![] }];
    });
    assert!(nodes.iter().any(|n| name(n) == "Fri 1:00 PM"));
    let time = nodes.iter().find(|n| name(n) == "Wed 11:58 PM").expect("weekday and clock on the notice");
    let notice = nodes.iter().find(|n| name(n).starts_with("Codex (OpenAI)")).expect("sign-in notice");
    let needed = f32::from(style::text_width(name(time).to_owned(), style::SMALL_SIZE, style::ui_font(FontWeight::NORMAL)));
    // The tree can report the full label even when it overlaps the notice.
    let room = notice.x - time.x;
    assert!(time.width + 0.1 >= needed && room > needed, "{} needs {needed}, shows {} with {room} before the notice", name(time), time.width);
}

fn activity(lint: &mut Lint, language: &str, width: f32, height: f32) -> Vec<UiNode> {
    activity_tree(lint, language, width, height, |pool| {
        let limited = &mut pool.served.back_mut().unwrap().request;
        limited.outcome = olo_token_pool::model::Outcome::RateLimited;
        limited.status = 429;
        // A long-running request from a different day exercises the
        // weekday and the minutes field even at the edge of midnight.
        let day = chrono::Local::now().date_naive() - chrono::Days::new(3);
        pool.open[0].started = day.and_hms_opt(23, 58, 0).unwrap().and_local_timezone(chrono::Local).earliest().unwrap().timestamp_millis();
    })
}

#[test]
fn activity_shows_the_whole_status() {
    let mut lint = Lint::new();
    for (language, status) in [("de", "Fehlgeschlagen · 502"), ("it", "In esecuzione · "), ("ru", "Слишком много запросов")] {
        for width in [346., 992.] {
            let nodes = activity(&mut lint, language, width, 777.);
            // The long running time can move to the tip at 346 points.
            let status = if width == 346. { status.trim_end_matches(" · ") } else { status };
            let n = nodes.iter().find(|n| name(n).starts_with(status)).unwrap_or_else(|| panic!("missing {status} at {width}"));
            let needed = f32::from(style::text_width(name(n).to_owned(), style::SMALL_SIZE, style::ui_font(FontWeight::NORMAL)));
            assert!(n.width + 0.1 >= needed, "{} at {width} needs {needed}, shows {}", name(n), n.width);
        }
    }
}

#[test]
fn activity_preserves_the_failure_as_the_table_narrows() {
    let mut lint = Lint::new();
    for (width, height, io, account, weekday, elapsed) in
        [(992., 777., true, true, true, true), (540., 777., false, true, true, true), (346., 777., false, false, false, true), (560., 360., false, false, false, false)]
    {
        let nodes = activity(&mut lint, "de", width, height);
        let shown = |s| nodes.iter().any(|n| name(n) == words::tr(s));
        assert_eq!((shown("Input"), shown("Output"), shown("Account")), (io, io, account), "at {width}");
        let failure = if width == 560. { "502" } else { "Fehlgeschlagen · 502" };
        assert!(shown("Model") && nodes.iter().any(|n| name(n) == failure), "at {width}");
        let live = nodes.iter().find(|n| name(n).starts_with("Läuft")).unwrap();
        assert_eq!(name(live).contains(" · "), elapsed);
        let time = nodes.iter().find(|n| (n.y - live.y).abs() < 1. && name(n).contains(':')).unwrap();
        assert_eq!(name(time).contains('.'), weekday, "{} at {width}", name(time));
    }
    let nodes = activity(&mut lint, "it", 560., 360.);
    assert!(nodes.iter().any(|n| name(n) == "In esecuzione"));
    assert!(nodes.iter().any(|n| name(n) == "502"));
}

#[test]
fn activity_keeps_the_legend_inside_the_page() {
    let mut lint = Lint::new();
    for language in ["de", "pt-BR", "it"] {
        for width in [346., 992.] {
            let nodes = activity(&mut lint, language, width, 777.);
            let right = width - if width == 346. { 22. } else { 26. };
            for client in ["Claude Code", "Codex"] {
                let row = nodes.iter().find(|n| name(n) == client).expect("legend client");
                for n in nodes.iter().filter(|n| (n.y - row.y).abs() < 1.) {
                    assert!(n.x + n.width <= right + 0.1, "{language} at {width}, {} ends at {}, page ends at {right}", name(n), n.x + n.width);
                }
            }
            for text in [words::count(5, "1 request", "{n} requests"), words::count(1, "1 failed", "{n} failed")] {
                assert!(nodes.iter().any(|n| name(n).contains(&text)), "{language} at {width} lost {text}");
            }
            let totals = olo_kit::tr!("{} in · {} out", "47k", "2k");
            if width == 346. {
                assert!(nodes.iter().any(|n| name(n) == "Codex" && n.value.as_deref().is_some_and(|v| v.contains(&totals))), "{language} lost {totals}");
            } else {
                assert!(nodes.iter().any(|n| name(n).contains(&totals)), "{language} hid {totals}");
            }
        }
    }
}

#[test]
fn activity_translates_rate_limits_and_failure_counts() {
    let _lint = Lint::new();
    let mut faults = Vec::new();
    for language in &words::LANGUAGES {
        if language.code == "en" {
            continue;
        }
        words::set(language.code);
        if words::tr("Rate limited") == "Rate limited" {
            faults.push((language.code, "Rate limited".to_owned()));
        }
        let failed = words::count(1, "1 failed", "{n} failed");
        if failed != words::tr("1 failed") {
            faults.push((language.code, failed));
        }
    }
    assert!(faults.is_empty(), "{faults:?}");
}

#[test]
fn time_and_account_start_at_the_same_pixel_as_their_headings() {
    use chrono::{Local, TimeZone};
    use std::time::{Duration, Instant};

    let _lint = Lint::new();
    words::set("en");
    let window = olo_kit::open_window(
        WindowOptions::new("Token Pool", 992., 777.),
        activity_window(|pool| {
            // “Fri 11:59 PM” puts Account halfway between two pixels at 1.5×.
            let at = Local.with_ymd_and_hms(2099, 12, 25, 23, 59, 0).unwrap().timestamp();
            pool.open[0].started = 0;
            for served in &mut pool.served {
                served.request.at = at;
            }
        }),
    );
    let mut offsets = Vec::new();
    for scale in [1.25, 1.5, 1.75] {
        window.with(move |cx| cx.set_headless_scale(scale));
        let guard = Instant::now() + Duration::from_secs(30);
        loop {
            let (tx, rx) = std::sync::mpsc::channel();
            window.with(move |cx| {
                assert!(cx.flush_now());
                let _ = tx.send(cx.scale_factor());
            });
            if rx.recv_timeout(guard.saturating_duration_since(Instant::now())).expect("the window takes the scale") == scale {
                break;
            }
        }
        let nodes = olo_kit::lint::nodes(&window);
        let pixel = |label| (nodes.iter().find(|n| name(n) == label).unwrap_or_else(|| panic!("missing {label}")).x * scale).round();
        for (heading, cell) in [("Time", "now"), ("Time", "Fri 11:59 PM"), ("Account", "Home Pro"), ("Account", "Work Max")] {
            if pixel(heading) != pixel(cell) {
                offsets.push((scale, heading, pixel(heading), cell, pixel(cell)));
            }
        }
    }
    window.close();
    assert!(offsets.is_empty(), "{offsets:?}");
}

#[test]
fn a_short_tile_keeps_the_shorter_model_readable_in_every_language() {
    let mut lint = Lint::new();
    for language in &words::LANGUAGES {
        let nodes = activity_tree(&mut lint, language.code, 560., 360., |pool| {
            pool.served[0].request.model = "gpt-6-astra".into();
        });
        for model in ["gpt-6-astra", "gpt-5.4-codex"] {
            // A few languages need more space for the word “Running”
            // or the Status heading, even with no duration or failure word.
            if model == "gpt-5.4-codex" && !matches!(language.code, "de" | "en" | "ja") {
                continue;
            }
            let whole = f32::from(style::text_width(model, style::SMALL_SIZE, style::ui_font(FontWeight::NORMAL)));
            let shown = nodes.iter().find(|n| name(n) == model).unwrap().width;
            assert!(shown + 0.1 >= whole, "{} shows {shown} of {whole} points of {model}", language.code);
        }
        let full = format!("{} · 502", words::tr("Failed"));
        let has = |label: &str| nodes.iter().any(|n| name(n) == label);
        if language.code == "de" {
            assert!(has("502"), "German kept the failure word at the expense of Model");
        } else if matches!(language.code, "en" | "ja") {
            assert!(has(&full), "{} lost {full}", language.code);
        } else {
            assert!(has(&full) || has("502"), "{} lost the error code", language.code);
        }
    }
    let nodes = activity_tree(&mut lint, "de", 560., 360., |pool| {
        pool.open[0].model = "o3".into();
        for served in &mut pool.served {
            served.request.model = "o3".into();
        }
    });
    assert!(nodes.iter().any(|n| name(n) == "Fehlgeschlagen · 502"), "short names leave room for the failure word");
}
