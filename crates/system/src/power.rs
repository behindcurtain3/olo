//! logind: restart, shut down, sleep, and inhibitor locks (what keeps the
//! machine awake while caffeinated).

use std::os::fd::OwnedFd;

use crate::{Result, bus};

const DEST: &str = "org.freedesktop.login1";
const PATH: &str = "/org/freedesktop/login1";
const MANAGER: &str = "org.freedesktop.login1.Manager";

fn manager(method: &str) -> Result<()> {
    // `interactive`: let polkit ask if the policy wants a password.
    bus::call::<_, ()>(bus::system()?, DEST, PATH, MANAGER, method, &(true,))
}

pub fn reboot() -> Result<()> {
    manager("Reboot")
}

pub fn power_off() -> Result<()> {
    manager("PowerOff")
}

/// Restart at once (the power button held: `PowerAction::RestartNow`):
/// Olo's helper unit (`olo-power-now@reboot.service`, which the person at
/// the computer may start without a password: `systemctl --force reboot`,
/// programs ended, disks written out, no orderly stop), else as
/// [`reboot`] if it isn't installed or isn't let.
pub fn reboot_now() -> Result<()> {
    at_once("reboot").or_else(|e| {
        tracing::info!("power: Olo's helper didn't restart at once ({e}): restarting in order");
        reboot()
    })
}

/// Shut down at once, as [`reboot_now`] restarts.
pub fn power_off_now() -> Result<()> {
    at_once("poweroff").or_else(|e| {
        tracing::info!("power: Olo's helper didn't shut down at once ({e}): shutting down in order");
        power_off()
    })
}

fn at_once(what: &str) -> Result<()> {
    crate::systemd::start_stop(&format!("olo-power-now@{what}.service"), true)
}

/// Olo's helper for restarting and shutting down at once is installed
/// (Olo Doctor's "power-now").
pub fn helper_installed() -> bool {
    std::path::Path::new(olo_protocol::power_button::HELPER_UNIT_PATH).exists()
}

pub fn suspend() -> Result<()> {
    manager("Suspend")
}

/// An inhibitor lock; dropping it releases the lock.
#[derive(Debug)]
pub struct Inhibitor(#[allow(dead_code)] OwnedFd);

fn inhibit_on(conn: &zbus::blocking::Connection, what: &str, who: &str, why: &str, block: bool) -> Result<Inhibitor> {
    let mode = if block { "block" } else { "delay" };
    let fd: zvariant::OwnedFd = bus::call(conn, DEST, PATH, MANAGER, "Inhibit", &(what, who, why, mode))?;
    Ok(Inhibitor(fd.into()))
}

/// Take an inhibitor lock. `what` is a colon-separated list from
/// "shutdown", "sleep", "idle", "handle-lid-switch", …; `block` stops the
/// action outright, otherwise it is only delayed.
pub fn inhibit(what: &str, who: &str, why: &str, block: bool) -> Result<Inhibitor> {
    inhibit_on(bus::system()?, what, who, why, block)
}

/// Holds logind's `handle-lid-switch` inhibitor while an external display
/// is connected.
#[derive(Debug, Default)]
pub struct LidSwitch {
    held: Option<Inhibitor>,
}

impl LidSwitch {
    pub fn held(&self) -> bool {
        self.held.is_some()
    }

    /// Hold or release the inhibitor. `renew` replaces a lock logind may
    /// have dropped; a failed renewal keeps the old lock.
    pub fn sync(&mut self, wanted: bool, renew: bool) -> Result<()> {
        if !wanted {
            self.held = None;
            return Ok(());
        }
        self.sync_on(bus::system()?, renew)
    }

    fn sync_on(&mut self, conn: &zbus::blocking::Connection, renew: bool) -> Result<()> {
        if self.held.is_none() || renew {
            self.held = Some(inhibit_on(conn, "handle-lid-switch", "Olo", "An external display is connected", true)?);
        }
        Ok(())
    }
}

/// What logind tells the session.
#[derive(Debug)]
pub enum LoginEvent {
    /// The machine is about to sleep. Suspend waits (up to logind's
    /// InhibitDelayMaxSec) until the guard is dropped: lock the screen first.
    Sleeping(Option<Inhibitor>),
    /// Back from sleep.
    Woke,
    /// `loginctl lock-session` and friends. (Unlock requests are ignored:
    /// only the password or a fingerprint unlocks.)
    Lock,
}

/// Our logind session: the one this process is in, else the user's
/// graphical one.
fn session_path(conn: &zbus::blocking::Connection) -> Result<zvariant::OwnedObjectPath> {
    bus::call(conn, DEST, PATH, MANAGER, "GetSessionByPID", &(std::process::id(),)).or_else(|_| {
        let (_, path): (String, zvariant::OwnedObjectPath) = bus::property(conn, DEST, "/org/freedesktop/login1/user/self", "org.freedesktop.login1.User", "Display")?;
        Ok(path)
    })
}

/// Watch logind on two threads (sleep, and the session's lock requests),
/// calling `on` for each event. Holds a sleep delay lock between sleeps.
pub fn watch_login(on: impl Fn(LoginEvent) + Send + Sync + 'static) -> Result<()> {
    let conn = bus::system()?;
    let on = std::sync::Arc::new(on);
    let manager = zbus::blocking::Proxy::new(conn, DEST, PATH, MANAGER)?;
    let mut sleeps = manager.receive_signal("PrepareForSleep")?;
    let delay = || inhibit("sleep", "Olo", "Locking the screen", false).ok();
    let mut guard = delay();
    let sleep_on = on.clone();
    std::thread::Builder::new().name("logind-sleep".into()).spawn(move || {
        for msg in sleeps.by_ref() {
            let Ok(start) = msg.body().deserialize::<bool>() else { continue };
            if start {
                sleep_on(LoginEvent::Sleeping(guard.take()));
            } else {
                guard = delay();
                sleep_on(LoginEvent::Woke);
            }
        }
    })?;
    let session = session_path(conn)?;
    let proxy = zbus::blocking::Proxy::new(conn, DEST, session, "org.freedesktop.login1.Session")?;
    let mut locks = proxy.receive_signal("Lock")?;
    std::thread::Builder::new().name("logind-lock".into()).spawn(move || {
        for _ in locks.by_ref() {
            on(LoginEvent::Lock);
        }
    })?;
    Ok(())
}

/// `woke` called each time the computer is back from sleep (logind's
/// `PrepareForSleep(false)`), on a thread of its own; nothing is held
/// back meanwhile (no inhibitor).
pub fn watch_wake(woke: impl Fn() + Send + 'static) -> Result<()> {
    let conn = bus::system()?;
    let manager = zbus::blocking::Proxy::new(conn, DEST, PATH, MANAGER)?;
    let mut sleeps = manager.receive_signal("PrepareForSleep")?;
    std::thread::Builder::new().name("logind-wake".into()).spawn(move || {
        for msg in sleeps.by_ref() {
            if msg.body().deserialize::<bool>().is_ok_and(|start| !start) {
                woke();
            }
        }
    })?;
    Ok(())
}

/// Follow logind's lid switch without taking over its sleep policy.
/// `refreshed` is called when logind returns or the computer wakes, so the
/// caller can take back locks logind dropped.
pub fn watch_lid(changed: impl Fn(bool) + Send + 'static, refreshed: impl Fn() + Send + 'static) -> Result<()> {
    watch_lid_thread(zbus::blocking::Connection::system, changed, refreshed).map(|_| ())
}

#[cfg(test)]
fn watch_lid_on(conn: zbus::blocking::Connection, changed: impl Fn(bool) + Send + 'static, refreshed: impl Fn() + Send + 'static) -> Result<std::thread::JoinHandle<()>> {
    watch_lid_thread(move || Ok(conn), changed, refreshed)
}

fn watch_lid_thread(
    connect: impl FnOnce() -> zbus::Result<zbus::blocking::Connection> + Send + 'static,
    changed: impl Fn(bool) + Send + 'static,
    refreshed: impl Fn() + Send + 'static,
) -> Result<std::thread::JoinHandle<()>> {
    let handle = std::thread::Builder::new().name("logind-lid".into()).spawn(move || match connect() {
        Ok(conn) => {
            if let Err(e) = follow_lid(&conn, changed, refreshed) {
                tracing::warn!("not watching the lid: {e}");
            }
        }
        Err(e) => tracing::warn!("not watching the lid: {e}"),
    })?;
    Ok(handle)
}

#[cfg(test)]
mod lid_watch;

fn follow_lid(conn: &zbus::blocking::Connection, changed: impl Fn(bool), refreshed: impl Fn()) -> Result<()> {
    // Subscribe on the watcher's own connection before reading the switch.
    // A new owner of the name or a wake can recover a missed lid change.
    let messages = zbus::blocking::MessageIterator::from(conn);
    for rule in [
        format!("type='signal',sender='{DEST}',path='{PATH}',interface='org.freedesktop.DBus.Properties',member='PropertiesChanged',arg0='{MANAGER}'"),
        format!("type='signal',sender='{DEST}',path='{PATH}',interface='{MANAGER}',member='PrepareForSleep'"),
        format!("type='signal',sender='org.freedesktop.DBus',interface='org.freedesktop.DBus',member='NameOwnerChanged',arg0='{DEST}'"),
    ] {
        bus::call::<_, ()>(conn, "org.freedesktop.DBus", "/org/freedesktop/DBus", "org.freedesktop.DBus", "AddMatch", &(rule,))?;
    }
    let mut last = None;
    let mut report = |force: bool| {
        // Retry a transient failure once. After that only another signal
        // starts a read, even if the service stays unavailable.
        let read = || bus::property::<bool>(conn, DEST, PATH, MANAGER, "LidClosed");
        match read().or_else(|_| read()) {
            Ok(closed) => {
                if last.replace(closed) != Some(closed) {
                    changed(closed);
                }
            }
            Err(e) => tracing::warn!("couldn't read the lid switch: {e}"),
        }
        if force {
            refreshed();
        }
    };
    report(false);
    for message in messages {
        let msg = message?;
        if msg.message_type() != zbus::message::Type::Signal {
            continue;
        }
        let (read, force) = match msg.header().member().map(|m| m.as_str()) {
            Some("PropertiesChanged") => (
                msg.body()
                    .deserialize::<(String, std::collections::HashMap<String, zvariant::OwnedValue>, Vec<String>)>()
                    .is_ok_and(|(interface, values, invalidated)| interface == MANAGER && (values.contains_key("LidClosed") || invalidated.iter().any(|name| name == "LidClosed"))),
                false,
            ),
            Some("PrepareForSleep") => (msg.body().deserialize::<bool>().is_ok_and(|start| !start), true),
            Some("NameOwnerChanged") => (msg.body().deserialize::<(String, String, String)>().is_ok_and(|(name, _, owner)| name == DEST && !owner.is_empty()), true),
            _ => (false, false),
        };
        if read {
            report(force);
        }
    }
    Ok(())
}

/// End every login of user `uid` (logind's `TerminateUser`): Olo's login
/// screen ends what an earlier run of it left of its own user's sessions
/// (a greeter still drawing on the screen when it starts again).
pub fn terminate_user(uid: u32) -> Result<()> {
    bus::call::<_, ()>(bus::system()?, DEST, PATH, MANAGER, "TerminateUser", &(uid,))
}
