//! What Olo needs installed from Fedora's own repositories to run: what
//! its programs link or open (dlopen), the services a session talks to,
//! and the fonts it doesn't carry. The Installer installs those missing
//! (PackageKit on Fedora, libalpm on Arch); Olo Doctor says when one is missing on a
//! computer Olo is on, and installs it (`checks::needed_packages`).
//!
//! Checked against a minimal Fedora 45 (2026-11-15: a `@core` install,
//! no desktop): it lacked Wayland's server library, which app_server
//! opens as it starts (Smithay's `Display::new`: "NoWaylandLib"); every
//! Workstation has it, so the list never named it. Each library Olo's
//! programs name to open is on this list, or comes with something on it,
//! or is a GPU maker's own (NVIDIA's) or a toolkit's looked for only to
//! know it.

/// The packages, by name.
pub const PACKAGES: &[&str] = &[
    "libwayland-server",
    "libwayland-client",
    "mesa-dri-drivers",
    "mesa-vulkan-drivers",
    "vulkan-loader",
    "mesa-libEGL",
    "mesa-libgbm",
    "libseat",
    "libdisplay-info",
    "libinput",
    "libwacom",
    "pixman",
    "lua-libs",
    "libgudev",
    // (Linked by olo-nvidia and the system kit, through olo-kmod. Every
    // Fedora has it with `kmod`; a plain Fedora 45 container doesn't, and
    // the release's library check failed on it, 2026-11-30.)
    "kmod-libs",
    "pipewire",
    "pipewire-libs",
    "wireplumber",
    "xdg-desktop-portal",
    "polkit",
    "NetworkManager",
    "bluez",
    "upower",
    "accountsservice",
    "google-noto-sans-cjk-vf-fonts",
];

/// [`PACKAGES`] by Debian's names (13 "trixie"): what Olo runs with
/// there.
pub const DEBIAN_PACKAGES: &[&str] = &[
    "libwayland-server0",
    "libwayland-client0",
    "libgl1-mesa-dri",
    "mesa-vulkan-drivers",
    "libvulkan1",
    "libegl-mesa0",
    "libgbm1",
    "libseat1",
    "libdisplay-info2",
    "libinput10",
    "libwacom9",
    "libpixman-1-0",
    "liblua5.4-0",
    "libgudev-1.0-0",
    "libkmod2",
    "pipewire",
    "libpipewire-0.3-0t64",
    "libspa-0.2-modules",
    "wireplumber",
    "xdg-desktop-portal",
    "polkitd",
    "network-manager",
    "bluez",
    "upower",
    "accountsservice",
    "fonts-noto-cjk",
    // Google Chrome, which olo-chrome unpacks from Google's rpm without
    // its dependencies. Fedora Workstation has these libraries already. A
    // Debian install without a desktop doesn't, and Chrome stopped at
    // "libnspr4.so: cannot open shared object file" (2026-12-17).
    "libnss3",
    "libnspr4",
    "libatk1.0-0t64",
    "libatk-bridge2.0-0t64",
    "libatspi2.0-0t64",
    "libcups2t64",
    "libxcomposite1",
    "libxdamage1",
    "libxrandr2",
    // The web browser on Debian: links open in it
    // (data/debian/olo-mimeapps.list). Debian packages Firefox only as
    // its ESR.
    "firefox-esr",
];

/// The same, by the names Arch Linux and the systems made from it
/// (CachyOS, EndeavourOS) give them, as the Installer installs them
/// there. Arch splits what Fedora's packages hold: PipeWire's ALSA and
/// Bluetooth plugins are in `pipewire-audio` (without it PipeWire has no
/// sinks or sources), and each Vulkan driver is a package of its own
/// ([`arch_vulkan_drivers`]).
pub const ARCH_PACKAGES: &[&str] = &[
    "wayland",
    "mesa",
    "vulkan-icd-loader",
    "libglvnd",
    "seatd",
    "libdisplay-info",
    "libinput",
    "libwacom",
    "pixman",
    "lua",
    "libgudev",
    "kmod",
    "pipewire",
    "libpipewire",
    "pipewire-audio",
    "wireplumber",
    "xdg-desktop-portal",
    "polkit",
    "networkmanager",
    "bluez",
    "upower",
    "accountsservice",
    "noto-fonts-cjk",
];

/// The Vulkan drivers Arch needs under `fs` ("/"; a test's folder) when
/// it has none (no file in `/usr/share/vulkan/icd.d`): with the loader
/// alone, Olo's login screen and apps find no device to draw with
/// (`NoSupportedDeviceFound`). Mesa's driver for each AMD and Intel
/// graphics card, and lavapipe (`vulkan-swrast`), which draws on the
/// processor anywhere, as tools/setup.sh installs it. Where the system
/// has a driver it chose for its hardware (CachyOS's chwd, NVIDIA's own),
/// nothing.
pub fn arch_vulkan_drivers(fs: &std::path::Path) -> Vec<&'static str> {
    let mut icds = std::fs::read_dir(fs.join("usr/share/vulkan/icd.d")).into_iter().flatten().flatten();
    if icds.any(|e| e.path().extension().is_some_and(|x| x == "json")) {
        return Vec::new();
    }
    let read = |p: std::path::PathBuf| std::fs::read_to_string(p).map(|s| s.trim().to_owned()).unwrap_or_default();
    let mut drivers = Vec::new();
    for card in std::fs::read_dir(fs.join("sys/bus/pci/devices")).into_iter().flatten().flatten() {
        // (A display controller: PCI class 0x03.)
        if !read(card.path().join("class")).starts_with("0x03") {
            continue;
        }
        let driver = match read(card.path().join("vendor")).as_str() {
            "0x1002" => "vulkan-radeon",
            "0x8086" => "vulkan-intel",
            _ => continue,
        };
        if !drivers.contains(&driver) {
            drivers.push(driver);
        }
    }
    drivers.push("vulkan-swrast");
    drivers
}
