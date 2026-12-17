//! libinput's plugin system (libinput 1.30 and newer: the touch filter's
//! plugins, and the system's own), looked up when app_server starts
//! rather than linked: so one build runs on an older libinput too
//! (Debian 13 has 1.28), without plugins there. The `input` crate is
//! built for 1.28's API (Cargo.toml), whose calls everything else makes.

use std::ffi::{CStr, CString, c_char, c_int, c_void};
use std::sync::OnceLock;

use input::{AsRaw, Libinput};

type AppendPath = unsafe extern "C" fn(*mut c_void, *const c_char);
type AppendDefaultPaths = unsafe extern "C" fn(*mut c_void);
type LoadPlugins = unsafe extern "C" fn(*mut c_void, c_int) -> c_int;

struct Calls {
    append_path: AppendPath,
    append_default_paths: AppendDefaultPaths,
    load_plugins: LoadPlugins,
}

/// The plugin system's three calls, if the libinput app_server runs with
/// has them.
fn calls() -> Option<&'static Calls> {
    static CALLS: OnceLock<Option<Calls>> = OnceLock::new();
    CALLS
        .get_or_init(|| {
            let find = |name: &CStr| {
                // SAFETY: a lookup in the libraries already loaded (libinput
                // among them: app_server links it), by a NUL-terminated name.
                let f = unsafe { libc::dlsym(libc::RTLD_DEFAULT, name.as_ptr()) };
                (!f.is_null()).then_some(f)
            };
            let append_path = find(c"libinput_plugin_system_append_path")?;
            let append_default_paths = find(c"libinput_plugin_system_append_default_paths")?;
            let load_plugins = find(c"libinput_plugin_system_load_plugins")?;
            // SAFETY: libinput's own functions of these names, with the
            // signatures libinput.h gives them (1.30).
            Some(unsafe {
                Calls {
                    append_path: std::mem::transmute::<*mut c_void, AppendPath>(append_path),
                    append_default_paths: std::mem::transmute::<*mut c_void, AppendDefaultPaths>(append_default_paths),
                    load_plugins: std::mem::transmute::<*mut c_void, LoadPlugins>(load_plugins),
                }
            })
        })
        .as_ref()
}

/// Loads libinput's plugins into `context`: those in `extra` (the touch
/// filter's folder), then the system's. Before `udev_assign_seat`, as
/// libinput requires. Says why not, where it can't.
pub fn load(context: &Libinput, extra: Option<&str>) -> Result<(), String> {
    let Some(calls) = calls() else {
        return Err("this libinput has no plugin system (it came in 1.30)".into());
    };
    let raw = context.as_raw_mut().cast::<c_void>();
    // SAFETY: `raw` is the live context `context` holds, and each path a
    // NUL-terminated string libinput copies.
    unsafe {
        if let Some(extra) = extra {
            let path = CString::new(extra).map_err(|e| e.to_string())?;
            (calls.append_path)(raw, path.as_ptr());
        }
        (calls.append_default_paths)(raw);
        match (calls.load_plugins)(raw, 0) {
            0 => Ok(()),
            e => Err(std::io::Error::from_raw_os_error(-e).to_string()),
        }
    }
}
