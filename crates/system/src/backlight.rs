//! The built-in display's backlight, an external display's when the kernel
//! gives it one, and the keyboard's. Read from sysfs;
//! written through logind's `Session.SetBrightness`, which lets the
//! session's own user change them without root.

use std::path::{Path, PathBuf};

use crate::{Result, bus};

#[derive(Debug, Clone, PartialEq)]
pub struct Backlight {
    /// The sysfs device name ("apple-panel-bl", "intel_backlight").
    pub name: String,
    pub max: u32,
    /// "backlight" or "leds", as logind wants it.
    subsystem: &'static str,
    dir: PathBuf,
}

fn read(path: &Path) -> Option<String> {
    std::fs::read_to_string(path).ok().map(|s| s.trim().to_owned())
}

/// A Studio Display's backlight, for example, sits below card2-DP-1.
fn kernel_connector(dir: &Path) -> Option<String> {
    let real = std::fs::canonicalize(dir).ok()?;
    let parent = real.parent()?.file_name()?.to_str()?;
    let (card, connector) = parent.strip_prefix("card")?.split_once('-')?;
    card.parse::<u32>().ok()?;
    Some(connector.to_owned())
}

fn built_in(connector: &str) -> bool {
    ["eDP", "LVDS", "DSI"].iter().any(|p| connector.starts_with(p))
}

struct Device {
    light: Backlight,
    connector: Option<String>,
    mapped: bool,
    marked: bool,
    rank: u8,
}

impl Device {
    fn read(dir: PathBuf, data: &Path) -> Option<Self> {
        let name = dir.file_name()?.to_str()?.to_owned();
        let max = read(&dir.join("max_brightness"))?.parse::<u32>().ok().filter(|&m| m > 0)?;
        let rank = match read(&dir.join("type")).as_deref() {
            Some("firmware") => 0,
            Some("platform") => 1,
            _ => 2,
        };
        // A DSI host can have no connector in its sysfs path. A local
        // rule can fill in the missing name. Keep a kernel association.
        let record = std::fs::read_to_string(data.join(format!("+backlight:{name}"))).unwrap_or_default();
        let mut connector = kernel_connector(&dir);
        let mut mapped = false;
        let mut marked = false;
        for line in record.lines() {
            if let Some(value) = line.strip_prefix("E:OLO_CONNECTOR=")
                && connector.is_none()
                && let Some((kind, number)) = value.rsplit_once('-')
                && matches!(kind, "DSI" | "LVDS" | "eDP")
                && !number.is_empty()
                && number.bytes().all(|c| c.is_ascii_digit())
            {
                connector = Some(value.to_owned());
                mapped = true;
            }
            marked |= line == "E:OLO_INTERNAL=1";
        }
        let light = Backlight { name, max, subsystem: "backlight", dir };
        Some(Self { light, connector, mapped, marked, rank })
    }
}

/// Backlights from one discovery pass. Only a unique, marked built-in
/// panel enables independent sliders for the other built-in connectors.
pub struct Backlights {
    devices: Vec<Device>,
    primary: Option<usize>,
}

impl Backlights {
    pub fn discover() -> Self {
        Self::read_from(Path::new("/sys/class/backlight"), Path::new("/run/udev/data"))
    }

    /// Read the kernel's backlight class and the corresponding udev records.
    pub fn read_from(class: &Path, data: &Path) -> Self {
        let mut devices: Vec<_> = std::fs::read_dir(class)
            .into_iter()
            .flatten()
            .filter_map(std::result::Result::ok)
            .filter_map(|entry| Device::read(entry.path(), data))
            .collect();
        // Keep the kernel's preference for firmware, then platform, then
        // raw backlights. Directory order can change between reads.
        devices.sort_by(|a, b| (a.rank, &a.light.name).cmp(&(b.rank, &b.light.name)));
        let mut marks = devices.iter().enumerate().filter(|(_, d)| d.marked && d.connector.as_deref().is_some_and(built_in));
        let primary = match (marks.next(), marks.next()) {
            (Some((index, device)), None) if devices.iter().filter(|d| d.connector == device.connector).count() == 1 => Some(index),
            _ => None,
        };
        Self { devices, primary }
    }

    /// The connector explicitly chosen for the default brightness control.
    pub fn primary_connector(&self) -> Option<&str> {
        self.devices.get(self.primary?)?.connector.as_deref()
    }

    pub fn internal(&self) -> Option<&Backlight> {
        let device = match self.primary {
            Some(index) => &self.devices[index],
            // During discovery one rule can arrive before the other.
            // Do not apply one panel's saved level to an arbitrary device.
            None if self.devices.iter().any(|d| d.mapped || (d.marked && d.connector.as_deref().is_none_or(built_in))) => return None,
            None => self.devices.iter().find(|d| d.connector.as_deref().is_none_or(built_in))?,
        };
        Some(&device.light)
    }

    pub fn for_connector(&self, connector: &str) -> Option<&Backlight> {
        let mut matches = self.devices.iter().filter(|d| d.connector.as_deref() == Some(connector));
        let first = matches.next()?;
        if built_in(connector) && matches.next().is_some() {
            return None;
        }
        Some(&first.light)
    }
}

pub fn internal() -> Option<Backlight> {
    Backlights::discover().internal().cloned()
}

pub fn for_connector(connector: &str) -> Option<Backlight> {
    Backlights::discover().for_connector(connector).cloned()
}

/// The keyboard's backlight (an LED class device named `*kbd_backlight`).
pub fn keyboard() -> Option<Backlight> {
    let mut all: Vec<Backlight> = std::fs::read_dir("/sys/class/leds")
        .ok()?
        .flatten()
        .filter_map(|e| {
            let name = e.file_name().to_string_lossy().into_owned();
            if !name.ends_with("kbd_backlight") {
                return None;
            }
            let dir = e.path();
            let max: u32 = read(&dir.join("max_brightness"))?.parse().ok().filter(|&m| m > 0)?;
            Some(Backlight { name, max, subsystem: "leds", dir })
        })
        .collect();
    all.sort_by(|a, b| a.name.cmp(&b.name));
    all.into_iter().next()
}

/// Perceived brightness (0–1) to a raw value: the eye's response is far
/// from linear, so the low end gets most of the range.
pub fn to_raw(level: f32, max: u32) -> u32 {
    let level = level.clamp(0.0, 1.0);
    if level == 0.0 {
        return 0;
    }
    ((level * level * max as f32).round() as u32).clamp(1, max)
}

pub fn to_level(raw: u32, max: u32) -> f32 {
    if max == 0 { 0.0 } else { (raw.min(max) as f32 / max as f32).sqrt() }
}

/// A key's step from `level`, up or down, on a backlight of `max`: `fine`
/// of the way (snapped to that grid, so up then down comes back) where it
/// has that many levels, else the next of its own. A keyboard's light
/// often has three or four (an ASUS ProArt PX13's 0 to 3): in sixteenths
/// on the perceptual curve, eleven presses went by on its first level
/// before the light changed.
pub fn step(level: f32, up: bool, max: u32, fine: f32) -> f32 {
    if max as f32 * fine >= 1.0 || max == 0 {
        let delta = if up { fine } else { -fine };
        return (((level + delta) / fine).round() * fine).clamp(0.0, 1.0);
    }
    let raw = to_raw(level, max);
    let raw = if up { (raw + 1).min(max) } else { raw.saturating_sub(1) };
    to_level(raw, max)
}

impl Backlight {
    pub fn raw(&self) -> Option<u32> {
        read(&self.dir.join("brightness"))?.parse().ok()
    }

    /// Perceived brightness, 0–1.
    pub fn level(&self) -> Option<f32> {
        Some(to_level(self.raw()?, self.max))
    }

    pub fn set_raw(&self, raw: u32) -> Result<()> {
        let conn = bus::system()?;
        let set =
            |session: &str| bus::call::<_, ()>(conn, "org.freedesktop.login1", session, "org.freedesktop.login1.Session", "SetBrightness", &(self.subsystem, self.name.as_str(), raw.min(self.max)));
        // Our own session if we are in one, else the user's graphical one.
        set("/org/freedesktop/login1/session/auto").or_else(|_| {
            let (_, path): (String, zvariant::OwnedObjectPath) = bus::property(conn, "org.freedesktop.login1", "/org/freedesktop/login1/user/self", "org.freedesktop.login1.User", "Display")?;
            set(path.as_str())
        })
    }

    /// Follows the changes the hardware makes to this light by itself
    /// (`brightness_hw_changed`: an ASUS laptop's keyboard-light key,
    /// which the kernel handles, cycling the light with nothing sent to
    /// the session), on a thread that sleeps in the kernel between them.
    /// `changed` gets each new raw level, and the thread ends when it
    /// says false. None where the driver doesn't say (no such attribute).
    pub fn watch_hw_changed(&self, mut changed: impl FnMut(u32) -> bool + Send + 'static) -> Option<()> {
        use std::os::{fd::AsRawFd as _, unix::fs::FileExt as _};
        let file = std::fs::File::open(self.dir.join("brightness_hw_changed")).ok()?;
        let read = move |file: &std::fs::File| {
            let mut buf = [0u8; 16];
            // (ENODATA until the hardware has changed it once.)
            let n = file.read_at(&mut buf, 0).ok()?;
            std::str::from_utf8(&buf[..n]).ok()?.trim().parse::<u32>().ok()
        };
        let _ = read(&file);
        std::thread::Builder::new()
            .name("backlight-hw".into())
            .spawn(move || {
                loop {
                    // sysfs says a change with POLLPRI and POLLERR.
                    let mut fd = libc::pollfd { fd: file.as_raw_fd(), events: libc::POLLPRI, revents: 0 };
                    // SAFETY: one pollfd of ours, for as long as the call.
                    let n = unsafe { libc::poll(&mut fd, 1, -1) };
                    if n < 0 {
                        if std::io::Error::last_os_error().kind() == std::io::ErrorKind::Interrupted {
                            continue;
                        }
                        break;
                    }
                    if fd.revents & libc::POLLNVAL != 0 {
                        break;
                    }
                    // (Read, the attribute is armed again; unreadable, the
                    // device is going, and waiting on would spin.)
                    let Some(raw) = read(&file) else { break };
                    if !changed(raw) {
                        break;
                    }
                }
            })
            .ok()?;
        Some(())
    }

    pub fn set_level(&self, level: f32) -> Result<()> {
        self.set_raw(to_raw(level, self.max))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn perceptual_curve() {
        assert_eq!(to_raw(0.0, 500), 0);
        assert_eq!(to_raw(1.0, 500), 500);
        assert_eq!(to_raw(0.01, 500), 1);
        assert_eq!(to_raw(0.5, 500), 125);
        for raw in [1, 58, 125, 333, 500] {
            assert_eq!(to_raw(to_level(raw, 500), 500), raw);
        }
    }

    /// A keyboard light of four levels (0 to 3, an ASUS ProArt PX13's)
    /// moves a level a press, both ways, and a fine one by sixteenths.
    #[test]
    fn a_key_moves_a_coarse_light_a_level() {
        let mut level = 0.0;
        let mut raws = Vec::new();
        for _ in 0..4 {
            level = step(level, true, 3, 1.0 / 16.0);
            raws.push(to_raw(level, 3));
        }
        assert_eq!(raws, [1, 2, 3, 3]);
        level = step(level, false, 3, 1.0 / 16.0);
        assert_eq!(to_raw(level, 3), 2);
        assert_eq!(step(0.5, true, 400_000, 1.0 / 16.0), 0.5625);
    }

    /// Writes the current brightness back (no visible change).
    #[test]
    #[ignore]
    fn live_rewrite() {
        let b = internal().expect("a backlight");
        let raw = b.raw().unwrap();
        b.set_raw(raw).expect("logind SetBrightness");
        assert_eq!(b.raw(), Some(raw));
    }

    #[test]
    #[ignore]
    fn live_read_keyboard() {
        let b = keyboard().expect("a keyboard backlight");
        eprintln!("{} raw {:?} of {} = {:?}", b.name, b.raw(), b.max, b.level());
    }

    #[test]
    #[ignore]
    fn live_read() {
        let b = internal().expect("a backlight");
        eprintln!("{} raw {:?} of {} = {:?}", b.name, b.raw(), b.max, b.level());
    }

    /// A stand-in for the AYN Thor: two DSI panels, each backlight under
    /// its DSI host (no `cardN-CONNECTOR` to read), named by udev rules.
    fn thor(marks: bool) -> (tempfile::TempDir, PathBuf, PathBuf) {
        let root = crate::test_dir::new("backlight-");
        let class = root.path().join("sys/class/backlight");
        let run = root.path().join("run/udev");
        std::fs::create_dir_all(run.join("data")).unwrap();
        for (name, max, connector, main) in [("ae94000.dsi.0", 4095, "DSI-1", false), ("ae96000.dsi.0", 2047, "DSI-2", true)] {
            let dir = class.join(name);
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(dir.join("max_brightness"), format!("{max}\n")).unwrap();
            std::fs::write(dir.join("type"), "raw\n").unwrap();
            if marks {
                let internal = if main { "E:OLO_INTERNAL=1\n" } else { "" };
                std::fs::write(run.join(format!("data/+backlight:{name}")), format!("I:1\nE:OLO_CONNECTOR={connector}\n{internal}")).unwrap();
            }
        }
        (root, class, run)
    }

    #[test]
    fn two_panels_each_their_own_backlight() {
        let (_root, class, run) = thor(true);
        let data = run.join("data");
        let read = || Backlights::read_from(&class, &data);
        let lights = read();
        assert_eq!(lights.primary_connector(), Some("DSI-2"));
        assert_eq!(lights.internal().unwrap().name, "ae96000.dsi.0");
        assert_eq!(lights.for_connector("DSI-1").unwrap().max, 4095);
        assert_eq!(lights.for_connector("DSI-2"), lights.internal());

        let dir = class.join("ae98000.dsi.0");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("max_brightness"), "1023\n").unwrap();
        let record = data.join("+backlight:ae98000.dsi.0");
        std::fs::write(&record, "E:OLO_CONNECTOR=DSI-3\nE:OLO_INTERNAL=0\n").unwrap();
        let three = read();
        assert_eq!(three.primary_connector(), Some("DSI-2"));
        assert_eq!(three.for_connector("DSI-3").unwrap().max, 1023);
        assert_eq!(three.for_connector("DSI-1").unwrap().max, 4095);

        // Neither two main panels nor two claims on the same connector
        // can be resolved by picking the first directory entry.
        std::fs::write(&record, "E:OLO_CONNECTOR=DSI-3\nE:OLO_INTERNAL=1\n").unwrap();
        assert_eq!(read().internal(), None);
        std::fs::write(&record, "E:OLO_CONNECTOR=DSI-1\n").unwrap();
        assert_eq!(read().for_connector("DSI-1"), None);
        std::fs::write(&record, "E:OLO_CONNECTOR=DSI-2\n").unwrap();
        assert_eq!(read().internal(), None);
    }

    #[test]
    fn unmarked_panels_as_before() {
        let (root, class, run) = thor(false);
        let data = run.join("data");
        let lights = Backlights::read_from(&class, &data);
        assert_eq!(lights.internal().unwrap().name, "ae94000.dsi.0");
        assert_eq!(lights.primary_connector(), None);
        assert_eq!(lights.for_connector("DSI-1"), None);

        // A rule cannot make the external Studio Display the built-in
        // panel, even if it claims a different connector.
        let external = root.path().join("card2-DP-1/dcp-DP-1-bl");
        std::fs::create_dir_all(&external).unwrap();
        std::fs::write(external.join("max_brightness"), "100").unwrap();
        std::os::unix::fs::symlink(&external, class.join("dcp-DP-1-bl")).unwrap();
        std::fs::write(data.join("+backlight:dcp-DP-1-bl"), "E:OLO_CONNECTOR=DSI-3\nE:OLO_INTERNAL=1\n").unwrap();
        std::fs::write(class.join("ae96000.dsi.0/type"), "firmware").unwrap();
        let lights = Backlights::read_from(&class, &data);
        assert_eq!(lights.primary_connector(), None);
        assert_eq!(lights.internal().unwrap().name, "ae96000.dsi.0");
        assert_eq!(lights.for_connector("DP-1").unwrap().name, "dcp-DP-1-bl");
    }

    /// Which backlight is whose (read only): `cargo test -p olo-system
    /// live_connectors -- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn live_connectors() {
        eprintln!("internal: {:?}", internal().map(|b| b.name));
        for c in ["eDP-1", "DP-1", "DP-2", "HDMI-A-1"] {
            eprintln!("{c}: {:?}", for_connector(c).map(|b| (b.name.clone(), b.raw(), b.max)));
        }
    }
}
