//! Read the Antigravity version from the installed file on the worker.
//! Never ask the program to start to tell us its version.
use super::{Cancel, Failure, Result};
use std::{
    fs::{self, File, OpenOptions},
    os::{fd::AsRawFd, unix::fs::{FileExt, MetadataExt, OpenOptionsExt}},
    path::{Path, PathBuf},
};

#[derive(Clone, Copy, PartialEq, Eq)]
struct Stamp(u64, u64, u64, i64, i64, i64, i64);

fn stamp(m: fs::Metadata) -> Stamp {
    Stamp(m.dev(), m.ino(), m.len(), m.mtime(), m.mtime_nsec(), m.ctime(), m.ctime_nsec())
}

pub(super) struct Installed {
    pub(super) path: PathBuf,
    stamp: Stamp,
    file: File,
    pub version: Option<[u32; 3]>,
}

impl Installed {
    pub fn read(path: &Path, stop: &Cancel) -> Result<Self> {
        let open = || {
            let file = OpenOptions::new().read(true).custom_flags(libc::O_NONBLOCK).open(path).ok()?;
            let meta = file.metadata().ok()?;
            (path.is_absolute() && meta.is_file() && meta.len() <= 512 << 20).then_some((file, meta))
        };
        let (file, meta) = open().ok_or(Failure::Version)?;
        let version = version(&file, meta.len(), stop)?;
        let program = Self { path: path.to_owned(), stamp: stamp(meta), file, version };
        if !program.current() { return Err(Failure::Changed) }
        Ok(program)
    }

    pub fn matches(&self, path: &Path) -> bool {
        self.path == path && self.current()
    }

    pub fn current(&self) -> bool {
        fs::metadata(&self.path).is_ok_and(|m| stamp(m) == self.stamp)
    }

    // The PTY child closes inherited descriptors before exec. Keep
    // the worker's descriptor alive until the child has exited.
    pub fn executable(&self) -> PathBuf {
        format!("/proc/{}/fd/{}", std::process::id(), self.file.as_raw_fd()).into()
    }
}

fn version(file: &File, length: u64, stop: &Cancel) -> Result<Option<[u32; 3]>> {
    const CHUNK: usize = 64 << 10;
    const MARK: &[u8] = b"\0LINUX\0";
    let mut bytes = vec![0; CHUNK + MARK.len() + 33];
    let mut found = None;
    for offset in (0..length).step_by(CHUNK) {
        stop.wait(None)?;
        // Overlap by one marker and a complete version line. Count a
        // match only in the chunk containing its first byte.
        let n = bytes.len().min((length - offset) as usize);
        let part = &mut bytes[..n];
        file.read_exact_at(part, offset).map_err(|_| Failure::Version)?;
        let mut from = 0;
        while from < n.min(CHUNK) {
            let data = &part[from..];
            // SAFETY: both byte slices are readable for the given lengths.
            let hit = unsafe { libc::memmem(data.as_ptr().cast(), data.len(), MARK.as_ptr().cast(), MARK.len()) };
            if hit.is_null() { break }
            let start = from + (hit as usize - data.as_ptr() as usize);
            if start >= CHUNK { break }
            from = start + MARK.len();
            let rest = &part[from..n.min(from + 33)];
            let Some(end) = rest.iter().position(|&b| b == b'\n') else { return Ok(None) };
            let Some(numbers) = parse(&rest[..end]) else { return Ok(None) };
            if found.replace(numbers).is_some() { return Ok(None) }
        }
    }
    Ok(found)
}

fn parse(bytes: &[u8]) -> Option<[u32; 3]> {
    let mut fields = std::str::from_utf8(bytes).ok()?.split('.');
    let mut version = [0; 3];
    for number in &mut version {
        let part = fields.next()?;
        if !part.bytes().all(|b| b.is_ascii_digit()) || (part.len() > 1 && part.starts_with('0')) { return None }
        *number = part.parse().ok()?;
    }
    fields.next().is_none().then_some(version)
}
