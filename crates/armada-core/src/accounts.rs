//! An account's record in the system's user database (its name and login shell), read with
//! `getpwuid_r` into a buffer of the caller's own. `getpwuid`'s record and line buffer are
//! one static pair for the whole process, which two threads asking at once tear (glibc:
//! another account's name or shell read back) or free under each other (musl: one thread's
//! read reaching the file's end frees the one line buffer and sets it to null while
//! another's `getline` writes into it, getdelim.c:74). In the daemon, every status answer
//! (`screens::lingers`) and every start of a terminal (`harness::login_shell`) asked it, on
//! threads of their own: the static daemon's SIGSEGV in its thread `armadad-conn`, address
//! 0x32, as status answers met (pw-threads, 2026-12-09).

use std::ffi::CStr;

/// What the user database says of an account.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Record {
    pub name: String,
    pub home: std::path::PathBuf,
    pub shell: String,
}

/// The most a record's buffer grows to: a record that needs more is taken for none.
const MOST: usize = 1 << 20;

/// Account `uid`'s record: none where the database has none, or it can't be read.
pub(crate) fn record(uid: libc::uid_t) -> Option<Record> {
    // (First the size the C library suggests, else 1 KiB; doubled while it says too small.)
    // SAFETY: sysconf has no preconditions.
    let suggested = unsafe { libc::sysconf(libc::_SC_GETPW_R_SIZE_MAX) };
    let mut size = usize::try_from(suggested).ok().filter(|n| (1..=MOST).contains(n)).unwrap_or(1024);
    loop {
        let mut buf = vec![0u8; size];
        // SAFETY: a zeroed `passwd` is a valid empty one, filled by getpwuid_r below.
        let mut pw: libc::passwd = unsafe { std::mem::zeroed() };
        let mut found: *mut libc::passwd = std::ptr::null_mut();
        // SAFETY: getpwuid_r writes only into `pw`, `buf` and `found`, all this call's own,
        // and the record's strings point into `buf`, read below while it lives.
        let said = unsafe { libc::getpwuid_r(uid, &mut pw, buf.as_mut_ptr().cast(), buf.len(), &mut found) };
        match said {
            0 if found.is_null() => return None,
            0 => {
                // SAFETY: each a string getpwuid_r ended with a nul, in `buf`.
                let text = |p: *const libc::c_char| if p.is_null() { String::new() } else { unsafe { CStr::from_ptr(p) }.to_string_lossy().into_owned() };
                return Some(Record { name: text(pw.pw_name), home: text(pw.pw_dir).into(), shell: text(pw.pw_shell) });
            }
            libc::EINTR => {}
            libc::ERANGE if size < MOST => size = (size * 2).min(MOST),
            _ => return None,
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicU64, Ordering};

    /// Many threads asking at once each read the whole record, the same as one asking
    /// alone. `getpwuid`'s one record, which this replaced, was torn there (glibc: another
    /// account's name or shell read back about once in 50,000 reads) or freed under a
    /// reader (musl: SIGSEGV within a millisecond).
    #[test]
    fn many_threads_asking_at_once_each_read_the_whole_record() {
        // SAFETY: getuid has no preconditions.
        let uid = unsafe { libc::getuid() };
        let alone = super::record(uid).expect("the account's record");
        assert!(!alone.name.is_empty(), "the account's record has no name");
        let (asked, wrong) = (AtomicU64::new(0), AtomicU64::new(0));
        std::thread::scope(|s| {
            for _ in 0..16 {
                s.spawn(|| {
                    for _ in 0..10_000 {
                        if super::record(uid).as_ref() != Some(&alone) {
                            wrong.fetch_add(1, Ordering::Relaxed);
                        }
                        asked.fetch_add(1, Ordering::Relaxed);
                    }
                });
            }
        });
        assert_eq!(wrong.load(Ordering::Relaxed), 0, "of {} reads from 16 threads at once, some weren't the record one thread read alone", asked.load(Ordering::Relaxed));
    }
}
