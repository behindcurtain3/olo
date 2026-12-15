//! The battery and mains power, from sysfs (`/sys/class/power_supply`).
//! Cheap reads, but still file system work: call off the UI thread.
//! [`watch`] reads it again only when UPower says it changed.

use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum State {
    Charging,
    Discharging,
    Full,
    /// Plugged in but holding (at a charge limit, or too warm).
    NotCharging,
    Unknown,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Battery {
    pub percent: u32,
    pub state: State,
    /// What the hardware estimates, when it does.
    pub time_to_empty: Option<Duration>,
    pub time_to_full: Option<Duration>,
    pub cycle_count: Option<u32>,
    /// Full capacity now as a share of what it was new (0–100).
    pub health: Option<u32>,
    /// Charging stops here (macOS's charge limit), when supported.
    pub charge_limit: Option<u32>,
    /// Watts flowing in or out, when reported.
    pub power_watts: Option<f32>,
}

impl Battery {
    pub fn charging(&self) -> bool {
        matches!(self.state, State::Charging | State::Full)
    }

    /// On power from the wall: charging, full, or held at a charge limit
    /// ("Not charging": a ThinkPad stopped at 80 %).
    pub fn plugged_in(&self) -> bool {
        matches!(self.state, State::Charging | State::Full | State::NotCharging)
    }
}

fn read(path: &Path) -> Option<String> {
    std::fs::read_to_string(path).ok().map(|s| s.trim().to_owned()).filter(|s| !s.is_empty())
}

fn num(dir: &Path, name: &str) -> Option<u64> {
    read(&dir.join(name))?.parse().ok()
}

/// Where the kernel lists the power supplies.
const CLASS: &str = "/sys/class/power_supply";

fn supplies() -> Vec<PathBuf> {
    supplies_in(Path::new(CLASS))
}

/// The supplies listed in `class`, in name order (BAT0 before BAT1).
fn supplies_in(class: &Path) -> Vec<PathBuf> {
    let mut found: Vec<PathBuf> = std::fs::read_dir(class).map(|d| d.flatten().map(|e| e.path()).collect()).unwrap_or_default();
    found.sort();
    found
}

/// Whether the supply in `dir` is one of the computer's own batteries
/// (not a mouse's or a USB device's) and is in place.
fn system_battery(dir: &Path) -> bool {
    read(&dir.join("type")).as_deref() == Some("Battery") && read(&dir.join("scope")).is_none_or(|s| s == "System") && num(dir, "present").is_none_or(|n| n == 1)
}

/// The system battery, if there is one. A computer with two batteries
/// (a ThinkPad T460s has one inside and one removable) gets them shown as
/// one, the way UPower's display device shows them.
pub fn battery() -> Option<Battery> {
    battery_in(Path::new(CLASS))
}

fn battery_in(class: &Path) -> Option<Battery> {
    let supplies = supplies_in(class);
    let dirs: Vec<PathBuf> = supplies.iter().filter(|d| system_battery(d)).cloned().collect();
    let mut battery = match dirs.as_slice() {
        [] => None,
        [one] => from_dir(one),
        all => combined(all),
    }?;
    // A battery that says it is full or held ("Not charging") while every
    // adapter is out is waiting its turn, and the computer is on battery.
    // A T460s's BAT1 says "Not charging" while the firmware drains BAT0
    // (2026-12-14), and Deskbar showed the bolt for it.
    if matches!(battery.state, State::Full | State::NotCharging) && mains_online(&supplies) == Some(false) {
        battery.state = State::Discharging;
    }
    Some(battery)
}

/// Whether an adapter is in, where the computer lists any (`Mains`).
fn mains_online(supplies: &[PathBuf]) -> Option<bool> {
    let mains: Vec<&PathBuf> = supplies.iter().filter(|p| read(&p.join("type")).as_deref() == Some("Mains")).collect();
    (!mains.is_empty()).then(|| mains.iter().any(|p| num(p, "online") == Some(1)))
}

/// What a battery holds now, when full, and when new, in one unit.
struct Store {
    now: u64,
    full: u64,
    design: Option<u64>,
}

/// The battery's store as its driver reports it, in `unit` ("energy":
/// µWh, "charge": µAh).
fn store(dir: &Path, unit: &str) -> Option<Store> {
    Some(Store { now: num(dir, &format!("{unit}_now"))?, full: num(dir, &format!("{unit}_full")).filter(|&f| f > 0)?, design: num(dir, &format!("{unit}_full_design")).filter(|&d| d > 0) })
}

/// The battery's store in µWh: its driver's energy, or else its charge
/// times its design voltage, as UPower converts it.
fn energy(dir: &Path) -> Option<Store> {
    if let Some(energy) = store(dir, "energy") {
        return Some(energy);
    }
    let charge = store(dir, "charge")?;
    let volts = ["voltage_min_design", "voltage_max_design", "voltage_now"].iter().find_map(|v| num(dir, v).filter(|&v| v > 0))?;
    // (µAh times µV is a millionth of a µWh.)
    let wh = |ah: u64| ah.saturating_mul(volts) / 1_000_000;
    Some(Store { now: wh(charge.now), full: wh(charge.full), design: charge.design.map(wh) })
}

/// Several batteries as one. The firmware drains them one at a time.
/// On a ThinkPad T460s (2026-12-14), BAT0 was at 48 % and draining while
/// BAT1 waited at 100 %. The two held 68 %, and neither battery alone
/// said so.
fn combined(dirs: &[PathBuf]) -> Option<Battery> {
    // (A battery that tells neither its percentage nor what it holds
    // can't be added in.)
    let packs: Vec<(&PathBuf, Battery)> = dirs.iter().filter_map(|d| Some((d, from_dir(d)?))).collect();
    let each: Vec<&Battery> = packs.iter().map(|(_, b)| b).collect();
    if each.is_empty() {
        return None;
    }
    // Each battery weighed by what it holds, in µWh.
    let stores = packs.iter().map(|(d, _)| energy(d)).collect::<Option<Vec<Store>>>();
    let (percent, health) = match &stores {
        Some(s) => {
            let now: u64 = s.iter().map(|s| s.now).sum();
            let full: u64 = s.iter().map(|s| s.full).sum::<u64>().max(1);
            let health = s.iter().map(|s| s.design).sum::<Option<u64>>().filter(|&d| d > 0).map(|design| ((full * 100 + design / 2) / design).min(100) as u32);
            (((now * 100 + full / 2) / full) as u32, health)
        }
        // A battery whose energy isn't known (charge with no voltage) can't
        // be weighed against the others. The lowest reading keeps Battery
        // Saver from coming late: the mean of an empty 90 Wh battery and a
        // full 10 Wh one is 50 %, where the two hold 10 %. Adding up charge
        // is no better where the voltages differ: an empty 4 Ah battery at
        // 15 V and a full 1 Ah one at 10 V are 20 % of the charge and 14 %
        // of the energy.
        None => (each.iter().map(|b| b.percent).min().unwrap_or(0), None),
    };
    let any = |state: State| each.iter().any(|b| b.state == state);
    // One battery charging or draining is what the computer is doing; the
    // others wait their turn, full or held.
    let state = if any(State::Charging) {
        State::Charging
    } else if any(State::Discharging) {
        State::Discharging
    } else if any(State::NotCharging) {
        State::NotCharging
    } else if any(State::Full) {
        State::Full
    } else {
        State::Unknown
    };
    let limits: Vec<Option<u32>> = each.iter().map(|b| b.charge_limit).collect();
    let watts: f32 = each.iter().filter_map(|b| b.power_watts).sum();
    Some(Battery {
        percent: percent.min(100),
        state,
        // (Each driver's estimate is for its own battery alone.)
        time_to_empty: None,
        time_to_full: None,
        cycle_count: each.iter().filter_map(|b| b.cycle_count).max(),
        health,
        charge_limit: limits.iter().all(|l| *l == limits[0]).then_some(limits[0]).flatten(),
        power_watts: (watts > 0.0).then_some(watts),
    })
}

fn from_dir(dir: &Path) -> Option<Battery> {
    // (Some drivers give what the battery holds and no percentage.)
    let percent = match num(dir, "capacity") {
        Some(percent) => percent as u32,
        None => {
            let s = store(dir, "energy").or_else(|| store(dir, "charge"))?;
            ((s.now * 100 + s.full / 2) / s.full) as u32
        }
    };
    let state = match read(&dir.join("status")).as_deref() {
        Some("Charging") => State::Charging,
        Some("Discharging") => State::Discharging,
        Some("Full") => State::Full,
        Some("Not charging") => State::NotCharging,
        _ => State::Unknown,
    };
    let secs = |name| num(dir, name).filter(|&s| s > 0).map(Duration::from_secs);
    let health = match (num(dir, "energy_full"), num(dir, "energy_full_design")) {
        (Some(f), Some(d)) if d > 0 => Some(((f * 100 + d / 2) / d).min(100) as u32),
        _ => match (num(dir, "charge_full"), num(dir, "charge_full_design")) {
            (Some(f), Some(d)) if d > 0 => Some(((f * 100 + d / 2) / d).min(100) as u32),
            _ => None,
        },
    };
    Some(Battery {
        percent: percent.min(100),
        state,
        time_to_empty: secs("time_to_empty_now"),
        time_to_full: secs("time_to_full_now"),
        cycle_count: num(dir, "cycle_count").map(|n| n as u32),
        health,
        charge_limit: num(dir, "charge_control_end_threshold").map(|n| n as u32),
        power_watts: num(dir, "power_now").filter(|&p| p > 0).map(|p| p as f32 / 1e6),
    })
}

const UPOWER: &str = "org.freedesktop.UPower";
/// UPower's battery as a whole (what a desktop shows).
const DISPLAY_DEVICE: &str = "/org/freedesktop/UPower/devices/DisplayDevice";

/// Calls `changed` with the battery ([`battery`]) now and whenever it
/// changes, on threads of its own: read again when UPower's display
/// device says something changed (UPower follows the kernel's events
/// and polls what doesn't send them, so nothing here wakes in between).
/// With no UPower, once a minute. Quick runs of changes come together.
pub fn watch(changed: impl Fn(Option<Battery>) + Send + 'static) {
    watch_supply(move |battery, _| changed(battery));
}

pub fn watch_supply(changed: impl Fn(Option<Battery>, bool) + Send + 'static) {
    let (tx, rx) = std::sync::mpsc::channel::<()>();
    let signals = crate::bus::system().ok().and_then(|c| {
        let rule = zbus::MatchRule::builder()
            .msg_type(zbus::message::Type::Signal)
            .sender(UPOWER)
            .ok()?
            .path_namespace("/org/freedesktop/UPower")
            .ok()?
            .interface("org.freedesktop.DBus.Properties")
            .ok()?
            .member("PropertiesChanged")
            .ok()?
            .build();
        zbus::blocking::MessageIterator::for_match_rule(rule, c, Some(64)).ok()
    });
    // Is UPower there to say?
    let upower =
        crate::bus::system().is_ok_and(|c| crate::bus::call::<_, bool>(c, "org.freedesktop.DBus", "/org/freedesktop/DBus", "org.freedesktop.DBus", "NameHasOwner", &(UPOWER,)).unwrap_or(false));
    match signals {
        Some(signals) if upower => {
            let _ = std::thread::Builder::new().name("battery-signals".into()).spawn(move || {
                for msg in signals.flatten() {
                    let header = msg.header();
                    let path = header.path().map(|p| p.as_str()).unwrap_or_default();
                    if path != DISPLAY_DEVICE && path != "/org/freedesktop/UPower" && !path.starts_with("/org/freedesktop/UPower/devices/line_power") {
                        continue;
                    }
                    if tx.send(()).is_err() {
                        return;
                    }
                }
            });
        }
        _ => {
            let _ = std::thread::Builder::new().name("battery-poll".into()).spawn(move || {
                while tx.send(()).is_ok() {
                    std::thread::sleep(Duration::from_secs(60));
                }
            });
        }
    }
    let _ = std::thread::Builder::new().name("battery".into()).spawn(move || {
        let mut last = (battery(), !on_ac());
        changed(last.0.clone(), last.1);
        while rx.recv().is_ok() {
            // (UPower sends a few properties apart.)
            std::thread::sleep(Duration::from_millis(50));
            while rx.try_recv().is_ok() {}
            let now = (battery(), !on_ac());
            if now != last {
                changed(now.0.clone(), now.1);
                last = now;
            }
        }
    });
}

/// The power supply as the follower acts on it: a change counts once it
/// has held for `SETTLE` (a plug put in twice, a cable moved to another
/// port), and a supply that keeps changing (`UNSTEADY` times within
/// `WINDOW`) is taken as the battery, the careful plan, set once, until it
/// has been steady for `WINDOW`. A ThinkPad P1's controller reported its
/// adapter coming and going 23 times a second for two hours, charger in
/// or out (2026-11-17): every change UPower told of had the whole plan
/// set again, 610 times in the first hour, each waking NVIDIA's GPU and
/// calling the firmware for its profile.
pub struct Supply {
    /// What the plan in force was set for.
    battery: bool,
    /// The last reading.
    seen: bool,
    /// When the reading changed, lately.
    changes: std::collections::VecDeque<Instant>,
    pub unsteady: bool,
}

impl Supply {
    pub const SETTLE: Duration = Duration::from_secs(2);
    pub const WINDOW: Duration = Duration::from_secs(30);
    pub const UNSTEADY: usize = 4;

    pub fn new(battery: bool) -> Self {
        Supply { battery, seen: battery, changes: Default::default(), unsteady: false }
    }

    /// A reading of the supply.
    pub fn observe(&mut self, battery: bool, now: Instant) {
        if battery != self.seen {
            self.seen = battery;
            self.changes.push_back(now);
        }
        while self.changes.len() > Self::UNSTEADY {
            self.changes.pop_front();
        }
        if self.changes.len() == Self::UNSTEADY && self.changes.front().is_some_and(|t| now.duration_since(*t) <= Self::WINDOW) {
            self.unsteady = true;
        }
    }

    /// The supply to plan for at `now`.
    pub fn battery(&mut self, now: Instant) -> bool {
        let since = self.changes.back().map(|t| now.saturating_duration_since(*t));
        if self.unsteady {
            if since.is_some_and(|d| d < Self::WINDOW) {
                self.battery = true;
                return true;
            }
            self.unsteady = false;
            self.changes.clear();
        }
        if self.seen != self.battery && since.is_none_or(|d| d >= Self::SETTLE) {
            self.battery = self.seen;
        }
        self.battery
    }

    /// When to ask again without a reading: a change settling, or an
    /// unsteady supply come to rest.
    pub fn deadline(&self) -> Option<Instant> {
        let last = *self.changes.back()?;
        if self.unsteady {
            Some(last + Self::WINDOW)
        } else if self.seen != self.battery {
            Some(last + Self::SETTLE)
        } else {
            None
        }
    }
}

/// Plugged into mains power (true on machines without a battery).
pub fn on_ac() -> bool {
    mains_online(&supplies()).unwrap_or_else(|| battery().is_none_or(|b| b.state != State::Discharging))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_a_fake_battery() {
        let scratch = crate::test_dir::new("battery-");
        let dir = scratch.path();
        for (k, v) in [
            ("capacity", "57"),
            ("status", "Discharging"),
            ("time_to_empty_now", "5400"),
            ("energy_full", "79036200"),
            ("energy_full_design", "99111600"),
            ("cycle_count", "465"),
            ("power_now", "12500000"),
        ] {
            std::fs::write(dir.join(k), v).unwrap();
        }
        let b = from_dir(dir).unwrap();
        assert_eq!(b.percent, 57);
        assert_eq!(b.state, State::Discharging);
        assert_eq!(b.time_to_empty, Some(Duration::from_secs(5400)));
        assert_eq!(b.time_to_full, None);
        assert_eq!(b.health, Some(80));
        assert_eq!(b.cycle_count, Some(465));
        assert_eq!(b.power_watts, Some(12.5));
    }

    /// Writes `files` into a stand-in for `/sys/class/power_supply/NAME`.
    fn supply(class: &Path, name: &str, files: &[(&str, &str)]) {
        let dir = class.join(name);
        std::fs::create_dir_all(&dir).unwrap();
        for (k, v) in files {
            std::fs::write(dir.join(k), format!("{v}\n")).unwrap();
        }
    }

    const T460S: [(&str, &str); 4] = [("type", "Battery"), ("present", "1"), ("cycle_count", "0"), ("charge_control_end_threshold", "100")];
    const T460S_BAT0: [(&str, &str); 2] = [("energy_full", "23850000"), ("energy_full_design", "24750000")];
    const T460S_BAT1: [(&str, &str); 2] = [("energy_full", "14880000"), ("energy_full_design", "25080000")];

    /// A ThinkPad T460s on battery, as its sysfs read: the firmware
    /// drains BAT0 while BAT1 waits, "Full" on 2026-12-13 and "Not
    /// charging" on 2026-12-14. The two are one battery to the person,
    /// draining, at what they hold together.
    #[test]
    fn two_batteries_read_as_one() {
        let scratch = crate::test_dir::new("batteries-");
        let class = scratch.path();
        supply(class, "AC", &[("type", "Mains"), ("online", "0")]);
        let bat0 = [("status", "Discharging"), ("capacity", "94"), ("energy_now", "22300000"), ("power_now", "9765000")];
        let bat1 = [("status", "Full"), ("capacity", "100"), ("energy_now", "14880000"), ("power_now", "0")];
        supply(class, "BAT0", &[&T460S[..], &T460S_BAT0[..], &bat0[..]].concat());
        supply(class, "BAT1", &[&T460S[..], &T460S_BAT1[..], &bat1[..]].concat());

        let b = battery_in(class).unwrap();
        assert_eq!(b.percent, 96, "both batteries' energy");
        assert_eq!(b.state, State::Discharging, "one draining is the computer on battery");
        assert_eq!(b.health, Some(78), "both batteries' capacity against new");
        assert_eq!(b.power_watts, Some(9.765));
        assert_eq!(b.charge_limit, Some(100));

        // A day later, BAT0 at 48 % and BAT1 held: 26.31 of 38.73 Wh.
        supply(class, "BAT0", &[("status", "Discharging"), ("capacity", "48"), ("energy_now", "11440000"), ("power_now", "5683000")]);
        supply(class, "BAT1", &[("status", "Not charging"), ("capacity", "100"), ("energy_now", "14870000")]);
        let b = battery_in(class).unwrap();
        assert_eq!(b.percent, 68, "both batteries' energy");
        assert_eq!(b.state, State::Discharging, "a held battery doesn't outweigh one draining");
        assert!(!b.plugged_in(), "no bolt on battery");
    }

    /// A battery that says "Not charging" while the adapter is out is
    /// waiting its turn, and the computer is on battery. BAT1 of a T460s,
    /// read on 2026-12-14, said so while BAT0 drained, and Deskbar showed
    /// the bolt for it. With the adapter in, the same battery is held at
    /// its limit.
    #[test]
    fn a_held_battery_with_the_adapter_out_is_on_battery() {
        let scratch = crate::test_dir::new("batteries-");
        let class = scratch.path();
        supply(class, "AC", &[("type", "Mains"), ("online", "0")]);
        let held = [("status", "Not charging"), ("capacity", "100"), ("energy_now", "14870000")];
        supply(class, "BAT1", &[&T460S[..], &T460S_BAT1[..], &held[..]].concat());

        let b = battery_in(class).unwrap();
        assert_eq!(b.state, State::Discharging);
        assert!(!b.plugged_in(), "no bolt with the adapter out");

        supply(class, "AC", &[("online", "1")]);
        let b = battery_in(class).unwrap();
        assert_eq!(b.state, State::NotCharging, "held at its limit on the wall");
        assert!(b.plugged_in());
    }

    /// Batteries whose drivers count differently are weighed by what each
    /// holds. Here an empty 90 Wh battery that reports energy, and a full
    /// 1 Ah one at 10 V that reports charge, hold 10 % together. Before,
    /// the two read as 50 %, and Battery Saver came late. Two that report
    /// charge, one with no voltage, read the lower one too: their charge
    /// added up said 20 % where they held 14 %, above Battery Saver's 15 %.
    #[test]
    fn batteries_are_weighed_by_what_they_hold() {
        let scratch = crate::test_dir::new("batteries-");
        let class = scratch.path();
        supply(class, "AC", &[("type", "Mains"), ("online", "0")]);
        let big = [("type", "Battery"), ("status", "Discharging"), ("capacity", "0"), ("energy_now", "0"), ("energy_full", "90000000"), ("energy_full_design", "100000000")];
        let small = [("type", "Battery"), ("status", "Full"), ("capacity", "100"), ("charge_now", "1000000"), ("charge_full", "1000000"), ("charge_full_design", "1100000")];
        supply(class, "BAT0", &big);
        supply(class, "BAT1", &small);
        assert_eq!(battery_in(class).unwrap().percent, 0, "a battery whose size isn't known: the lower reading");

        supply(class, "BAT1", &[("voltage_min_design", "10000000")]);
        let b = battery_in(class).unwrap();
        assert_eq!(b.percent, 10, "charge in µWh at the design voltage");
        assert_eq!(b.health, Some(90), "100 of 111 Wh against new");

        // (A battery with no percentage of its own is still added in.)
        std::fs::remove_file(class.join("BAT1/capacity")).unwrap();
        assert_eq!(battery_in(class).unwrap().percent, 10);

        // An empty 4 Ah battery at 15 V beside the full 1 Ah one, its
        // voltage not given.
        let scratch = crate::test_dir::new("batteries-");
        let class = scratch.path();
        supply(class, "AC", &[("type", "Mains"), ("online", "0")]);
        supply(class, "BAT0", &[("type", "Battery"), ("status", "Discharging"), ("capacity", "0"), ("charge_now", "0"), ("charge_full", "4000000"), ("voltage_min_design", "15000000")]);
        supply(class, "BAT1", &small);
        assert_eq!(battery_in(class).unwrap().percent, 0, "charge at different voltages: the lower reading");
        supply(class, "BAT1", &[("voltage_min_design", "10000000")]);
        assert_eq!(battery_in(class).unwrap().percent, 14, "10 of 70 Wh");
    }
}

/// Charging limited to spare the batteries (UPower's charge threshold: it
/// stops at `end` % and starts again below `start` %), where they support
/// it (a ThinkPad's do).
#[derive(Debug, Clone, PartialEq)]
pub struct ChargeLimit {
    /// On for every battery.
    pub enabled: bool,
    /// On for some batteries and off for others: a change that reached
    /// one battery and not the other, or one an older build made.
    pub mixed: bool,
    /// At least two batteries report conflicting thresholds.
    pub different: bool,
    /// Each percentage is known only if every battery reports the same value.
    pub start: Option<u32>,
    pub end: Option<u32>,
}

const DEVICE: &str = "org.freedesktop.UPower.Device";

/// Each battery UPower can limit, by its object (a ThinkPad T460s has
/// two), and whether its limit is on. An error where UPower or any of its
/// devices can't be read, as the set isn't known whole then.
fn limits(conn: &zbus::blocking::Connection) -> crate::Result<BTreeMap<String, bool>> {
    let devices: Vec<zvariant::OwnedObjectPath> = crate::bus::call(conn, UPOWER, "/org/freedesktop/UPower", UPOWER, "EnumerateDevices", &())?;
    let mut found = BTreeMap::new();
    for p in devices {
        let path = p.as_str();
        let property = |name| crate::bus::property::<bool>(conn, UPOWER, path, DEVICE, name);
        // (2: a battery; and the computer's own, not a mouse's.)
        let kind: u32 = crate::bus::property(conn, UPOWER, path, DEVICE, "Type")?;
        if kind != 2 || !property("PowerSupply")? || !property("ChargeThresholdSupported")? {
            continue;
        }
        found.insert(path.to_owned(), property("ChargeThresholdEnabled")?);
    }
    Ok(found)
}

/// The system batteries UPower can limit, if there are any and each can
/// be read.
pub fn charge_limit() -> Option<ChargeLimit> {
    charge_limit_on(crate::bus::system().ok()?)
}

fn charge_limit_on(conn: &zbus::blocking::Connection) -> Option<ChargeLimit> {
    let batteries = limits(conn).ok()?;
    if batteries.is_empty() {
        return None;
    }
    // A missing percentage (including a zero start on end-only hardware)
    // tells us nothing about whether two batteries disagree.
    let mut different = false;
    let mut threshold = |name: &str| {
        let mut known = None;
        let mut complete = true;
        for path in batteries.keys() {
            match crate::bus::property::<u32>(conn, UPOWER, path, DEVICE, name) {
                Ok(value @ 1..=100) => {
                    if known.replace(value).is_some_and(|previous| previous != value) {
                        different = true;
                        return None;
                    }
                }
                _ => complete = false,
            }
        }
        if complete { known } else { None }
    };
    let enabled = batteries.values().all(|on| *on);
    Some(ChargeLimit { enabled, mixed: !enabled && batteries.values().any(|on| *on), start: threshold("ChargeStartThreshold"), end: threshold("ChargeEndThreshold"), different })
}

/// Why a change to the charge limit didn't go through.
#[derive(Debug)]
pub enum LimitError {
    /// UPower no longer lists any battery with a charge limit.
    Unavailable,
    /// Every battery is as it was, read back after. A battery refused
    /// (UPower's words) and those changed before it were put back, or the
    /// batteries couldn't all be read first and nothing was written.
    Unchanged(crate::Error),
    /// The batteries may now disagree: a battery refused and one changed
    /// before it couldn't be put back, every battery took the change and
    /// one didn't keep it (None), or they couldn't be read back.
    Partial(Option<crate::Error>),
}

/// Turn the charge limit on or off for every battery UPower can limit
/// (polkit allows it to the person at the computer). Every battery is
/// read first, and nothing is written unless each can be. Where one
/// refuses, those already changed are put back, so the batteries still
/// agree. Each battery is read again after, and an error says whether
/// they are as they were.
pub fn set_charge_limit(on: bool) -> Result<(), LimitError> {
    set_charge_limit_on(crate::bus::system().map_err(LimitError::Unchanged)?, on)
}

fn set_charge_limit_on(conn: &zbus::blocking::Connection, on: bool) -> Result<(), LimitError> {
    let before = limits(conn).map_err(LimitError::Unchanged)?;
    if before.is_empty() {
        return Err(LimitError::Unavailable);
    }
    let enable = |path: &str, on: bool| crate::bus::call::<_, ()>(conn, UPOWER, path, DEVICE, "EnableChargeThreshold", &(on,));
    let mut changed: Vec<&str> = Vec::new();
    let mut refused = None;
    for (path, _) in before.iter().filter(|(_, was)| **was != on) {
        match enable(path, on) {
            Ok(()) => changed.push(path),
            Err(e) => {
                refused = Some(e);
                break;
            }
        }
    }
    if refused.is_some() {
        for done in changed.iter().rev() {
            if let Err(e) = enable(done, !on) {
                tracing::warn!(battery = done, ?e, "the charge limit couldn't be put back");
            }
        }
    }
    // UPower can list the same batteries in another order on readback.
    let mut wanted = before;
    if refused.is_none() {
        wanted.values_mut().for_each(|value| *value = on);
    }
    let after = limits(conn);
    let as_wanted = after.as_ref().is_ok_and(|after| *after == wanted);
    match (refused, after) {
        (None, _) if as_wanted => Ok(()),
        (Some(refused), _) if as_wanted => Err(LimitError::Unchanged(refused)),
        (Some(refused), _) => Err(LimitError::Partial(Some(refused))),
        (None, Err(unread)) => Err(LimitError::Partial(Some(unread))),
        (None, Ok(_)) => Err(LimitError::Partial(None)),
    }
}

#[cfg(test)]
mod limit_tests {
    use std::{
        sync::{
            Arc,
            atomic::{AtomicBool, Ordering},
            mpsc,
        },
        time::Duration,
    };

    const HANG_GUARD: Duration = Duration::from_secs(75);
    const BATTERIES: [&str; 2] = ["/org/freedesktop/UPower/devices/battery_BAT0", "/org/freedesktop/UPower/devices/battery_BAT1"];

    /// This computer's (`cargo test -- --ignored`).
    #[test]
    #[ignore]
    fn live_charge_limit() {
        eprintln!("{:?}", super::charge_limit());
    }

    /// UPower 1.91 as it lists a ThinkPad T460s's two batteries.
    enum Listing {
        Fixed,
        ReverseAfterFirst,
        Single,
        Empty,
    }

    struct FakeUpower {
        listing: Listing,
        seen: AtomicBool,
    }

    #[zbus::interface(name = "org.freedesktop.UPower")]
    impl FakeUpower {
        fn enumerate_devices(&self) -> Vec<zvariant::OwnedObjectPath> {
            let mut paths = BATTERIES;
            match self.listing {
                Listing::Empty => return Vec::new(),
                Listing::Single => return vec![zvariant::OwnedObjectPath::try_from(paths[0]).unwrap()],
                Listing::ReverseAfterFirst if self.seen.swap(true, Ordering::SeqCst) => paths.reverse(),
                _ => {}
            }
            paths.into_iter().map(|p| zvariant::OwnedObjectPath::try_from(p).unwrap()).collect()
        }
    }

    /// One of its batteries, whose limit UPower's hwdb sets to 75 and 80 %.
    /// Told to, it refuses every change, as UPower does when polkit says
    /// no; takes one change and refuses those after; or can't be read.
    #[derive(Clone, Default)]
    struct FakeBattery {
        limited: Arc<AtomicBool>,
        refuses: Arc<AtomicBool>,
        refuses_after_one: Arc<AtomicBool>,
        unreadable: Arc<AtomicBool>,
        lower_thresholds: Arc<AtomicBool>,
        end_only: Arc<AtomicBool>,
    }

    impl FakeBattery {
        fn limited(&self) -> bool {
            self.limited.load(Ordering::SeqCst)
        }
    }

    #[zbus::interface(name = "org.freedesktop.UPower.Device")]
    impl FakeBattery {
        #[zbus(property, name = "Type")]
        fn kind(&self) -> u32 {
            2
        }
        #[zbus(property)]
        fn power_supply(&self) -> bool {
            true
        }
        #[zbus(property)]
        fn charge_threshold_supported(&self) -> bool {
            true
        }
        #[zbus(property)]
        fn charge_threshold_enabled(&self) -> zbus::fdo::Result<bool> {
            if self.unreadable.load(Ordering::SeqCst) {
                return Err(zbus::fdo::Error::Failed("The battery didn't answer".into()));
            }
            Ok(self.limited())
        }
        #[zbus(property)]
        fn charge_start_threshold(&self) -> u32 {
            if self.end_only.load(Ordering::SeqCst) {
                return 0;
            }
            if self.lower_thresholds.load(Ordering::SeqCst) { 55 } else { 75 }
        }
        #[zbus(property)]
        fn charge_end_threshold(&self) -> u32 {
            if self.lower_thresholds.load(Ordering::SeqCst) { 60 } else { 80 }
        }
        fn enable_charge_threshold(&self, on: bool) -> zbus::fdo::Result<()> {
            if self.refuses.load(Ordering::SeqCst) {
                return Err(zbus::fdo::Error::AccessDenied("Not authorized".into()));
            }
            self.limited.store(on, Ordering::SeqCst);
            if self.refuses_after_one.load(Ordering::SeqCst) {
                self.refuses.store(true, Ordering::SeqCst);
            }
            Ok(())
        }
    }

    /// `body` with a client on a bus of the test's own, where the fake
    /// UPower serves the two batteries. One hang guard covers all of it:
    /// the bus starting, the calls and the bus stopping.
    fn on_a_private_bus(listing: Listing, body: impl FnOnce(&zbus::blocking::Connection, &[FakeBattery; 2]) + Send + 'static) {
        let (done, finished) = mpsc::channel();
        let test = std::thread::spawn(move || {
            let dir = crate::test_dir::with_limit("upower-", 103);
            let address = format!("unix:path={}", dir.path().join("bus").display());
            std::thread::scope(|scope| {
                let (stop, stopped) = async_channel::bounded::<()>(1);
                let (listening, ready) = mpsc::channel();
                let socket = &address;
                scope.spawn(move || {
                    async_io::block_on(async {
                        let mut bus = olo_bus::bus::Bus::for_address(Some(socket)).await.unwrap();
                        listening.send(()).unwrap();
                        futures_lite::future::or(bus.run(), async {
                            let _ = stopped.recv().await;
                            Ok(())
                        })
                        .await
                        .unwrap();
                        bus.cleanup().await.unwrap();
                    });
                });
                ready.recv().expect("private bus startup");
                let batteries: [FakeBattery; 2] = Default::default();
                let _upower = zbus::blocking::connection::Builder::address(address.as_str())
                    .unwrap()
                    .name(super::UPOWER)
                    .unwrap()
                    .serve_at("/org/freedesktop/UPower", FakeUpower { listing, seen: AtomicBool::new(false) })
                    .unwrap()
                    .serve_at(BATTERIES[0], batteries[0].clone())
                    .unwrap()
                    .serve_at(BATTERIES[1], batteries[1].clone())
                    .unwrap()
                    .build()
                    .unwrap();
                let client = zbus::blocking::connection::Builder::address(address.as_str()).unwrap().build().unwrap();
                body(&client, &batteries);
                // (The bus stops as `stop` goes, a failed assertion's
                // unwinding too.)
                drop(stop);
            });
            let _ = done.send(());
        });
        match finished.recv_timeout(HANG_GUARD) {
            Ok(()) => test.join().unwrap(),
            Err(mpsc::RecvTimeoutError::Disconnected) => std::panic::resume_unwind(test.join().unwrap_err()),
            Err(mpsc::RecvTimeoutError::Timeout) => panic!("hit the hang guard ({HANG_GUARD:?}) on the private bus"),
        }
    }

    /// Turning the limit on reaches both batteries. Before, only the first
    /// one UPower listed was limited.
    #[test]
    fn the_limit_covers_every_battery() {
        on_a_private_bus(Listing::Fixed, |client, batteries| {
            let limit = super::charge_limit_on(client).expect("the batteries' limit");
            assert_eq!((limit.enabled, limit.mixed, limit.start, limit.end), (false, false, Some(75), Some(80)));
            super::set_charge_limit_on(client, true).unwrap();
            assert!(batteries.iter().all(FakeBattery::limited), "every battery limited");
            assert!(super::charge_limit_on(client).unwrap().enabled);

            // One battery left limited by an older build reads as mixed,
            // and turning the limit on again reaches the other one.
            batteries[1].limited.store(false, Ordering::SeqCst);
            let limit = super::charge_limit_on(client).unwrap();
            assert_eq!((limit.enabled, limit.mixed), (false, true));
            super::set_charge_limit_on(client, true).unwrap();
            assert!(batteries.iter().all(FakeBattery::limited), "every battery limited");
        });
    }

    fn refusal(e: &zbus::Error) -> bool {
        matches!(e, zbus::Error::MethodError(_, Some(why), _) if why == "Not authorized")
    }

    /// The second battery refusing, the limit turned on or off, puts the
    /// first back as it was, and the refusal is returned as a change that
    /// changed nothing. Before, the first battery stayed changed and
    /// Preferences showed no error.
    #[test]
    fn a_battery_that_refuses_leaves_both_as_they_were() {
        on_a_private_bus(Listing::Fixed, |client, batteries| {
            batteries[1].refuses.store(true, Ordering::SeqCst);
            for on in [true, false] {
                for b in batteries {
                    b.limited.store(!on, Ordering::SeqCst);
                }
                let refused = super::set_charge_limit_on(client, on).expect_err("the second battery refused");
                assert!(matches!(&refused, super::LimitError::Unchanged(e) if refusal(e)), "{refused:?}");
                assert_eq!(batteries.each_ref().map(FakeBattery::limited), [!on; 2], "turning the limit {} left a battery changed", if on { "on" } else { "off" });
                let after = super::charge_limit_on(client).unwrap();
                assert_eq!((after.enabled, after.mixed), (!on, false));
            }
        });
    }

    #[test]
    fn reversed_readback_confirms_the_change_by_battery() {
        on_a_private_bus(Listing::ReverseAfterFirst, |client, batteries| {
            super::set_charge_limit_on(client, true).unwrap();
            assert!(batteries.iter().all(FakeBattery::limited));
        });
    }

    #[test]
    fn reversed_readback_confirms_rollback_after_a_refusal() {
        on_a_private_bus(Listing::ReverseAfterFirst, |client, batteries| {
            batteries[1].refuses.store(true, Ordering::SeqCst);
            let error = super::set_charge_limit_on(client, true).unwrap_err();
            assert!(matches!(&error, super::LimitError::Unchanged(e) if refusal(e)), "{error:?}");
            assert_eq!(batteries.each_ref().map(FakeBattery::limited), [false, false]);
        });
    }

    #[test]
    fn a_limit_cannot_be_set_after_both_batteries_vanish() {
        on_a_private_bus(Listing::Empty, |client, _| {
            assert!(matches!(super::set_charge_limit_on(client, true), Err(super::LimitError::Unavailable)));
        });
    }

    #[test]
    fn different_thresholds_do_not_quote_the_first_battery() {
        on_a_private_bus(Listing::ReverseAfterFirst, |client, batteries| {
            batteries[1].lower_thresholds.store(true, Ordering::SeqCst);
            let limit = super::charge_limit_on(client).unwrap();
            assert!(limit.different);
            assert_eq!((limit.start, limit.end), (None, None));
            assert_eq!(super::charge_limit_on(client).unwrap(), limit);
        });
    }

    #[test]
    fn a_single_battery_with_only_an_end_threshold() {
        on_a_private_bus(Listing::Single, |client, batteries| {
            batteries[0].end_only.store(true, Ordering::SeqCst);
            batteries[0].limited.store(true, Ordering::SeqCst);
            let limit = super::charge_limit_on(client).unwrap();
            assert_eq!((limit.enabled, limit.start, limit.end, limit.different), (true, None, Some(80), false));
        });
    }

    /// Where the batteries can't all be read first, nothing is written.
    /// Before, the unread battery was changed, and not put back when the
    /// other refused. Where the first battery can't be put back, the
    /// error says the batteries may disagree, never that nothing changed.
    #[test]
    fn a_change_that_cant_be_undone_isnt_called_unchanged() {
        on_a_private_bus(Listing::Fixed, |client, batteries| {
            batteries[0].unreadable.store(true, Ordering::SeqCst);
            batteries[1].refuses.store(true, Ordering::SeqCst);
            assert_eq!(super::charge_limit_on(client), None, "a limit read from one battery of two");
            let unread = super::set_charge_limit_on(client, true).expect_err("the first battery can't be read");
            assert!(matches!(&unread, super::LimitError::Unchanged(zbus::Error::MethodError(..))), "{unread:?}");
            assert!(!batteries[0].limited(), "a battery that couldn't be read was changed");

            batteries[0].unreadable.store(false, Ordering::SeqCst);
            batteries[0].refuses_after_one.store(true, Ordering::SeqCst);
            let partial = super::set_charge_limit_on(client, true).expect_err("the second battery refused");
            assert!(matches!(&partial, super::LimitError::Partial(Some(e)) if refusal(e)), "{partial:?}");
            assert_eq!(batteries.each_ref().map(FakeBattery::limited), [true, false]);
            let after = super::charge_limit_on(client).unwrap();
            assert_eq!((after.enabled, after.mixed), (false, true));
        });
    }
}
