//! Opening Passwords when the previous login left no agent. Only the
//! child that Session starts can receive its private connection.
use super::*;
use std::{
    ffi::CString,
    os::{
        fd::{AsRawFd, FromRawFd, OwnedFd},
        unix::ffi::OsStrExt,
    },
};

/// Called before binding any sockets. Keep window state for a local
/// fallback only. Never send it to a running instance.
pub(super) fn hand_off(args: &[String], inherited: bool, extra: bool, saved: &mut Option<String>) -> bool {
    if inherited || extra || !args.is_empty() || on_screen() || olo_kit::moving::claim() || !receiver::dormant() {
        return false;
    }
    let show = if std::env::var_os("OLO_RESTORE").is_some() {
        *saved = olo_kit::restored_state();
        let Some(state) = saved.as_ref().and_then(|s| serde_json::from_str::<Saved>(s).ok()) else { return false };
        state.window
    } else {
        true
    };
    let runtime = olo_xdg::runtime_dir();
    let display = olo_xdg::display_name();
    let socket = olo_protocol::services::socket_path(&runtime, &display);
    let until = Instant::now() + Duration::from_secs(3);
    let Ok(pid) = olo_protocol::services::start_passwords_if_wanted(&socket, until) else { return false };
    // A hidden copy leaves the agent asleep until a real launch.
    if !show {
        return true;
    }
    // The agent can still be starting. Watch before checking, without
    // starting the kit's watch thread before the kit sets its environment.
    let Ok(dir) = CString::new(runtime.as_os_str().as_bytes()) else { return false };
    // SAFETY: own the new descriptor until this launch ends.
    let fd = unsafe { libc::inotify_init1(libc::IN_CLOEXEC | libc::IN_NONBLOCK) };
    if fd < 0 {
        return false;
    }
    // SAFETY: fd is fresh, and dir is a terminated path.
    let watch = unsafe { OwnedFd::from_raw_fd(fd) };
    if unsafe { libc::inotify_add_watch(watch.as_raw_fd(), dir.as_ptr(), libc::IN_CREATE) } < 0 {
        return false;
    }
    let mut poll = libc::pollfd { fd, events: libc::POLLIN, revents: 0 };
    while let Some(left) = until.checked_duration_since(Instant::now()) {
        use std::io::ErrorKind;
        let timeout = match instance::open_service(APP_ID, pid, until) {
            Ok(taken) => return taken,
            // Session can replace a declining child after answering.
            // Nothing was written. Ask for the list once, never Start.
            Err(e) if e.kind() == ErrorKind::PermissionDenied => {
                let Ok(next) = olo_protocol::services::passwords_agent_pid(&socket, until) else { return false };
                return next != pid && instance::open_service(APP_ID, next, until).unwrap_or(false);
            }
            Err(e) if e.kind() == ErrorKind::NotFound => left,
            // bind creates the socket just before listen. No second
            // creation event marks that transition.
            Err(e) if e.kind() == ErrorKind::ConnectionRefused => left.min(Duration::from_millis(25)),
            Err(_) => return false,
        };
        let mut events = [0u8; 4096];
        // SAFETY: the watch stays open and the read fits in events.
        let n = unsafe { libc::poll(&mut poll, 1, timeout.as_millis().max(1) as i32) };
        if n < 0 || (n > 0 && unsafe { libc::read(fd, events.as_mut_ptr().cast(), events.len()) } <= 0) {
            break;
        }
    }
    false
}
