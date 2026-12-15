//! Weather's Deskbar widgets (`olo_protocol::glance`; Ben, 2026-11-15:
//! "the weather app should make available a deskbar widget that is
//! customizable and can show useful stuff like 3/6/12 hour rain/cloud
//! forecast, 7 day high level forecast, and any other interesting
//! things"). `olo-weather --glance`, started by Deskbar, no window:
//!
//! - **Now**: the sky and temperature, what it feels like and the wind,
//!   and what the next hour does ("Rain stopping in about 25 minutes"),
//!   else the day's high and low.
//! - **Next Hours** (3, 6 or 12): six times across, each its sky, its
//!   temperature and the chance of rain (or the cloud cover) as a bar;
//!   over them what the rain does ("Rain likely from 15:00").
//! - **Next Days** (3, 5 or 7): each day's sky and its low to its high
//!   on one scale.
//!
//! For the place chosen in Weather, in its units. Each a timeline (an
//! entry an hour, or each of the next hours' times, for a day), so it
//! goes on with nothing run; made again when Weather's settings or
//! forecast change, and fetched every 30 minutes (`crate::FRESH`) as
//! Weather does (the cache theirs together: whichever fetched, the other
//! has it).

use std::{
    sync::{Arc, atomic::AtomicBool},
    time::Duration,
};

use olo_protocol::{
    PasswordManager,
    glance::{Body, Entry, Glance, Request, Slot, Span, Timeline},
};
use zeroize::Zeroizing;

use crate::{
    Settings, key,
    model::{self, Forecast, Kind, Layer, Quantity, Stat, Step},
    places::Place,
    provider::{self, Error},
    units::Units,
};

/// How far ahead a timeline goes.
const AHEAD: i64 = 24 * 3600;
/// How many times a Next Hours widget shows.
const SLOTS: usize = 6;

/// File metadata stamp for `app_server.json` so atomic replacements with the
/// same modification time (different inode, size or ctime) are still detected.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct FileStamp {
    modified: std::time::SystemTime,
    len: u64,
    ino: u64,
    ctime: i64,
    ctime_nsec: i64,
}

impl FileStamp {
    fn of(path: &std::path::Path) -> Option<Self> {
        use std::os::unix::fs::MetadataExt;
        let m = std::fs::metadata(path).ok()?;
        Some(Self { modified: m.modified().ok()?, len: m.len(), ino: m.ino(), ctime: m.ctime(), ctime_nsec: m.ctime_nsec() })
    }
}

/// Cached desktop password manager choice for the widget. Never treats two
/// missing metadata reads as equal, clears its cache on failure, and re-asks
/// app_server whenever the settings file changes or a reference fetch is due.
struct ManagerCache {
    desktop: std::path::PathBuf,
    known: Option<(FileStamp, PasswordManager)>,
}

impl ManagerCache {
    fn new(desktop: std::path::PathBuf) -> Self {
        Self { desktop, known: None }
    }

    fn get(&mut self, recheck: bool, ask: &mut dyn FnMut() -> Result<PasswordManager, Error>) -> Result<PasswordManager, Error> {
        let stamp = FileStamp::of(&self.desktop);
        if !recheck
            && let Some(now) = stamp
            && let Some((then, m)) = self.known
            && then == now
        {
            return Ok(m);
        }
        self.known = None;
        let m = ask()?;
        self.known = stamp.map(|s| (s, m));
        Ok(m)
    }
}

/// Serve Deskbar's Weather widgets until it asks for none.
pub fn serve() -> std::process::ExitCode {
    let demo = crate::demo();
    // (Its own settings; the desktop's, for units and the clock, every
    // provider follows: `olo_kit::glance::serve`.)
    let watched = vec![crate::settings_path(), provider::cache_dir(), olo_keychain::unlock_path()];
    let mut st = State::default();
    // The manager chosen, asked of app_server again when its settings file
    // cannot be read, has changed, or when a reference fetch is due.
    let desktop = std::env::var_os("OLO_APP_SERVER_SETTINGS").map(std::path::PathBuf::from).unwrap_or_else(|| olo_kit::config_dir().join("app_server.json"));
    let mut cache = ManagerCache::new(desktop);
    let mut manager = move |recheck| cache.get(recheck, &mut key::manager_now);
    olo_kit::glance::serve("weather", watched, move |asked| make(asked, demo, &mut st, provider::now(), &mut manager))
}

#[derive(Default)]
struct State {
    /// What the state is for: the provider, where its key is, and for a
    /// reference the manager it is read from (None when app_server didn't
    /// say). Anything else and it starts again.
    source: Option<(String, key::Source, Option<PasswordManager>)>,
    /// The counter read before Passwords answered Locked or could not be reached.
    waiting_at: Option<u64>,
    /// The key, once read from Passwords.
    key: Option<Arc<Zeroizing<String>>>,
    /// After a fetch failed: when to try again, and why it failed.
    retry_at: Option<i64>,
    error: Option<String>,
}

/// Every widget asked for, from the forecast (fetched first if it's old),
/// and when to look again. `manager` says which password manager is
/// chosen, asked only when the key is a reference (`true` forces a fresh
/// query for a due fetch).
fn make(asked: &[Request], demo: bool, st: &mut State, now: i64, manager: &mut dyn FnMut(bool) -> Result<PasswordManager, Error>) -> (Vec<(u32, Timeline)>, Option<Duration>) {
    let settings: Settings =
        if demo { Settings { provider: "demo".into(), places: vec![Place::demo()], ..Settings::default() } } else { olo_kit::store::load(&crate::settings_path()).unwrap_or_default() };
    let say = |detail: &str| asked.iter().map(|r| (r.widget, message(detail, now))).collect::<Vec<_>>();
    let locked = || {
        let mut rows = say(olo_kit::words::tr("Unlock Passwords"));
        for (_, row) in &mut rows {
            let glance = &mut row.entries[0].glance;
            glance.plain = true;
            glance.tip = Error::Locked.to_string();
        }
        (rows, None)
    };
    let Some(place) = settings.places.get(settings.chosen).or(settings.places.first()).cloned() else {
        return (say("Add a place in Weather"), None);
    };
    let provider = provider::by_id(&settings.provider);
    let mut forecast = provider::cached(provider, &place).filter(|f| f.provider == settings.provider);
    let old = forecast.as_ref().is_none_or(|f| now - f.fetched >= crate::FRESH);
    let source_changed = st.source.as_ref().is_none_or(|(p, k, _)| *p != settings.provider || *k != settings.key);
    let recheck = old && (source_changed || st.retry_at.is_none_or(|t| now >= t));
    let manager = match &settings.key {
        key::Source::Reference { .. } if provider.needs_key() => manager(recheck),
        _ => Ok(PasswordManager::Olo),
    };
    let chosen = manager.as_ref().ok().copied().filter(|_| matches!(settings.key, key::Source::Reference { .. }));
    if st.source.as_ref().is_none_or(|(p, k, m)| *p != settings.provider || *k != settings.key || *m != chosen) {
        *st = State { source: Some((settings.provider.clone(), settings.key.clone(), chosen)), ..State::default() };
    }
    if !old {
        // A fresh forecast written to the shared cache clears any prior wait
        // or expired retry deadline so the widget neither wakes every minute
        // while fresh nor replays an old unlock wait when it expires.
        st.waiting_at = None;
        st.retry_at = None;
        st.error = None;
    }
    // The watch is already armed. Sample before asking so an unlock
    // during the call still wakes us. Only a wait for Passwords can end early.
    let due = st.retry_at.is_none_or(|t| now >= t);
    let needs_key = st.key.is_none() && provider.needs_key();
    let generation = (old && needs_key && (due || st.waiting_at.is_some())).then(olo_keychain::unlock_generation);
    let unlocked = st.waiting_at.is_some() && st.waiting_at != generation;
    if old && (due || unlocked) {
        if st.waiting_at.is_some() && !unlocked && st.retry_at.is_none() {
            return locked();
        }
        st.waiting_at = None;
        match fetch(provider, &settings, &place, st, manager) {
            Ok(f) => {
                provider::keep(&f, &place);
                st.retry_at = None;
                st.error = None;
                forecast = Some(f);
            }
            Err(Error::Locked) => {
                st.waiting_at = generation;
                st.retry_at = None;
                return locked();
            }
            Err(e) => {
                if matches!(e, Error::PasswordsAbsent(_)) {
                    st.waiting_at = generation;
                }
                // (Unreachable: again in 5 minutes; no word from app_server
                // on the manager, in a minute; anything else, 15.)
                let wait = match e {
                    Error::Unreachable(_) => 300,
                    Error::Settings => 60,
                    _ => 900,
                };
                st.retry_at = Some(now + wait);
                st.error = Some(e.to_string());
            }
        }
    }
    // A stale forecast must not hide a refusal from Passwords. An
    // ordinary fetch failure can still leave the last forecast up.
    let key_missing = provider.needs_key() && st.key.is_none();
    let Some(f) = forecast.filter(|_| !old || !key_missing) else {
        let why = st.error.clone().unwrap_or_else(|| olo_kit::words::tr("Open Weather to set up its data provider").into());
        return (say(&why), st.retry_at.map(|t| Duration::from_secs((t - now).max(60) as u64)));
    };
    let made = asked.iter().map(|r| (r.widget, timeline(r, &f, &place, &settings.units, now))).collect();
    // Again when it's old, or when a failed fetch may be tried again.
    let next = st.retry_at.unwrap_or(f.fetched + crate::FRESH).max(now + 60);
    (made, Some(Duration::from_secs((next - now) as u64)))
}

fn fetch(provider: &'static dyn provider::Provider, settings: &Settings, place: &Place, st: &mut State, manager: Result<PasswordManager, Error>) -> Result<Forecast, Error> {
    let key = match &st.key {
        Some(k) => k.clone(),
        None if !provider.needs_key() => Arc::new(Zeroizing::new(String::new())),
        None if settings.key == key::Source::None => return Err(Error::Key(olo_kit::words::tr("Open Weather to set up its data provider").into())),
        None => {
            let k = Arc::new(key::background(provider, &settings.key, manager?)?);
            st.key = Some(k.clone());
            k
        }
    };
    provider.fetch(&key, place, &AtomicBool::new(false))
}

/// A widget saying only `detail` (no place, no forecast yet).
fn message(detail: &str, now: i64) -> Timeline {
    let glance = Glance { icon: Some("weather".into()), title: "Weather".into(), detail: detail.into(), tip: format!("Weather: {detail}."), ..Glance::default() };
    Timeline { entries: vec![Entry { from: now - now.rem_euclid(60), glance }], made: now }
}

/// Widget `r`'s timeline: an entry now and at each of its times on.
fn timeline(r: &Request, f: &Forecast, place: &Place, units: &Units, now: i64) -> Timeline {
    let kind = olo_protocol::glance::kind("weather", &r.kind);
    let opt = |id: &str| kind.map_or("", |k| k.value(&r.options, id)).to_owned();
    let every = match (r.kind.as_str(), opt("span").as_str()) {
        ("hours", "3") => 1800,
        ("hours", "12") => 7200,
        _ => 3600,
    };
    let local = |t: i64| t + place.offset_at_or(t, f.offset) as i64;
    let start = now - now.rem_euclid(60);
    let last = f.hourly.last().map_or(now, |h| h.time).min(now + AHEAD);
    let mut times = vec![start];
    let mut t = next_boundary(start, every, &local);
    while t <= last {
        times.push(t);
        t = next_boundary(t, every, &local);
    }
    let entries = times
        .into_iter()
        .map(|t| {
            let glance = match r.kind.as_str() {
                "hours" => hours(f, place, units, t, every, &opt("level"), &local),
                "days" => days(f, place, units, t, opt("days").parse().unwrap_or(7), &local),
                _ => now_glance(f, place, units, t, &local),
            };
            Entry { from: t, glance }
        })
        .collect();
    Timeline { entries, made: now }
}

/// The first time after `t` on a whole `every` seconds of the place's
/// clock (an hour, half an hour, two hours).
fn next_boundary(t: i64, every: i64, local: &impl Fn(i64) -> i64) -> i64 {
    let l = local(t);
    let next = l - l.rem_euclid(every) + every;
    t + (next - l)
}

/// The weather at `t`: its minute's or hour's, each layer from the hour
/// where the minute hasn't it.
fn at(f: &Forecast, t: i64) -> (Step, impl Fn(Layer) -> Option<f64>) {
    let s = f.now(t).cloned().unwrap_or_else(|| Step::new(t));
    let h = f.hour(t).cloned();
    let s2 = s.clone();
    (s, move |l: Layer| s2.get(l).or_else(|| h.as_ref().and_then(|h| h.get(l))))
}

fn hour_label(local: i64) -> String {
    let (h, mi, _, _) = olo_kit::widgets::timeline::parts(local);
    olo_kit::clock::tick_time(h, mi, olo_kit::when::twenty_four_hour())
}

/// The day holding `t`, as the provider gives days.
fn day_of(f: &Forecast, t: i64) -> Option<usize> {
    f.daily.iter().rposition(|d| d.time <= t).or((!f.daily.is_empty()).then_some(0))
}

fn high_low(f: &Forecast, units: &Units, t: i64) -> Option<String> {
    let d = &f.daily[day_of(f, t)?];
    let (hi, lo) = (d.get(Layer::Temperature, Stat::Max)?, d.get(Layer::Temperature, Stat::Min)?);
    Some(olo_kit::tr!("High {}, low {}", units.degrees(hi), units.degrees(lo)))
}

/// Now: the sky and temperature, feels like and wind, the next hour.
fn now_glance(f: &Forecast, place: &Place, units: &Units, t: i64, _local: &impl Fn(i64) -> i64) -> Glance {
    let (s, get) = at(f, t);
    let code = s.code();
    let value = get(Layer::Temperature).map(|v| units.degrees(v)).unwrap_or_default();
    let title = model::describe_said(code).to_owned();
    // (Short: a Deskbar's width. The tip says it in full.)
    let feels = get(Layer::TemperatureApparent).map(|v| olo_kit::tr!("Feels like {}", units.degrees(v)));
    let wind = get(Layer::WindSpeed).map(|v| units.say(Quantity::Speed, v));
    let detail = [feels.clone(), wind.clone()].into_iter().flatten().collect::<Vec<_>>().join(" · ");
    // The next hour while the minutes reach, else the day's high and low.
    let minutes: Vec<(f64, Kind)> = f.minutely.iter().filter(|m| m.time + 60 > t).take(60).map(|m| (m.precipitation().unwrap_or(0.0), m.kind())).collect();
    let sentence = (minutes.len() >= 30).then(|| crate::view::next_hour_sentence(&minutes, f.hour(t)));
    let note = sentence.as_deref().map(short_sentence).or_else(|| high_low(f, units, t)).unwrap_or_default();
    let said = [feels, wind.map(|w| format!("wind {w}"))].into_iter().flatten().collect::<Vec<_>>().join(", ");
    let tip = format!("{}: {title}, {value}. {said}. {}.", place.title(), sentence.unwrap_or_else(|| note.clone()));
    Glance { icon: Some(model::icon(code, f.is_night(t)).into()), value, title, detail, note: Some(note), body: None, tip, ..Glance::default() }
}

/// The next hour's sentence for a Deskbar's width: "Rain stopping in about
/// 25 minutes" is "Rain stops in 25 min".
fn short_sentence(s: &str) -> String {
    s.replace("stopping in about", "stops in")
        .replace("starting in about", "starts in")
        .replace(" minutes", " min")
        .replace("No precipitation in the next hour", "Dry for the next hour")
        .replace("No precipitation this hour", "Dry this hour")
}

/// Wet: a fair chance of it, or falling now.
fn wet(get: &impl Fn(Layer) -> Option<f64>) -> bool {
    get(Layer::PrecipitationProbability).is_some_and(|p| p >= 50.0) || get(Layer::PrecipitationIntensity).is_some_and(|r| r >= 0.1)
}

/// Next Hours: six times from `t`, each `every` seconds on.
fn hours(f: &Forecast, place: &Place, units: &Units, t: i64, every: i64, level: &str, local: &impl Fn(i64) -> i64) -> Glance {
    let mut times = vec![t];
    let mut next = next_boundary(t, every, local);
    while times.len() < SLOTS {
        times.push(next);
        next += every;
    }
    let mut said = Vec::new();
    let slots: Vec<Slot> = times
        .iter()
        .enumerate()
        .map(|(i, &at_t)| {
            let (s, get) = at(f, at_t);
            let label = if i == 0 { olo_kit::words::tr("Now").into() } else { hour_label(local(at_t)) };
            let value = get(Layer::Temperature).map(|v| units.degrees(v)).unwrap_or_default();
            let level = match level {
                "cloud" => get(Layer::CloudCover).map(|c| (c / 100.0) as f32),
                "none" => None,
                _ => get(Layer::PrecipitationProbability).map(|p| (p / 100.0) as f32),
            };
            said.push(format!("{label} {value} {}", olo_kit::words::mid_sentence(model::describe_said(s.code()))));
            Slot { label, icon: Some(model::icon(s.code(), f.is_night(at_t)).into()), value, level }
        })
        .collect();
    let span_h = (every * SLOTS as i64) / 3600;
    let (s, get) = at(f, t);
    let detail = match level {
        "cloud" => {
            let covers: Vec<f64> = times.iter().filter_map(|&x| at(f, x).1(Layer::CloudCover)).collect();
            match (covers.iter().cloned().reduce(f64::min), covers.iter().cloned().reduce(f64::max)) {
                (Some(a), Some(b)) if (b - a).abs() < 5.0 => olo_kit::tr!("Cloud cover about {}%", b.round()),
                (Some(a), Some(b)) => olo_kit::tr!("Cloud cover {}–{}%", a.round(), b.round()),
                _ => model::describe_said(s.code()).to_owned(),
            }
        }
        "none" => high_low(f, units, t).unwrap_or_else(|| model::describe_said(s.code()).to_owned()),
        _ => {
            // What the rain does over the times shown.
            let wet_at: Vec<bool> = times.iter().map(|&x| wet(&at(f, x).1)).collect();
            let what = |x: i64| match at(f, x).0.kind() {
                Kind::None => Kind::Rain.said(),
                k => k.said(),
            };
            let clock = |x: i64| crate::view::hhmm(local(x));
            match (wet(&get), wet_at.iter().position(|w| *w != wet(&get))) {
                (true, Some(i)) => olo_kit::tr!("{} until about {}", what(t), clock(times[i])),
                (true, None) => olo_kit::tr!("{} for the next {} hours", what(t), span_h),
                (false, Some(i)) => olo_kit::tr!("{} likely from {}", what(times[i]), clock(times[i])),
                (false, None) => olo_kit::tr!("Dry for the next {} hours", span_h),
            }
        }
    };
    let value = get(Layer::Temperature).map(|v| units.degrees(v)).unwrap_or_default();
    let hue = match level {
        "cloud" => Some(olo_theme::Hue::Gray),
        _ => Some(olo_theme::Hue::Blue),
    };
    let tip = format!("{}: {value}, {}. {detail}. {}.", place.title(), olo_kit::words::mid_sentence(model::describe_said(s.code())), said.join("; "));
    Glance { icon: Some(model::icon(s.code(), f.is_night(t)).into()), value, title: place.title().to_owned(), detail, note: None, body: Some(Body::Slots { slots, hue }), tip, ..Glance::default() }
}

/// Next Days: `n` days from the one holding `t`, each its sky and its
/// low to its high.
fn days(f: &Forecast, place: &Place, units: &Units, t: i64, n: usize, local: &impl Fn(i64) -> i64) -> Glance {
    let first = day_of(f, t).unwrap_or(0);
    let spans: Vec<Span> = f
        .daily
        .iter()
        .skip(first)
        .take(n.clamp(1, 14))
        .enumerate()
        .filter_map(|(i, d)| {
            let (lo, hi) = (d.get(Layer::Temperature, Stat::Min)?, d.get(Layer::Temperature, Stat::Max)?);
            let day = olo_kit::widgets::month::Day::from_number(local(d.time + 12 * 3600).div_euclid(86_400));
            let label = if i == 0 { olo_kit::words::tr("Today") } else { day.weekday_name(true) }.to_owned();
            let code = [Layer::WeatherCodeFullDay, Layer::WeatherCodeDay, Layer::WeatherCode].iter().map(|l| d.code(*l)).find(|c| *c != 0).unwrap_or(0);
            Some(Span { label, icon: Some(model::icon(code, false).into()), low: lo as f32, high: hi as f32, low_text: units.degrees(lo), high_text: units.degrees(hi) })
        })
        .collect();
    let min = spans.iter().map(|s| s.low).fold(f32::INFINITY, f32::min);
    let max = spans.iter().map(|s| s.high).fold(f32::NEG_INFINITY, f32::max);
    let (s, get) = at(f, t);
    let value = get(Layer::Temperature).map(|v| units.degrees(v)).unwrap_or_default();
    let today = f.daily.get(first).map(|d| [Layer::WeatherCodeFullDay, Layer::WeatherCodeDay, Layer::WeatherCode].iter().map(|l| d.code(*l)).find(|c| *c != 0).unwrap_or(0)).unwrap_or(s.code());
    let detail = match high_low(f, units, t) {
        Some(hl) => format!("{} · {hl}", model::describe_said(today)),
        None => model::describe_said(today).to_owned(),
    };
    let said: Vec<String> = spans.iter().map(|s| format!("{} {} to {}", s.label, s.low_text, s.high_text)).collect();
    let tip = format!("{}: {value} now. {detail}. {}.", place.title(), said.join("; "));
    let body = (!spans.is_empty()).then_some(Body::Spans { spans, min: if min.is_finite() { min } else { 0.0 }, max: if max.is_finite() { max } else { 1.0 } });
    Glance { icon: Some(model::icon(s.code(), f.is_night(t)).into()), value, title: place.title().to_owned(), detail, note: None, body, tip, ..Glance::default() }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use olo_protocol::deskbar::Size;

    use super::*;

    #[test]
    fn daily_high_and_low_use_the_language_of_the_window() {
        crate::test_language::in_language("ja", || {
            let (f, place) = demo();
            let days = timeline(&ask("days", &[]), &f, &place, &Units::default(), f.fetched);
            let today = days.at(f.fetched).unwrap();
            let Some(Body::Spans { spans, .. }) = &today.body else { panic!("missing daily temperatures") };
            let range = format!("最高{}、最低{}", spans[0].high_text, spans[0].low_text);
            assert!(today.detail.contains(&range), "{}", today.detail);
            assert!(today.tip.contains(&range), "{}", today.tip);
        });
    }

    fn demo() -> (Forecast, Place) {
        let place = Place::demo();
        let f = provider::by_id("demo").fetch("", &place, &AtomicBool::new(false)).expect("the demo's forecast");
        (f, place)
    }

    fn ask(kind: &str, options: &[(&str, &str)]) -> Request {
        Request { widget: 1, kind: kind.into(), options: options.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect::<BTreeMap<_, _>>(), size: Size::Medium }
    }

    #[test]
    fn widget_waits_for_passwords_to_unlock() {
        use std::{
            io::{BufRead, BufReader, Write},
            os::unix::net::UnixListener,
            sync::mpsc,
            thread,
        };
        const CHILD: &str = "OLO_TEST_WEATHER";
        if std::env::var_os(CHILD).is_none() {
            let home = crate::test_dir::new("weather");
            let output = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", thread::current().name().unwrap(), "--nocapture"])
                .env_clear()
                .env(CHILD, "1")
                .env("HOME", home.path())
                .env("TMPDIR", home.path())
                .env("XDG_RUNTIME_DIR", home.path())
                .env("OLO_KEYCHAIN_SOCKET", home.path().join("keys"))
                .output()
                .unwrap();
            let report = String::from_utf8_lossy(&output.stdout);
            assert!(output.status.success() && report.contains("test result: ok. 1 passed;"), "{report}{}", String::from_utf8_lossy(&output.stderr));
            return;
        }
        const HANG_GUARD: Duration = Duration::from_secs(75);
        thread::spawn(|| {
            thread::sleep(HANG_GUARD);
            std::process::exit(2);
        });
        let socket = olo_keychain::socket_path();
        assert_eq!(socket, std::path::PathBuf::from(std::env::var_os("HOME").unwrap()).join("keys"));
        let save = |key| {
            let settings = Settings { key, places: vec![Place::demo()], ..Settings::default() };
            olo_kit::store::write(&crate::settings_path(), &serde_json::to_vec(&settings).unwrap()).unwrap();
        };
        save(key::Source::Kept);
        let mut state = State::default();
        let chosen = std::cell::RefCell::new(Ok(PasswordManager::Olo));
        let mut show = |now| {
            let (rows, next) = make(&[ask("now", &[]), ask("hours", &[])], false, &mut state, now, &mut |_| chosen.borrow().clone());
            (rows[0].1.at(now).unwrap().tip.clone(), next)
        };
        let stale = crate::tomorrow::parse(&serde_json::json!({"forecast":{"timelines":{}}}), 0).unwrap();
        provider::keep(&stale, &Place::demo());
        let absent = show(10_000);
        assert!(absent.0.contains("Passwords can’t be reached"), "{absent:?}");
        assert_eq!(absent.1, Some(Duration::from_secs(900)));
        let listener = UnixListener::bind(&socket).unwrap();
        let (send, calls) = mpsc::channel();
        thread::spawn(move || {
            for (i, mut stream) in listener.incoming().flatten().enumerate() {
                let mut line = String::new();
                BufReader::new(&stream).read_line(&mut line).unwrap();
                let request: serde_json::Value = serde_json::from_str(&line).unwrap();
                let tag = request["type"].as_str().unwrap();
                send.send(tag.to_owned()).unwrap();
                let answer = match (i, tag) {
                    (0, _) => serde_json::json!({"type":"declined"}),
                    (_, "background_reference") => serde_json::json!({"type":"error", "message":"unknown variant `background_reference`"}),
                    _ => serde_json::json!({"type":"locked"}),
                };
                writeln!(stream, "{answer}").unwrap();
            }
        });

        assert_eq!(show(10_000), absent);
        assert!(calls.try_recv().is_err());
        olo_kit::store::write(&olo_keychain::unlock_path(), b"1").unwrap();
        let awake = show(10_000);
        assert_eq!(show(10_000), awake);
        assert_eq!(calls.try_iter().collect::<Vec<_>>(), ["background_secrets"]);
        assert!(awake.0.contains("Open Weather to allow access to the key"), "{awake:?}");

        // An unlock must not undo a denial.
        olo_kit::store::write(&olo_keychain::unlock_path(), b"2").unwrap();
        assert_eq!(show(10_000), awake);
        assert!(calls.try_recv().is_err());

        let first = show(20_000);
        let later = show(100_000);
        assert_eq!(calls.try_iter().collect::<Vec<_>>(), ["background_secrets"]);
        assert_eq!(first, ("Unlock Passwords to update the forecast".into(), None));
        assert_eq!(later, first);

        olo_kit::store::write(&olo_keychain::unlock_path(), b"3").unwrap();
        assert_eq!(show(100_000), first);
        assert_eq!(show(100_001), first);
        assert_eq!(calls.try_iter().collect::<Vec<_>>(), ["background_secrets"]);

        save(key::Source::Reference { reference: "op://sam/weather/key".into() });
        assert!(show(100_002).0.contains("Update Passwords to use the Weather widget"));
        assert_eq!(calls.try_iter().collect::<Vec<_>>(), ["background_reference"]);

        // With 1Password chosen, Olo Passwords' refusal and its 15
        // minutes go with it, and nothing is asked: 1Password is the app's.
        *chosen.borrow_mut() = Ok(PasswordManager::OnePassword);
        assert!(show(100_003).0.contains("Open Weather to read its key from 1Password"));
        // An app_server that doesn't say which is chosen: nothing is
        // asked, and the widget looks again in a minute.
        *chosen.borrow_mut() = Err(Error::Settings);
        let unknown = show(100_004);
        assert!(unknown.0.contains("couldn’t find out which password manager"), "{unknown:?}");
        assert_eq!(unknown.1, Some(Duration::from_secs(60)));
        assert!(calls.try_recv().is_err());
        // Olo Passwords chosen again is asked at once, as the waits before
        // were another manager's.
        *chosen.borrow_mut() = Ok(PasswordManager::Olo);
        assert!(show(100_005).0.contains("Update Passwords to use the Weather widget"));
        assert_eq!(calls.try_iter().collect::<Vec<_>>(), ["background_reference"]);
    }

    /// Each kind's timeline: an entry now, then one each of its times, on
    /// the minute; each says what it shows in words.
    #[test]
    fn each_kind_goes_on_by_itself() {
        let (f, place) = demo();
        let now = f.fetched;
        let units = Units::default();
        for (kind, options, step) in [("now", vec![], 3600), ("hours", vec![("span", "3")], 1800), ("hours", vec![("span", "12"), ("level", "cloud")], 7200), ("days", vec![("days", "5")], 3600)] {
            let t = timeline(&ask(kind, &options), &f, &place, &units, now);
            assert!(t.entries.len() >= 6, "{kind}: {} entries", t.entries.len());
            assert!(t.entries.iter().all(|e| e.from % 60 == 0), "{kind}: on the minute");
            assert!(t.entries.windows(2).skip(1).all(|w| w[1].from - w[0].from == step), "{kind}: each {step} s");
            let g = t.at(now).unwrap();
            assert!(!g.value.is_empty() && g.icon.is_some() && !g.tip.is_empty(), "{kind}: {g:?}");
        }
        let hours = timeline(&ask("hours", &[]), &f, &place, &units, now);
        let Some(Body::Slots { slots, .. }) = &hours.entries[0].glance.body else { panic!("slots") };
        assert_eq!(slots.len(), SLOTS);
        assert_eq!(slots[0].label, "Now");
        assert!(slots.iter().all(|s| s.level.is_some_and(|l| (0.0..=1.0).contains(&l))), "chance of rain each: {slots:?}");
        let days = timeline(&ask("days", &[("days", "5")]), &f, &place, &units, now);
        let Some(Body::Spans { spans, min, max }) = &days.entries[0].glance.body else { panic!("spans") };
        assert_eq!(spans.len(), 5);
        assert_eq!(spans[0].label, "Today");
        assert!(spans.iter().all(|s| *min <= s.low && s.low <= s.high && s.high <= *max));
    }

    #[test]
    fn local_clock_forecast_crosses_midnight_at_the_place() {
        crate::test_language::in_language("ja", || {
            let place = Place { timezone: Some("Asia/Kolkata".into()), ..Place::demo() };
            // Saturday at 18:10 UTC is 23:40 there.
            let now = 1_794_614_400 + 18 * 3600 + 600;
            let f = crate::provider::Provider::parse(&crate::demo::Demo, &crate::demo::raw(&place, now), now).unwrap();
            let show = |kind| timeline(&ask(kind, &[("span", "3")]), &f, &place, &Units::default(), now);
            for (h24, midnight, half) in [(false, "午前12時", "午前12:30"), (true, "00", "00:30")] {
                olo_kit::clock::set_twenty_four_hour(h24);
                let Some(Body::Slots { slots, .. }) = &show("hours").entries[0].glance.body else { panic!() };
                assert_eq!((&*slots[1].label, &*slots[2].label), (midnight, half));
            }
            let Some(Body::Spans { spans, .. }) = &show("days").entries[0].glance.body else { panic!() };
            assert_eq!((&*spans[0].label, &*spans[1].label), ("今日", "日"));
        });
    }

    /// The times are the place's own: a half-hour zone's hours start on
    /// its half hours.
    #[test]
    fn boundaries_are_the_places_clock() {
        let india = |t: i64| t + 19_800;
        // 10:10 UTC is 15:40 there; its next hour, 16:00, is 10:30 UTC.
        let t = 10 * 3600 + 600;
        assert_eq!(next_boundary(t, 3600, &india), 10 * 3600 + 1800);
        assert_eq!(next_boundary(t, 1800, &|t| t), 10 * 3600 + 1800);
    }

    #[test]
    fn the_next_hour_said_short() {
        assert_eq!(short_sentence("Rain stopping in about 25 minutes"), "Rain stops in 25 min");
        assert_eq!(short_sentence("Snow starting in about 5 minutes"), "Snow starts in 5 min");
        assert_eq!(short_sentence("No precipitation in the next hour"), "Dry for the next hour");
    }

    /// No place or no forecast: a widget that says so.
    #[test]
    fn nothing_to_show_says_why() {
        let t = message("Add a place in Weather", 125);
        assert_eq!(t.entries[0].from, 120);
        assert_eq!(t.at(125).unwrap().detail, "Add a place in Weather");
    }

    /// A fresh forecast written to the shared cache clears a same-manager
    /// unlock wait and an expired retry deadline, so the widget neither
    /// wakes every minute while fresh nor replays an old wait at expiry.
    #[test]
    fn fresh_forecast_clears_stale_unlock_and_retry_state() {
        use std::{
            io::{BufRead, BufReader, Write},
            os::unix::net::UnixListener,
            sync::mpsc,
            thread,
        };
        const CHILD: &str = "OLO_TEST_WEATHER_GLANCE_FRESH";
        if std::env::var_os(CHILD).is_none() {
            let home = crate::test_dir::new("wg");
            let output = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", thread::current().name().unwrap(), "--nocapture"])
                .env_clear()
                .env(CHILD, "1")
                .env("HOME", home.path())
                .env("TMPDIR", home.path())
                .env("XDG_RUNTIME_DIR", home.path())
                .env("OLO_KEYCHAIN_SOCKET", home.path().join("k"))
                .output()
                .unwrap();
            let report = String::from_utf8_lossy(&output.stdout);
            assert!(output.status.success() && report.contains("test result: ok. 1 passed;"), "{report}{}", String::from_utf8_lossy(&output.stderr));
            return;
        }
        const HANG_GUARD: Duration = Duration::from_secs(75);
        thread::spawn(|| {
            thread::sleep(HANG_GUARD);
            std::process::exit(2);
        });
        let socket = olo_keychain::socket_path();
        let listener = UnixListener::bind(&socket).unwrap();
        let (send, calls) = mpsc::channel();
        thread::spawn(move || {
            for (i, mut stream) in listener.incoming().flatten().enumerate() {
                let mut line = String::new();
                BufReader::new(&stream).read_line(&mut line).unwrap();
                let request: serde_json::Value = serde_json::from_str(&line).unwrap();
                send.send(request["type"].as_str().unwrap_or_default().to_owned()).unwrap();
                let answer = if i == 0 { serde_json::json!({"type":"locked"}) } else { serde_json::json!({"type":"declined"}) };
                writeln!(stream, "{answer}").unwrap();
            }
        });
        let settings = Settings { key: key::Source::Kept, places: vec![Place::demo()], ..Settings::default() };
        olo_kit::store::write(&crate::settings_path(), &serde_json::to_vec(&settings).unwrap()).unwrap();
        let mut state = State::default();
        let mut show = |now| make(&[ask("now", &[])], false, &mut state, now, &mut |_| Ok(PasswordManager::Olo));

        // 1. Stale cache and locked Passwords: widget waits for unlock.
        let stale = crate::tomorrow::parse(&serde_json::json!({"forecast":{"timelines":{}}}), 0).unwrap();
        provider::keep(&stale, &Place::demo());
        let (rows, next) = show(10_000);
        assert_eq!(rows[0].1.at(10_000).unwrap().tip, "Unlock Passwords to update the forecast");
        assert_eq!(next, None);
        assert_eq!(calls.try_iter().collect::<Vec<_>>(), ["background_secrets"]);

        // 2. App writes a fresh forecast while widget was waiting:
        //    once that fresh forecast expires, Passwords must be asked
        //    again rather than replaying the stale locked wait.
        let fresh1 = crate::tomorrow::parse(&serde_json::json!({"forecast":{"timelines":{}}}), 10_100).unwrap();
        provider::keep(&fresh1, &Place::demo());
        let (_, next) = show(10_200);
        assert_eq!(next, Some(Duration::from_secs((10_100 + crate::FRESH - 10_200) as u64)));
        let expired = 10_100 + crate::FRESH;
        let (rows, next) = show(expired);
        assert_eq!(calls.try_iter().collect::<Vec<_>>(), ["background_secrets"], "fresh forecast should have cleared stale unlock wait");
        assert!(rows[0].1.at(expired).unwrap().tip.contains("Open Weather to allow access"), "{:?}", rows[0].1.at(expired));
        assert_eq!(next, Some(Duration::from_secs(900)));

        // 3. Now a refusal retry_at is set (expired + 900). App writes a
        //    new fresh forecast; after retry_at passes while the forecast
        //    is still fresh, the next wake must be FRESH expiry, not 60 s.
        let fresh2 = crate::tomorrow::parse(&serde_json::json!({"forecast":{"timelines":{}}}), expired + 100).unwrap();
        provider::keep(&fresh2, &Place::demo());
        let check_at = expired + 1000;
        let (_, next) = show(check_at);
        let expected = Duration::from_secs((expired + 100 + crate::FRESH - check_at) as u64);
        assert_eq!(next, Some(expected), "expired retry_at must not cause 60 s wakes while forecast is fresh");
    }

    /// `ManagerCache` never treats two missing metadata reads as equal,
    /// detects atomic file replacements even when timestamps match, clears
    /// its cache on query errors, and re-asks when a due fetch requests it.
    #[test]
    fn manager_cache_rechecks_missing_changed_and_due_files() {
        let dir = crate::test_dir::new("weather-manager-cache");
        let path = dir.path().join("app_server.json");
        let mut cache = ManagerCache::new(path.clone());
        let asks = std::cell::Cell::new(0usize);
        let query = |recheck, next: Result<PasswordManager, Error>, cache: &mut ManagerCache| {
            cache.get(recheck, &mut || {
                asks.set(asks.get() + 1);
                next.clone()
            })
        };

        // Missing file: never cached across calls.
        assert_eq!(query(false, Ok(PasswordManager::Olo), &mut cache), Ok(PasswordManager::Olo));
        assert_eq!(query(false, Ok(PasswordManager::OnePassword), &mut cache), Ok(PasswordManager::OnePassword));
        assert_eq!(asks.get(), 2);

        // Present unchanged file: cached when recheck is false.
        std::fs::write(&path, b"{}").unwrap();
        assert_eq!(query(false, Ok(PasswordManager::Olo), &mut cache), Ok(PasswordManager::Olo));
        assert_eq!(asks.get(), 3);
        assert_eq!(query(false, Ok(PasswordManager::OnePassword), &mut cache), Ok(PasswordManager::Olo));
        assert_eq!(asks.get(), 3);

        // Due reference fetch forces recheck even when the file did not change.
        assert_eq!(query(true, Ok(PasswordManager::OnePassword), &mut cache), Ok(PasswordManager::OnePassword));
        assert_eq!(asks.get(), 4);

        // Atomic replace creates a new inode even within the same clock tick.
        let tmp = dir.path().join("app_server.tmp");
        std::fs::write(&tmp, b"{}").unwrap();
        std::fs::rename(&tmp, &path).unwrap();
        assert_eq!(query(false, Ok(PasswordManager::Olo), &mut cache), Ok(PasswordManager::Olo));
        assert_eq!(asks.get(), 5);

        // A failed query clears the cached manager so the next call retries.
        assert_eq!(query(true, Err(Error::Settings), &mut cache), Err(Error::Settings));
        assert_eq!(asks.get(), 6);
        assert_eq!(query(false, Ok(PasswordManager::OnePassword), &mut cache), Ok(PasswordManager::OnePassword));
        assert_eq!(asks.get(), 7);
    }
}
