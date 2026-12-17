//! What a fix is made of: small steps the app runs as this user, or the
//! privileged helper (helper.rs) runs as root, each doing one thing in
//! process (a file written, a sysfs knob set, a systemd unit stopped
//! over D-Bus). OpenSSH checks its own configuration.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum UnitAction {
    Start,
    Stop,
    Enable,
    Disable,
    /// Have systemd re-read its unit files (after one is removed).
    Reload,
    /// Start it, or start it again (an updated program).
    Restart,
    /// Make this target what the computer starts to (a minimal Fedora
    /// starts to its console, `multi-user.target`, and a login screen
    /// needs `graphical.target`).
    MakeDefault,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum Step {
    /// Change the root-owned scheduling grant for exactly this authenticated account.
    SetCompositorGrant {
        uid: u32,
        enabled: bool,
    },
    /// Write a whole file (through a sibling, then renamed into place).
    WriteFile {
        path: PathBuf,
        content: String,
        mode: u32,
    },
    /// Copy a file (a program) whole, owned by whoever runs the step.
    CopyFile {
        from: PathBuf,
        to: PathBuf,
        mode: u32,
    },
    /// Copy a program that root will run: read once, and the bytes read are
    /// checked (an ELF file saying `says` that nobody but its owner can
    /// change) and are the bytes written, so a file swapped after Doctor
    /// looked at it isn't what gets installed.
    InstallProgram {
        from: PathBuf,
        to: PathBuf,
        mode: u32,
        says: String,
    },
    /// Have NetworkManager read its configuration again.
    NetworkManagerReload,
    /// Have the session bus read its configuration again (a user's D-Bus
    /// activation file written: it applies at once).
    SessionBusReload,
    /// Set variables in the session's environment for what starts from
    /// now on: systemd's user manager's and D-Bus activation's
    /// (`olo_system::env::update_activation_environment`).
    SetSessionEnvironment {
        vars: Vec<(String, String)>,
    },
    /// Write a value to a sysfs attribute. It lasts until the next
    /// restart (or the device's next plugging in): alone, only for what
    /// is meant to (applying now what a rule or a file written beside
    /// it does from then on).
    WriteSysfs {
        path: PathBuf,
        value: String,
    },
    /// Let a Thunderbolt device in, for good: boltd told to remember it
    /// (`olo_system::bolt::enroll`, by its unique id), which lets it in
    /// now and whenever it's plugged in; without boltd, or if it says
    /// no, the kernel's `authorized` for this once (`device`: its name
    /// in /sys/bus/thunderbolt/devices).
    AllowThunderbolt {
        device: String,
        uid: String,
    },
    /// Remove a file (already gone is fine).
    RemoveFile {
        path: PathBuf,
    },
    /// Act on a system (not user) systemd unit.
    Unit {
        name: String,
        action: UnitAction,
    },
    /// Act on a user systemd unit (as this account, never root).
    UserUnit {
        name: String,
        action: UnitAction,
    },
    /// Rewrite a regular file on Btrfs with `FS_NOCOW_FL` set (`nocow`) or
    /// cleared, optionally stopping and restarting a user systemd service
    /// around the rewrite.
    SetFileNoCow {
        path: PathBuf,
        nocow: bool,
        user_service: Option<String>,
    },
    Signal {
        pid: i32,
        signal: i32,
    },
    /// List a program in /etc/shells (a login shell must be there).
    AddShell {
        path: PathBuf,
    },
    /// Start the kernel with `arg` ("key=value") from the next boot: in
    /// each boot entry (/boot/loader/entries, the rescue one left as it
    /// is), /etc/kernel/cmdline (what new kernels' entries get) and GRUB's
    /// defaults, as grubby does; a value for the same key replaced.
    /// `root` is the file system's ("/"; a test's tree otherwise).
    AddKernelArgument {
        arg: String,
        root: PathBuf,
    },
    /// Start the kernel without `key` ("preempt": the argument of that
    /// name, whatever its value) from the next boot: taken out of every
    /// place `AddKernelArgument` puts one.
    RemoveKernelArgument {
        key: String,
        root: PathBuf,
    },
    /// Run a shell once (`-c 'exit 0'`): it starts, before it's anyone's
    /// login shell.
    TryShell {
        path: PathBuf,
    },
    /// Make `shell` `user`'s login shell (AccountsService's SetShell).
    SetLoginShell {
        user: String,
        shell: PathBuf,
    },
    /// Install packages by name, from the system's trusted repositories
    /// (through `olo_system::packages`), with what they need.
    InstallPackages {
        names: Vec<String>,
    },
    /// Remove installed packages by name, with what
    /// was installed only for them.
    RemovePackages {
        names: Vec<String>,
    },
    /// Put PackageKit and dnf's service in place where they aren't (a
    /// minimal Fedora), with Fedora's own dnf: `packages::bootstrap`.
    InstallPackageServices,
    /// The package lists read again from the repositories (PackageKit's
    /// refresh): after Debian's sources were given another component
    /// (`non-free`), so its packages can be installed.
    RefreshPackages,
    /// Update these packages (those of them with an update waiting).
    UpdatePackages {
        names: Vec<String>,
    },
    /// Add a package repository: its release package downloaded from
    /// the first of `urls` that has it (the maker's own server, then its
    /// mirrors' redirector: each tried up to `TRIES` times, as a
    /// redirector sends each try to another mirror and one may be out of
    /// date) and installed (it brings the repository's settings and
    /// signing keys, which every package from it is then checked
    /// against), and the package lists read again.
    InstallRepository {
        name: String,
        urls: Vec<String>,
    },
    /// Copy a folder's files into another (made if need be), each over
    /// its old self (through a sibling renamed into place), `mode` each
    /// (Olo Setup: Olo's data where its login screen reads it).
    CopyTree {
        from: PathBuf,
        to: PathBuf,
        mode: u32,
    },
    /// Make a folder (and those above it) with `mode`, owned by `owner`
    /// (a user's name, its group the user's own) if given: a tmpfiles.d
    /// `d` line's work, done now rather than at the next boot (systemd
    /// won't start its tmpfiles service again by hand).
    MakeDir {
        path: PathBuf,
        mode: u32,
        owner: Option<String>,
    },
    /// SELinux's file labels for these paths (`(regex, type)`, recorded
    /// with the system's own others: `semanage fcontext`), then put on
    /// what's there (`restorecon -R` on `restore`). Nothing without
    /// SELinux. Olo's login screen is a display manager to SELinux, as GDM
    /// is: its program `xdm_exec_t` (so it runs as `xdm_t`, from which the
    /// person's session may start), its folders `xdm_var_run_t` and
    /// `xdm_var_lib_t`.
    SelinuxLabels {
        rules: Vec<(String, String)>,
        restore: Vec<PathBuf>,
    },
    /// Make the system users and groups a sysusers.d file names (as at
    /// boot): systemd's own program for it, run on that file
    /// (systemd-sysusers.service runs only after an update, and there's
    /// no other way to have systemd make one).
    MakeSystemUsers {
        config: PathBuf,
    },
    /// Make the start-up images (initramfs) again, for every kernel
    /// installed: what's in them (Plymouth's theme and settings) changed.
    /// One of the two steps that run another program (dracut, as root):
    /// the images are the boot system's own, and there is no other way
    /// to have it make them.
    RebuildInitramfs,
    /// Install `name` from its maker's latest GitHub release, its
    /// published SHA-256 checked, to `to` (`crate::releases`): a program
    /// the system's repositories don't carry (mise, worktrunk).
    InstallRelease {
        name: String,
        release: crate::releases::Release,
        to: PathBuf,
    },
    /// Remove a folder if it's empty (what a `MakeDir` made, undone: one
    /// with something in it is left).
    RemoveEmptyDir {
        path: PathBuf,
    },
    /// Gone, and kept only to be refused: a graphics card and its driver
    /// started again in place (its modules unloaded, the card reset and
    /// found on the bus again). The unload can stay in the kernel for
    /// ever when the card doesn't answer (`checks::gpu_stuck`), so no
    /// finding offers it any more, and one asked for by a Doctor from
    /// before (a window left open across an upgrade) is refused whole,
    /// before any step of its request is begun (`refused`).
    RestartGpu {
        address: String,
        modules: Vec<String>,
        services: Vec<String>,
        in_use_by: Vec<String>,
    },
    /// Start a Bluetooth controller's hardware again: `device` (its sysfs
    /// device) let go of by its `driver` (the driver's sysfs folder), reset
    /// if it can be (a PCI function reset), and taken up again.
    RestartBluetooth {
        device: PathBuf,
        driver: PathBuf,
    },
    /// Every running program's threads kept off processors `kept` (`on`;
    /// the kept core's, `olo_system::cores`), or let back on: as root,
    /// every process's (the kernel's own and realtime threads aside).
    KeepOffCores {
        kept: Vec<usize>,
        on: bool,
    },
    /// Start one of Olo's own programs (`olo-…`) with these arguments,
    /// detached, as the person (never as root): its own command line
    /// does the fix (`olo-diskbackup --now`).
    StartProgram {
        argv: Vec<String>,
    },
    /// Remove a build of Olo kept to fall back to (`tools/keep-build.sh`):
    /// its folder, `home`/.local/olo-kept/`name`, and its entry on the
    /// login screen, as `keep-build.sh --remove` does. Nothing else:
    /// `name` is one plain word and the folder not a link.
    RemoveKeptBuild {
        home: PathBuf,
        name: String,
    },
    /// Turn swap off: every swap area in use (`/proc/swaps`), each with
    /// swapoff(2), which brings what's in it back into memory first (and
    /// fails, the area left on, where there isn't the memory). For now
    /// only: what keeps it off from the next start goes beside it
    /// (zram-generator's file written, `FstabSwapOff`).
    SwapOff,
    /// Take the swap lines out of /etc/fstab (each commented, saying who
    /// did), so none is turned on at the next start.
    FstabSwapOff,
    /// Make a zram swap device again at the size its settings now give
    /// (zram-generator's, read at systemd's reload before this step):
    /// the swap on it turned off (`swapoff(2)`: what's in it comes back
    /// into memory first), the device reset, and its swap unit started,
    /// which sets the device up and turns the swap on; checked, the swap
    /// is on at the end. The kernel refuses a reset while anything has
    /// the device open, as udev does for a moment after its swap goes,
    /// so it's asked again for up to ten seconds: zram-generator's own
    /// reset (its unit's stop) asks once, and so failed on Ben's
    /// computer, 2026-11-16, leaving the device at its old size and no
    /// swap, its units failed.
    RemakeZramSwap {
        device: String,
    },
    /// Let every running program of account `uid` lock memory without
    /// limit (RLIMIT_MEMLOCK, `prlimit(2)` on each): what the login's
    /// limits file gives from the next login, given now, so a program
    /// started (or started again) from one of them has it without one.
    /// Until the account logs out.
    LetSessionLockMemory {
        uid: u32,
    },
    /// Let every running Olo program of account `uid` keep as many files
    /// open as Olo gives (RLIMIT_NOFILE's soft limit raised towards its
    /// hard one as far as Olo's number, `prlimit(2)` on each; run as
    /// root, a hard limit under `hard` is raised to it first): what each
    /// does by itself as it starts, from the build that does
    /// (`olo_crash::raise_open_files`), given now to those started
    /// before. Until each ends. Run as root, the account's own service
    /// manager's hard limit is raised too, the most it may give what it
    /// starts (what it starts with is systemd's `DefaultLimitNOFILE`).
    LetOloOpenFiles {
        uid: u32,
        hard: u64,
    },
    /// Set the system-wide Fedora/RHEL crypto policy (`update-crypto-policies
    /// --set POLICY`), e.g. `FUTURE` for 256-bit AEAD + ML-KEM + ML-DSA
    /// across OpenSSL, GnuTLS, NSS, and OpenSSH. Undo restores the previous
    /// policy read from `/etc/crypto-policies/config`.
    SetCryptoPolicy {
        policy: String,
    },
    /// Recheck the file seen at scan time and apply one validated SSH change.
    OpenSsh {
        server: bool,
        before: Option<String>,
        after: Option<String>,
    },
    /// Validate `/etc/ssh/sshd_config` (`sshd -t`) before restarting `sshd`
    /// so a bad drop-in can never lock the person out.
    ValidateSshdConfig,
    /// Open Olo Doctor's interactive Post-Quantum Transition Wizard (for
    /// items that need user input such as SSH key rotation or WireGuard PSK).
    OpenPqcWizard,
}

impl Step {
    /// What it does, for a report ("Writing /etc/udev/rules.d/…").
    pub fn describe(&self) -> String {
        match self {
            Step::SetCompositorGrant { uid, enabled: true } => format!("Giving account {uid}'s window server the permission to set priorities, from its next login"),
            Step::SetCompositorGrant { uid, enabled: false } => format!("Taking the permission to set priorities back from account {uid}'s window server, from its next login"),
            Step::WriteFile { path, .. } => format!("Writing {}", path.display()),
            Step::CopyFile { to, .. } | Step::InstallProgram { to, .. } => format!("Installing {}", to.display()),
            Step::NetworkManagerReload => "Reloading NetworkManager's settings".into(),
            Step::SessionBusReload => "Reloading the session bus's settings".into(),
            Step::SetSessionEnvironment { vars } => format!("Setting {} for the session", vars.iter().map(|(k, v)| format!("{k}={v}")).collect::<Vec<_>>().join(", ")),
            Step::WriteSysfs { path, value } => format!("Setting {} to {value}", path.display()),
            Step::AllowThunderbolt { device, .. } => format!("Letting Thunderbolt device {device} in, now and from now on"),
            Step::RemoveFile { path } => format!("Removing {}", path.display()),
            Step::Unit { name, action } | Step::UserUnit { name, action } => {
                let verb = match action {
                    UnitAction::Start => "Starting",
                    UnitAction::Stop => "Stopping",
                    UnitAction::Enable => "Enabling",
                    UnitAction::Disable => "Disabling",
                    UnitAction::Reload => "Reloading systemd for",
                    UnitAction::Restart => "Restarting",
                    UnitAction::MakeDefault => "Starting the computer to",
                };
                format!("{verb} {name}")
            }
            Step::SetFileNoCow { path, nocow: true, .. } => format!("Disabling copy-on-write on {}", path.display()),
            Step::SetFileNoCow { path, nocow: false, .. } => format!("Restoring copy-on-write on {}", path.display()),
            Step::Signal { pid, .. } => format!("Stopping process {pid}"),
            Step::RestartGpu { address, .. } => format!("Starting the graphics card at {address} and its driver again"),
            Step::RestartBluetooth { device, .. } => {
                format!("Starting Bluetooth's hardware ({}) and its driver again", device.file_name().map(|f| f.to_string_lossy().into_owned()).unwrap_or_default())
            }
            Step::AddShell { path } => format!("Listing {} in /etc/shells", path.display()),
            Step::AddKernelArgument { arg, .. } => format!("Starting the kernel with {arg}"),
            Step::RemoveKernelArgument { key, .. } => format!("Starting the kernel without {key}"),
            Step::TryShell { path } => format!("Trying {}", path.display()),
            Step::SetLoginShell { user, shell } => format!("Making {} {user}'s login shell", shell.display()),
            Step::InstallPackages { names } => format!("Installing {}", short_list(names)),
            Step::RemovePackages { names } => format!("Removing {}", short_list(names)),
            Step::RefreshPackages => "Reading the package lists again".into(),
            Step::InstallPackageServices => {
                if olo_system::packages::dnf_installed() { "Installing PackageKit and dnf's service" } else { "Installing PackageKit" }.into()
            }
            Step::UpdatePackages { names } => format!("Updating {}", short_list(names)),
            Step::InstallRelease { name, release, .. } => format!("Installing {name} from github.com/{}", release.repo),
            Step::InstallRepository { name, .. } => format!("Adding the {name} repository"),
            Step::CopyTree { to, .. } => format!("Installing {}", to.display()),
            Step::MakeDir { path, .. } => format!("Making {}", path.display()),
            Step::RemoveEmptyDir { path } => format!("Removing {} if it's empty", path.display()),
            Step::MakeSystemUsers { config } => format!("Making the users {} names", config.display()),
            Step::SelinuxLabels { restore, .. } => format!("Labelling {} for SELinux", restore.iter().map(|p| p.display().to_string()).collect::<Vec<_>>().join(", ")),
            Step::RebuildInitramfs => "Making the start-up images again".into(),
            Step::StartProgram { argv } => format!("Running {}", argv.join(" ")),
            Step::RemoveKeptBuild { home, name } => format!("Removing the kept build {} and its login screen entry", home.join(KEPT_BUILDS).join(name).display()),
            Step::SwapOff => "Turning swap off".into(),
            Step::FstabSwapOff => "Taking swap out of /etc/fstab".into(),
            Step::LetSessionLockMemory { .. } => "Letting the programs running now keep their memory in RAM".into(),
            Step::LetOloOpenFiles { .. } => "Letting Olo's programs running now keep more files open".into(),
            Step::RemakeZramSwap { device } => format!("Making the swap on /dev/{device} again at its new size"),
            Step::KeepOffCores { kept, on } => {
                let list = olo_system::cores::format_list(kept);
                if *on { format!("Moving the programs running on processor {list} to the others") } else { format!("Letting every program run on processor {list} again") }
            }
            Step::SetCryptoPolicy { policy } => format!("Setting the system crypto policy to {policy}"),
            Step::OpenSsh { server, .. } => if *server { "OpenSSH server" } else { "OpenSSH client" }.into(),
            Step::ValidateSshdConfig => "Checking OpenSSH server configuration (sshd -t)".into(),
            Step::OpenPqcWizard => "Opening the Post-Quantum Transition Wizard".into(),
        }
    }

    /// An Arch transaction tells us which targets changed while it holds
    /// the lock. A separate check before the lock could undo a package
    /// another program installed in between.
    pub(crate) fn run_recorded(&self, progress: &mut dyn FnMut(String), stopped: &dyn Fn() -> bool) -> Result<Inverse, String> {
        use olo_system::packages::arch::{self, Operation};
        if let Step::InstallPackages { names } | Step::RemovePackages { names } = self
            && arch::here()
        {
            let op = if matches!(self, Step::InstallPackages { .. }) { Operation::Install } else { Operation::Remove };
            let names: Vec<_> = names.iter().map(String::as_str).collect();
            let names = arch::change(op, &names, &mut |p| progress(package_progress(p)), stopped).map_err(|e| format!("{}: {e}", self.describe()))?;
            return Ok(if names.is_empty() {
                Inverse::default()
            } else {
                Inverse::restore(vec![match op {
                    Operation::Install => Step::RemovePackages { names },
                    Operation::Remove => Step::InstallPackages { names },
                }])
            });
        }
        let inverse = self.inverse();
        self.run_with(progress)?;
        Ok(inverse)
    }

    /// Run the step and report progress.
    pub fn run_with(&self, progress: &mut dyn FnMut(String)) -> Result<(), String> {
        let mut said = |p| progress(package_progress(p));
        if matches!(self, Step::InstallRepository { .. } | Step::UpdatePackages { .. }) && olo_system::packages::arch::here() {
            return Err("On Arch, update the whole system in OS Updates.".into());
        }
        // (A system with no PackageKit yet, a minimal Fedora: put in place
        // first, so a package step works there too.)
        if matches!(self, Step::InstallPackages { .. } | Step::RemovePackages { .. } | Step::UpdatePackages { .. } | Step::InstallRepository { .. } | Step::InstallPackageServices | Step::RefreshPackages)
            && !olo_system::packages::missing_services().is_empty()
        {
            olo_system::packages::bootstrap(&mut said).map_err(|e| format!("{}: {e}", Step::InstallPackageServices.describe()))?;
        }
        match self {
            Step::InstallPackageServices => Ok(()),
            Step::RefreshPackages => olo_system::packages::refresh(&mut said).map_err(|e| format!("{}: {e}", self.describe())),
            Step::InstallPackages { names } => {
                let names: Vec<&str> = names.iter().map(String::as_str).collect();
                olo_system::packages::install(&names, &mut said).map_err(|e| format!("{}: {e}", self.describe()))
            }
            Step::RemovePackages { names } => {
                let names: Vec<&str> = names.iter().map(String::as_str).collect();
                olo_system::packages::remove(&names, &mut said).map_err(|e| format!("{}: {e}", self.describe()))
            }
            Step::UpdatePackages { names } => {
                let waiting = olo_system::packages::updates().map_err(|e| format!("{}: {e}", self.describe()))?;
                let ids: Vec<String> = waiting.into_iter().filter(|p| names.iter().any(|n| n == p.name())).map(|p| p.id).collect();
                olo_system::packages::update(ids, &mut said).map_err(|e| format!("{}: {e}", self.describe()))
            }
            Step::InstallRepository { urls, .. } => {
                let fail = |e: String| format!("{}: {e}", self.describe());
                said(olo_system::packages::Progress::Status("Downloading"));
                let (url, bytes) = release_package(urls).map_err(fail)?;
                // (Where PackageKit, as root, reads it; gone after.)
                let name = url.rsplit('/').next().filter(|n| n.ends_with(".rpm")).unwrap_or("release.rpm");
                let dir = std::env::temp_dir().join(format!("olo-doctor-{}", std::process::id()));
                std::fs::create_dir_all(&dir).map_err(|e| fail(e.to_string()))?;
                let file = dir.join(name);
                std::fs::write(&file, &bytes).map_err(|e| fail(e.to_string()))?;
                let done = olo_system::packages::install_file(&file, &mut said).and_then(|_| olo_system::packages::refresh(&mut said));
                let _ = std::fs::remove_dir_all(&dir);
                done.map_err(|e| fail(e.to_string()))
            }
            Step::InstallRelease { release, to, .. } => {
                let mut last = 0;
                crate::releases::install(release, to, &mut |done, total| {
                    let percent = if total > 0 { done * 100 / total } else { 0 };
                    if percent != last {
                        last = percent;
                        progress(format!("{percent}%"));
                    }
                })
                .map(|_| ())
                .map_err(|e| format!("{}: {e}", self.describe()))
            }
            Step::RebuildInitramfs => rebuild_initramfs(progress).map_err(|e| format!("{}: {e}", self.describe())),
            Step::SetFileNoCow { path, nocow, user_service } => {
                let mut last = 0u64;
                olo_system::btrfs::rewrite_file_nocow_with_service(path, *nocow, user_service.as_deref(), &mut |done, total| {
                    let pct = if total > 0 { done * 100 / total } else { 100 };
                    if pct != last {
                        last = pct;
                        progress(format!("{pct}%"));
                    }
                })
                .map_err(|e| format!("{}: {e}", self.describe()))
            }
            _ => self.run(),
        }
    }

    /// Do it (as whoever runs this).
    pub fn run(&self) -> Result<(), String> {
        let failed = |e: std::io::Error| format!("{}: {e}", self.describe());
        match self {
            Step::SetCompositorGrant { uid, enabled } => olo_system::caps::set_choice(Path::new("/"), 0, *uid, *enabled).map_err(failed),
            Step::WriteFile { path, content, mode } => write_file(path, content, *mode).map_err(failed),
            Step::CopyFile { from, to, mode } => std::fs::read(from).and_then(|bytes| write_bytes(to, &bytes, *mode)).map_err(failed),
            Step::InstallProgram { from, to, mode, says } => install_program(from, to, *mode, says).map_err(failed),
            Step::NetworkManagerReload => olo_system::network::reload().map_err(|e| format!("{}: {e}", self.describe())),
            Step::SessionBusReload => olo_system::env::reload_session_bus().map_err(|e| format!("{}: {e}", self.describe())),
            Step::SetSessionEnvironment { vars } => {
                let pairs: Vec<(&str, &str)> = vars.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
                olo_system::env::update_activation_environment(&pairs).map_err(|e| format!("{}: {e}", self.describe()))
            }
            Step::WriteSysfs { path, value } => std::fs::write(path, value).map_err(failed),
            Step::AllowThunderbolt { device, uid } => {
                let remembered = if uid.is_empty() { Err("it has no unique id".to_owned()) } else { olo_system::bolt::enroll(uid).map_err(|e| e.to_string()) };
                match remembered {
                    Ok(()) => Ok(()),
                    // (Not remembered: in for this once, and said.)
                    Err(why) => {
                        tracing::warn!("doctor: boltd didn't remember Thunderbolt device {device} ({why}): allowed until it's unplugged");
                        std::fs::write(Path::new("/sys/bus/thunderbolt/devices").join(device).join("authorized"), "1").map_err(failed)
                    }
                }
            }
            Step::RemoveFile { path } => match std::fs::remove_file(path) {
                Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(failed(e)),
                _ => Ok(()),
            },
            Step::Unit { name, action } => unit(name, action).map_err(|e| format!("{}: {e}", self.describe())),
            Step::UserUnit { name, action } => user_unit_action(name, action).map_err(|e| format!("{}: {e}", self.describe())),
            Step::SetFileNoCow { path, nocow, user_service } => {
                olo_system::btrfs::rewrite_file_nocow_with_service(path, *nocow, user_service.as_deref(), &mut |_, _| {}).map_err(|e| format!("{}: {e}", self.describe()))
            }
            Step::Signal { pid, signal } => {
                // SAFETY: kill with a pid and signal number has no memory effects.
                if unsafe { libc::kill(*pid, *signal) } == 0 || std::io::Error::last_os_error().raw_os_error() == Some(libc::ESRCH) { Ok(()) } else { Err(failed(std::io::Error::last_os_error())) }
            }
            Step::RestartGpu { .. } => Err(GPU_RESTART_GONE.to_owned()),
            Step::RestartBluetooth { device, driver } => restart_bluetooth(device, driver),
            Step::KeepOffCores { kept, on } => {
                let swept = crate::kept_core::sweep_all(kept, *on);
                tracing::info!(processes = swept.processes, threads = swept.threads, failed = swept.failed, "{}", self.describe());
                Ok(())
            }
            Step::StartProgram { argv } => {
                // (Olo's own, as the person: never another program, never root.)
                // SAFETY: geteuid has no preconditions.
                if argv.first().is_none_or(|p| !p.starts_with("olo-") || p.contains('/')) || unsafe { libc::geteuid() } == 0 {
                    return Err(format!("{}: not one of Olo's programs, as you", self.describe()));
                }
                let argv: Vec<std::ffi::OsString> = argv.iter().map(Into::into).collect();
                olo_xdg::open::spawn(&argv).map_err(failed)
            }
            Step::RemoveKeptBuild { home, name } => remove_kept_build(home, name, SESSION_ENTRIES).map_err(failed),
            Step::SwapOff => swap_off(Path::new("/proc/swaps")).map_err(|e| format!("{}: {e}", self.describe())),
            Step::FstabSwapOff => fstab_swap_off(Path::new("/etc/fstab")).map_err(failed),
            Step::LetSessionLockMemory { uid } => let_lock_memory(Path::new("/proc"), *uid).map_err(|e| format!("{}: {e}", self.describe())),
            Step::LetOloOpenFiles { uid, hard } => let_open_files(Path::new("/proc"), *uid, *hard).map_err(|e| format!("{}: {e}", self.describe())),
            Step::RemakeZramSwap { device } => {
                let start = |unit: &str| olo_system::systemd::start_afresh(unit, std::time::Duration::from_secs(30)).map_err(|e| e.to_string());
                remake_zram_swap(Path::new("/"), device, std::time::Duration::from_secs(10), &start).map_err(|e| format!("{}: {e}", self.describe()))
            }
            Step::AddShell { path } => add_shell(path).map_err(failed),
            Step::AddKernelArgument { arg, root } => add_kernel_argument(root, arg).map_err(failed),
            Step::RemoveKernelArgument { key, root } => remove_kernel_argument(root, key).map_err(failed),
            Step::TryShell { path } => try_shell(path),
            Step::SetLoginShell { user, shell } => set_login_shell(user, shell).map_err(|e| format!("{}: {e}", self.describe())),
            Step::InstallPackages { .. } | Step::RemovePackages { .. } | Step::UpdatePackages { .. } | Step::InstallRelease { .. } | Step::InstallRepository { .. } | Step::InstallPackageServices | Step::RefreshPackages => {
                self.run_with(&mut |_| {})
            }
            Step::CopyTree { from, to, mode } => copy_tree(from, to, *mode).map_err(failed),
            Step::MakeDir { path, mode, owner } => make_dir(path, *mode, owner.as_deref()).map_err(failed),
            // (Gone already, or holding something: left, and no failure.)
            Step::RemoveEmptyDir { path } => {
                let _ = std::fs::remove_dir(path);
                Ok(())
            }
            Step::SelinuxLabels { rules, restore } => selinux_labels(rules, restore).map_err(|e| format!("{}: {e}", self.describe())),
            Step::MakeSystemUsers { config } => {
                let out = std::process::Command::new("systemd-sysusers").arg(config).stdin(std::process::Stdio::null()).output();
                match out {
                    Ok(o) if o.status.success() => Ok(()),
                    Ok(o) => Err(format!("{}: systemd-sysusers: {}", self.describe(), String::from_utf8_lossy(&o.stderr).lines().last().unwrap_or("failed"))),
                    Err(e) => Err(failed(e)),
                }
            }
            Step::RebuildInitramfs => rebuild_initramfs(&mut |_| {}).map_err(|e| format!("{}: {e}", self.describe())),
            Step::SetCryptoPolicy { policy } => set_crypto_policy(policy).map_err(|e| format!("{}: {e}", self.describe())),
            Step::OpenSsh { server, before, after } => crate::pqc::ssh::apply(*server, before.as_deref(), after.as_deref()),
            Step::ValidateSshdConfig => crate::pqc::ssh::validate_server(Path::new("/")),
            Step::OpenPqcWizard => {
                // SAFETY: geteuid has no preconditions.
                if unsafe { libc::geteuid() } == 0 {
                    return Err("the Post-Quantum Transition Wizard runs as your user, not root".into());
                }
                let argv: Vec<std::ffi::OsString> = ["olo-doctor", "--pqc-wizard"].into_iter().map(Into::into).collect();
                olo_xdg::open::spawn(&argv).map_err(failed)
            }
        }
    }
}

/// What puts back what a step changes (Ben, 2026-11-16: "everything in
/// olo doctor that it does must be reversible, e.g. for any
/// fix/suggestion applied i should be able to undo/restore to the
/// previous behavior"): worked out just before the step runs, by whoever
/// runs it (the root helper for root's files: only it can read what
/// they hold), from how things stand then.
#[derive(Debug, Default, Clone, PartialEq)]
pub struct Inverse {
    /// What puts back what it changes (the file as it was, the unit as
    /// it stood, the value it had): done last-changed-first.
    pub restore: Vec<Step>,
    /// What makes that take effect (systemd reading its files again, a
    /// service started again): done after everything is put back, in
    /// the order the fix did them.
    pub after: Vec<Step>,
    /// What of it can't be put back, said plainly ("the packages stay
    /// updated").
    pub note: Option<String>,
}

impl Inverse {
    fn restore(steps: Vec<Step>) -> Inverse {
        Inverse { restore: steps, ..Default::default() }
    }

    fn after(step: Step) -> Inverse {
        Inverse { after: vec![step], ..Default::default() }
    }

    fn note(text: impl Into<String>) -> Inverse {
        Inverse { note: Some(text.into()), ..Default::default() }
    }
}

/// The steps that undo `done` (a fix's steps that ran, with what each
/// one's [`Step::inverse`] said before it did): everything put back,
/// last-changed-first, then what makes it take effect, each once; and
/// what can't be undone.
pub fn undo_of(done: Vec<Inverse>) -> (Vec<Step>, Vec<String>) {
    let mut steps: Vec<Step> = done.iter().rev().flat_map(|i| i.restore.iter().cloned()).collect();
    for step in done.iter().flat_map(|i| i.after.iter()) {
        if !steps.contains(step) {
            steps.push(step.clone());
        }
    }
    let mut notes: Vec<String> = Vec::new();
    for note in done.into_iter().filter_map(|i| i.note) {
        if !notes.contains(&note) {
            notes.push(note);
        }
    }
    (steps, notes)
}

/// Where copies are kept of what a fix replaces that can't be written
/// back from words (a program, a picture): root's under /var/lib, the
/// person's with Olo Doctor's state. (`OLO_DOCTOR_KEPT`: tests.)
fn kept_dir() -> PathBuf {
    if let Some(dir) = std::env::var_os("OLO_DOCTOR_KEPT") {
        return dir.into();
    }
    // SAFETY: geteuid has no preconditions.
    if unsafe { libc::geteuid() } == 0 { PathBuf::from("/var/lib/olo/doctor/kept") } else { olo_xdg::state_dir().join("doctor/kept") }
}

fn mode_of(path: &Path) -> u32 {
    use std::os::unix::fs::PermissionsExt as _;
    std::fs::metadata(path).map(|m| m.permissions().mode() & 0o7777).unwrap_or(0o644)
}

/// The steps that make file `path` what it is now: its words written
/// back, or a kept copy of it copied back; removed, if it isn't there
/// now. None: it can't be kept (a folder; no room for the copy).
fn put_back(path: &Path) -> Option<Vec<Step>> {
    let Ok(meta) = std::fs::symlink_metadata(path) else { return Some(vec![Step::RemoveFile { path: path.to_owned() }]) };
    if !meta.is_file() {
        return None;
    }
    let mode = mode_of(path);
    let bytes = std::fs::read(path).ok()?;
    // (Settings are words, and small: kept in the step itself, so the
    // undo reads as what it writes.)
    if bytes.len() <= 256 << 10
        && let Ok(content) = String::from_utf8(bytes.clone())
    {
        return Some(vec![Step::WriteFile { path: path.to_owned(), content, mode }]);
    }
    let dir = kept_dir();
    std::fs::create_dir_all(&dir).ok()?;
    let stamp = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos());
    let kept = dir.join(format!("{stamp}-{}", path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()));
    write_bytes(&kept, &bytes, 0o600).ok()?;
    Some(vec![Step::CopyFile { from: kept, to: path.to_owned(), mode }])
}

/// The kernel's argument for `key` as it's kept under `root` now
/// ("preempt=full"; a bare "quiet"): from /etc/kernel/cmdline, else the
/// first boot entry's options, else GRUB's defaults (both its lines),
/// else Limine's (CachyOS's /etc/default/limine).
fn kernel_argument(root: &Path, key: &str) -> Option<String> {
    let cmdline = std::fs::read_to_string(root.join("etc/kernel/cmdline"))
        .ok()
        .or_else(|| {
            let mut entries: Vec<PathBuf> = std::fs::read_dir(root.join("boot/loader/entries")).ok()?.flatten().map(|e| e.path()).filter(|p| p.extension().is_some_and(|e| e == "conf")).collect();
            entries.sort();
            let text = std::fs::read_to_string(entries.first()?).ok()?;
            text.lines().find_map(|l| l.strip_prefix("options ").map(str::to_owned))
        })
        .or_else(|| olo_system::kernel_tuning::kept_in_boot_files(root))?;
    cmdline.split_whitespace().find(|a| a.split('=').next() == Some(key)).map(str::to_owned)
}

/// `user`'s login shell, as /etc/passwd has it.
fn login_shell(passwd: &Path, user: &str) -> Option<PathBuf> {
    let text = std::fs::read_to_string(passwd).ok()?;
    text.lines().find_map(|l| {
        let mut f = l.split(':');
        (f.next() == Some(user)).then(|| f.nth(5).map(PathBuf::from)).flatten()
    })
}

impl Step {
    /// What puts back what this step is about to change: see
    /// [`Inverse`]. Read from how things stand now, so it's asked just
    /// before [`Step::run`].
    pub fn inverse(&self) -> Inverse {
        let cant = |what: &str| Inverse::note(what);
        match self {
            Step::SetCompositorGrant { uid, enabled } => {
                let was = olo_system::caps::chosen(Path::new("/"), 0, *uid);
                if was == *enabled { Inverse::default() } else { Inverse::restore(vec![Step::SetCompositorGrant { uid: *uid, enabled: was }]) }
            }
            // Undo a new preference. Never offer to reinstall a file that broke SSH.
            Step::OpenSsh { server, before: None, after } => Inverse::restore(vec![Step::OpenSsh { server: *server, before: after.clone(), after: None }]),
            Step::OpenSsh { .. } => Inverse::default(),
            Step::WriteFile { path, content, .. } => match put_back(path) {
                // (As it is already: nothing changes, nothing to undo.)
                Some(back) if matches!(back.as_slice(), [Step::WriteFile { content: now, .. }] if now == content) => Inverse::default(),
                Some(back) => Inverse::restore(back),
                None => cant(&format!("What {} held couldn't be kept.", path.display())),
            },
            Step::CopyFile { to, .. } | Step::InstallProgram { to, .. } | Step::InstallRelease { to, .. } => match put_back(to) {
                Some(back) => Inverse::restore(back),
                None => cant(&format!("What {} held couldn't be kept.", to.display())),
            },
            Step::RemoveFile { path } => match put_back(path) {
                // (Not there: nothing is removed.)
                Some(back) if matches!(back.as_slice(), [Step::RemoveFile { .. }]) => Inverse::default(),
                Some(back) => Inverse::restore(back),
                None => cant(&format!("What {} held couldn't be kept.", path.display())),
            },
            Step::CopyTree { from, to, .. } => {
                // Each file it will write: as it is now.
                let mut steps = Vec::new();
                let mut lost = false;
                for name in std::fs::read_dir(from).into_iter().flatten().flatten().filter(|e| e.path().is_file()).map(|e| e.file_name()) {
                    match put_back(&to.join(&name)) {
                        Some(back) => steps.extend(back),
                        None => lost = true,
                    }
                }
                Inverse { restore: steps, after: Vec::new(), note: lost.then(|| format!("Some of what {} held couldn't be kept.", to.display())) }
            }
            Step::MakeDir { path, .. } => {
                if path.exists() {
                    Inverse::default()
                } else {
                    Inverse::restore(vec![Step::RemoveEmptyDir { path: path.clone() }])
                }
            }
            Step::RemoveEmptyDir { path } => {
                if path.is_dir() {
                    Inverse::restore(vec![Step::MakeDir { path: path.clone(), mode: mode_of(path), owner: None }])
                } else {
                    Inverse::default()
                }
            }
            Step::WriteSysfs { path, value } => match std::fs::read_to_string(path) {
                Ok(now) => {
                    // (A choice shows all its values, the one in force in
                    // brackets: "always [madvise] never".)
                    let now = now.trim();
                    let now = now.split_whitespace().find_map(|w| w.strip_prefix('[').and_then(|w| w.strip_suffix(']'))).unwrap_or(now).to_owned();
                    if now == value.trim() {
                        Inverse::default()
                    } else if let Some(sibling) = dirty_sysctl_sibling(path, &now) {
                        // Writing 0 to dirty_bytes is a no-op in Linux: restore
                        // the paired *_ratio (or *_bytes) knob that was active.
                        Inverse::restore(vec![sibling])
                    } else {
                        Inverse::restore(vec![Step::WriteSysfs { path: path.clone(), value: now }])
                    }
                }
                Err(_) => cant(&format!("What {} was set to couldn't be read.", path.display())),
            },
            Step::UserUnit { name, action } => {
                let active = olo_system::systemd::user_unit(name).is_ok_and(|u| u.running());
                let unit = |action: UnitAction| Step::UserUnit { name: name.clone(), action };
                match action {
                    UnitAction::Start if !active => Inverse::restore(vec![unit(UnitAction::Stop)]),
                    UnitAction::Stop if active => Inverse::restore(vec![unit(UnitAction::Start)]),
                    UnitAction::Restart if active => Inverse::after(unit(UnitAction::Restart)),
                    UnitAction::Restart => Inverse::restore(vec![unit(UnitAction::Stop)]),
                    _ => Inverse::default(),
                }
            }
            Step::SetFileNoCow { path, nocow, user_service } => match olo_system::btrfs::is_nocow(path) {
                Ok(was) if was == *nocow => Inverse::default(),
                Ok(was) => Inverse::restore(vec![Step::SetFileNoCow { path: path.clone(), nocow: was, user_service: user_service.clone() }]),
                Err(_) => cant(&format!("Whether {} used copy-on-write before couldn't be read.", path.display())),
            },
            Step::Unit { name, action } => {
                let state = unit_state(name).ok();
                let (active, enabled) = (state.as_ref().is_some_and(|s| s.active), state.as_ref().is_some_and(|s| s.enabled));
                let unit = |action: UnitAction| Step::Unit { name: name.clone(), action };
                match action {
                    UnitAction::Start if !active => Inverse::restore(vec![unit(UnitAction::Stop)]),
                    UnitAction::Stop if active => Inverse::restore(vec![unit(UnitAction::Start)]),
                    UnitAction::Enable if !enabled => Inverse::restore(vec![unit(UnitAction::Disable)]),
                    UnitAction::Disable if enabled => Inverse::restore(vec![unit(UnitAction::Enable)]),
                    UnitAction::Start | UnitAction::Stop | UnitAction::Enable | UnitAction::Disable => Inverse::default(),
                    // (Its files put back, systemd reads them again; a
                    // service running before runs again with them, and
                    // one this started is stopped.)
                    UnitAction::Reload => Inverse::after(unit(UnitAction::Reload)),
                    UnitAction::Restart if active => Inverse::after(unit(UnitAction::Restart)),
                    UnitAction::Restart => Inverse::restore(vec![unit(UnitAction::Stop)]),
                    UnitAction::MakeDefault => match std::fs::read_link("/etc/systemd/system/default.target").ok().and_then(|t| t.file_name().map(|n| n.to_string_lossy().into_owned())) {
                        Some(was) if was == *name => Inverse::default(),
                        Some(was) => Inverse::restore(vec![Step::Unit { name: was, action: UnitAction::MakeDefault }]),
                        None => cant("What the computer started to before isn't known."),
                    },
                }
            }
            Step::NetworkManagerReload => Inverse::after(Step::NetworkManagerReload),
            Step::SessionBusReload => Inverse::after(Step::SessionBusReload),
            Step::RebuildInitramfs => Inverse::after(Step::RebuildInitramfs),
            Step::SetSessionEnvironment { vars } => {
                let now = olo_system::env::manager_environment().unwrap_or_default();
                let was: Vec<(String, String)> = vars.iter().filter_map(|(k, v)| now.iter().find(|(n, _)| n == k).filter(|(_, old)| old != v).cloned()).collect();
                let unset = vars.iter().any(|(k, _)| !now.iter().any(|(n, _)| n == k));
                Inverse {
                    restore: if was.is_empty() { Vec::new() } else { vec![Step::SetSessionEnvironment { vars: was }] },
                    after: Vec::new(),
                    note: unset.then(|| "A variable it sets for the session stays set until you log out.".to_owned()),
                }
            }
            Step::AddShell { path } => {
                let shells = Path::new("/etc/shells");
                let listed = std::fs::read_to_string(shells).is_ok_and(|t| t.lines().any(|l| Path::new(l.trim()) == path));
                if listed { Inverse::default() } else { put_back(shells).map(Inverse::restore).unwrap_or_default() }
            }
            Step::AddKernelArgument { arg, root } => {
                let key = arg.split('=').next().unwrap_or(arg);
                match kernel_argument(root, key) {
                    Some(was) if was == *arg => Inverse::default(),
                    Some(was) => Inverse::restore(vec![Step::AddKernelArgument { arg: was, root: root.clone() }]),
                    None => Inverse::restore(vec![Step::RemoveKernelArgument { key: key.to_owned(), root: root.clone() }]),
                }
            }
            Step::RemoveKernelArgument { key, root } => match kernel_argument(root, key) {
                Some(was) => Inverse::restore(vec![Step::AddKernelArgument { arg: was, root: root.clone() }]),
                None => Inverse::default(),
            },
            Step::SetLoginShell { user, shell } => match login_shell(Path::new("/etc/passwd"), user) {
                Some(was) if was == *shell => Inverse::default(),
                Some(was) => Inverse::restore(vec![Step::SetLoginShell { user: user.clone(), shell: was }]),
                None => cant(&format!("{user}'s login shell before isn't known.")),
            },
            // Those it installs that aren't installed now: removed again;
            // those it removes that are: installed again.
            Step::InstallPackages { names } => {
                let new: Vec<String> = names.iter().filter(|n| olo_system::packages::installed(n) == Some(false)).cloned().collect();
                if new.is_empty() { Inverse::default() } else { Inverse::restore(vec![Step::RemovePackages { names: new }]) }
            }
            Step::RemovePackages { names } => {
                let there: Vec<String> = names.iter().filter(|n| olo_system::packages::installed(n) == Some(true)).cloned().collect();
                if there.is_empty() { Inverse::default() } else { Inverse::restore(vec![Step::InstallPackages { names: there }]) }
            }
            Step::KeepOffCores { kept, on } => Inverse::restore(vec![Step::KeepOffCores { kept: kept.clone(), on: !on }]),
            Step::FstabSwapOff => put_back(Path::new("/etc/fstab")).map(Inverse::restore).unwrap_or_default(),
            // What can't be put back, said.
            Step::UpdatePackages { .. } => cant("The packages stay updated: an update can't be taken back."),
            // (Nothing to take back: the lists follow the sources, which
            // their own steps put back.)
            Step::RefreshPackages => Inverse::default(),
            Step::InstallPackageServices => cant(if olo_system::packages::dnf_installed() { "PackageKit and dnf's service stay installed." } else { "PackageKit stays installed." }),
            Step::InstallRepository { name, .. } => cant(&format!("The {name} repository stays added (its release package can be removed in OS Updates).")),
            Step::AllowThunderbolt { .. } => cant("The Thunderbolt device stays let in (boltctl forget takes it out)."),
            Step::SelinuxLabels { .. } => cant("The SELinux labels stay recorded."),
            Step::MakeSystemUsers { .. } => cant("The system users it made stay."),
            Step::RemoveKeptBuild { name, .. } => cant(&format!("The kept build {name} is gone for good.")),
            Step::SwapOff => cant("Swap is back at the next start (or as /etc/fstab says once it's put back)."),
            Step::RemakeZramSwap { .. } => Inverse::default(),
            Step::SetCryptoPolicy { policy } => match current_crypto_policy(Path::new("/")) {
                Some(was) if was == *policy => Inverse::default(),
                Some(was) => Inverse::restore(vec![Step::SetCryptoPolicy { policy: was }]),
                None => cant("What the system crypto policy was before couldn't be read."),
            },
            // What changes nothing that stays: a process ended, hardware
            // started again, a program run.
            Step::Signal { .. }
            | Step::RestartGpu { .. }
            | Step::RestartBluetooth { .. }
            | Step::TryShell { .. }
            | Step::StartProgram { .. }
            | Step::LetSessionLockMemory { .. }
            | Step::LetOloOpenFiles { .. }
            | Step::ValidateSshdConfig
            | Step::OpenPqcWizard => Inverse::default(),
        }
    }
}

/// Record SELinux's labels for `rules` and put them on `restore` (see
/// `Step::SelinuxLabels`); nothing where SELinux is off.
fn selinux_labels(rules: &[(String, String)], restore: &[PathBuf]) -> Result<(), String> {
    if !Path::new("/sys/fs/selinux/enforce").exists() {
        return Ok(());
    }
    let run = |args: &[&str]| -> Result<String, String> {
        let o = std::process::Command::new(args[0]).args(&args[1..]).stdin(std::process::Stdio::null()).output().map_err(|e| format!("{}: {e}", args[0]))?;
        if o.status.success() { Ok(String::new()) } else { Err(format!("{}: {}", args[0], String::from_utf8_lossy(&o.stderr).lines().last().unwrap_or("failed"))) }
    };
    for (regex, kind) in rules {
        // Added, or changed if one is there already.
        if run(&["semanage", "fcontext", "-a", "-t", kind, regex]).is_err() {
            run(&["semanage", "fcontext", "-m", "-t", kind, regex])?;
        }
    }
    for p in restore.iter().filter(|p| p.exists()) {
        run(&["restorecon", "-R", &p.display().to_string()])?;
    }
    Ok(())
}

/// `path` made with `mode`, owned by user `owner` and their group.
/// Where builds kept to fall back to are, in a home (`tools/keep-build.sh`).
pub const KEPT_BUILDS: &str = ".local/olo-kept";

/// Where a kept build's login screen entry may be (an image-based system's
/// /usr is read-only: /usr/local's).
const SESSION_ENTRIES: &[&str] = &["/usr/share/wayland-sessions", "/usr/local/share/wayland-sessions"];

/// `Step::RemoveKeptBuild`: `home`'s kept build `name` and its entry in
/// any of `sessions`, then the kept builds' folder if that was the last.
fn remove_kept_build(home: &Path, name: &str, sessions: &[&str]) -> std::io::Result<()> {
    let plain = !name.is_empty() && !name.starts_with('.') && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_');
    if !plain || !home.is_absolute() {
        return Err(std::io::Error::new(std::io::ErrorKind::InvalidInput, format!("not a kept build: {name}")));
    }
    let kept = home.join(KEPT_BUILDS);
    let dir = kept.join(name);
    match std::fs::symlink_metadata(&dir) {
        // (`remove_dir_all` follows no link inside it.)
        Ok(m) if m.is_dir() => std::fs::remove_dir_all(&dir)?,
        Ok(_) => return Err(std::io::Error::new(std::io::ErrorKind::InvalidInput, format!("{} isn't a folder", dir.display()))),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(e),
    }
    for folder in sessions {
        match std::fs::remove_file(Path::new(folder).join(format!("olo-kept-{name}.desktop"))) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e),
            _ => {}
        }
    }
    // (The folder of them, if that was the last: as keep-build.sh leaves it.)
    let _ = std::fs::remove_dir(&kept);
    Ok(())
}

fn make_dir(path: &Path, mode: u32, owner: Option<&str>) -> std::io::Result<()> {
    use std::os::unix::fs::PermissionsExt as _;
    std::fs::create_dir_all(path)?;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode))?;
    if let Some(name) = owner {
        let c = std::ffi::CString::new(name).map_err(std::io::Error::other)?;
        // SAFETY: getpwnam's static entry, read at once.
        let ids = unsafe {
            let pw = libc::getpwnam(c.as_ptr());
            (!pw.is_null()).then(|| ((*pw).pw_uid, (*pw).pw_gid))
        };
        let (uid, gid) = ids.ok_or_else(|| std::io::Error::other(format!("there's no user {name}")))?;
        std::os::unix::fs::chown(path, Some(uid), Some(gid))?;
    }
    Ok(())
}

/// Every installed kernel's start-up image made again by the program the
/// system makes them with (the image is the distribution's to make):
/// dracut (Fedora's, and some Arch systems'), else Arch's mkinitcpio
/// (`limine-mkinitcpio` where Limine starts the computer, which makes
/// them and brings Limine's entries up to date), telling how it goes
/// from what the program says as it goes (dracut's `--verbose`: Fedora's
/// dracut says only warnings without it): each kernel's image as it
/// begins and each module or hook it takes in ("6.17.7: plymouth"),
/// each image done. Its last words say why, when it fails.
fn rebuild_initramfs(progress: &mut dyn FnMut(String)) -> Result<(), String> {
    use std::io::BufRead as _;
    let found = |p: &'static str| Path::new(p).exists().then_some(p);
    // (Debian's initramfs-tools: update-initramfs, every kernel's.)
    let (program, args, name): (&str, &[&str], &str) = match (found("/usr/bin/dracut"), found("/usr/bin/limine-mkinitcpio"), found("/usr/bin/mkinitcpio"), found("/usr/sbin/update-initramfs")) {
        (Some(dracut), ..) => (dracut, &["--force", "--regenerate-all", "--verbose"], "dracut"),
        (None, Some(limine), ..) => (limine, &[], "limine-mkinitcpio"),
        (None, None, Some(mkinitcpio), _) => (mkinitcpio, &["-P"], "mkinitcpio"),
        (None, None, None, Some(update)) => (update, &["-u", "-k", "all"], "update-initramfs"),
        _ => return Err("neither dracut, mkinitcpio nor update-initramfs is installed: nothing here makes start-up images".into()),
    };
    // (dracut says what it does on its errors' stream, mkinitcpio on its
    // output: both read, together.)
    let mut child = std::process::Command::new(program)
        .args(args)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .map_err(|e| format!("{name}: {e}"))?;
    let (tx, rx) = std::sync::mpsc::channel::<String>();
    let readers: Vec<_> = [child.stdout.take().map(|o| Box::new(o) as Box<dyn std::io::Read + Send>), child.stderr.take().map(|e| Box::new(e) as Box<dyn std::io::Read + Send>)]
        .into_iter()
        .flatten()
        .map(|from| {
            let tx = tx.clone();
            std::thread::spawn(move || {
                for line in std::io::BufReader::new(from).lines().map_while(Result::ok) {
                    if tx.send(line).is_err() {
                        break;
                    }
                }
            })
        })
        .collect();
    drop(tx);
    let mut last = String::new();
    let mut kernel = String::new();
    for line in rx {
        if let Some(said) = initramfs_progress(&line, &mut kernel) {
            progress(said);
        }
        if !line.trim().is_empty() {
            last = line;
        }
    }
    for r in readers {
        let _ = r.join();
    }
    match child.wait() {
        Ok(s) if s.success() => Ok(()),
        Ok(_) => Err(format!("{name}: {}", initramfs_error(&last))),
        Err(e) => Err(format!("{name}: {e}")),
    }
}

fn initramfs_error(last: &str) -> &str {
    let line = last.trim();
    for prefix in ["==> ERROR:", "dracut[F]:", "dracut[E]:", "dracut:", "update-initramfs:", "E:"] {
        if let Some(message) = line.strip_prefix(prefix) {
            return message.trim_start();
        }
    }
    line
}

/// What a line of dracut's says of how it goes (`kernel`: the image
/// being made now, from its file's name).
fn initramfs_progress(line: &str, kernel: &mut String) -> Option<String> {
    // (mkinitcpio's: "==> Building image from preset:
    // /etc/mkinitcpio.d/linux-zen.preset: 'default'", then "  -> Running
    // build hook: [plymouth]" for each, then "==> Image generation
    // successful".)
    if let Some(preset) = line.strip_prefix("==> Building image from preset: ") {
        let file = preset.split(':').next().unwrap_or(preset);
        *kernel = Path::new(file.trim()).file_stem().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        return Some(format!("{kernel}: starting"));
    }
    if let Some(hook) = line.trim_start().strip_prefix("-> Running build hook: [").and_then(|h| h.strip_suffix(']')) {
        return Some(if kernel.is_empty() { format!("including {hook}") } else { format!("{kernel}: including {hook}") });
    }
    if line.starts_with("==> Image generation successful") {
        return Some(if kernel.is_empty() { "made".to_owned() } else { format!("{kernel}: made") });
    }
    // (update-initramfs's: "update-initramfs: Generating
    // /boot/initrd.img-6.12.122+deb13-amd64", one for each kernel.)
    if let Some(image) = line.strip_prefix("update-initramfs: Generating ") {
        *kernel = image.trim().rsplit_once("initrd.img-").map_or_else(|| image.trim().to_owned(), |(_, k)| k.to_owned());
        return Some(format!("{kernel}: making"));
    }
    // (Each kernel's run begins "Executing: /usr/bin/dracut --kver=…".)
    if line.contains("Executing:")
        && let Some(k) = line.split_whitespace().find_map(|w| w.strip_prefix("--kver="))
    {
        *kernel = k.to_owned();
        return Some(format!("{kernel}: starting"));
    }
    let said = line.split_once("*** ")?.1.trim_end().trim_end_matches(" ***");
    let of = |what: String| if kernel.is_empty() { what } else { format!("{kernel}: {what}") };
    if let Some(module) = said.strip_prefix("Including module: ") {
        return Some(of(format!("including {module}")));
    }
    if said.starts_with("Creating initramfs image file '") && said.ends_with(" done") {
        return Some(of("made".into()));
    }
    if said.starts_with("Creating image file '") {
        return Some(of("writing the image".into()));
    }
    None
}

/// Every file of `from` copied into `to`, each over its old self.
fn copy_tree(from: &Path, to: &Path, mode: u32) -> std::io::Result<()> {
    std::fs::create_dir_all(to)?;
    for e in std::fs::read_dir(from)? {
        let e = e?;
        let target = to.join(e.file_name());
        if e.file_type()?.is_dir() {
            copy_tree(&e.path(), &target, mode)?;
        } else {
            write_bytes(&target, &std::fs::read(e.path())?, mode)?;
        }
    }
    Ok(())
}

/// A few names, and how many more ("kernel, linux-firmware and 4 more").
/// As Olo's healer does it (apps/wifi-heal/src/bluetooth.rs, `reset`):
/// unbound (if currently bound), reset where it can be, bound again —
/// compacting/reclaiming contiguous memory on `ENOMEM`; BlueZ takes it up.
fn restart_bluetooth(device: &Path, driver: &Path) -> Result<(), String> {
    restart_bluetooth_in(
        device,
        driver,
        Path::new("/proc"),
        std::time::Duration::from_millis(500),
        || {
            // SAFETY: sync() flushes dirty pages before emergency cache drop.
            unsafe { libc::sync() };
        },
        |bind_path, id| std::fs::write(bind_path, id),
    )
}

fn restart_bluetooth_in<S, B>(device: &Path, driver: &Path, proc_root: &Path, pause: std::time::Duration, mut sync_fn: S, mut try_bind: B) -> Result<(), String>
where
    S: FnMut(),
    B: FnMut(&Path, &str) -> std::io::Result<()>,
{
    let id = device.file_name().ok_or("no device name")?.to_string_lossy().into_owned();
    if device.join("driver").exists() {
        std::fs::write(driver.join("unbind"), &id).map_err(|e| format!("letting go of {id}: {e}"))?;
        if !pause.is_zero() {
            std::thread::sleep(pause);
        }
    }
    if device.join("reset").exists()
        && let Err(e) = std::fs::write(device.join("reset"), "1")
    {
        tracing::info!("doctor: {id}'s reset: {e} (taken up again as it is)");
    }
    if !pause.is_zero() {
        std::thread::sleep(pause);
    }
    let bind_path = driver.join("bind");
    let is_oom = |e: &std::io::Error| e.raw_os_error() == Some(libc::ENOMEM) || e.kind() == std::io::ErrorKind::OutOfMemory;
    let write_vm = |name: &str, val: &str| {
        let _ = std::fs::write(proc_root.join("sys/vm").join(name), val);
    };
    match try_bind(&bind_path, &id) {
        Ok(()) => return Ok(()),
        Err(e) if !is_oom(&e) => return Err(format!("taking up {id} again: {e}")),
        Err(_) => {}
    }
    // Step 1: pure compaction (zero cache evicted).
    write_vm("compact_memory", "1\n");
    match try_bind(&bind_path, &id) {
        Ok(()) => {
            tracing::info!("doctor: bound {id} after compacting memory");
            return Ok(());
        }
        Err(e) if !is_oom(&e) => return Err(format!("taking up {id} again: {e}")),
        Err(_) => {}
    }
    // Step 2: reclaim unused slab objects (dentries/inodes) + compact.
    write_vm("drop_caches", "2\n");
    write_vm("compact_memory", "1\n");
    match try_bind(&bind_path, &id) {
        Ok(()) => {
            tracing::info!("doctor: bound {id} after reclaiming slab caches and compacting memory");
            return Ok(());
        }
        Err(e) if !is_oom(&e) => return Err(format!("taking up {id} again: {e}")),
        Err(_) => {}
    }
    // Step 3: emergency last resort — flush dirty pages, drop clean caches & slab, compact.
    sync_fn();
    write_vm("drop_caches", "3\n");
    write_vm("compact_memory", "1\n");
    try_bind(&bind_path, &id).map_err(|e| format!("taking up {id} again: {e}"))?;
    tracing::info!("doctor: bound {id} after dropping clean caches and compacting memory");
    Ok(())
}

/// What a request to start a graphics card again in place is answered
/// (`Step::RestartGpu`).
pub(crate) const GPU_RESTART_GONE: &str =
    "Olo no longer starts a graphics card again in place: unloading its driver after a failed power change can hang in the kernel. Restarting the computer is what brings the card back";

/// Why `steps` are refused as a whole, if they are: before any of them
/// is begun, so nothing of a request that can't be finished is done (the
/// programs quit and the services stopped ahead of a card's restart).
pub(crate) fn refused(steps: &[Step]) -> Option<&'static str> {
    steps.iter().any(|s| matches!(s, Step::RestartGpu { .. })).then_some(GPU_RESTART_GONE)
}

fn package_progress(p: olo_system::packages::Progress) -> String {
    use olo_system::packages::Progress as P;
    match p {
        P::Percent(n) => format!("{n}%"),
        P::Status(s) => s.to_owned(),
        P::Package(name) => name,
    }
}

/// The reply stays in English for logs and the command line. Doctor and
/// the Installer show the step and the reason in the window's language.
/// Leave libalpm's own errors and unrelated steps alone.
pub fn package_refusal(reply: &str) -> Option<String> {
    use olo_kit::{tr, words};
    let (step, reason) = if reply.starts_with("Installing ") || reply.starts_with("Removing ") { reply.split_once(": ")? } else { ("", reply) };
    let detail = match reason {
        "On Arch, update the whole system in OS Updates."
        | "On Arch, manage repositories in pacman.conf and update the system in OS Updates."
        | "These packages need a system update. Update the system in OS Updates first." => words::of_said(reason),
        _ => {
            if let Some(name) = reason.strip_prefix("Invalid package name \"").and_then(|s| s.strip_suffix("\".")) {
                tr!("“{}” isn’t a valid package name.", name)
            } else if let Some(name) = reason.strip_prefix("pacman.conf excludes ").and_then(|s| s.strip_suffix('.')) {
                tr!("pacman.conf excludes {}.", name)
            } else if let Some(name) = reason.strip_prefix("The configured repositories have no package named ").and_then(|s| s.strip_suffix('.')) {
                tr!("The configured repositories have no package named {}.", name)
            } else {
                let error = reason.strip_suffix(" If the lists are stale, update the whole system in OS Updates.")?;
                tr!("{} If the lists are stale, update the whole system in OS Updates.", words::of_said(error))
            }
        }
    };
    // A list longer than three ends in “and N more”. A single
    // package name can also be an English word. Keep it as written.
    let names = |list: &str| if list.ends_with(" more") { words::of_said(list) } else { list.to_owned() };
    if step.is_empty() {
        Some(detail)
    } else if let Some(list) = step.strip_prefix("Installing ") {
        Some(tr!("Couldn’t install {}. {}", names(list), detail))
    } else {
        step.strip_prefix("Removing ").map(|list| tr!("Couldn’t remove {}. {}", names(list), detail))
    }
}

fn short_list(names: &[String]) -> String {
    match names.len() {
        0..=3 => names.join(", "),
        n => format!("{} and {} more", names[..3].join(", "), n - 3),
    }
}

/// `path` listed in /etc/shells (it is already: nothing written).
/// The swap areas the kernel lists (`/proc/swaps`' text): each line's
/// device or file, after the heading's, and its size in bytes. (A space
/// in a name comes as the kernel writes it, `\040`: undone.)
pub fn swap_areas(swaps: &str) -> Vec<(String, u64)> {
    let unescaped = |name: &str| {
        let (mut out, mut rest) = (Vec::new(), name.as_bytes());
        while let Some((&b, tail)) = rest.split_first() {
            let octal = tail.get(..3).filter(|d| b == b'\\' && d.iter().all(|c| (b'0'..=b'7').contains(c)));
            match octal {
                Some(d) => {
                    out.push(d.iter().fold(0u32, |n, c| n * 8 + (c - b'0') as u32) as u8);
                    rest = &tail[3..];
                }
                None => {
                    out.push(b);
                    rest = tail;
                }
            }
        }
        String::from_utf8_lossy(&out).into_owned()
    };
    swaps
        .lines()
        .skip(1)
        .filter_map(|l| {
            let mut words = l.split_whitespace();
            let (name, _kind, kib) = (words.next()?, words.next()?, words.next()?.parse::<u64>().ok()?);
            Some((unescaped(name), kib * 1024))
        })
        .collect()
}

/// Every swap area in `swaps` (/proc/swaps) turned off. All are tried;
/// the first that couldn't be is the error.
fn swap_off(swaps: &Path) -> Result<(), String> {
    let text = std::fs::read_to_string(swaps).map_err(|e| e.to_string())?;
    let mut failed = None;
    for (area, _) in swap_areas(&text) {
        let Ok(path) = std::ffi::CString::new(area.as_bytes()) else { continue };
        // SAFETY: swapoff(2) with a NUL-terminated path.
        if unsafe { libc::swapoff(path.as_ptr()) } != 0 {
            let e = std::io::Error::last_os_error();
            failed.get_or_insert(format!("{area}: {e}"));
        }
    }
    failed.map_or(Ok(()), Err)
}

/// See `Step::RemakeZramSwap`. `root` is the file system's ("/"; a
/// test's tree), `patience` how long the device is asked to reset and
/// the swap waited for, `start` starts a system unit and waits for it.
fn remake_zram_swap(root: &Path, device: &str, patience: std::time::Duration, start: &dyn Fn(&str) -> Result<(), String>) -> Result<(), String> {
    if !device.starts_with("zram") || !device["zram".len()..].bytes().all(|b| b.is_ascii_digit()) {
        return Err(format!("{device} isn't a zram device"));
    }
    let node = format!("/dev/{device}");
    let on = |root: &Path| std::fs::read_to_string(root.join("proc/swaps")).is_ok_and(|t| swap_areas(&t).iter().any(|(name, _)| *name == node));
    if on(root) {
        let path = std::ffi::CString::new(node.as_bytes()).map_err(|e| e.to_string())?;
        // SAFETY: swapoff(2) with a NUL-terminated path.
        if unsafe { libc::swapoff(path.as_ptr()) } != 0 {
            return Err(format!("its swap couldn't be turned off: {}", std::io::Error::last_os_error()));
        }
    }
    // Reset, once nothing has it open.
    let block = root.join("sys/block").join(device);
    let empty = |block: &Path| std::fs::read_to_string(block.join("disksize")).is_ok_and(|s| s.trim() == "0");
    let until = std::time::Instant::now() + patience;
    while !empty(&block) {
        match std::fs::write(block.join("reset"), "1") {
            Ok(()) => break,
            Err(e) if e.raw_os_error() == Some(libc::EBUSY) && std::time::Instant::now() < until => std::thread::sleep(std::time::Duration::from_millis(100)),
            Err(e) => return Err(format!("the device couldn't be reset: {e}")),
        }
    }
    // Its unit sets it up at the size its settings give, and turns it on.
    start(&format!("dev-{device}.swap"))?;
    let until = std::time::Instant::now() + patience;
    while !on(root) {
        if std::time::Instant::now() >= until {
            return Err(format!("the swap on {node} didn't come back (systemctl status dev-{device}.swap says why)"));
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    Ok(())
}

/// The processes of account `uid` under `proc` (/proc), by their ids.
pub fn processes_of(proc: &Path, uid: u32) -> Vec<i32> {
    use std::os::unix::fs::MetadataExt as _;
    let mut pids: Vec<i32> =
        std::fs::read_dir(proc).into_iter().flatten().flatten().filter(|e| e.metadata().is_ok_and(|m| m.uid() == uid)).filter_map(|e| e.file_name().to_string_lossy().parse::<i32>().ok()).collect();
    pids.sort_unstable();
    pids
}

/// Every running process of `uid` let lock memory without limit. Those
/// that have ended meanwhile are passed over; the error is the first
/// other refusal, when none could be changed.
fn let_lock_memory(proc: &Path, uid: u32) -> Result<(), String> {
    let all = libc::rlimit64 { rlim_cur: libc::RLIM64_INFINITY, rlim_max: libc::RLIM64_INFINITY };
    let (mut changed, mut refused) = (0, None);
    for pid in processes_of(proc, uid) {
        // SAFETY: prlimit64(2) reads `all`; no old limit is asked for.
        if unsafe { libc::prlimit64(pid, libc::RLIMIT_MEMLOCK, &all, std::ptr::null_mut()) } == 0 {
            changed += 1;
        } else {
            let e = std::io::Error::last_os_error();
            if e.raw_os_error() != Some(libc::ESRCH) {
                refused.get_or_insert(e.to_string());
            }
        }
    }
    match refused {
        Some(e) if changed == 0 => Err(e),
        _ => Ok(()),
    }
}

/// Every running Olo program of `uid` (by its name: "olo-…") let keep
/// as many files open as Olo gives every program: its soft limit raised
/// towards its hard one as far as Olo's number, never lowered
/// (`olo_crash::open_files_to_start`, what each gives itself as it
/// starts), and, where this runs as root, a hard limit under `hard`
/// raised to it first; and, as root, the account's service manager's
/// hard limit alone (its name, "systemd"). Those that have ended
/// meanwhile are passed over; the error is the first other refusal,
/// when none could be changed.
fn let_open_files(proc: &Path, uid: u32, hard: u64) -> Result<(), String> {
    // SAFETY: geteuid(2) only reads.
    let root = unsafe { libc::geteuid() } == 0;
    let (mut changed, mut refused) = (0, None);
    for pid in processes_of(proc, uid) {
        let name = std::fs::read_to_string(proc.join(format!("{pid}/comm"))).unwrap_or_default();
        let manager = root && name.trim_end() == "systemd";
        if !name.starts_with("olo-") && !manager {
            continue;
        }
        let mut limit = libc::rlimit64 { rlim_cur: 0, rlim_max: 0 };
        // SAFETY: prlimit64(2) writes `limit`; nothing is set.
        if unsafe { libc::prlimit64(pid, libc::RLIMIT_NOFILE, std::ptr::null(), &mut limit) } != 0 {
            continue;
        }
        let was = (limit.rlim_cur, limit.rlim_max);
        if root && limit.rlim_max != libc::RLIM64_INFINITY && limit.rlim_max < hard {
            limit.rlim_max = hard;
        }
        if !manager {
            limit.rlim_cur = olo_crash::open_files_to_start(limit.rlim_cur, limit.rlim_max);
        }
        if (limit.rlim_cur, limit.rlim_max) == was {
            continue;
        }
        // SAFETY: prlimit64(2) reads `limit`; no old limit is asked for.
        if unsafe { libc::prlimit64(pid, libc::RLIMIT_NOFILE, &limit, std::ptr::null_mut()) } == 0 {
            changed += 1;
        } else {
            let e = std::io::Error::last_os_error();
            if e.raw_os_error() != Some(libc::ESRCH) {
                refused.get_or_insert(e.to_string());
            }
        }
    }
    match refused {
        Some(e) if changed == 0 => Err(e),
        _ => Ok(()),
    }
}

/// `fstab`'s text with its swap lines commented out (None: it has none).
pub fn fstab_without_swap(fstab: &str) -> Option<String> {
    let is_swap = |l: &str| !l.trim_start().starts_with('#') && l.split_whitespace().nth(2) == Some("swap");
    if !fstab.lines().any(is_swap) {
        return None;
    }
    let mut out = String::with_capacity(fstab.len() + 64);
    for l in fstab.lines() {
        if is_swap(l) {
            out.push_str("# Olo Doctor turned swap off: ");
        }
        out.push_str(l);
        out.push('\n');
    }
    Some(out)
}

fn fstab_swap_off(fstab: &Path) -> std::io::Result<()> {
    use std::os::unix::fs::PermissionsExt as _;
    let text = std::fs::read_to_string(fstab)?;
    let Some(new) = fstab_without_swap(&text) else { return Ok(()) };
    let mode = std::fs::metadata(fstab).map(|m| m.permissions().mode() & 0o7777).unwrap_or(0o644);
    write_file(fstab, &new, mode)
}

fn add_shell(path: &Path) -> std::io::Result<()> {
    add_shell_to(Path::new("/etc/shells"), path)
}

/// `arg` ("key=value") in every place the kernel's command line is kept
/// under `root` (see `Step::AddKernelArgument`).
fn add_kernel_argument(root: &Path, arg: &str) -> std::io::Result<()> {
    let key = arg.split('=').next().unwrap_or(arg);
    edit_kernel_arguments(root, Some(key), &|line| with_argument(line, arg))
}

/// `key`'s argument out of every place the kernel's command line is kept
/// under `root` (see `Step::RemoveKernelArgument`).
fn remove_kernel_argument(root: &Path, key: &str) -> std::io::Result<()> {
    edit_kernel_arguments(root, None, &|line| without_argument(line, key))
}

/// Every place the kernel's command line is kept under `root`, each as
/// `edit` makes it. `adding` is the key of an argument being added (None:
/// one taken out): where a file keeps the line in two parts (GRUB's
/// GRUB_CMDLINE_LINUX and _DEFAULT, Arch's own arguments being in the
/// second; Limine's KERNEL_CMDLINE lines), it's put in the one that has
/// it already, else in one only. Where the boot loader is set up from
/// those files rather than read from them (Arch's GRUB, CachyOS's
/// Limine), its own program then writes it again, on the computer's own
/// root.
fn edit_kernel_arguments(root: &Path, adding: Option<&str>, edit: &dyn Fn(&str) -> String) -> std::io::Result<()> {
    use std::os::unix::fs::PermissionsExt as _;
    let mode = |p: &Path| std::fs::metadata(p).map(|m| m.permissions().mode() & 0o7777).unwrap_or(0o644);
    let entries = root.join("boot/loader/entries");
    let mut files: Vec<PathBuf> =
        std::fs::read_dir(&entries).into_iter().flatten().flatten().map(|e| e.path()).filter(|p| p.extension().is_some_and(|e| e == "conf") && !p.to_string_lossy().contains("rescue")).collect();
    files.sort();
    for f in files {
        let text = std::fs::read_to_string(&f)?;
        let new: Vec<String> = text
            .lines()
            .map(|l| match l.strip_prefix("options ") {
                Some(o) => format!("options {}", edit(o)),
                None => l.to_owned(),
            })
            .collect();
        let new = new.join("\n") + if text.ends_with('\n') { "\n" } else { "" };
        if new != text {
            write_file(&f, &new, mode(&f))?;
        }
    }
    // GRUB's defaults, then /etc/kernel/cmdline, in that order: Fedora's
    // kernel-install (20-grub.install) makes a new kernel's entry from
    // /etc/kernel/cmdline, unless that file is older than GRUB's
    // defaults, in which case it has grub2-mkconfig write it again from
    // them first. Both get the change, and the command line is left no
    // older than the defaults (unless it was before: someone's own edit
    // of the defaults, still to be taken up), so what a kernel update's
    // entry is made from is the file as written here.
    let (cmdline, grub) = (root.join("etc/kernel/cmdline"), root.join("etc/default/grub"));
    let written = |p: &Path| std::fs::metadata(p).and_then(|m| m.modified()).ok();
    let older = |a: &Path, b: &Path| matches!((written(a), written(b)), (Some(a), Some(b)) if a < b);
    let was_older = older(&cmdline, &grub);
    let has = |v: &str, key: &str| v.split_whitespace().any(|t| t.split('=').next() == Some(key));
    let mut grub_changed = false;
    if let Ok(text) = std::fs::read_to_string(&grub) {
        // (An argument added goes where it is already, else in
        // GRUB_CMDLINE_LINUX, which every entry gets.)
        use olo_system::kernel_tuning::grub_assignment;
        let assignments = text.lines().filter_map(grub_assignment);
        let general = assignments.clone().any(|(name, _)| name == "GRUB_CMDLINE_LINUX");
        let in_default = adding.is_some_and(|key| assignments.clone().any(|(name, v)| name == "GRUB_CMDLINE_LINUX_DEFAULT" && has(v, key)));
        let new: Vec<String> = text
            .lines()
            .map(|line| {
                let Some((name, value)) = grub_assignment(line) else { return line.to_owned() };
                let here = match adding {
                    None => true,
                    Some(key) if name == "GRUB_CMDLINE_LINUX_DEFAULT" => !general || has(value, key),
                    Some(key) => !in_default || has(value, key),
                };
                if !here {
                    return line.to_owned();
                }
                let end = line.trim_end().len() - 1;
                let mut new = line.to_owned();
                new.replace_range(end - value.len()..end, &edit(value));
                new
            })
            .collect();
        let new = new.join("\n") + if text.ends_with('\n') { "\n" } else { "" };
        if new != text {
            write_file(&grub, &new, mode(&grub))?;
            grub_changed = true;
        }
    }
    // Limine's, as CachyOS sets it up (/etc/default/limine:
    // `KERNEL_CMDLINE[default]="…"`, or `+=` adding to it): an argument
    // added goes in the line that has it, else the last; none taken out
    // of any.
    let limine = root.join("etc/default/limine");
    let mut limine_changed = false;
    if let Ok(text) = std::fs::read_to_string(&limine) {
        let line_of = |l: &str| -> Option<(String, String)> {
            let (lhs, rhs) = l.split_once('=')?;
            let lhs = lhs.trim_end_matches('+');
            (lhs.trim() == "KERNEL_CMDLINE[default]").then(|| (l[..l.len() - rhs.len()].to_owned(), rhs.trim().trim_matches('"').to_owned()))
        };
        let lines: Vec<&str> = text.lines().collect();
        let ours: Vec<usize> = (0..lines.len()).filter(|i| line_of(lines[*i]).is_some()).collect();
        let target = adding.map(|key| ours.iter().copied().find(|i| line_of(lines[*i]).is_some_and(|(_, v)| has(&v, key))).or(ours.last().copied()));
        let new: Vec<String> = lines
            .iter()
            .enumerate()
            .map(|(i, l)| match line_of(l) {
                Some((head, v)) if target.is_none() || target == Some(Some(i)) => format!("{head}\"{}\"", edit(&v)),
                _ => (*l).to_owned(),
            })
            .collect();
        let new = new.join("\n") + if text.ends_with('\n') { "\n" } else { "" };
        if new != text {
            write_file(&limine, &new, mode(&limine))?;
            limine_changed = true;
        }
    }
    let mut cmdline_changed = false;
    if let Ok(text) = std::fs::read_to_string(&cmdline) {
        let new = format!("{}\n", edit(text.trim()));
        if new != text {
            write_file(&cmdline, &new, mode(&cmdline))?;
            cmdline_changed = true;
        }
        if !was_older
            && older(&cmdline, &grub)
            && let Some(at) = written(&grub)
        {
            std::fs::File::options().write(true).open(&cmdline)?.set_modified(at)?;
        }
    }
    if root == Path::new("/") {
        for args in boot_tools(root, grub_changed, limine_changed, cmdline_changed) {
            let args: Vec<&str> = args.iter().map(String::as_str).collect();
            run_boot_tool(&args).map_err(std::io::Error::other)?;
        }
    }
    Ok(())
}

/// The boot loader's own programs that write again what it reads, under
/// `root`, after the kernel's command line changed in GRUB's defaults,
/// Limine's settings or /etc/kernel/cmdline: Fedora's GRUB reads its
/// entries, written already, but Arch's has its own made from the
/// defaults (grub-mkconfig); CachyOS's Limine has its entries made from
/// its settings (limine-update); and a unified kernel image (a preset of
/// mkinitcpio's with `…_uki=`) has the command line inside it, taken from
/// /etc/kernel/cmdline when it's made (mkinitcpio -P; Limine's own tool
/// makes them where it ran).
fn boot_tools(root: &Path, grub: bool, limine: bool, cmdline: bool) -> Vec<Vec<String>> {
    let at = |p: &str| root.join(p.trim_start_matches('/'));
    let found = |p: &str| at(p).exists().then(|| at(p).to_string_lossy().into_owned());
    let mut tools = Vec::new();
    // (Debian's is in /usr/sbin: update-grub runs it so.)
    if grub
        && let Some(mkconfig) = found("/usr/bin/grub-mkconfig").or_else(|| found("/usr/sbin/grub-mkconfig"))
        && at("/boot/grub/grub.cfg").exists()
    {
        tools.push(vec![mkconfig, "-o".into(), at("/boot/grub/grub.cfg").to_string_lossy().into_owned()]);
    }
    let mut images = false;
    if limine && let Some(update) = found("/usr/bin/limine-update").or_else(|| found("/usr/bin/limine-mkinitcpio")) {
        images = update.ends_with("limine-mkinitcpio");
        tools.push(vec![update]);
    }
    let ukis =
        std::fs::read_dir(at("/etc/mkinitcpio.d")).into_iter().flatten().flatten().any(|e| {
            e.path().extension().is_some_and(|x| x == "preset") && std::fs::read_to_string(e.path()).is_ok_and(|t| t.lines().any(|l| !l.trim_start().starts_with('#') && l.contains("_uki=")))
        });
    if cmdline
        && ukis
        && !images
        && !at("/usr/bin/dracut").exists()
        && let Some(mkinitcpio) = found("/usr/bin/mkinitcpio")
    {
        tools.push(vec![mkinitcpio, "-P".into()]);
    }
    tools
}

/// A boot loader's own program (grub-mkconfig, limine-update), run to
/// its end: what it said last, when it fails.
fn run_boot_tool(args: &[&str]) -> Result<(), String> {
    let out = std::process::Command::new(args[0]).args(&args[1..]).stdin(std::process::Stdio::null()).output().map_err(|e| format!("{}: {e}", args[0]))?;
    if out.status.success() {
        return Ok(());
    }
    let said = String::from_utf8_lossy(&out.stderr);
    Err(format!("{}: {}", args[0], said.lines().rev().find(|l| !l.trim().is_empty()).unwrap_or("it stopped").trim()))
}

/// A command line with `arg`: its key's value replaced, else added.
fn with_argument(line: &str, arg: &str) -> String {
    let key = arg.split('=').next().unwrap_or(arg);
    let mut found = false;
    let mut out: Vec<&str> = line
        .split_whitespace()
        .map(|t| {
            if t.split('=').next() == Some(key) {
                found = true;
                arg
            } else {
                t
            }
        })
        .collect();
    if !found {
        out.push(arg);
    }
    out.join(" ")
}

/// A command line without `key`'s argument (bare, or with any value).
fn without_argument(line: &str, key: &str) -> String {
    line.split_whitespace().filter(|t| t.split('=').next() != Some(key)).collect::<Vec<_>>().join(" ")
}

/// `path` listed in the shells file `shells`.
fn add_shell_to(shells: &Path, path: &Path) -> std::io::Result<()> {
    let text = std::fs::read_to_string(shells).unwrap_or_default();
    let line = path.to_string_lossy();
    if text.lines().any(|l| l.trim() == line) {
        return Ok(());
    }
    let mut text = text;
    if !text.is_empty() && !text.ends_with('\n') {
        text.push('\n');
    }
    text.push_str(&line);
    text.push('\n');
    write_file(shells, &text, 0o644)
}

/// The shell at `path` runs a command and exits cleanly.
fn try_shell(path: &Path) -> Result<(), String> {
    // (Olo's own build of it: the one program a step runs.)
    match std::process::Command::new(path).args(["-c", "exit 0"]).stdin(std::process::Stdio::null()).status() {
        Ok(s) if s.success() => Ok(()),
        Ok(s) => Err(format!("{} didn't run a command ({s})", path.display())),
        Err(e) => Err(format!("{} didn't start: {e}", path.display())),
    }
}

/// `user`'s login shell made `shell`, through AccountsService (which
/// asks polkit; root, as the helper is, may).
fn set_login_shell(user: &str, shell: &Path) -> Result<(), String> {
    olo_system::accounts::set_shell(user, &shell.to_string_lossy()).map_err(|e| e.to_string())
}

fn write_file(path: &Path, content: &str, mode: u32) -> std::io::Result<()> {
    write_bytes(path, content.as_bytes(), mode)
}

/// Installs a program root will run (`Step::InstallProgram`): the file is
/// opened once, its type and mode read from that descriptor and its bytes
/// from it, and the bytes checked are the bytes written.
fn install_program(from: &Path, to: &Path, mode: u32, says: &str) -> std::io::Result<()> {
    use std::{io::Read as _, os::unix::fs::PermissionsExt as _};
    let refuse = |why: &str| Err(std::io::Error::new(std::io::ErrorKind::InvalidData, format!("{} isn't the program Olo installs here: {why}", from.display())));
    let file = std::fs::File::open(from)?;
    let meta = file.metadata()?;
    if !meta.is_file() || meta.permissions().mode() & 0o022 != 0 {
        return refuse("it isn't a file only its owner can change");
    }
    let mut bytes = Vec::new();
    file.take(256 << 20).read_to_end(&mut bytes)?;
    if !bytes.starts_with(b"\x7fELF") || !bytes.windows(says.len()).any(|w| w == says.as_bytes()) {
        return refuse("it isn't an Olo program of that name");
    }
    write_bytes(to, &bytes, mode)
}

fn write_bytes(path: &Path, content: &[u8], mode: u32) -> std::io::Result<()> {
    use std::os::unix::fs::PermissionsExt as _;
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("file");
    let tmp = path.with_file_name(format!(".{name}.olo-new"));
    std::fs::write(&tmp, content)?;
    std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(mode))?;
    // The SELinux label of the file it replaces, kept: a new file takes
    // its folder's (/etc/default/grub became etc_t, not bootloader_etc_t).
    if let Some(label) = selinux_label(path) {
        set_selinux_label(&tmp, &label);
    }
    std::fs::rename(&tmp, path)
}

const SELINUX: &std::ffi::CStr = c"security.selinux";

/// A file's SELinux label (its xattr), if it has one.
pub(crate) fn selinux_label(path: &Path) -> Option<Vec<u8>> {
    use std::os::unix::ffi::OsStrExt as _;
    let c = std::ffi::CString::new(path.as_os_str().as_bytes()).ok()?;
    let mut buf = vec![0u8; 256];
    // SAFETY: c and buf are valid for the call; the length is buf's.
    let n = unsafe { libc::getxattr(c.as_ptr(), SELINUX.as_ptr(), buf.as_mut_ptr().cast(), buf.len()) };
    (n > 0).then(|| {
        buf.truncate(n as usize);
        buf
    })
}

pub(crate) fn set_selinux_label(path: &Path, label: &[u8]) {
    use std::os::unix::ffi::OsStrExt as _;
    let Ok(c) = std::ffi::CString::new(path.as_os_str().as_bytes()) else { return };
    // SAFETY: c and label are valid for the call.
    let _ = unsafe { libc::setxattr(c.as_ptr(), SELINUX.as_ptr(), label.as_ptr().cast(), label.len(), 0) };
}

pub use olo_system::systemd::UnitState;

/// What systemd says about a system unit.
pub fn unit_state(name: &str) -> Result<UnitState, String> {
    olo_system::systemd::unit_state(name).map_err(|e| e.to_string())
}

fn unit(name: &str, action: &UnitAction) -> Result<(), String> {
    use olo_system::systemd;
    match action {
        UnitAction::Start => systemd::start_stop(name, true),
        UnitAction::Stop => systemd::start_stop(name, false),
        UnitAction::Enable => systemd::enable(name, true),
        UnitAction::Disable => systemd::enable(name, false),
        UnitAction::Reload => systemd::reload(),
        UnitAction::Restart => systemd::restart(name),
        UnitAction::MakeDefault => systemd::set_default(name),
    }
    .map_err(|e| e.to_string())?;
    // A unit that stands failed after its start didn't start, whatever
    // systemd said of being asked: said, so the fix isn't called done
    // (a swap was "made again" whose two units had both failed,
    // 2026-11-16).
    if matches!(action, UnitAction::Start | UnitAction::Restart) && systemd::failed(name) {
        return Err(format!("{name} failed to start (journalctl -u {name} says why)"));
    }
    Ok(())
}

/// Act on a per-user systemd unit via the session bus (never root).
fn user_unit_action(name: &str, action: &UnitAction) -> Result<(), String> {
    let method = match action {
        UnitAction::Start => "StartUnit",
        UnitAction::Stop => "StopUnit",
        UnitAction::Restart => "RestartUnit",
        UnitAction::Reload => return olo_system::systemd::user_reload().map_err(|e| e.to_string()),
        _ => return Err(format!("unsupported action for user unit {name}")),
    };
    let u = olo_system::systemd::user_job(name, method).map_err(|e| e.to_string())?;
    if matches!(action, UnitAction::Start | UnitAction::Restart) && u.active == "failed" {
        return Err(format!("{name} failed to start (journalctl --user -u {name} says why)"));
    }
    Ok(())
}

/// Linux's `vm.dirty_bytes` and `vm.dirty_ratio` (and their `background`
/// pair) are mutually exclusive: writing `0` to one does NOT restore the
/// other. When `path` currently reads `"0"`, return the step that restores
/// its non-zero sibling instead.
fn dirty_sysctl_sibling(path: &Path, now: &str) -> Option<Step> {
    if now != "0" {
        return None;
    }
    let name = path.file_name()?.to_str()?;
    let other = match name {
        "dirty_bytes" => "dirty_ratio",
        "dirty_background_bytes" => "dirty_background_ratio",
        "dirty_ratio" => "dirty_bytes",
        "dirty_background_ratio" => "dirty_background_bytes",
        _ => return None,
    };
    let sibling = path.with_file_name(other);
    let val = std::fs::read_to_string(&sibling).ok()?.trim().to_owned();
    (!val.is_empty() && val != "0").then_some(Step::WriteSysfs { path: sibling, value: val })
}

/// How many times each place a release package might be is tried.
const TRIES: usize = 3;

/// A repository's release package from the first of `urls` that has one
/// (an RPM: its lead's magic, not a mirror's error page), each tried up
/// to `TRIES` times; where it came from, and its bytes. Every place's
/// answer said when none has it.
fn release_package(urls: &[String]) -> Result<(String, Vec<u8>), String> {
    let mut why = Vec::new();
    for url in urls {
        for _ in 0..TRIES {
            match crate::releases::download(url, 16 << 20, &mut |_, _| {}) {
                Ok(bytes) if is_rpm(&bytes) => return Ok((url.clone(), bytes)),
                Ok(_) => why.push(format!("{url} sent something other than a package")),
                Err(e) => why.push(e),
            }
        }
    }
    why.dedup();
    Err(if why.is_empty() { "nowhere to download it from".into() } else { why.join("; ") })
}

/// An RPM package's lead (its first four bytes).
fn is_rpm(bytes: &[u8]) -> bool {
    bytes.starts_with(&[0xed, 0xab, 0xee, 0xdb])
}

/// Current system crypto policy from `/etc/crypto-policies/config`, if present.
fn current_crypto_policy(root: &Path) -> Option<String> {
    let raw = std::fs::read_to_string(root.join("etc/crypto-policies/config")).ok()?;
    raw.lines().map(str::trim).find(|l| !l.is_empty() && !l.starts_with('#')).map(str::to_owned)
}

/// Apply `policy` via Fedora/RHEL's `update-crypto-policies --set <policy>`.
fn set_crypto_policy(policy: &str) -> Result<(), String> {
    if policy.is_empty() || !policy.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b':' | b'-' | b'_')) {
        return Err(format!("invalid crypto policy name: {policy:?}"));
    }
    let out = std::process::Command::new("/usr/bin/update-crypto-policies").args(["--set", policy]).stdin(std::process::Stdio::null()).output().map_err(|e| format!("update-crypto-policies: {e}"))?;
    if out.status.success() {
        Ok(())
    } else {
        let err = String::from_utf8_lossy(&out.stderr);
        let msg = err.lines().rev().find(|l| !l.trim().is_empty()).unwrap_or("failed");
        Err(format!("update-crypto-policies --set {policy}: {msg}"))
    }
}

#[cfg(test)]
mod tests {

    /// What undoes a fix: each file as it was (written back, removed if
    /// it wasn't there, a program copied back from a kept copy), last
    /// changed first, then what makes it take effect, once.
    #[test]
    fn a_fix_is_undone_to_how_things_stood() {
        let scratch = crate::test_dir::new("doctor-undo-");
        let dir = scratch.path().to_owned();
        std::fs::create_dir_all(dir.join("etc")).unwrap();
        // SAFETY: this test's own variable.
        unsafe { std::env::set_var("OLO_DOCTOR_KEPT", dir.join("kept")) };
        let (conf, rule, program) = (dir.join("etc/main.conf"), dir.join("etc/new.rules"), dir.join("etc/program"));
        std::fs::write(&conf, "[General]\n#Class = 0x000100\n").unwrap();
        // (Its mode as a settings file's is, whatever the umask: the undo
        // keeps the mode it finds, 664 under 0002.)
        std::fs::set_permissions(&conf, std::os::unix::fs::PermissionsExt::from_mode(0o644)).unwrap();
        std::fs::write(&program, [0u8, 159, 146, 150, 255]).unwrap();
        let steps = vec![
            Step::WriteFile { path: conf.clone(), content: "[General]\nClass = 0x000408\n".into(), mode: 0o644 },
            Step::WriteFile { path: rule.clone(), content: "a rule\n".into(), mode: 0o644 },
            Step::CopyFile { from: conf.clone(), to: program.clone(), mode: 0o755 },
            Step::MakeDir { path: dir.join("made"), mode: 0o755, owner: None },
            Step::Signal { pid: 0, signal: 0 },
            Step::UpdatePackages { names: vec!["x".into()] },
        ];
        let before: Vec<Inverse> = steps.iter().map(Step::inverse).collect();
        // The settings: their words. A file that isn't there: removed. A
        // program: a kept copy. A folder made: removed if empty. A
        // process ended: nothing. An update: can't be, and said.
        assert_eq!(before[0].restore, [Step::WriteFile { path: conf.clone(), content: "[General]\n#Class = 0x000100\n".into(), mode: 0o644 }]);
        assert_eq!(before[1].restore, [Step::RemoveFile { path: rule.clone() }]);
        assert!(matches!(&before[2].restore[..], [Step::CopyFile { from, to, .. }] if to == &program && from.starts_with(dir.join("kept"))), "{:?}", before[2]);
        assert_eq!(before[3].restore, [Step::RemoveEmptyDir { path: dir.join("made") }]);
        assert_eq!(before[4], Inverse::default());
        assert!(before[5].restore.is_empty() && before[5].note.as_deref().is_some_and(|n| n.contains("can't be taken back")));
        // Done (the files), then undone: as they were.
        for s in &steps[..4] {
            s.run().unwrap();
        }
        assert!(rule.exists() && dir.join("made").is_dir() && std::fs::read(&program).unwrap() != [0u8, 159, 146, 150, 255]);
        let (undo, notes) = undo_of(before);
        assert_eq!(notes.len(), 1);
        // (Last changed first.)
        assert!(matches!(&undo[..], [Step::RemoveEmptyDir { .. }, Step::CopyFile { .. }, Step::RemoveFile { .. }, Step::WriteFile { .. }]), "{undo:?}");
        for s in &undo {
            s.run().unwrap();
        }
        assert_eq!(std::fs::read_to_string(&conf).unwrap(), "[General]\n#Class = 0x000100\n");
        assert_eq!(std::fs::read(&program).unwrap(), [0u8, 159, 146, 150, 255]);
        assert!(!rule.exists() && !dir.join("made").exists());
        // Written as it is already, removed when it isn't there: nothing
        // changes, nothing to undo.
        assert_eq!(Step::WriteFile { path: conf.clone(), content: "[General]\n#Class = 0x000100\n".into(), mode: 0o644 }.inverse(), Inverse::default());
        assert_eq!(Step::RemoveFile { path: rule.clone() }.inverse(), Inverse::default());
        // What makes it take effect comes after everything is put back,
        // once, however many steps asked for it.
        let reload = || Inverse { after: vec![Step::NetworkManagerReload], ..Default::default() };
        let (undo, _) = undo_of(vec![Inverse { restore: vec![Step::RemoveFile { path: rule.clone() }], ..Default::default() }, reload(), reload()]);
        assert_eq!(undo, [Step::RemoveFile { path: rule.clone() }, Step::NetworkManagerReload]);
        // A kernel argument: the one it had again, or none.
        std::fs::create_dir_all(dir.join("etc/kernel")).unwrap();
        std::fs::write(dir.join("etc/kernel/cmdline"), "root=UUID=1 quiet preempt=voluntary\n").unwrap();
        let add = |arg: &str| Step::AddKernelArgument { arg: arg.into(), root: dir.clone() }.inverse().restore;
        assert_eq!(add("preempt=full"), [Step::AddKernelArgument { arg: "preempt=voluntary".into(), root: dir.clone() }]);
        assert_eq!(add("mitigations=off"), [Step::RemoveKernelArgument { key: "mitigations".into(), root: dir.clone() }]);
        assert_eq!(add("quiet"), []);
        assert_eq!(Step::RemoveKernelArgument { key: "quiet".into(), root: dir.clone() }.inverse().restore, [Step::AddKernelArgument { arg: "quiet".into(), root: dir.clone() }]);
        // A login shell: the one /etc/passwd has.
        std::fs::write(dir.join("passwd"), "root:x:0:0:root:/root:/bin/bash\nmira:x:1000:1000:Mira:/home/mira:/usr/bin/zsh\n").unwrap();
        assert_eq!(login_shell(&dir.join("passwd"), "mira"), Some(PathBuf::from("/usr/bin/zsh")));
        assert_eq!(login_shell(&dir.join("passwd"), "nobody"), None);
    }

    /// dracut's own words (Fedora 45's, `--verbose`) and mkinitcpio's
    /// (Arch's) as the progress said under the finding.
    #[test]
    fn the_image_maker_says_how_it_goes() {
        assert_eq!(super::initramfs_error("==> ERROR: Failed to write the image"), "Failed to write the image");
        assert_eq!(super::initramfs_error("dracut[E]: Empty image"), "Empty image");
        let mut kernel = String::new();
        let lines = [
            "dracut[I]: Executing: /usr/bin/dracut --kver=7.2.15-300.fc45.x86_64 --force --verbose",
            "dracut[I]: *** Including module: plymouth ***",
            "dracut[W]: Possible missing firmware for module",
            "dracut[I]: *** Creating image file '/boot/initramfs-7.2.15-300.fc45.x86_64.img' ***",
            "dracut[I]: *** Creating initramfs image file '/boot/initramfs-7.2.15-300.fc45.x86_64.img' done ***",
        ];
        let said: Vec<String> = lines.iter().filter_map(|l| super::initramfs_progress(l, &mut kernel)).collect();
        assert_eq!(said, ["7.2.15-300.fc45.x86_64: starting", "7.2.15-300.fc45.x86_64: including plymouth", "7.2.15-300.fc45.x86_64: writing the image", "7.2.15-300.fc45.x86_64: made",]);
        let mut kernel = String::new();
        let lines = [
            "==> Building image from preset: /etc/mkinitcpio.d/linux-zen.preset: 'default'",
            "==> Using configuration file: '/etc/mkinitcpio.conf'",
            "  -> Running build hook: [base]",
            "  -> Running build hook: [plymouth]",
            "==> WARNING: Possibly missing firmware for module: 'ast'",
            "==> Image generation successful",
        ];
        let said: Vec<String> = lines.iter().filter_map(|l| super::initramfs_progress(l, &mut kernel)).collect();
        assert_eq!(said, ["linux-zen: starting", "linux-zen: including base", "linux-zen: including plymouth", "linux-zen: made"]);
        let mut kernel = String::new();
        let lines = ["update-initramfs: Generating /boot/initrd.img-6.12.122+deb13-amd64", "W: Possible missing firmware /lib/firmware/ast_dp501_fw.bin for module ast"];
        let said: Vec<String> = lines.iter().filter_map(|l| super::initramfs_progress(l, &mut kernel)).collect();
        assert_eq!(said, ["6.12.122+deb13-amd64: making"]);
        assert_eq!(super::initramfs_error("E: /usr/share/initramfs-tools/hooks/plymouth failed with return 1."), "/usr/share/initramfs-tools/hooks/plymouth failed with return 1.");
    }

    /// On Arch: an argument goes in GRUB's defaults where it is already
    /// (GRUB_CMDLINE_LINUX_DEFAULT, Arch's own), else in
    /// GRUB_CMDLINE_LINUX, never in both; in CachyOS's Limine settings,
    /// in the line that has it, else the last; taken out of every line
    /// of both. What the next start gets is read back from them.
    #[test]
    fn arch_boot_loaders_keep_the_argument() {
        let tmp = crate::test_dir::new("olo-doctor-arch-kargs-");
        let root = tmp.path().to_path_buf();
        let w = |p: &str, t: &str| {
            let p = root.join(p);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(p, t).unwrap();
        };
        let r = |p: &str| std::fs::read_to_string(root.join(p)).unwrap();
        w("etc/default/grub", "  GRUB_CMDLINE_LINUX_DEFAULT='quiet preempt=none'\n");
        add_kernel_argument(&root, "preempt=full").unwrap();
        add_kernel_argument(&root, "splash").unwrap();
        assert_eq!(r("etc/default/grub"), "  GRUB_CMDLINE_LINUX_DEFAULT='quiet preempt=full splash'\n");
        assert_eq!(kernel_argument(&root, "preempt").as_deref(), Some("preempt=full"));
        remove_kernel_argument(&root, "preempt").unwrap();
        assert_eq!(kernel_argument(&root, "splash").as_deref(), Some("splash"));
        w("etc/default/grub", "GRUB_TIMEOUT=5\nGRUB_CMDLINE_LINUX_DEFAULT=\"loglevel=3 quiet preempt=none\"\nGRUB_CMDLINE_LINUX=\"\"\n");
        add_kernel_argument(&root, "preempt=full").unwrap();
        add_kernel_argument(&root, "splash").unwrap();
        assert_eq!(r("etc/default/grub"), "GRUB_TIMEOUT=5\nGRUB_CMDLINE_LINUX_DEFAULT=\"loglevel=3 quiet preempt=full\"\nGRUB_CMDLINE_LINUX=\"splash\"\n");
        assert_eq!(kernel_argument(&root, "preempt").as_deref(), Some("preempt=full"));
        assert_eq!(kernel_argument(&root, "splash").as_deref(), Some("splash"));
        remove_kernel_argument(&root, "preempt").unwrap();
        assert_eq!(r("etc/default/grub"), "GRUB_TIMEOUT=5\nGRUB_CMDLINE_LINUX_DEFAULT=\"loglevel=3 quiet\"\nGRUB_CMDLINE_LINUX=\"splash\"\n");
        std::fs::remove_file(root.join("etc/default/grub")).unwrap();
        // CachyOS's Limine.
        w("etc/default/limine", "TIMEOUT=5\nKERNEL_CMDLINE[default]=\"root=UUID=1 rw\"\nKERNEL_CMDLINE[default]+=\"quiet nowatchdog\"\n");
        add_kernel_argument(&root, "splash").unwrap();
        add_kernel_argument(&root, "nowatchdog=0").unwrap();
        assert_eq!(r("etc/default/limine"), "TIMEOUT=5\nKERNEL_CMDLINE[default]=\"root=UUID=1 rw\"\nKERNEL_CMDLINE[default]+=\"quiet nowatchdog=0 splash\"\n");
        assert_eq!(kernel_argument(&root, "splash").as_deref(), Some("splash"));
        remove_kernel_argument(&root, "splash").unwrap();
        assert_eq!(r("etc/default/limine"), "TIMEOUT=5\nKERNEL_CMDLINE[default]=\"root=UUID=1 rw\"\nKERNEL_CMDLINE[default]+=\"quiet nowatchdog=0\"\n");
    }

    /// What's run on Arch after the command line changes, so the next
    /// start has it: grub-mkconfig for GRUB's defaults (Arch's GRUB reads
    /// no entries), limine-update for Limine's settings, and mkinitcpio
    /// -P where a preset makes unified kernel images, which carry the
    /// command line inside them (none where the presets make plain images,
    /// as this computer's, nor on Fedora, whose dracut's are made by
    /// kernel-install).
    #[test]
    fn the_boot_loader_is_told() {
        let tmp = crate::test_dir::new("olo-doctor-boot-tools-");
        let root = tmp.path().to_path_buf();
        let w = |p: &str, t: &str| {
            let p = root.join(p);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(p, t).unwrap();
        };
        let r = |p: &str| root.join(p).to_string_lossy().into_owned();
        for p in ["usr/bin/grub-mkconfig", "boot/grub/grub.cfg", "usr/bin/limine-update", "usr/bin/mkinitcpio"] {
            w(p, "");
        }
        w("etc/mkinitcpio.d/linux-zen.preset", "PRESETS=('default')\ndefault_image=\"/boot/initramfs-linux-zen.img\"\n#default_uki=\"/efi/EFI/Linux/arch-linux-zen.efi\"\n");
        assert_eq!(super::boot_tools(&root, true, false, true), [vec![r("usr/bin/grub-mkconfig"), "-o".into(), r("boot/grub/grub.cfg")]]);
        assert_eq!(super::boot_tools(&root, false, true, false), [vec![r("usr/bin/limine-update")]]);
        w("etc/mkinitcpio.d/linux-zen.preset", "PRESETS=('default')\ndefault_uki=\"/efi/EFI/Linux/arch-linux-zen.efi\"\n");
        assert_eq!(super::boot_tools(&root, false, false, true), [vec![r("usr/bin/mkinitcpio"), "-P".into()]]);
        assert!(super::boot_tools(&root, false, false, false).is_empty());
        w("usr/bin/dracut", "");
        assert!(super::boot_tools(&root, false, false, true).is_empty(), "Fedora's are dracut's, made by kernel-install");
        // Debian's grub-mkconfig, in /usr/sbin.
        std::fs::remove_file(root.join("usr/bin/grub-mkconfig")).unwrap();
        w("usr/sbin/grub-mkconfig", "");
        assert_eq!(super::boot_tools(&root, true, false, false), [vec![r("usr/sbin/grub-mkconfig"), "-o".into(), r("boot/grub/grub.cfg")]]);
    }

    #[test]
    fn a_kernel_argument_everywhere_the_command_line_is_kept() {
        let scratch = crate::test_dir::new("doctor-kargs-");
        let root = scratch.path().to_owned();
        let w = |p: &str, t: &str| {
            let p = root.join(p);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(p, t).unwrap();
        };
        w("boot/loader/entries/x-7.2.15.conf", "title Fedora\noptions root=UUID=1 ro rhgb quiet $tuned_params\ngrub_users $grub_users\n");
        w("boot/loader/entries/x-0-rescue.conf", "title Rescue\noptions root=UUID=1 ro\n");
        w("etc/kernel/cmdline", "root=UUID=1 ro rhgb quiet\n");
        w("etc/default/grub", "GRUB_TIMEOUT=5\nGRUB_CMDLINE_LINUX=\"rhgb quiet xe.enable_dpcd_backlight=1\"\n");
        add_kernel_argument(&root, "xe.enable_dpcd_backlight=3").unwrap();
        // Twice is the same as once.
        add_kernel_argument(&root, "xe.enable_dpcd_backlight=3").unwrap();
        let r = |p: &str| std::fs::read_to_string(root.join(p)).unwrap();
        assert_eq!(r("boot/loader/entries/x-7.2.15.conf"), "title Fedora\noptions root=UUID=1 ro rhgb quiet $tuned_params xe.enable_dpcd_backlight=3\ngrub_users $grub_users\n");
        assert_eq!(r("boot/loader/entries/x-0-rescue.conf"), "title Rescue\noptions root=UUID=1 ro\n");
        assert_eq!(r("etc/kernel/cmdline"), "root=UUID=1 ro rhgb quiet xe.enable_dpcd_backlight=3\n");
        assert_eq!(r("etc/default/grub"), "GRUB_TIMEOUT=5\nGRUB_CMDLINE_LINUX=\"rhgb quiet xe.enable_dpcd_backlight=3\"\n");
        // A kernel an update brings gets its entry from /etc/kernel/cmdline
        // unless that is older than GRUB's defaults: it isn't.
        let written = |p: &str| std::fs::metadata(root.join(p)).unwrap().modified().unwrap();
        assert!(written("etc/kernel/cmdline") >= written("etc/default/grub"));
        // (Only the defaults lacking it, the command line already right:
        // still not left older.)
        w("etc/default/grub", "GRUB_TIMEOUT=5\nGRUB_CMDLINE_LINUX=\"rhgb quiet\"\n");
        let past = std::time::SystemTime::now() - std::time::Duration::from_secs(60);
        std::fs::File::options().write(true).open(root.join("etc/kernel/cmdline")).unwrap().set_modified(past).unwrap();
        std::fs::File::options().write(true).open(root.join("etc/default/grub")).unwrap().set_modified(past).unwrap();
        add_kernel_argument(&root, "xe.enable_dpcd_backlight=3").unwrap();
        assert_eq!(r("etc/default/grub"), "GRUB_TIMEOUT=5\nGRUB_CMDLINE_LINUX=\"rhgb quiet xe.enable_dpcd_backlight=3\"\n");
        assert!(written("etc/kernel/cmdline") >= written("etc/default/grub"));
        // Someone's own edit of the defaults, not yet taken up (the
        // command line older than them), is left to be: still older.
        std::fs::File::options().write(true).open(root.join("etc/kernel/cmdline")).unwrap().set_modified(past).unwrap();
        add_kernel_argument(&root, "quiet").unwrap();
        assert!(written("etc/kernel/cmdline") < written("etc/default/grub"));
        // And out again, everywhere it was put; what's beside it stays.
        remove_kernel_argument(&root, "xe.enable_dpcd_backlight").unwrap();
        remove_kernel_argument(&root, "xe.enable_dpcd_backlight").unwrap();
        assert_eq!(r("boot/loader/entries/x-7.2.15.conf"), "title Fedora\noptions root=UUID=1 ro rhgb quiet $tuned_params\ngrub_users $grub_users\n");
        assert_eq!(r("boot/loader/entries/x-0-rescue.conf"), "title Rescue\noptions root=UUID=1 ro\n");
        assert_eq!(r("etc/kernel/cmdline"), "root=UUID=1 ro rhgb quiet\n");
        assert_eq!(r("etc/default/grub"), "GRUB_TIMEOUT=5\nGRUB_CMDLINE_LINUX=\"rhgb quiet\"\n");
    }
    use super::*;

    /// A program root will run is installed only if it's an ELF file saying
    /// what Olo's does that nobody but its owner can change, and what's
    /// written is what was checked: a script, a file others can write, or
    /// another program is refused, and nothing is left in its place.
    #[test]
    fn a_program_is_installed_only_if_it_is_olos() {
        use std::os::unix::fs::PermissionsExt as _;
        let dir = crate::test_dir::new("doctor-install-program-");
        let (from, to) = (dir.path().join("from"), dir.path().join("libexec/olo-thing"));
        let step = || Step::InstallProgram { from: from.clone(), to: to.clone(), mode: 0o755, says: "usage: olo-thing".into() };
        let put = |bytes: &[u8], mode: u32| {
            let _ = std::fs::remove_file(&from);
            std::fs::write(&from, bytes).unwrap();
            std::fs::set_permissions(&from, std::fs::Permissions::from_mode(mode)).unwrap();
        };
        for (bytes, mode) in [(&b"#!/bin/sh\nusage: olo-thing"[..], 0o755), (&b"\x7fELF another program"[..], 0o755), (&b"\x7fELF usage: olo-thing"[..], 0o775), (&b"\x7fELF usage: olo-thing"[..], 0o757)] {
            put(bytes, mode);
            assert!(step().run().is_err(), "{bytes:?} at {mode:o}");
            assert!(!to.exists());
        }
        std::fs::remove_file(&from).unwrap();
        assert!(step().run().is_err(), "a file that isn't there");
        put(b"\x7fELF usage: olo-thing", 0o755);
        step().run().unwrap();
        assert_eq!(std::fs::read(&to).unwrap(), b"\x7fELF usage: olo-thing");
        assert_eq!(std::fs::metadata(&to).unwrap().permissions().mode() & 0o777, 0o755);
    }

    /// The kernel's list of swap areas read: each one's name (a space in
    /// it as the kernel writes it) and size; none in an empty list.
    #[test]
    fn swap_areas_read() {
        let swaps = "Filename\t\t\t\tType\t\tSize\t\tUsed\t\tPriority\n/dev/zram0                              partition\t8388604\t\t6403060\t\t100\n/var/swap\\040file                          file\t\t1048572\t\t0\t\t-2\n";
        assert_eq!(swap_areas(swaps), [("/dev/zram0".to_owned(), 8388604 * 1024), ("/var/swap file".to_owned(), 1048572 * 1024)]);
        assert!(swap_areas("Filename\t\t\t\tType\t\tSize\t\tUsed\t\tPriority\n").is_empty());
        assert!(swap_areas("").is_empty());
    }

    /// /etc/fstab's swap lines commented out, the rest as it was; one
    /// with none (or only ones already commented) left alone.
    #[test]
    fn fstab_loses_its_swap() {
        let fstab = "# /etc/fstab\nUUID=aa-bb / btrfs subvol=root,compress=zstd:1 0 0\nUUID=cc-dd none swap defaults 0 0\n/swapfile swap swap defaults,pri=5 0 0\n#UUID=ee none swap defaults 0 0\n";
        let new = fstab_without_swap(fstab).expect("changed");
        assert_eq!(
            new,
            "# /etc/fstab\nUUID=aa-bb / btrfs subvol=root,compress=zstd:1 0 0\n# Olo Doctor turned swap off: UUID=cc-dd none swap defaults 0 0\n# Olo Doctor turned swap off: /swapfile swap swap defaults,pri=5 0 0\n#UUID=ee none swap defaults 0 0\n"
        );
        assert_eq!(fstab_without_swap(&new), None);
        assert_eq!(fstab_without_swap("UUID=aa-bb / btrfs defaults 0 0\n"), None);
        // In a file: written back whole, with the mode it had.
        let scratch = crate::test_dir::new("doctor-fstab-swap-");
        let dir = scratch.path().to_owned();
        let file = dir.join("fstab");
        std::fs::write(&file, fstab).unwrap();
        fstab_swap_off(&file).unwrap();
        assert_eq!(std::fs::read_to_string(&file).unwrap(), new);
    }

    /// A zram swap made again: a device already reset is only started
    /// (its unit turns the swap on); one whose swap doesn't come back is
    /// said; and nothing but a zram device is touched.
    #[test]
    fn a_zram_swap_is_made_again() {
        let scratch = crate::test_dir::new("doctor-remake-zram-");
        let root = scratch.path().to_owned();
        std::fs::create_dir_all(root.join("sys/block/zram0")).unwrap();
        std::fs::create_dir_all(root.join("proc")).unwrap();
        let heading = "Filename\t\t\t\tType\t\tSize\t\tUsed\t\tPriority\n";
        std::fs::write(root.join("proc/swaps"), heading).unwrap();
        std::fs::write(root.join("sys/block/zram0/disksize"), "0\n").unwrap();
        let soon = std::time::Duration::from_millis(300);
        // Its unit started, the swap there after: done.
        let started = std::cell::RefCell::new(Vec::new());
        let turns_on = |unit: &str| {
            started.borrow_mut().push(unit.to_owned());
            std::fs::write(root.join("proc/swaps"), format!("{heading}/dev/zram0 partition 65263080 0 100\n")).map_err(|e| e.to_string())
        };
        assert_eq!(remake_zram_swap(&root, "zram0", soon, &turns_on), Ok(()));
        assert_eq!(*started.borrow(), ["dev-zram0.swap"]);
        // A device still set up (and nothing of the test's to turn off):
        // reset first (the file written), then started.
        std::fs::write(root.join("proc/swaps"), heading).unwrap();
        std::fs::write(root.join("sys/block/zram0/disksize"), "8589934592\n").unwrap();
        assert_eq!(remake_zram_swap(&root, "zram0", soon, &turns_on), Ok(()));
        assert_eq!(std::fs::read_to_string(root.join("sys/block/zram0/reset")).unwrap(), "1");
        // Its unit started but no swap comes: said.
        std::fs::write(root.join("proc/swaps"), heading).unwrap();
        let e = remake_zram_swap(&root, "zram0", soon, &|_| Ok(())).unwrap_err();
        assert_eq!(e, "the swap on /dev/zram0 didn't come back (systemctl status dev-zram0.swap says why)");
        // Its unit can't be started: said as systemd says it.
        assert_eq!(remake_zram_swap(&root, "zram0", soon, &|_| Err("no such unit".into())), Err("no such unit".into()));
        // Not a zram device: refused.
        assert_eq!(remake_zram_swap(&root, "nvme0n1p3", soon, &turns_on), Err("nvme0n1p3 isn't a zram device".into()));
        assert_eq!(Step::RemakeZramSwap { device: "zram0".into() }.describe(), "Making the swap on /dev/zram0 again at its new size");
    }

    /// Doctor lists the account’s processes and reports a refusal when
    /// the kernel won’t raise the memory limit.
    #[test]
    fn an_accounts_processes_let_lock_memory() {
        use std::os::unix::fs::MetadataExt as _;
        let me = std::fs::metadata("/proc/self").unwrap().uid();
        let mine = processes_of(Path::new("/proc"), me);
        assert!(mine.contains(&(std::process::id() as i32)));
        assert!(mine.windows(2).all(|w| w[0] < w[1]));
        // In a private PID namespace the test account may own process 1.
        let owns_init = std::fs::metadata("/proc/1").is_ok_and(|m| m.uid() == me);
        assert_eq!(mine.contains(&1), owns_init);
        if me != 0 {
            let mut limit = libc::rlimit { rlim_cur: 0, rlim_max: 0 };
            // SAFETY: getrlimit writes `limit`.
            assert_eq!(unsafe { libc::getrlimit(libc::RLIMIT_MEMLOCK, &mut limit) }, 0);
            if limit.rlim_max != libc::RLIM_INFINITY {
                // Only ask about this process. Other programs on the same
                // account can have different limits.
                let scratch = crate::test_dir::new("doctor-lock-");
                std::fs::create_dir(scratch.path().join(std::process::id().to_string())).unwrap();
                assert_eq!(let_lock_memory(scratch.path(), me), Err(std::io::Error::from_raw_os_error(libc::EPERM).to_string()));
            }
        }
        assert_eq!(Step::LetSessionLockMemory { uid: 1000 }.describe(), "Letting the programs running now keep their memory in RAM");
        assert_eq!(Step::LetOloOpenFiles { uid: 1000, hard: 524_288 }.describe(), "Letting Olo's programs running now keep more files open");
    }

    /// Turning swap off where none is on does nothing, and says so
    /// (the kernel's list as a file: no real swap is touched).
    #[test]
    fn no_swap_to_turn_off() {
        let scratch = crate::test_dir::new("doctor-no-swap-");
        let dir = scratch.path().to_owned();
        let swaps = dir.join("swaps");
        std::fs::write(&swaps, "Filename\t\t\t\tType\t\tSize\t\tUsed\t\tPriority\n").unwrap();
        assert_eq!(swap_off(&swaps), Ok(()));
        // One that isn't a swap area (nor ours to turn off: not root):
        // refused by the kernel, and said.
        std::fs::write(&swaps, format!("Filename Type Size Used Priority\n{} file 4 0 -2\n", dir.join("none").display())).unwrap();
        assert!(swap_off(&swaps).is_err_and(|e| e.contains("none")));
    }

    /// A kept build goes with its login entry, and only it: an odd name
    /// or a link is refused, a link's target left as it is.
    #[test]
    fn a_kept_build_and_its_entry_are_removed_and_nothing_else() {
        let scratch = crate::test_dir::new("doctor-remove-kept-");
        let root = scratch.path().to_owned();
        let (home, sessions) = (root.join("home"), root.join("sessions"));
        let kept = home.join(KEPT_BUILDS);
        std::fs::create_dir_all(kept.join("old/bin")).unwrap();
        std::fs::write(kept.join("old/bin/olo-session"), "x").unwrap();
        std::fs::create_dir_all(&sessions).unwrap();
        std::fs::write(sessions.join("olo-kept-old.desktop"), "[Desktop Entry]").unwrap();
        std::fs::write(sessions.join("olo.desktop"), "[Desktop Entry]").unwrap();
        let s = sessions.to_str().unwrap();
        remove_kept_build(&home, "old", &[s]).unwrap();
        assert!(!kept.join("old").exists() && !sessions.join("olo-kept-old.desktop").exists());
        assert!(sessions.join("olo.desktop").exists(), "another entry was touched");
        assert!(!kept.exists(), "the kept builds' folder, empty, stays");
        // (Already gone: fine.)
        remove_kept_build(&home, "old", &[s]).unwrap();
        for bad in ["", "..", ".hidden", "a/b", "a b", "../home"] {
            assert!(remove_kept_build(&home, bad, &[s]).is_err(), "{bad:?} was taken");
        }
        // A link where a build would be: refused, its target kept.
        let elsewhere = root.join("elsewhere");
        std::fs::create_dir_all(&elsewhere).unwrap();
        std::fs::write(elsewhere.join("precious"), "x").unwrap();
        std::fs::create_dir_all(&kept).unwrap();
        std::os::unix::fs::symlink(&elsewhere, kept.join("link")).unwrap();
        assert!(remove_kept_build(&home, "link", &[s]).is_err());
        assert!(elsewhere.join("precious").exists());
        assert!(remove_kept_build(Path::new("relative"), "old", &[s]).is_err());
    }

    /// A release package from the first place that has one: a stale
    /// mirror's 404 and a page that isn't a package passed over, every
    /// answer said when nowhere has it (a local server for the places).
    #[test]
    fn a_release_package_comes_from_the_first_place_that_has_it() {
        use std::io::{BufRead, BufReader, Write};
        let server = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = server.local_addr().unwrap().port();
        std::thread::spawn(move || {
            for stream in server.incoming().flatten() {
                let mut stream = stream;
                let mut lines = BufReader::new(&stream).lines();
                let request = lines.next().unwrap().unwrap();
                let path = request.split_whitespace().nth(1).unwrap_or("").to_owned();
                for line in lines {
                    if line.unwrap().is_empty() {
                        break;
                    }
                }
                let (status, body): (&str, &[u8]) = match path.as_str() {
                    "/good.rpm" => ("200 OK", &[0xed, 0xab, 0xee, 0xdb, 3, 0]),
                    "/page.rpm" => ("200 OK", b"<html>busy</html>"),
                    _ => ("404 Not Found", b""),
                };
                let _ = write!(stream, "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len());
                let _ = stream.write_all(body);
            }
        });
        let at = |p: &str| format!("http://127.0.0.1:{port}/{p}");
        let (url, bytes) = release_package(&[at("stale.rpm"), at("page.rpm"), at("good.rpm")]).unwrap();
        assert_eq!((url, bytes.len()), (at("good.rpm"), 6));
        let why = release_package(&[at("stale.rpm"), at("page.rpm")]).unwrap_err();
        assert!(why.contains("answered 404") && why.contains("something other than a package"), "{why}");
    }

    #[test]
    fn steps_round_trip() {
        let steps = vec![
            Step::WriteFile { path: "/etc/x".into(), content: "a\n".into(), mode: 0o644 },
            Step::Unit { name: "keyd.service".into(), action: UnitAction::Disable },
            Step::UserUnit { name: "kache.service".into(), action: UnitAction::Restart },
            Step::SetFileNoCow { path: "/home/me/.cache/kache/index.db".into(), nocow: true, user_service: Some("kache.service".into()) },
            Step::Signal { pid: 4, signal: 15 },
        ];
        let back: Vec<Step> = serde_json::from_str(&serde_json::to_string(&steps).unwrap()).unwrap();
        assert_eq!(back, steps);
    }

    #[test]
    fn dirty_sysctl_inverse_restores_active_sibling() {
        let scratch = crate::test_dir::new("doctor-dirty-inv-");
        let dir = scratch.path().to_owned();
        let bytes = dir.join("dirty_bytes");
        let ratio = dir.join("dirty_ratio");
        std::fs::write(&bytes, "0\n").unwrap();
        std::fs::write(&ratio, "20\n").unwrap();
        let inv = Step::WriteSysfs { path: bytes.clone(), value: "1073741824".into() }.inverse();
        assert_eq!(inv.restore, [Step::WriteSysfs { path: ratio.clone(), value: "20".into() }]);
        // And in reverse: when ratio is 0 and bytes is active.
        std::fs::write(&bytes, "1073741824\n").unwrap();
        std::fs::write(&ratio, "0\n").unwrap();
        let inv = Step::WriteSysfs { path: ratio, value: "20".into() }.inverse();
        assert_eq!(inv.restore, [Step::WriteSysfs { path: bytes, value: "1073741824".into() }]);
    }

    #[test]
    fn files_are_written_whole_and_removed() {
        let scratch = crate::test_dir::new("doctor-fix-test-");
        let dir = scratch.path().to_owned();
        let path = dir.join("rules.d/71.rules");
        Step::WriteFile { path: path.clone(), content: "x\n".into(), mode: 0o644 }.run().unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "x\n");
        assert!(std::fs::read_dir(path.parent().unwrap()).unwrap().count() == 1, "no temporary left behind");
        Step::RemoveFile { path: path.clone() }.run().unwrap();
        assert!(!path.exists());
        Step::RemoveFile { path }.run().unwrap();
    }

    #[test]
    fn signalling_a_gone_process_is_fine() {
        // No such pid (the largest allowed is far below), and a signal
        // 0 never changes anything.
        assert!(Step::Signal { pid: i32::MAX, signal: 0 }.run().is_ok());
    }

    /// `restart_bluetooth` skips `unbind` when a controller was already left
    /// unbound, runs PCI reset, and progressively compacts/reclaims memory when
    /// `bind` fails with `ENOMEM`.
    #[test]
    fn restart_bluetooth_recovers_unbound_controller_and_oom_bind() {
        let scratch = crate::test_dir::new("doctor-bt-fix-");
        let dir = scratch.path().to_owned();
        let device = dir.join("sys/devices/pci0000:00/0000:00:14.7");
        let driver = dir.join("sys/bus/pci/drivers/btintel_pcie");
        let proc = dir.join("proc");
        std::fs::create_dir_all(&device).unwrap();
        std::fs::create_dir_all(&driver).unwrap();
        std::fs::create_dir_all(proc.join("sys/vm")).unwrap();
        std::fs::write(device.join("reset"), "").unwrap();

        let mut synced = false;
        let mut attempts = 0usize;
        restart_bluetooth_in(
            &device,
            &driver,
            &proc,
            std::time::Duration::ZERO,
            || synced = true,
            |bind_path, id| {
                attempts += 1;
                if attempts < 4 { Err(std::io::Error::from_raw_os_error(libc::ENOMEM)) } else { std::fs::write(bind_path, id) }
            },
        )
        .unwrap();
        assert!(!driver.join("unbind").exists(), "already-unbound device must not write unbind");
        assert_eq!(std::fs::read_to_string(device.join("reset")).unwrap(), "1");
        assert_eq!(std::fs::read_to_string(driver.join("bind")).unwrap(), "0000:00:14.7");
        assert!(synced);
        assert_eq!(std::fs::read_to_string(proc.join("sys/vm/drop_caches")).unwrap(), "3\n");
        assert_eq!(std::fs::read_to_string(proc.join("sys/vm/compact_memory")).unwrap(), "1\n");
    }
}

#[cfg(test)]
mod live {
    /// `cargo test -p olo-doctor -- --ignored rpm_fusion`: RPM Fusion's
    /// nonfree release package for Fedora 45, from where the fix looks.
    #[test]
    #[ignore = "the network"]
    fn rpm_fusion_s_release_package_is_there() {
        let file = "nonfree/fedora/rpmfusion-nonfree-release-45.noarch.rpm";
        let (url, bytes) = super::release_package(&[format!("https://download1.rpmfusion.org/{file}"), format!("https://mirrors.rpmfusion.org/{file}")]).unwrap();
        assert!(url.starts_with("https://download1.rpmfusion.org/") && bytes.len() > 4096, "{url}: {} bytes", bytes.len());
    }
}
