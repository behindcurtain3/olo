//! The login screen's password box goes on the main display, and moves
//! there, with the keyboard, when another display is made main. The
//! greeter runs on a headless app_server of the test's own with two
//! displays of different widths, so the width of the window holding the
//! password field says which display it is on. A stand-in for the login
//! daemon asks for a password and hears what was typed. Live: it needs
//! `olo-app-server` built beside `olo-greeter`.

#[path = "../../../tools/dev/test_child.rs"]
mod test_child;

use std::{
    io::{BufRead as _, BufReader, Read as _, Write as _},
    os::unix::net::{UnixListener, UnixStream},
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::mpsc,
    time::{Duration, Instant},
};

use olo_greet::{Event, PromptKind, Request as Login, Session, User, Way};
use olo_protocol::{Client, Reply, Request, SyntheticEvent};

/// The longest the test waits, all its waits together, before it is
/// called broken.
const HANG: Duration = Duration::from_secs(75);

/// The displays, as app_server names them, and their widths at 1×.
const FIRST: (&str, u64) = ("HEADLESS-1", 1280);
const SECOND: (&str, u64) = ("HEADLESS-2", 1440);

#[test]
#[ignore = "live: the greeter on two headless displays, with app_server built"]
fn the_password_box_and_the_keyboard_go_to_the_main_display() {
    let app_server = Path::new(env!("CARGO_BIN_EXE_olo-greeter")).with_file_name("olo-app-server");
    if !app_server.is_file() {
        println!("not tried: olo-app-server is missing beside olo-greeter. Run jato build -p app_server");
        return;
    }
    let deadline = Instant::now() + HANG;
    let dir = tempfile::Builder::new().prefix("gr").tempdir().unwrap();
    let (runtime, home) = (dir.path().join("run"), dir.path().join("home"));
    // The second display is main: not the one plugged in first.
    let desktop = Desktop::start(&app_server, &runtime, &home, SECOND.0, deadline);

    let login = dir.path().join("login.sock");
    let heard = stand_in(UnixListener::bind(&login).unwrap());
    let mut greeter = Command::new(env!("CARGO_BIN_EXE_olo-greeter"));
    greeter
        .env_clear()
        .env("PATH", std::env::var_os("PATH").unwrap_or_default())
        .env("HOME", &home)
        .env("TMPDIR", &runtime)
        .env("XDG_STATE_HOME", home.join("state"))
        .env("OLO_DATA", Path::new(env!("CARGO_MANIFEST_DIR")).join("../../data"))
        .env("OLO_LOGIN_SOCKET", &login)
        .env("OLO_POOL_PORT", "0")
        .env("DBUS_SYSTEM_BUS_ADDRESS", "unix:path=/nonexistent")
        .env("PULSE_SERVER", format!("unix:{}", runtime.join("no-sound").display()))
        .stdout(Stdio::null())
        .stderr(std::fs::File::create(dir.path().join("greeter.log")).unwrap());
    desktop.client(&mut greeter);
    let greeter = Running(greeter.spawn().expect("olo-greeter starts"), deadline);

    // (The greeter answers agents before it asks for anyone's password.)
    let said = |what: &str| heard.recv_timeout(deadline.saturating_duration_since(Instant::now())).unwrap_or_else(|_| panic!("the hang guard ended the wait for {what}"));
    assert_eq!(said("the greeter's login"), Heard::Begun);
    let panel_on = |display: (&str, u64)| {
        // (Asked again, each time waiting for its answer, until it says so:
        // the window has no event for what it shows.)
        while panel_width(&runtime, greeter.0.id(), deadline) != Some(display.1) {
            assert!(Instant::now() < deadline, "the hang guard ended the wait for the password box on {}", display.0);
        }
    };
    panel_on(SECOND);

    // Made main, the first display takes the password box, and what is
    // typed reaches it.
    desktop.make_main(FIRST.0);
    panel_on(FIRST);
    desktop.type_password("secret");
    assert_eq!(said("the typed password"), Heard::Answer("secret".into()));
}

/// What the stand-in for the login daemon heard.
#[derive(Debug, PartialEq)]
enum Heard {
    /// The greeter began logging someone in.
    Begun,
    Answer(String),
}

/// The login daemon's part: one person, one session, and a password asked
/// for as a login begins. What it hears comes on the channel returned.
fn stand_in(listener: UnixListener) -> mpsc::Receiver<Heard> {
    let (tx, heard) = mpsc::channel();
    std::thread::spawn(move || {
        let Ok((stream, _)) = listener.accept() else { return };
        let mut out = stream.try_clone().unwrap();
        for line in BufReader::new(stream).lines().map_while(Result::ok) {
            let event = match serde_json::from_str(&line) {
                Ok(Login::Users) => Event::Users { users: vec![User { name: "sam".into(), full_name: "Sam Example".into(), picture: None }] },
                Ok(Login::Sessions) => Event::Sessions { sessions: vec![Session { id: "olo".into(), name: "Olo".into(), command: vec!["true".into()], desktop_names: vec!["Olo".into()] }] },
                Ok(Login::Begin { .. }) => {
                    let _ = tx.send(Heard::Begun);
                    Event::Prompt { by: Way::Password, kind: PromptKind::Secret, text: "Password:".into() }
                }
                Ok(Login::Answer { text: Some(text) }) => {
                    let _ = tx.send(Heard::Answer(text));
                    continue;
                }
                _ => continue,
            };
            if writeln!(out, "{}", serde_json::to_string(&event).unwrap()).is_err() {
                return;
            }
        }
    });
    heard
}

/// The greeter can report the field on its new display before the
/// compositor gives that window the keyboard. Wait for focus too, or the
/// first keystrokes can still go to the window the field has left.
fn panel_width(runtime: &Path, pid: u32, deadline: Instant) -> Option<u64> {
    let mut socket = UnixStream::connect(runtime.join(format!("olo-menus-{pid}.sock"))).ok()?;
    socket.set_read_timeout(Some(deadline.saturating_duration_since(Instant::now()).max(Duration::from_millis(1)))).unwrap();
    socket.write_all(b"{\"tree\":true}\n").ok()?;
    socket.shutdown(std::net::Shutdown::Write).ok()?;
    let mut said = String::new();
    socket.read_to_string(&mut said).ok()?;
    let trees: serde_json::Value = serde_json::from_str(said.trim()).ok()?;
    let [a, b] = trees.as_array()?.as_slice() else { return None };
    let (active, other) = match (a["active"].as_bool()?, b["active"].as_bool()?) {
        (true, false) => (a, b),
        (false, true) => (b, a),
        _ => return None,
    };
    let password = |n: &serde_json::Value| n["role"] == "TextInput" && n["name"] == "Password";
    let mut fields = active["nodes"].as_array()?.iter().filter(|n| password(n));
    if fields.next()?["enabled"] != true || fields.next().is_some() || other["nodes"].as_array()?.iter().any(password) {
        return None;
    }
    active["width"].as_u64()
}

/// The greeter, ended and waited for when the test ends.
struct Running(Child, Instant);

impl Drop for Running {
    fn drop(&mut self) {
        let _ = self.0.kill();
        test_child::wait(&mut self.0, self.1);
    }
}

/// app_server on the two displays at 1×, drawing in software.
struct Desktop {
    child: Child,
    reader: Option<std::thread::JoinHandle<()>>,
    runtime: PathBuf,
    deadline: Instant,
}

impl Drop for Desktop {
    fn drop(&mut self) {
        let _ = self.child.kill();
        test_child::wait(&mut self.child, self.deadline);
        let _ = self.reader.take().unwrap().join();
    }
}

impl Desktop {
    /// With `main` the main display, and nothing that locks, blanks or
    /// sleeps.
    fn start(program: &Path, runtime: &Path, home: &Path, main: &str, deadline: Instant) -> Desktop {
        use std::os::unix::fs::DirBuilderExt as _;
        std::fs::DirBuilder::new().recursive(true).mode(0o700).create(runtime).unwrap();
        let config = home.join("config");
        std::fs::create_dir_all(config.join("olo")).unwrap();
        let settings = serde_json::json!({
            "power": { "display_off_minutes": 0, "sleep_minutes": 0, "lock_on_display_off": false },
            "screen_saver": { "enabled": false, "lock": false },
            "display": { "scale": 1.0, "main": main },
        });
        std::fs::write(config.join("olo/app_server.json"), settings.to_string()).unwrap();
        let mut command = Command::new(program);
        command
            .args(["--headless", &format!("{}x800,{}x900", FIRST.1, SECOND.1)])
            .env_clear()
            .env("PATH", std::env::var_os("PATH").unwrap_or_default())
            .env("HOME", home)
            .env("TMPDIR", runtime)
            .env("PULSE_SERVER", format!("unix:{}", runtime.join("no-sound").display()))
            .env("DBUS_SYSTEM_BUS_ADDRESS", "unix:path=/nonexistent")
            .env("MESA_SHADER_CACHE_DISABLE", "true")
            .env("OLO_POOL_PORT", "0")
            .env("XDG_RUNTIME_DIR", runtime)
            .env("XDG_CONFIG_HOME", &config)
            .env("XDG_STATE_HOME", home.join("desktop-state"))
            .env("XDG_DATA_HOME", home.join("desktop-data"))
            .env("OLO_REALTIME", "0")
            .env("RUST_LOG", "info")
            .stdout(Stdio::piped())
            .stderr(std::fs::File::create(runtime.with_file_name("app_server.log")).unwrap());
        software(&mut command);
        let mut child = command.spawn().expect("app_server starts");
        let out = child.stdout.take().unwrap();
        let (ready, listening) = mpsc::sync_channel(1);
        // (Its output read to the end, so that it never waits to write.)
        let reader = std::thread::spawn(move || {
            let mut ready = Some(ready);
            for line in BufReader::new(out).lines().map_while(Result::ok) {
                if line.contains("IPC listening")
                    && let Some(ready) = ready.take()
                {
                    let _ = ready.send(());
                }
            }
        });
        let desktop = Desktop { child, reader: Some(reader), runtime: runtime.to_owned(), deadline };
        listening.recv_timeout(deadline.saturating_duration_since(Instant::now())).expect("the hang guard ended the wait for app_server's socket");
        desktop
    }

    /// `command` as a program on this desktop.
    fn client(&self, command: &mut Command) {
        command.env("WAYLAND_DISPLAY", "wayland-1").env("XDG_RUNTIME_DIR", &self.runtime).env("OLO_SOCKET", self.runtime.join("olo-wayland-1.sock"));
        software(command);
    }

    fn request(&self, request: &Request) -> Reply {
        let client = Client::connect_to(&self.runtime.join("olo-wayland-1.sock")).unwrap();
        client.answers_within(self.deadline.saturating_duration_since(Instant::now()).max(Duration::from_millis(1))).request(request).unwrap()
    }

    /// `display` made main, as Preferences makes it.
    fn make_main(&self, display: &str) {
        let Reply::Settings { mut settings } = self.request(&Request::GetSettings) else { panic!("no settings") };
        settings.display.main = Some(display.to_owned());
        let reply = self.request(&Request::SetSettings { settings });
        assert!(matches!(reply, Reply::Ok), "{reply:?}");
    }

    /// `password` (small letters) typed and Return pressed, into whatever
    /// has the keyboard.
    fn type_password(&self, password: &str) {
        // (evdev's codes for the letters, by the keyboard's rows.)
        let rows = [(16, "qwertyuiop"), (30, "asdfghjkl"), (44, "zxcvbnm")];
        let code = |c: char| rows.iter().find_map(|(first, row)| row.find(c).map(|i| first + i as u32)).expect("a small letter");
        let keys = password.chars().map(code).chain([28]);
        let events = keys.flat_map(|key| [SyntheticEvent::Key { key, pressed: true }, SyntheticEvent::Key { key, pressed: false }]).collect();
        let reply = self.request(&Request::Synthetic { events });
        assert!(matches!(reply, Reply::Ok), "{reply:?}");
    }
}

/// Software drawing, for app_server and the kit's Vulkan: nothing the
/// test draws touches the person's GPU.
fn software(command: &mut Command) {
    command.env("OLO_HEADLESS_RENDERER", "software").env("LIBGL_ALWAYS_SOFTWARE", "1").env("GALLIUM_DRIVER", "llvmpipe").env("VK_LOADER_DRIVERS_SELECT", "lvp*").env("LP_NUM_THREADS", "2");
    if let Some(mesa) = ["/usr/share/glvnd/egl_vendor.d/50_mesa.json", "/etc/glvnd/egl_vendor.d/50_mesa.json"].into_iter().find(|p| Path::new(p).is_file()) {
        command.env("__EGL_VENDOR_LIBRARY_FILENAMES", mesa);
    }
}
