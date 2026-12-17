//! Linux accounts the engine family in a single content group when the
//! session delegates memory. The Browser window stays in the desktop group.
//! With no delegation we read our descendants on demand, never all of /proc.

use olo_system::session_groups;
use std::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    fs::{self, File, OpenOptions},
    io::{self, Read, Seek, Write},
    path::{Path, PathBuf},
    process,
};

pub const MIB: u64 = 1024 * 1024;
pub const RECOVERY: u64 = 64 * MIB;
const UI_ALLOWANCE: u64 = 96 * MIB;

#[derive(Debug, Clone)]
pub struct Process {
    pub pid: u32,
    pub born: u64,
    pub parent: u32,
    pub name: String,
    pub pss: Option<u64>,
    pub rss: u64,
    pub ticks: u64,
    pub handles: Option<usize>,
}

#[derive(Default, Debug)]
pub struct Usage {
    pub processes: BTreeMap<u32, Process>,
    pub charged: Option<u64>,
    pub peak: Option<u64>,
    pub limit: u64,
    pub psi: bool,
}

impl Usage {
    /// Show PSS only when every member supplied one. RSS is an upper
    /// estimate for admission on kernels that withhold smaps_rollup.
    pub fn pss(&self) -> Option<u64> {
        self.processes.values().map(|p| p.pss).sum()
    }

    pub fn cost(&self) -> u64 {
        if let Some(content) = self.charged {
            let ui = self.processes.get(&process::id()).map_or(UI_ALLOWANCE, |p| p.pss.unwrap_or(p.rss));
            return content.saturating_add(ui);
        }
        self.processes.values().map(|p| p.pss.unwrap_or(p.rss)).sum()
    }
}

fn number(path: &Path, key: &str) -> Option<u64> {
    fs::read_to_string(path.join(key)).ok()?.trim().parse().ok()
}

fn field(lines: &str, key: &str) -> Option<u64> {
    lines.lines().find_map(|s| s.strip_prefix(key)?.split_whitespace().next()?.parse::<u64>().ok())?.checked_mul(1024)
}

fn stat(dir: &Path) -> Option<(u32, u64, u64, String)> {
    let stat = fs::read_to_string(dir.join("stat")).ok()?;
    let (name, data) = stat.rsplit_once(") ")?;
    let mut fields = data.split_ascii_whitespace();
    let parent = fields.nth(1)?.parse().ok()?;
    let user: u64 = fields.nth(9)?.parse().ok()?;
    let kernel: u64 = fields.next()?.parse().ok()?;
    let born = fields.nth(6)?.parse().ok()?;
    Some((parent, born, user.saturating_add(kernel), name.split_once('(')?.1.to_owned()))
}

fn members(cgroup: &Path) -> BTreeSet<u32> {
    fs::read_to_string(cgroup.join("cgroup.procs")).unwrap_or_default().split_ascii_whitespace().filter_map(|p| p.parse().ok()).collect()
}

fn children(dir: &Path) -> Vec<u32> {
    let mut result = Vec::new();
    if let Ok(tasks) = fs::read_dir(dir.join("task")) {
        for task in tasks.flatten() {
            if let Ok(list) = fs::read_to_string(task.path().join("children")) {
                result.extend(list.split_ascii_whitespace().filter_map(|s| s.parse::<u32>().ok()));
            }
        }
    }
    result
}

fn family(group: Option<&Path>, inspect: bool, charged: bool) -> BTreeMap<u32, Process> {
    let mut result = BTreeMap::new();
    let mut queue = VecDeque::from([(process::id(), None)]);
    if let Some(dir) = group {
        queue.extend(members(dir).into_iter().map(|pid| (pid, None)));
    }
    while let Some((pid, expected)) = queue.pop_front() {
        if result.contains_key(&pid) {
            continue;
        }
        let dir = PathBuf::from(format!("/proc/{pid}"));
        let Some((parent, born, ticks, name)) = stat(&dir) else { continue };
        if expected.is_some_and(|p| p != parent) {
            continue;
        }
        // The content group's charge already includes all of its workers.
        // Only the task list needs their individual PSS in that case.
        let rollup = if charged && !inspect && pid != process::id() { String::new() } else { fs::read_to_string(dir.join("smaps_rollup")).unwrap_or_default() };
        let pss = field(&rollup, "Pss:");
        let rss = field(&rollup, "Rss:").or_else(|| field(&fs::read_to_string(dir.join("status")).ok()?, "VmRSS:")).unwrap_or_default();
        let handles = if inspect { fs::read_dir(dir.join("fd")).ok().map(Iterator::count) } else { None };
        let descendants = if group.is_none() { children(&dir) } else { Vec::new() };
        // A short-lived decoder may have exited while we were reading it.
        if stat(&dir).is_none_or(|(p, b, ..)| (parent, born) != (p, b)) {
            continue;
        }
        result.insert(pid, Process { pid, parent, born, name, pss, rss, ticks, handles });
        queue.extend(descendants.into_iter().map(|child| (child, Some(pid))));
    }
    result
}

fn own() -> Option<PathBuf> {
    let path = session_groups::own()?;
    let rel = Path::new(&path).strip_prefix("/").ok()?;
    if rel.components().any(|c| !matches!(c, std::path::Component::Normal(_))) {
        return None;
    }
    Some(Path::new(session_groups::MOUNT).join(rel))
}

fn limit(own: Option<&Path>) -> u64 {
    let mut total = fs::read_to_string("/proc/meminfo").ok().and_then(|s| field(&s, "MemTotal:")).unwrap_or(4 * 1024 * MIB);
    for ancestor in own.into_iter().flat_map(Path::ancestors).take_while(|dir| dir.starts_with(session_groups::MOUNT)) {
        for key in ["memory.max", "memory.high"] {
            if let Some(bytes) = number(ancestor, key) {
                total = total.min(bytes);
            }
        }
    }
    (total / 4).min(2048 * MIB)
}

pub struct Group {
    path: Option<PathBuf>,
    pub limit: u64,
    pub pressure: Option<File>,
    events: Option<File>,
}

fn create_content(own: &Path, limit: u64) -> Option<PathBuf> {
    let hard = limit.checked_sub(RECOVERY + UI_ALLOWANCE)?;
    if hard < 64 * MIB {
        return None;
    }
    // A populated leaf cannot enable the memory controller. Its parent
    // may already delegate it. Do not move any other desktop processes.
    let parent = own.parent()?.strip_prefix(session_groups::MOUNT).ok()?;
    let parent = Path::new(session_groups::MOUNT).join(parent);
    if !fs::read_to_string(parent.join("cgroup.subtree_control")).ok()?.split_whitespace().any(|s| s == "memory") {
        return None;
    }
    let path = parent.join(format!("olo-browser-{}", process::id()));
    fs::create_dir(&path).ok()?;
    let high = (limit * 85 / 100).saturating_sub(UI_ALLOWANCE).min(hard * 9 / 10);
    if fs::write(path.join("memory.max"), hard.to_string()).is_err()
        || fs::write(path.join("memory.high"), high.to_string()).is_err()
        || fs::write(path.join("memory.oom.group"), "1").is_err()
        || OpenOptions::new().write(true).open(path.join("cgroup.procs")).is_err()
    {
        let _ = fs::remove_dir(&path);
        return None;
    }
    Some(path)
}

fn trigger(path: &Path) -> Option<File> {
    let mut pressure = OpenOptions::new().read(true).write(true).open(path).ok()?;
    // Unprivileged PSI triggers require a multiple of two seconds.
    // A brief reclaim in another desktop program must not evict tabs.
    pressure.write_all(b"some 1000000 10000000\0").ok()?;
    Some(pressure)
}

impl Group {
    pub fn new() -> Self {
        let own = own();
        let limit = limit(own.as_deref());
        // The pressure fixture lowers Browser's allowance without putting
        // the rest of the desktop under memory pressure.
        #[cfg(any(debug_assertions, feature = "development"))]
        let limit = std::env::var("OLO_BROWSER_MEMORY_MIB").ok().and_then(|s| s.parse::<u64>().ok()).and_then(|n| n.checked_mul(MIB)).filter(|n| *n >= 256 * MIB).map_or(limit, |n| n.min(limit));
        let path = own.as_deref().and_then(|dir| create_content(dir, limit));
        let pressure = path.iter().chain(&own).find_map(|p| trigger(&p.join("memory.pressure"))).or_else(|| trigger(Path::new("/proc/pressure/memory")));
        let events = path.as_ref().and_then(|p| File::open(p.join("memory.events")).ok());
        Self { path, limit, pressure, events }
    }

    /// The new worker is blocked on its launch packet. Every service
    /// it creates inherits membership before parsing any page.
    pub fn attach(&self, pid: u32) -> io::Result<()> {
        if let Some(dir) = &self.path {
            fs::write(dir.join("cgroup.procs"), pid.to_string())?;
            if !members(dir).contains(&pid) {
                return Err(io::Error::other("Browser worker left its content group"));
            }
        }
        Ok(())
    }

    pub fn sample(&self, inspect: bool) -> Usage {
        let dir = self.path.as_deref();
        let charged = dir.and_then(|d| number(d, "memory.current"));
        Usage { processes: family(dir, inspect, charged.is_some()), charged, peak: dir.and_then(|d| number(d, "memory.peak")), limit: self.limit, psi: self.pressure.is_some() }
    }

    pub fn events(&self) -> Option<&File> {
        self.events.as_ref()
    }

    pub fn counters(&self) -> Option<[u64; 4]> {
        let mut file = self.events()?;
        let mut values = String::new();
        file.rewind().ok()?;
        file.read_to_string(&mut values).ok()?;
        let get = |key: &str| values.lines().find_map(|line| line.strip_prefix(key)?.parse::<u64>().ok());
        Some([get("high ")?, get("max ")?, get("oom ")?, get("oom_kill ")?])
    }
}

impl Drop for Group {
    fn drop(&mut self) {
        if let Some(path) = &self.path {
            let _ = fs::remove_dir(path);
        }
    }
}
