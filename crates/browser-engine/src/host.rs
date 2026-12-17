//! The helper's main thread owns Ladybird's event loop. A Hub exit or a
//! fault in the adapter leaves the Browser window and its restore data live.
use crate::{HUB_PROTOCOL, Launch, REVISION, wire};
use libloading::Library;
use rustix::io::{FdFlags, fcntl_setfd};
use std::{
    ffi::{CStr, CString, c_char, c_int, c_void},
    io,
    mem::size_of,
    os::fd::{AsRawFd, BorrowedFd},
    panic::catch_unwind,
    slice,
};

type Callback = unsafe extern "C" fn(*mut c_void, *const u8, usize, *const c_int, usize) -> c_int;

#[repr(C)]
struct Options {
    size: u32,
    fd: c_int,
    bin: *const c_char,
    profile: *const c_char,
    language: *const c_char,
    dark: u8,
    private: u8,
    spelling: u8,
    modifiers: *const u64,
    modifier_count: usize,
    memory_limit_mib: u32,
    event: Callback,
    context: *mut c_void,
}

#[repr(C)]
struct Api {
    size: u32,
    version: u32,
    revision: *const c_char,
    protocol: *const c_char,
    features: u64,
    open: unsafe extern "C" fn(*const Options) -> *mut c_void,
    run: unsafe extern "C" fn(*mut c_void) -> c_int,
    close: unsafe extern "C" fn(*mut c_void),
}

// Engine.h keeps the event bytes and each file descriptor alive for this call.
unsafe extern "C" fn forward(_: *mut c_void, data: *const u8, len: usize, files: *const c_int, count: usize) -> c_int {
    if data.is_null() || len > wire::EVENT_LIMIT || count > wire::PLANES || (count != 0 && files.is_null()) {
        return -1;
    }
    let result = catch_unwind(|| {
        // SAFETY: The callback borrows both arrays for the duration of sendmsg.
        let bytes = unsafe { slice::from_raw_parts(data, len) };
        let fds = if count == 0 { &[] } else { unsafe { slice::from_raw_parts(files, count) } };
        if fds.iter().any(|&fd| fd < 0) {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        let fds: Vec<_> = fds.iter().map(|&fd| unsafe { BorrowedFd::borrow_raw(fd) }).collect();
        wire::send_event(io::stdin(), bytes, &fds)
    });
    if matches!(result, Ok(Ok(()))) { 0 } else { -1 }
}

/// Runs once in a freshly started worker, before any profile is open.
pub fn serve() -> Result<i32, Box<dyn std::error::Error>> {
    let socket = io::stdin();
    fcntl_setfd(&socket, FdFlags::CLOEXEC)?;
    let mut bytes = [0; wire::LIMIT];
    let (body, mut fds) = wire::receive(&socket, &mut bytes)?;
    let launch: Launch = serde_json::from_slice(body)?;
    if fds.len() != usize::from(launch.private) || !launch.root.is_absolute() || !launch.profile.is_absolute() || launch.modifiers.len() > 256 {
        return Err("Invalid Browser launch".into());
    }
    let root = launch.root.canonicalize()?;
    if std::env::current_exe()? != root.join(crate::package::WORKER) {
        return Err("Browser worker and engine are in different packages".into());
    }
    let _private = fds.pop().map(|fd| crate::private::Private::receive(&launch.profile, fd)).transpose()?;
    let bin = CString::new(root.join("bin").as_os_str().as_encoded_bytes())?;
    let profile = CString::new(launch.profile.as_os_str().as_encoded_bytes())?;
    let language = CString::new(launch.language)?;
    let options = Options {
        size: size_of::<Options>() as u32,
        fd: socket.as_raw_fd(),
        bin: bin.as_ptr(),
        profile: profile.as_ptr(),
        language: language.as_ptr(),
        dark: launch.dark.into(),
        private: launch.private.into(),
        spelling: launch.spelling.into(),
        modifiers: launch.modifiers.as_ptr(),
        modifier_count: launch.modifiers.len(),
        memory_limit_mib: launch.memory_limit_mib,
        event: forward,
        context: std::ptr::null_mut(),
    };

    // SAFETY: The versioned symbol has the signature in Engine.h. Check the
    // fixed header before accessing a function pointer. All backing strings,
    // the socket and the library live through close on this thread.
    unsafe {
        let library = Library::new(root.join("lib/libolo-ladybird.so"))?;
        let entry = library.get::<unsafe extern "C" fn() -> *const Api>(b"olo_browser_engine_v1\0")?;
        let ptr = entry();
        if ptr.is_null() || (*ptr).size as usize != size_of::<Api>() || (*ptr).version != 1 {
            return Err("Unsupported Browser adapter".into());
        }
        let api = &*ptr;
        if api.revision.is_null()
            || api.protocol.is_null()
            || CStr::from_ptr(api.revision).to_bytes() != REVISION.as_bytes()
            || CStr::from_ptr(api.protocol).to_bytes() != HUB_PROTOCOL.as_bytes()
            || api.features & 1 == 0
            || (!launch.modifiers.is_empty() && api.features & 2 == 0)
        {
            return Err("Browser and its engine have different versions or features".into());
        }
        crate::package::check_profile(&launch.profile)?;
        let handle = (api.open)(&options);
        if handle.is_null() {
            return Err("Ladybird rejected the Browser launch".into());
        }
        let status = (api.run)(handle);
        (api.close)(handle);
        // Ladybird's static destructors run at process exit. Some of its
        // workers can still have thread-local destructors in this library.
        std::mem::forget(library);
        Ok(status)
    }
}
