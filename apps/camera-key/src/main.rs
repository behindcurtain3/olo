//! olo-camera-key: the computer's own cameras off for every program at a
//! press of a laptop's camera key, and back on at the next
//! (`olo_system::camera`). Run as root by `olo-camera.service`, which Olo
//! Doctor installs.
//!
//! Only a press of the key itself turns the cameras back on. This service
//! reads the key from the keyboards' own device nodes and never from a
//! virtual device (one under `/sys/devices/virtual`: uinput, uhid), so a
//! program can't press it: the keys programs send (Wayland's virtual
//! keyboard, Olo's agent input) reach app_server and go no further, and
//! only root may make a virtual device. Nothing a session runs can ask
//! for the cameras: there's no polkit rule and no unit to start.
//!
//! The keys it reads:
//! - KEY_CAMERA_ACCESS_TOGGLE (589) from any keyboard that has it.
//! - An ASUS laptop's own keyboard ("N-KEY Device", USB 0b05): its camera
//!   key reaches the kernel once (an ASUS ProArt PX13's F10, 2026-12-12).
//!   Each press sends ASUS's report `5a 85 XX` on the keyboard's ASUS
//!   interface (XX the firmware's state, 10 and 01 in turn), hid-asus
//!   maps usage 0x85 to KEY_CAMERA, and with 0x85 in every report the HID
//!   layer sees no change after the first press, so the kernel repeats
//!   the first 30 times a second until F12 comes. So the service reads
//!   that interface (its hidraw node, root's) and takes a report as a
//!   press where its state byte is one of the two and isn't the last
//!   one's (a short, repeated or unknown report is none), and writes
//!   KEY_CAMERA's release to the keyboard's input device, which stops the
//!   repeating. That KEY_CAMERA is never a press: only the interface says
//!   the key was pressed. hidraw takes no input from a program: what's
//!   written to it goes to the keyboard.
//!
//! A device that hangs up gives no press (what was read from it with its
//! hang-up is dropped), and a node that another device takes while the
//! service holds the old one's is opened again as the new device.
//!
//! Presses are taken one at a time, each finished (switched, checked and
//! recorded in `/run/olo-camera/outcome`, which app_server shows) before
//! the next, so two quick presses switch twice. It sleeps in `poll`
//! between presses, and devices that come or go wake it (inotify on
//! `/dev` and `/dev/input`).

use std::{
    collections::BTreeMap,
    fs::File,
    io::{self, Read as _, Write as _},
    os::fd::{AsRawFd as _, FromRawFd as _, OwnedFd},
    path::{Path, PathBuf},
    process::ExitCode,
};

const EV_KEY: u16 = 1;
const KEY_CAMERA: u16 = 212;
const KEY_CAMERA_ACCESS_TOGGLE: u16 = 589;
/// ASUS's USB vendor id, and what hid-asus calls a laptop's own keyboard.
const ASUS: u32 = 0x0b05;
const N_KEY: &str = "N-KEY Device";
/// ASUS's own key report, the camera key's usage in it, and the two states
/// its third byte takes in turn.
const REPORT: u8 = 0x5a;
const CAMERA_USAGE: u8 = 0x85;
const STATES: [u8; 2] = [0x10, 0x01];
/// The start of the report descriptor of the keyboard's ASUS interface:
/// ASUS's usage page (0xff31), its usage 0x76, an application
/// collection, report 0x5a (an ASUS ProArt PX13's interface 0).
const DESCRIPTOR: &[u8] = &[0x06, 0x31, 0xff, 0x09, 0x76, 0xa1, 0x01, 0x85, 0x5a];
/// struct input_event on a 64-bit kernel: the time (16 bytes), type,
/// code, value.
const EVENT: usize = 24;

/// What a device node gives.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    /// A keyboard's input device: KEY_CAMERA_ACCESS_TOGGLE, and, on an
    /// ASUS laptop's own (`asus`), KEY_CAMERA.
    Keys { asus: bool },
    /// An ASUS laptop keyboard's ASUS interface (hidraw).
    Interface,
}

/// A device found: its node, what it gives, and the sysfs folder it is
/// (which says whether the node still is the device it was opened as).
#[derive(Debug, Clone)]
struct Found {
    node: PathBuf,
    kind: Kind,
    sys: PathBuf,
}

/// A device held open, and the last state its camera reports gave.
struct Held {
    file: File,
    kind: Kind,
    sys: PathBuf,
    state: Option<u8>,
}

/// Where the service looks: `/sys`, `/dev` and `/run/olo-camera`, or a
/// test's.
struct Roots {
    sys: PathBuf,
    dev: PathBuf,
    run: PathBuf,
}

fn read(path: &Path) -> Option<String> {
    std::fs::read_to_string(path).ok().map(|s| s.trim().to_owned())
}

/// Whether a sysfs folder (`real`, resolved) is a virtual device's.
fn is_virtual(sys: &Path, real: &Path) -> bool {
    real.strip_prefix(sys).map_or(true, |p| p.starts_with("devices/virtual"))
}

/// Whether an input device's `capabilities/key` (64-bit words in hex, the
/// highest first) has `key`.
fn has_key(bits: &str, key: u16) -> bool {
    let words: Vec<u64> = bits.split_whitespace().rev().filter_map(|w| u64::from_str_radix(w, 16).ok()).collect();
    words.get(key as usize / 64).is_some_and(|w| w >> (key % 64) & 1 == 1)
}

/// The USB device a sysfs folder is part of, and its vendor.
fn usb_vendor(sys: &Path, real: &Path) -> Option<u32> {
    let device = real.ancestors().take_while(|d| d.starts_with(sys) && *d != sys).find(|d| d.join("idVendor").is_file())?;
    u32::from_str_radix(&read(&device.join("idVendor"))?, 16).ok()
}

/// The camera key's devices there are now, physical ones only: each one's
/// node and what it gives.
fn find(roots: &Roots) -> Vec<Found> {
    let sys = roots.sys.canonicalize().unwrap_or_else(|_| roots.sys.clone());
    let mut found = Vec::new();
    for e in std::fs::read_dir(sys.join("class/input")).into_iter().flatten().flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        if !name.starts_with("event") {
            continue;
        }
        let Ok(real) = e.path().canonicalize() else { continue };
        let Some(input) = real.parent() else { continue };
        if is_virtual(&sys, &real) {
            continue;
        }
        let bits = read(&input.join("capabilities/key")).unwrap_or_default();
        let vendor = read(&input.join("id/vendor")).and_then(|v| u32::from_str_radix(&v, 16).ok());
        let asus = vendor == Some(ASUS) && read(&input.join("name")).is_some_and(|n| n.contains(N_KEY)) && has_key(&bits, KEY_CAMERA);
        if asus || has_key(&bits, KEY_CAMERA_ACCESS_TOGGLE) {
            found.push(Found { node: roots.dev.join("input").join(&name), kind: Kind::Keys { asus }, sys: input.to_owned() });
        }
    }
    for e in std::fs::read_dir(sys.join("class/hidraw")).into_iter().flatten().flatten() {
        let Ok(hid) = e.path().join("device").canonicalize() else { continue };
        if !is_virtual(&sys, &hid) && usb_vendor(&sys, &hid) == Some(ASUS) && std::fs::read(hid.join("report_descriptor")).is_ok_and(|d| d.starts_with(DESCRIPTOR)) {
            found.push(Found { node: roots.dev.join(e.file_name()), kind: Kind::Interface, sys: hid });
        }
    }
    found
}

/// Opens a node as the service does: not blocking, and writable for an
/// ASUS keyboard's input device (its release written there).
fn open_node(node: &Path, kind: Kind) -> io::Result<File> {
    use std::os::unix::fs::OpenOptionsExt as _;
    std::fs::OpenOptions::new().read(true).write(kind == Kind::Keys { asus: true }).custom_flags(libc::O_NONBLOCK | libc::O_CLOEXEC).open(node)
}

/// Tells the kernel the camera key is let go, on the keyboard's input
/// device (a device takes events written to it as its own): its
/// repeating stops.
fn release_camera(device: &mut File) -> io::Result<()> {
    fn event(kind: u16, code: u16, value: i32) -> [u8; EVENT] {
        let mut e = [0u8; EVENT];
        e[16..18].copy_from_slice(&kind.to_ne_bytes());
        e[18..20].copy_from_slice(&code.to_ne_bytes());
        e[20..24].copy_from_slice(&value.to_ne_bytes());
        e
    }
    let mut events = [0u8; 2 * EVENT];
    events[..EVENT].copy_from_slice(&event(EV_KEY, KEY_CAMERA, 0));
    events[EVENT..].copy_from_slice(&event(0, 0, 0));
    device.write_all(&events)
}

/// What reading a device gave: presses, and whether it's gone.
#[derive(Default)]
struct Read {
    presses: usize,
    gone: bool,
}

/// Reads all a device has now. A device that is gone gives no press: what
/// came with its hang-up is dropped.
fn read_device(held: &mut Held) -> Read {
    let mut got = Read::default();
    let mut buf = [0u8; 64 * EVENT];
    loop {
        let n = match held.file.read(&mut buf) {
            Ok(0) => {
                got.gone = true;
                break;
            }
            Ok(n) => n,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => break,
            Err(_) => {
                got.gone = true;
                break;
            }
        };
        match held.kind {
            Kind::Interface => {
                // (One report a read. Its state byte is a press where it
                // is one of the two and not the one before: a short
                // report, an unknown state or a repeat is no press.)
                if n >= 3 && buf[0] == REPORT && buf[1] == CAMERA_USAGE && STATES.contains(&buf[2]) && held.state != Some(buf[2]) {
                    held.state = Some(buf[2]);
                    got.presses += 1;
                }
            }
            Kind::Keys { asus } => {
                for e in buf[..n].as_chunks::<EVENT>().0 {
                    let (kind, code) = (u16::from_ne_bytes([e[16], e[17]]), u16::from_ne_bytes([e[18], e[19]]));
                    let value = i32::from_ne_bytes([e[20], e[21], e[22], e[23]]);
                    match (kind, code, value) {
                        (EV_KEY, KEY_CAMERA_ACCESS_TOGGLE, 1) => got.presses += 1,
                        // (An ASUS keyboard's KEY_CAMERA is only let go, to
                        // stop its repeating: the press is its interface's.)
                        (EV_KEY, KEY_CAMERA, 1 | 2) if asus => match release_camera(&mut held.file) {
                            Ok(()) => {}
                            Err(e) if e.raw_os_error() == Some(libc::ENODEV) => got.gone = true,
                            Err(e) => eprintln!("the camera key's release can't be written: {e}"),
                        },
                        _ => {}
                    }
                }
            }
        }
        if got.gone {
            break;
        }
    }
    if got.gone {
        got.presses = 0;
    }
    got
}

/// Watches `dev` and `dev/input` for nodes that come.
fn watch_nodes(dev: &Path) -> io::Result<File> {
    use std::{ffi::CString, os::unix::ffi::OsStrExt as _};
    // SAFETY: inotify_init1 has no preconditions.
    let fd = unsafe { libc::inotify_init1(libc::IN_CLOEXEC | libc::IN_NONBLOCK) };
    if fd < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: just made, and owned by nothing else.
    let file = unsafe { File::from_raw_fd(fd) };
    for dir in [dev.to_owned(), dev.join("input")] {
        let path = CString::new(dir.as_os_str().as_bytes()).map_err(io::Error::other)?;
        // SAFETY: a descriptor of ours and a terminated path.
        unsafe { libc::inotify_add_watch(fd, path.as_ptr(), libc::IN_CREATE | libc::IN_ONLYDIR) };
    }
    Ok(file)
}

/// The service: presses read from the devices there are (and those that
/// come), each switched and recorded before the next. Returns when
/// `stop` (a test's) hangs up.
fn serve(roots: &Roots, open: &mut dyn FnMut(&Path, Kind) -> io::Result<File>, stop: Option<OwnedFd>) -> io::Result<()> {
    let mut nodes = watch_nodes(&roots.dev)?;
    let mut devices: BTreeMap<PathBuf, Held> = BTreeMap::new();
    let mut pressed = olo_system::camera::last(&roots.run).map_or(0, |(n, _)| n);
    let mut look = true;
    let mut buf = [0u8; 4096];
    loop {
        if look {
            look = false;
            for name in olo_system::camera::keep_off(&roots.sys, &roots.run) {
                eprintln!("{name}: back on by itself, turned off again");
            }
            let found = find(roots);
            // (A node another device took is the old one's no more.)
            devices.retain(|node, held| found.iter().any(|f| &f.node == node && f.sys == held.sys));
            for Found { node, kind, sys } in found {
                if devices.contains_key(&node) {
                    continue;
                }
                match open(&node, kind) {
                    Ok(file) => {
                        eprintln!("reading the camera key from {} ({kind:?})", node.display());
                        devices.insert(node, Held { file, kind, sys, state: None });
                    }
                    Err(e) => eprintln!("{} can't be read: {e}", node.display()),
                }
            }
        }
        let mut fds = vec![libc::pollfd { fd: nodes.as_raw_fd(), events: libc::POLLIN, revents: 0 }, libc::pollfd { fd: stop.as_ref().map_or(-1, |s| s.as_raw_fd()), events: libc::POLLIN, revents: 0 }];
        fds.extend(devices.values().map(|h| libc::pollfd { fd: h.file.as_raw_fd(), events: libc::POLLIN, revents: 0 }));
        // SAFETY: poll on our own descriptors, for as long as the call.
        if unsafe { libc::poll(fds.as_mut_ptr(), fds.len() as libc::nfds_t, -1) } < 0 {
            let e = io::Error::last_os_error();
            if e.kind() == io::ErrorKind::Interrupted {
                continue;
            }
            return Err(e);
        }
        if fds[1].revents != 0 {
            return Ok(());
        }
        if fds[0].revents != 0 {
            while nodes.read(&mut buf).is_ok_and(|n| n > 0) {}
            look = true;
        }
        let mut presses = 0;
        let mut gone = Vec::new();
        for ((node, held), fd) in devices.iter_mut().zip(&fds[2..]) {
            if fd.revents == 0 {
                continue;
            }
            let got = read_device(held);
            presses += got.presses;
            if got.gone {
                gone.push(node.clone());
            }
        }
        for node in gone {
            eprintln!("{} went", node.display());
            devices.remove(&node);
            look = true;
        }
        for _ in 0..presses {
            pressed += 1;
            let outcome = olo_system::camera::press(&roots.sys, &roots.run);
            eprintln!("camera key, press {pressed}: {outcome:?}");
            if let Err(e) = olo_system::camera::record(&roots.run, pressed, &outcome) {
                eprintln!("the outcome can't be written: {e}");
            }
        }
    }
}

fn main() -> ExitCode {
    olo_crash::install();
    if std::env::args().len() > 1 {
        eprintln!("usage: olo-camera-key (run by olo-camera.service)");
        return ExitCode::from(2);
    }
    let roots = Roots { sys: "/sys".into(), dev: "/dev".into(), run: olo_system::camera::RUN.into() };
    match serve(&roots, &mut open_node, None) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("olo-camera-key: {e}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
#[path = "../../../tools/dev/test_dir.rs"]
mod test_dir;

#[cfg(test)]
mod tests {
    use super::*;
    use olo_system::camera::Outcome;
    use std::{
        collections::VecDeque,
        sync::{Arc, Mutex, mpsc},
        time::{Duration, Instant},
    };

    /// A pair of connected sockets that keep each write apart, as a
    /// device node gives one report (or one batch of events) a read:
    /// the service's end, and the device's.
    fn node() -> (File, File) {
        let mut pair = [0; 2];
        // SAFETY: a new socket pair, ours.
        assert_eq!(unsafe { libc::socketpair(libc::AF_UNIX, libc::SOCK_SEQPACKET | libc::SOCK_CLOEXEC, 0, pair.as_mut_ptr()) }, 0);
        // SAFETY: just made, each owned once.
        let (ours, theirs) = unsafe { (File::from_raw_fd(pair[0]), File::from_raw_fd(pair[1])) };
        // SAFETY: a descriptor of ours.
        unsafe { libc::fcntl(ours.as_raw_fd(), libc::F_SETFL, libc::O_NONBLOCK) };
        (ours, theirs)
    }

    fn key(code: u16, value: i32) -> Vec<u8> {
        let mut e = vec![0u8; EVENT];
        e[16..18].copy_from_slice(&EV_KEY.to_ne_bytes());
        e[18..20].copy_from_slice(&code.to_ne_bytes());
        e[20..24].copy_from_slice(&value.to_ne_bytes());
        e
    }

    fn w(root: &Path, path: &str, content: &[u8]) {
        let p = root.join(path);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, content).unwrap();
    }

    /// An input device's sysfs folder and its class link.
    fn input(root: &Path, at: &str, event: &str, name: &str, vendor: &str, bits: &str) {
        let dir = root.join("sys").join(at);
        w(&dir, "name", format!("{name}\n").as_bytes());
        w(&dir, "id/vendor", format!("{vendor}\n").as_bytes());
        w(&dir, "capabilities/key", format!("{bits}\n").as_bytes());
        std::fs::create_dir_all(dir.join(event)).unwrap();
        std::fs::create_dir_all(root.join("sys/class/input")).unwrap();
        std::os::unix::fs::symlink(dir.join(event), root.join("sys/class/input").join(event)).unwrap();
    }

    /// A keyboard's ASUS interface under `usb` (a USB device's folder in
    /// sysfs), linked as `hidraw1`'s device.
    fn asus_interface(root: &Path, usb: &str) {
        w(root, &format!("sys/{usb}/idVendor"), b"0b05\n");
        let hid = root.join(format!("sys/{usb}/{}:1.0/0003:0B05:19B6.0001", usb.rsplit('/').next().unwrap()));
        w(&hid, "report_descriptor", &[0x06, 0x31, 0xff, 0x09, 0x76, 0xa1, 0x01, 0x85, 0x5a, 0x19, 0x00]);
        let link = root.join("sys/class/hidraw/hidraw1/device");
        std::fs::create_dir_all(link.parent().unwrap()).unwrap();
        let _ = std::fs::remove_file(&link);
        std::os::unix::fs::symlink(hid, link).unwrap();
    }

    /// An ASUS ProArt PX13 (its camera module, its keyboard's ASUS
    /// interface and input device), another laptop keyboard with the
    /// toggle, and a virtual keyboard with the toggle, as a program
    /// could make through uinput if it were root.
    fn machine(root: &Path) {
        w(root, "sys/bus/usb/devices/1-1/removable", b"fixed\n");
        w(root, "sys/bus/usb/devices/1-1/authorized", b"1\n");
        w(root, "sys/bus/usb/devices/1-1/product", b"ASUS FHD webcam\n");
        w(root, "sys/bus/usb/devices/1-1/idVendor", b"3277\n");
        w(root, "sys/bus/usb/devices/1-1/idProduct", b"0059\n");
        w(root, "sys/bus/usb/devices/1-1/1-1:1.0/bInterfaceClass", b"0e\n");
        let usb = "devices/pci0000:00/usb3/3-3";
        asus_interface(root, usb);
        // (KEY_CAMERA, 212: bit 20 of the fourth word.)
        input(root, &format!("{usb}/3-3:1.2/0003:0B05:19B6.0003/input/input12"), "event5", "ASUSTeK Computer Inc. N-KEY Device", "0b05", "100000 0 0 0");
        // (KEY_CAMERA_ACCESS_TOGGLE, 589: bit 13 of the tenth word.)
        let toggle = "2000 0 0 0 0 0 0 0 0 0";
        input(root, "devices/platform/i8042/serio0/input/input3", "event3", "AT Translated Set 2 keyboard", "0001", toggle);
        input(root, "devices/virtual/input/input30", "event30", "a program's keyboard", "0001", toggle);
        // A keyboard that never advertised the toggle.
        input(root, "devices/platform/i8042/serio1/input/input4", "event4", "A plain keyboard", "0001", "0 0 0 0 0 0 0 0 0 0");
        std::fs::create_dir_all(root.join("dev/input")).unwrap();
        std::fs::create_dir_all(root.join("run")).unwrap();
    }

    /// What the service reads from a held device made of `kind` and one
    /// end of a socket pair: the service's side, and the device's.
    fn held(kind: Kind) -> (Held, File) {
        let (ours, theirs) = node();
        (Held { file: ours, kind, sys: PathBuf::new(), state: None }, theirs)
    }

    /// What counts as a press, read from the devices' own bytes: only an
    /// ASUS interface's report (a state byte that is one of the two and
    /// isn't the one before) or a keyboard's toggle going down; never an
    /// ASUS keyboard's KEY_CAMERA (it is let go, for the kernel to stop
    /// repeating it) nor the service's own release; nothing from a
    /// device that hangs up with it.
    #[test]
    fn only_a_keyboards_own_reports_are_presses() {
        let presses = |held: &mut Held| read_device(held).presses;

        let (mut hid, mut dev) = held(Kind::Interface);
        for (report, presses_for_it) in [
            (vec![0x5a, 0x85], 0),             // short: no state byte
            (vec![0x5a, 0x85, 0x55, 0, 0, 0], 0),  // a state it never has
            (vec![0x5a, 0x86, 0x10, 0, 0, 0], 0),  // another key's usage
            (vec![0x5b, 0x85, 0x10, 0, 0, 0], 0),  // another report
            (vec![0x5a, 0x85, 0x10, 0, 0, 0], 1),  // the first press
            (vec![0x5a, 0x85, 0x10, 0, 0, 0], 0),  // the same state again: a repeat
            (vec![0x5a, 0x85, 0x01, 0, 0, 0], 1),  // the next press
            (vec![0x5a, 0x85, 0x10, 0, 0, 0], 1),  // and the one after
        ] {
            dev.write_all(&report).unwrap();
            assert_eq!(presses(&mut hid), presses_for_it, "{report:02x?}");
        }

        // An ASUS keyboard's input device: KEY_CAMERA down and repeating
        // is never a press, only let go; its own release (value 0, as
        // the kernel gives the service's write back) is nothing.
        let (mut keys, mut dev) = held(Kind::Keys { asus: true });
        dev.write_all(&[key(KEY_CAMERA, 1), key(KEY_CAMERA, 2), key(KEY_CAMERA, 0)].concat()).unwrap();
        assert_eq!(presses(&mut keys), 0);
        let mut back = [0u8; 2 * EVENT];
        dev.read_exact(&mut back).unwrap();
        assert_eq!((u16::from_ne_bytes([back[18], back[19]]), i32::from_ne_bytes([back[20], back[21], back[22], back[23]])), (KEY_CAMERA, 0));

        // The toggle: down is a press; its repeat and its release aren't;
        // any other key isn't, from a keyboard that has it or not.
        let (mut toggle, mut dev) = held(Kind::Keys { asus: false });
        dev.write_all(&[key(KEY_CAMERA_ACCESS_TOGGLE, 1), key(KEY_CAMERA_ACCESS_TOGGLE, 2), key(KEY_CAMERA_ACCESS_TOGGLE, 0), key(KEY_CAMERA, 1), key(587, 1), key(588, 1)].concat()).unwrap();
        assert_eq!(presses(&mut toggle), 1);

        // A device that hangs up with a press in its last read: the
        // press isn't taken.
        let (mut hid, mut dev) = held(Kind::Interface);
        dev.write_all(&[0x5a, 0x85, 0x10, 0, 0, 0]).unwrap();
        drop(dev);
        let got = read_device(&mut hid);
        assert!(got.gone && got.presses == 0);
        let (mut toggle, mut dev) = held(Kind::Keys { asus: false });
        dev.write_all(&key(KEY_CAMERA_ACCESS_TOGGLE, 1)).unwrap();
        drop(dev);
        let got = read_device(&mut toggle);
        assert!(got.gone && got.presses == 0);
    }

    /// The service on a machine of its own, and the waits on it, all by
    /// one deadline (a hang guard, not a timing).
    struct Running {
        root: PathBuf,
        ends: BTreeMap<&'static str, VecDeque<File>>,
        asked: Arc<Mutex<Vec<PathBuf>>>,
        got: mpsc::Receiver<(u64, Outcome)>,
        stop: Option<OwnedFd>,
        done: mpsc::Receiver<io::Result<()>>,
        deadline: Instant,
    }

    impl Running {
        /// Starts the service with `nodes` (names under `dev`, a device end
        /// each, in the order they're opened).
        fn start(root: &Path, nodes: &[&'static str]) -> Running {
            let roots = Roots { sys: root.join("sys"), dev: root.join("dev"), run: root.join("run") };
            let waiting: Arc<Mutex<BTreeMap<PathBuf, VecDeque<File>>>> = Default::default();
            let asked: Arc<Mutex<Vec<PathBuf>>> = Default::default();
            let mut ends = BTreeMap::new();
            for &name in nodes {
                let (ours, theirs) = node();
                waiting.lock().unwrap().entry(roots.dev.join(name)).or_default().push_back(ours);
                ends.entry(name).or_insert_with(VecDeque::new).push_back(theirs);
            }
            let (w2, a2) = (waiting, asked.clone());
            let mut open = move |node: &Path, _: Kind| {
                a2.lock().unwrap().push(node.to_owned());
                w2.lock().unwrap().get_mut(node).and_then(VecDeque::pop_front).ok_or_else(|| io::Error::from(io::ErrorKind::NotFound))
            };
            let (outcomes, got) = mpsc::channel();
            olo_system::camera::watch(&roots.run, None, move |n, o| outcomes.send((n, o)).is_ok()).unwrap();
            let mut stop = [0; 2];
            // SAFETY: a new pipe, ours.
            assert_eq!(unsafe { libc::pipe2(stop.as_mut_ptr(), libc::O_CLOEXEC) }, 0);
            // SAFETY: just made, each owned once.
            let (stop_rx, stop_tx) = unsafe { (OwnedFd::from_raw_fd(stop[0]), OwnedFd::from_raw_fd(stop[1])) };
            let (done_tx, done) = mpsc::channel();
            std::thread::spawn(move || _ = done_tx.send(serve(&roots, &mut open, Some(stop_rx))));
            Running { root: root.to_owned(), ends, asked, got, stop: Some(stop_tx), done, deadline: Instant::now() + Duration::from_secs(60) }
        }

        fn left(&self) -> Duration {
            self.deadline.saturating_duration_since(Instant::now())
        }

        /// The device's end of the next opening of `name`.
        fn end(&mut self, name: &str) -> File {
            self.ends.get_mut(name).and_then(VecDeque::pop_front).expect("an end not used yet")
        }

        /// The outcome of press `n`, every press before it done. (Quick
        /// presses may be told only by the last.)
        fn outcome(&self, n: u64) -> Outcome {
            loop {
                let (at, outcome) = self.got.recv_timeout(self.left()).expect("an outcome before the hang guard");
                assert!(at <= n, "press {at} came before press {n}: {outcome:?}");
                if at == n {
                    return outcome;
                }
            }
        }

        /// What the device end gets from the service, by the deadline.
        fn read_exact(&self, device: &mut File, buf: &mut [u8]) {
            let mut at = 0;
            while at < buf.len() {
                let mut fd = libc::pollfd { fd: device.as_raw_fd(), events: libc::POLLIN, revents: 0 };
                // SAFETY: poll on a descriptor of ours, for as long as the call.
                let ready = unsafe { libc::poll(&mut fd, 1, self.left().as_millis().min(i32::MAX as u128) as i32) };
                assert!(ready > 0, "what the service writes, before the hang guard");
                at += device.read(&mut buf[at..]).unwrap();
            }
        }

        fn camera(&self) -> String {
            std::fs::read_to_string(self.root.join("sys/bus/usb/devices/1-1/authorized")).unwrap().trim().to_owned()
        }

        /// Stops the service, by the deadline, and says which nodes it opened.
        fn finish(mut self) -> Vec<PathBuf> {
            drop(self.stop.take());
            self.done.recv_timeout(self.left()).expect("the service to stop before the hang guard").unwrap();
            self.asked.lock().unwrap().clone()
        }
    }

    /// The camera key read from the keyboards themselves, never a virtual
    /// one nor one that doesn't have it; two quick presses switch twice;
    /// an ASUS keyboard's KEY_CAMERA gets its release and is no press; a
    /// keyboard that goes and comes back is read again.
    #[test]
    fn only_the_keyboards_own_presses_switch_the_cameras() {
        let scratch = test_dir::new("camera-key-");
        machine(scratch.path());
        let mut run = Running::start(scratch.path(), &["input/event5", "input/event3", "hidraw1", "hidraw1"]);
        let report = [0x5a, 0x85, 0x10, 0, 0, 0];
        let other = [0x5a, 0x85, 0x01, 0, 0, 0];

        // Two quick presses on the PX13's ASUS interface, both written
        // before the service reads either: off, then on.
        let mut hid = run.end("hidraw1");
        hid.write_all(&report).unwrap();
        hid.write_all(&other).unwrap();
        assert_eq!(run.outcome(2), Outcome::On, "off at the first, on at the second");
        assert_eq!(run.camera(), "1");

        // The PX13's own KEY_CAMERA (the kernel's first, repeated): its
        // release written back.
        let mut keys = run.end("input/event5");
        keys.write_all(&[key(KEY_CAMERA, 1), key(KEY_CAMERA, 2)].concat()).unwrap();
        let mut back = [0u8; 2 * EVENT];
        run.read_exact(&mut keys, &mut back);
        assert_eq!((u16::from_ne_bytes([back[18], back[19]]), i32::from_ne_bytes([back[20], back[21], back[22], back[23]])), (KEY_CAMERA, 0));

        // The other laptop keyboard's toggle: a press.
        let mut toggle = run.end("input/event3");
        toggle.write_all(&key(KEY_CAMERA_ACCESS_TOGGLE, 1)).unwrap();
        toggle.write_all(&key(KEY_CAMERA_ACCESS_TOGGLE, 0)).unwrap();
        assert_eq!(run.outcome(3), Outcome::Off, "the KEY_CAMERA before it was no press");

        // The ASUS keyboard gone (its interface hangs up) and back: read
        // again, and its press turns the camera back on.
        drop(hid);
        let mut hid = run.end("hidraw1");
        // (A press may come before the service has opened it again: it
        // waits in the node, as the kernel keeps it.)
        hid.write_all(&report).unwrap();
        assert_eq!(run.outcome(4), Outcome::On);
        assert_eq!(run.camera(), "1");

        let asked = run.finish();
        assert!(!asked.iter().any(|n| n.ends_with("event30")), "the virtual keyboard is never read: {asked:?}");
        assert!(!asked.iter().any(|n| n.ends_with("event4")), "a keyboard without the key is never read: {asked:?}");
        assert_eq!(asked.iter().filter(|n| n.ends_with("hidraw1")).count(), 2, "the interface opened again after it went");
    }

    /// A node that another device takes (the keyboard's interface comes
    /// back as another USB device under the same name before the service
    /// saw the old one hang up) is opened again as the new device: its
    /// first report is a press, though the old one's last said the same.
    #[test]
    fn a_node_another_device_takes_is_opened_again() {
        let scratch = test_dir::new("camera-key-node-");
        machine(scratch.path());
        let mut run = Running::start(scratch.path(), &["input/event5", "input/event3", "hidraw1", "hidraw1"]);
        let report = [0x5a, 0x85, 0x10, 0, 0, 0];

        let mut old = run.end("hidraw1");
        old.write_all(&report).unwrap();
        assert_eq!(run.outcome(1), Outcome::Off);

        // `hidraw1` is another USB device now; a node's coming wakes the service.
        asus_interface(scratch.path(), "devices/pci0000:00/usb3/3-4");
        let mut new = run.end("hidraw1");
        w(scratch.path(), "dev/hidraw7", b"");
        new.write_all(&report).unwrap();
        assert_eq!(run.outcome(2), Outcome::On, "the first report of the device that took the node");

        let asked = run.finish();
        assert_eq!(asked.iter().filter(|n| n.ends_with("hidraw1")).count(), 2, "{asked:?}");
        drop((old, new));
    }
}
