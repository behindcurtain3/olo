//! The computer's own cameras, off and on: a laptop's camera key (an ASUS
//! ProArt PX13's F10; `KEY_CAMERA_ACCESS_TOGGLE` on others) takes them
//! from every program at once. A camera is a USB device with a video
//! interface (class 0x0e) on a port the firmware says is fixed (not one a
//! webcam is plugged into). Off is the kernel's own: the device's
//! `authorized` is 0, its drivers let go and its nodes gone, so nothing
//! can open it, however it asks; on, it's 1 and the device comes back as
//! at start-up. Its infrared camera, in the same module, goes with it
//! (Face unlock then waits for it).
//!
//! Only a press of the key itself turns the cameras back on: no program
//! can, not even by sending the key. `authorized` is root's to write, and
//! the only one that writes it here is Olo's root service,
//! `olo-camera-key` (`olo-camera.service`, installed by Olo Doctor),
//! which reads the key from the keyboards' own device nodes, never a
//! virtual one. There is no polkit rule and no unit a session can start.
//!
//! The service keeps its state in `/run/olo-camera`, which everyone may
//! read: a mark for each camera it turned off (`marks/PORT`: the device's
//! identity, then its name) and what came of the last press (`outcome`),
//! which app_server follows to show the indicator. A mark is written
//! before a camera goes off and removed only once it is confirmed back on,
//! so a change that can't be confirmed leaves what's needed to finish it.
//! Off lasts until the key is pressed again or the computer starts again.

use std::{
    io,
    path::{Path, PathBuf},
};

/// Where the service keeps its marks and the last press's outcome.
pub const RUN: &str = "/run/olo-camera";
/// The service's unit, as Olo Doctor installs it.
pub const SERVICE: &str = "olo-camera.service";

/// A built-in camera, as sysfs has it.
#[derive(Debug, Clone, PartialEq)]
pub struct Camera {
    /// Its USB device's folder (`/sys/bus/usb/devices/1-1`).
    pub dir: PathBuf,
    /// What it calls itself ("ASUS FHD webcam").
    pub name: String,
    /// Whether the kernel lets it work (`authorized`).
    pub on: bool,
}

fn read(path: &Path) -> Option<String> {
    std::fs::read_to_string(path).ok().map(|s| s.trim().to_owned())
}

/// What a USB device is, whether or not the kernel lets it work: its
/// vendor's and product's ids, its release and its serial number, as its
/// descriptor says them (sysfs keeps them while it's off). None where
/// the ids can't be read: then it can't be told from another device.
fn identity(dir: &Path) -> Option<String> {
    let (vendor, product) = (read(&dir.join("idVendor"))?, read(&dir.join("idProduct"))?);
    let id = |f: &str| read(&dir.join(f)).unwrap_or_default();
    Some(format!("{vendor}:{product} {} {}", id("bcdDevice"), id("serial")).trim_end().to_owned())
}

fn marks(run: &Path) -> PathBuf {
    run.join("marks")
}

/// A camera Olo turned off: the port it was on, its identity then, and
/// its name.
struct Mark {
    port: String,
    id: String,
    name: String,
}

/// Writes the mark for the camera at `port` whole or not at all (a file of
/// its own, renamed into place), and on disk before the camera goes off.
fn write_mark(run: &Path, port: &str, id: &str, name: &str) -> io::Result<()> {
    use std::io::Write as _;
    let dir = marks(run);
    std::fs::create_dir_all(&dir)?;
    let part = dir.join(format!(".{port}.part"));
    let mut file = std::fs::File::create(&part)?;
    file.write_all(format!("{id}\n{}\n", name.replace('\n', " ")).as_bytes())?;
    file.sync_all()?;
    std::fs::rename(&part, dir.join(port))
}

/// The marks in `run`, all of them or an error: a folder, a file or a
/// line that can't be read whole means what Olo turned off isn't known,
/// and nothing is switched on that. None marked where there's no folder.
fn read_marks(run: &Path) -> io::Result<Vec<Mark>> {
    let dir = match std::fs::read_dir(marks(run)) {
        Ok(dir) => dir,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(e),
    };
    let mut all = Vec::new();
    for e in dir {
        let e = e?;
        let port = e.file_name().to_string_lossy().into_owned();
        // (A mark being written: its own file, until it's renamed.)
        if port.starts_with('.') {
            continue;
        }
        let text = std::fs::read_to_string(e.path())?;
        let mut lines = text.lines();
        let incomplete = || io::Error::new(io::ErrorKind::InvalidData, format!("the mark of {port} is incomplete"));
        let id = lines.next().filter(|l| !l.is_empty()).ok_or_else(incomplete)?.to_owned();
        let name = lines.next().filter(|l| !l.is_empty()).ok_or_else(incomplete)?.to_owned();
        all.push(Mark { port, id, name });
    }
    all.sort_by(|a, b| a.port.cmp(&b.port));
    Ok(all)
}

/// The built-in cameras under `sys` (`/sys`, or a test's tree): USB
/// devices on fixed ports with a video interface, and those Olo turned
/// off (`run`'s marks), whose interfaces the kernel took away. Err where
/// the USB devices, or what the kernel says of a camera's state, can't be
/// read; none where there are none.
pub fn built_in(sys: &Path, run: &Path) -> io::Result<Vec<Camera>> {
    let dir = match std::fs::read_dir(sys.join("bus/usb/devices")) {
        Ok(dir) => dir,
        // (No USB at all with cameras marked off isn't "none": it isn't known.)
        Err(e) if e.kind() == io::ErrorKind::NotFound && !marks(run).is_dir() => return Ok(Vec::new()),
        Err(e) => return Err(e),
    };
    let mut cameras = Vec::new();
    for e in dir {
        let e = e?;
        let port = e.file_name().to_string_lossy().into_owned();
        // (Devices, not their interfaces ("1-1:1.0") or root hubs.)
        if port.contains(':') || port.starts_with("usb") {
            continue;
        }
        let dir = e.path();
        if read(&dir.join("removable")).as_deref() != Some("fixed") {
            continue;
        }
        let video = std::fs::read_dir(&dir)?.flatten().any(|i| i.file_name().to_string_lossy().contains(':') && read(&i.path().join("bInterfaceClass")).as_deref() == Some("0e"));
        let marked = marks(run).join(&port).exists();
        if !video && !marked {
            continue;
        }
        // (Not read: not known to be on.)
        let on = match read(&dir.join("authorized")).as_deref() {
            Some("0") => false,
            Some(_) => true,
            None => return Err(io::Error::new(io::ErrorKind::InvalidData, format!("{port}: authorized can't be read"))),
        };
        if video || !on {
            cameras.push(Camera { name: read(&dir.join("product")).unwrap_or_else(|| port.clone()), dir, on });
        }
    }
    cameras.sort_by(|a, b| a.dir.cmp(&b.dir));
    Ok(cameras)
}

/// What came of a press of the camera key, as the service writes it and
/// app_server shows it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    /// Every built-in camera off.
    Off,
    /// Every one Olo turned off is back on.
    On,
    /// Turning them off, these didn't go off: they're still on.
    StillOn(Vec<String>),
    /// Turning them on, these didn't come back: they're still off.
    StillOff(Vec<String>),
    /// These went while they were off (unplugged, or gone from USB).
    Gone(Vec<String>),
    /// These are off, and Olo couldn't confirm the device there now is
    /// the one it turned off, so it left them off.
    Unconfirmed(Vec<String>),
    /// The cameras couldn't be read: nothing was changed.
    Unread,
    /// There is no built-in camera.
    None,
}

impl Outcome {
    /// The cameras named, where something went wrong with some.
    pub fn names(&self) -> &[String] {
        match self {
            Outcome::StillOn(n) | Outcome::StillOff(n) | Outcome::Gone(n) | Outcome::Unconfirmed(n) => n,
            _ => &[],
        }
    }

    fn word(&self) -> &'static str {
        match self {
            Outcome::Off => "off",
            Outcome::On => "on",
            Outcome::StillOn(_) => "still-on",
            Outcome::StillOff(_) => "still-off",
            Outcome::Gone(_) => "gone",
            Outcome::Unconfirmed(_) => "unconfirmed",
            Outcome::Unread => "unread",
            Outcome::None => "none",
        }
    }

    /// As written to `outcome`: the press's number, the word, then each
    /// camera named, a line each.
    pub fn to_text(&self, press: u64) -> String {
        let mut text = format!("{press}\n{}\n", self.word());
        for name in self.names() {
            text.push_str(&name.replace('\n', " "));
            text.push('\n');
        }
        text
    }

    /// Read back from `to_text`: the press's number and the outcome.
    pub fn parse(text: &str) -> Option<(u64, Outcome)> {
        let mut lines = text.lines();
        let press = lines.next()?.parse().ok()?;
        let word = lines.next()?;
        let names = lines.map(str::to_owned).collect();
        let outcome = match word {
            "off" => Outcome::Off,
            "on" => Outcome::On,
            "still-on" => Outcome::StillOn(names),
            "still-off" => Outcome::StillOff(names),
            "gone" => Outcome::Gone(names),
            "unconfirmed" => Outcome::Unconfirmed(names),
            "unread" => Outcome::Unread,
            "none" => Outcome::None,
            _ => return None,
        };
        Some((press, outcome))
    }
}

/// The last press's outcome in `run`, and its number.
pub fn last(run: &Path) -> Option<(u64, Outcome)> {
    Outcome::parse(&std::fs::read_to_string(run.join("outcome")).ok()?)
}

/// Writes `outcome` as press number `press` (root: the service), whole or
/// not at all.
pub fn record(run: &Path, press: u64, outcome: &Outcome) -> io::Result<()> {
    let part = run.join("outcome.part");
    std::fs::write(&part, outcome.to_text(press))?;
    std::fs::rename(part, run.join("outcome"))
}

fn authorize(dir: &Path, on: bool) -> Result<(), String> {
    let file = dir.join("authorized");
    let want = if on { "1" } else { "0" };
    std::fs::write(&file, want).map_err(|e| e.to_string())?;
    match read(&file) {
        Some(v) if v == want => Ok(()),
        other => Err(format!("the kernel says {}", other.as_deref().unwrap_or("nothing"))),
    }
}

/// One press of the camera key (root: the service), finished before the
/// next is taken. Every camera off where any is on, else each one Olo
/// turned off back on, where it is confirmed to be the same device. Each
/// camera is switched by itself and checked after: the outcome says
/// which didn't switch, went, or couldn't be confirmed.
pub fn press(sys: &Path, run: &Path) -> Outcome {
    let cameras = match built_in(sys, run) {
        Ok(c) => c,
        Err(_) => return Outcome::Unread,
    };
    if cameras.iter().any(|c| c.on) {
        turn_off(sys, run, &cameras)
    } else {
        turn_on(sys, run, &cameras)
    }
}

fn port(dir: &Path) -> String {
    dir.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()
}

fn turn_off(sys: &Path, run: &Path, cameras: &[Camera]) -> Outcome {
    for c in cameras.iter().filter(|c| c.on) {
        let port = port(&c.dir);
        let file = marks(run).join(&port);
        // (Marked first: once it's off, its interfaces are gone, and the
        // mark is how it's known and turned on again. A camera that can't
        // be told apart isn't turned off: nothing could turn it on.)
        let Some(id) = identity(&c.dir) else { continue };
        if write_mark(run, &port, &id, &c.name).is_err() {
            let _ = std::fs::remove_file(marks(run).join(format!(".{port}.part")));
            continue;
        }
        if authorize(&c.dir, false).is_err() && read(&c.dir.join("authorized")).as_deref() != Some("0") {
            let _ = std::fs::remove_file(&file);
        }
    }
    read_back(sys, run, cameras)
}

fn turn_on(sys: &Path, run: &Path, cameras: &[Camera]) -> Outcome {
    let devices = sys.join("bus/usb/devices");
    // (Marks that can't be read whole: not known what's off, so nothing
    // is switched.)
    let Ok(marked) = read_marks(run) else { return Outcome::Unread };
    if marked.is_empty() && cameras.is_empty() {
        return Outcome::None;
    }
    let (mut gone, mut unconfirmed, mut still) = (Vec::new(), Vec::new(), Vec::new());
    for Mark { port, id, name } in &marked {
        let dir = devices.join(port);
        if !dir.is_dir() {
            // (Its mark stays: should it come back on that port, it's
            // known, and turned off again.)
            gone.push(name.clone());
            continue;
        }
        if identity(&dir).as_ref() != Some(id) {
            unconfirmed.push(name.clone());
            continue;
        }
        // (The mark goes only once the kernel says it's on.)
        match authorize(&dir, true) {
            Ok(()) => {
                let _ = std::fs::remove_file(marks(run).join(port));
            }
            Err(_) => still.push(name.clone()),
        }
    }
    // (And any other the kernel says is off now.)
    match built_in(sys, run) {
        Ok(now) => {
            let more: Vec<String> = now.into_iter().filter(|c| !c.on && !unconfirmed.contains(&c.name) && !still.contains(&c.name)).map(|c| c.name).collect();
            still.extend(more);
        }
        Err(_) => return Outcome::Unread,
    }
    if !still.is_empty() {
        Outcome::StillOff(still)
    } else if !unconfirmed.is_empty() {
        Outcome::Unconfirmed(unconfirmed)
    } else if !gone.is_empty() {
        Outcome::Gone(gone)
    } else {
        Outcome::On
    }
}

/// Keeps off what Olo turned off (root: the service, at start and as
/// devices come): a marked camera that came back on by itself (found
/// again on USB, after a suspend) is turned off again, where it is the
/// same device. Returns the names turned off again.
pub fn keep_off(sys: &Path, run: &Path) -> Vec<String> {
    let devices = sys.join("bus/usb/devices");
    let mut again = Vec::new();
    // (Marks that can't be read whole: nothing is switched.)
    for Mark { port, id, name } in read_marks(run).unwrap_or_default() {
        let dir = devices.join(&port);
        if read(&dir.join("authorized")).as_deref() == Some("1") && identity(&dir).as_ref() == Some(&id) && authorize(&dir, false).is_ok() {
            again.push(name);
        }
    }
    again
}

/// Check the cameras without switching them when the service is absent.
pub fn off_status(sys: &Path, run: &Path) -> Outcome {
    read_back(sys, run, &[])
}

fn read_back(sys: &Path, run: &Path, before: &[Camera]) -> Outcome {
    let Ok(now) = built_in(sys, run) else { return Outcome::Unread };
    let still: Vec<_> = now.iter().filter(|c| c.on).map(|c| c.name.clone()).collect();
    if !still.is_empty() {
        return Outcome::StillOn(still);
    }
    // A camera can disappear between presses or during this one. The
    // others being off tells us nothing about the missing camera.
    let Ok(marked) = read_marks(run) else { return Outcome::Unread };
    let mut gone = Vec::new();
    let mut unconfirmed = Vec::new();
    for Mark { port, id, name } in marked {
        let dir = sys.join("bus/usb/devices").join(port);
        if !now.iter().any(|c| c.dir == dir) {
            gone.push(name);
        } else if identity(&dir).as_ref() != Some(&id) {
            unconfirmed.push(name);
        }
    }
    if !gone.is_empty() {
        Outcome::Gone(gone)
    } else if !unconfirmed.is_empty() {
        Outcome::Unconfirmed(unconfirmed)
    } else if before.iter().any(|old| !now.iter().any(|c| c.dir == old.dir)) {
        Outcome::Unread
    } else if now.is_empty() {
        Outcome::None
    } else {
        Outcome::Off
    }
}

/// Calls `changed` with each new outcome the service writes in `run`, on a
/// thread asleep in the kernel between them (inotify), until it says
/// false. Each press is told once, and quick ones may be told only by the
/// last of them (the file holds the last). An outcome written less than
/// `recent` ago is told at once (a press taken just before this began).
/// Err where `run` isn't there (the service isn't installed).
pub fn watch(run: &Path, recent: Option<std::time::Duration>, mut changed: impl FnMut(u64, Outcome) -> bool + Send + 'static) -> io::Result<()> {
    use std::{
        ffi::CString,
        io::Read as _,
        os::{fd::FromRawFd as _, unix::ffi::OsStrExt as _},
    };
    // SAFETY: inotify_init1 has no preconditions.
    let fd = unsafe { libc::inotify_init1(libc::IN_CLOEXEC) };
    if fd < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: just made, and owned by nothing else.
    let mut file = unsafe { std::fs::File::from_raw_fd(fd) };
    let path = CString::new(run.as_os_str().as_bytes()).map_err(io::Error::other)?;
    // SAFETY: a descriptor of ours and a terminated path.
    if unsafe { libc::inotify_add_watch(fd, path.as_ptr(), libc::IN_MOVED_TO | libc::IN_ONLYDIR) } < 0 {
        return Err(io::Error::last_os_error());
    }
    let run = run.to_owned();
    let fresh = recent.is_some_and(|recent| {
        std::fs::metadata(run.join("outcome")).and_then(|m| m.modified()).ok().and_then(|at| at.elapsed().ok()).is_some_and(|age| age < recent)
    });
    let mut told = last(&run).map_or(0, |(n, _)| if fresh { n.saturating_sub(1) } else { n });
    std::thread::Builder::new().name("camera-outcome".into()).spawn(move || {
        let mut buf = [0u8; 4096];
        if let Some((press, outcome)) = last(&run).filter(|(n, _)| *n > told) {
            told = press;
            if !changed(press, outcome) {
                return;
            }
        }
        loop {
            match file.read(&mut buf) {
                Ok(0) => return,
                Ok(_) => {}
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(_) => return,
            }
            // (Any rename into the folder: the outcome's is the one that
            // matters, and reading it again is cheap.)
            if let Some((press, outcome)) = last(&run).filter(|(n, _)| *n > told) {
                told = press;
                if !changed(press, outcome) {
                    return;
                }
            }
        }
    })?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A ProArt PX13's camera module (its RGB and infrared cameras, one
    /// USB device on a fixed port, read 2026-12-11), its keyboard, and a
    /// webcam plugged in. Returns `sys` and `run`.
    fn px13(root: &Path) -> (PathBuf, PathBuf) {
        let sys = root.join("sys");
        let dev = |name: &str, removable: &str, product: &str, ids: (&str, &str), interfaces: &[&str]| {
            let d = sys.join("bus/usb/devices").join(name);
            std::fs::create_dir_all(&d).unwrap();
            for (f, v) in [("removable", removable), ("authorized", "1"), ("product", product), ("idVendor", ids.0), ("idProduct", ids.1), ("bcdDevice", "0101")] {
                std::fs::write(d.join(f), format!("{v}\n")).unwrap();
            }
            for (i, c) in interfaces.iter().enumerate() {
                let f = d.join(format!("{name}:1.{i}"));
                std::fs::create_dir_all(&f).unwrap();
                std::fs::write(f.join("bInterfaceClass"), format!("{c}\n")).unwrap();
            }
        };
        dev("1-1", "fixed", "ASUS FHD webcam", ("3277", "0059"), &["0e", "0e", "0e", "0e", "03", "fe"]);
        dev("3-3", "fixed", "N-KEY Device", ("0b05", "19b6"), &["03", "03", "03"]);
        dev("5-1", "removable", "Logitech BRIO", ("046d", "085e"), &["0e", "0e", "01"]);
        let run = root.join("run");
        std::fs::create_dir_all(&run).unwrap();
        (sys, run)
    }

    fn auth(sys: &Path, port: &str) -> String {
        std::fs::read_to_string(sys.join("bus/usb/devices").join(port).join("authorized")).unwrap().trim().to_owned()
    }

    /// A file the kernel takes no write to (`authorized` of a device it
    /// won't switch): it keeps what it says.
    fn read_only(file: &Path) {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(file, std::fs::Permissions::from_mode(0o444)).unwrap();
        assert!(std::fs::OpenOptions::new().write(true).open(file).is_err(), "a test as root can't make a file the kernel refuses");
    }

    /// As the kernel does when a device goes off: its interfaces go.
    fn interfaces_gone(sys: &Path, port: &str) {
        for e in std::fs::read_dir(sys.join("bus/usb/devices").join(port)).unwrap().flatten() {
            if e.file_name().to_string_lossy().contains(':') {
                std::fs::remove_dir_all(e.path()).unwrap();
            }
        }
    }

    /// Two presses, each finished: the built-in camera off (never the
    /// webcam plugged in, nor the keyboard), still known as the camera
    /// while the kernel has taken its interfaces, and back on.
    #[test]
    fn two_presses_turn_it_off_and_on_again() {
        let root = crate::test_dir::new("camera-");
        let (sys, run) = px13(root.path());
        assert_eq!(press(&sys, &run), Outcome::Off);
        assert_eq!((auth(&sys, "1-1").as_str(), auth(&sys, "5-1").as_str(), auth(&sys, "3-3").as_str()), ("0", "1", "1"));
        interfaces_gone(&sys, "1-1");
        assert_eq!(off_status(&sys, &run), Outcome::Off);
        assert_eq!(press(&sys, &run), Outcome::On);
        assert_eq!(auth(&sys, "1-1"), "1");
        // The service removed the mark. USB still has to expose the video interface again.
        assert_eq!(off_status(&sys, &run), Outcome::None);
        let video = sys.join("bus/usb/devices/1-1/1-1:1.0");
        std::fs::create_dir(&video).unwrap();
        std::fs::write(video.join("bInterfaceClass"), "0e").unwrap();
        assert!(matches!(off_status(&sys, &run), Outcome::StillOn(_)));
        // (Written and read back as app_server reads it.)
        record(&run, 2, &Outcome::On).unwrap();
        assert_eq!(last(&run), Some((2, Outcome::On)));
    }

    #[test]
    fn both_cameras_must_be_accounted_for_before_reporting_off() {
        let root = crate::test_dir::new("camera-pair-");
        let (sys, run) = px13(root.path());
        let usb = sys.join("bus/usb/devices");
        // The second video device is also built in. At first its ID is unreadable.
        let second = usb.join("5-1");
        std::fs::write(second.join("removable"), "fixed").unwrap();
        std::fs::remove_file(second.join("idProduct")).unwrap();
        assert_eq!(press(&sys, &run), Outcome::StillOn(vec!["Logitech BRIO".into()]));
        assert_eq!((auth(&sys, "1-1").as_str(), auth(&sys, "5-1").as_str()), ("0", "1"));
        assert!(run.join("marks/1-1").exists());
        assert!(!run.join("marks/5-1").exists());

        // With one still on, another press must finish turning both off.
        std::fs::write(second.join("idProduct"), "085e").unwrap();
        assert_eq!(press(&sys, &run), Outcome::Off);
        assert_eq!((auth(&sys, "1-1").as_str(), auth(&sys, "5-1").as_str()), ("0", "0"));

        // Only the first camera comes back on. It must switch off again
        // at the next press, even if the second has since disappeared.
        read_only(&second.join("authorized"));
        assert_eq!(press(&sys, &run), Outcome::StillOff(vec!["Logitech BRIO".into()]));
        assert_eq!(auth(&sys, "1-1"), "1");
        assert!(run.join("marks/5-1").exists());
        std::fs::write(second.join("idProduct"), "0001").unwrap();
        assert_eq!(press(&sys, &run), Outcome::Unconfirmed(vec!["Logitech BRIO".into()]));
        assert_eq!(auth(&sys, "1-1"), "0");
        std::fs::write(sys.join("bus/usb/devices/1-1/authorized"), "1").unwrap();
        std::fs::rename(second, root.path().join("away")).unwrap();
        record(&run, 5, &press(&sys, &run)).unwrap();
        assert_eq!(auth(&sys, "1-1"), "0");
        assert_eq!(last(&run), Some((5, Outcome::Gone(vec!["Logitech BRIO".into()]))));
    }

    /// A camera the kernel won't let go of is named as still on, and
    /// isn't marked as Olo's to turn on; one that won't come back is named
    /// as still off and keeps its mark, so the next press tries again.
    #[test]
    fn a_camera_that_doesnt_switch_is_named() {
        let root = crate::test_dir::new("camera-stuck-");
        let (sys, run) = px13(root.path());
        // (The kernel says on and takes no write.)
        read_only(&sys.join("bus/usb/devices/1-1/authorized"));
        assert_eq!(press(&sys, &run), Outcome::StillOn(vec!["ASUS FHD webcam".into()]));
        assert!(!run.join("marks/1-1").exists());

        let root = crate::test_dir::new("camera-stuck-off-");
        let (sys, run) = px13(root.path());
        assert_eq!(press(&sys, &run), Outcome::Off);
        interfaces_gone(&sys, "1-1");
        read_only(&sys.join("bus/usb/devices/1-1/authorized"));
        assert!(matches!(press(&sys, &run), Outcome::StillOff(names) if names == ["ASUS FHD webcam"]));
        assert!(run.join("marks/1-1").exists(), "kept, to finish later");
    }

    /// Off, the camera module is swapped for another (or its ids can't be
    /// read): it isn't confirmed to be the one Olo turned off, so it stays
    /// off and is named. A camera gone from USB while off is named too,
    /// and should it come back on by itself it's turned off again.
    #[test]
    fn unconfirmed_or_gone_cameras_stay_off() {
        let root = crate::test_dir::new("camera-other-");
        let (sys, run) = px13(root.path());
        let cam = sys.join("bus/usb/devices/1-1");
        assert_eq!(press(&sys, &run), Outcome::Off);
        interfaces_gone(&sys, "1-1");
        std::fs::write(cam.join("idProduct"), "00ff\n").unwrap();
        assert_eq!(press(&sys, &run), Outcome::Unconfirmed(vec!["ASUS FHD webcam".into()]));
        assert_eq!(auth(&sys, "1-1"), "0");
        std::fs::remove_file(cam.join("idProduct")).unwrap();
        assert_eq!(press(&sys, &run), Outcome::Unconfirmed(vec!["ASUS FHD webcam".into()]));
        assert_eq!(auth(&sys, "1-1"), "0");

        let root = crate::test_dir::new("camera-gone-");
        let (sys, run) = px13(root.path());
        assert_eq!(press(&sys, &run), Outcome::Off);
        let cam = sys.join("bus/usb/devices/1-1");
        let away = root.path().join("away");
        std::fs::rename(&cam, &away).unwrap();
        assert_eq!(press(&sys, &run), Outcome::Gone(vec!["ASUS FHD webcam".into()]));
        // Back on the port, found again with the kernel's default (on).
        std::fs::rename(&away, &cam).unwrap();
        std::fs::write(cam.join("authorized"), "1\n").unwrap();
        assert_eq!(keep_off(&sys, &run), ["ASUS FHD webcam"]);
        assert_eq!(auth(&sys, "1-1"), "0");
    }

    /// What Olo turned off isn't known where its marks can't be read
    /// whole (a mark cut short, one that can't be read, a USB folder that
    /// is gone while marks are kept), or what the kernel says of a camera
    /// can't be read: the outcome is unread, nothing is switched and the
    /// marks stay. A mark being written (its own file) is no mark.
    #[test]
    fn what_isnt_known_is_left_alone() {
        let root = crate::test_dir::new("camera-marks-");
        let (sys, run) = px13(root.path());
        assert_eq!(press(&sys, &run), Outcome::Off);
        interfaces_gone(&sys, "1-1");
        let mark = run.join("marks/1-1");
        let whole = std::fs::read_to_string(&mark).unwrap();
        assert_eq!(whole, "3277:0059 0101\nASUS FHD webcam\n", "written whole: identity, then name");
        assert!(std::fs::read_dir(run.join("marks")).unwrap().flatten().all(|e| e.file_name() == "1-1"), "no half-written file left behind");

        for cut in ["", "3277:0059 0101\n", "\nASUS FHD webcam\n"] {
            std::fs::write(&mark, cut).unwrap();
            assert_eq!(press(&sys, &run), Outcome::Unread, "{cut:?}");
            assert_eq!(auth(&sys, "1-1"), "0");
            assert_eq!(std::fs::read_to_string(&mark).unwrap(), cut, "the mark stays");
        }
        std::fs::remove_file(&mark).unwrap();
        std::fs::create_dir(&mark).unwrap();
        assert_eq!(press(&sys, &run), Outcome::Unread, "a mark that can't be read");
        std::fs::remove_dir(&mark).unwrap();

        // USB gone from sysfs while a camera is marked off: not "none".
        std::fs::write(&mark, &whole).unwrap();
        let away = root.path().join("away");
        std::fs::rename(sys.join("bus/usb/devices"), &away).unwrap();
        assert_eq!(press(&sys, &run), Outcome::Unread);
        std::fs::rename(&away, sys.join("bus/usb/devices")).unwrap();

        // A camera whose state the kernel doesn't give isn't taken for on
        // or off.
        let file = sys.join("bus/usb/devices/1-1/authorized");
        std::fs::remove_file(&file).unwrap();
        assert_eq!(press(&sys, &run), Outcome::Unread);
        std::fs::write(&file, "0\n").unwrap();

        // A mark still being written is nobody's; the whole one is read.
        std::fs::write(run.join("marks/.5-5.part"), "3277:0059").unwrap();
        assert_eq!(press(&sys, &run), Outcome::On);
        assert!(!mark.exists(), "the mark goes once it is on");
    }

    /// A camera swapped for another of the same model (its serial number
    /// says so) is not the one Olo turned off: it's left as it is, off or
    /// on, even where it comes up on the same port.
    #[test]
    fn a_replacement_of_the_same_model_is_left_alone() {
        let root = crate::test_dir::new("camera-replaced-");
        let (sys, run) = px13(root.path());
        let cam = sys.join("bus/usb/devices/1-1");
        std::fs::write(cam.join("serial"), "CAM-A\n").unwrap();
        assert_eq!(press(&sys, &run), Outcome::Off);
        interfaces_gone(&sys, "1-1");

        // Still off, but another module's serial: the press names it.
        std::fs::write(cam.join("serial"), "CAM-B\n").unwrap();
        assert_eq!(press(&sys, &run), Outcome::Unconfirmed(vec!["ASUS FHD webcam".into()]));
        assert_eq!(auth(&sys, "1-1"), "0");

        // Plugged in on the port, on by the kernel's default: not turned off.
        std::fs::write(cam.join("authorized"), "1\n").unwrap();
        assert!(keep_off(&sys, &run).is_empty());
        assert_eq!(auth(&sys, "1-1"), "1");
    }

    /// USB that can't be read changes nothing and says so, never "on".
    #[test]
    fn unreadable_usb_is_unread() {
        let root = crate::test_dir::new("camera-unread-");
        let usb = root.path().join("sys/bus/usb/devices");
        std::fs::create_dir_all(usb.parent().unwrap()).unwrap();
        std::fs::write(&usb, "").unwrap();
        assert_eq!(press(&root.path().join("sys"), root.path()), Outcome::Unread);
    }
}
