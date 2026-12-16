//! olo-session (see lib.rs).

fn main() {
    olo_crash::install();
    olo_system::caps::passwords::dispatch();
    // (First, as in every program: in the trampoline below too, which the
    // exec replaces, so its handlers go with it.)
    // `olo-session --exec PROGRAM ARGS…`: Olo's login screen starts the
    // person's session through this, the system's copy (an ordinary
    // program, `bin_t`), as GDM does through gdm-wayland-session: SELinux
    // moves the session from the login screen's domain (`xdm_t`) into the
    // person's as it starts a program of the system's, not one in their
    // home (`~/.local/bin`, which the login screen's domain may not run).
    let args: Vec<std::ffi::OsString> = std::env::args_os().collect();
    if args.get(1).is_some_and(|a| a == "--exec") && args.len() > 2 {
        // (What the login handed on goes through to a person's Olo
        // session and to nothing else this might be asked to start.)
        use olo_system::caps;
        let is_session = std::path::Path::new(&args[2]).file_name().is_some_and(|name| name == "olo-session");
        let forward = is_session && caps::ambient(caps::SYS_NICE);
        let result = if forward { caps::for_exec(caps::SYS_NICE) } else { caps::rest(None) };
        if let Err(e) = result {
            if let Err(drop_error) = caps::rest(None) {
                eprintln!("olo-session: cannot verify trampoline credentials: {drop_error}");
                std::process::exit(127);
            }
            eprintln!("olo-session: starting without compositor scheduling permission: {e}");
        }
        use std::os::unix::process::CommandExt as _;
        let e = std::process::Command::new(&args[2]).args(&args[3..]).exec();
        eprintln!("olo-session: {}: {e}", args[2].to_string_lossy());
        std::process::exit(127);
    }
    olo_session::run();
}
