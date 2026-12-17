//! Olo's boot splash, as what installs it and what checks it share: where
//! Plymouth keeps it and its settings, the scale it's made at (the
//! computer's own screen's in Olo: `boot_scale`), and the stamp a theme
//! is made with (`Made`, `olo-made.json` in it), so Olo Doctor can tell
//! one made at another scale, or by an older drawing, without drawing it
//! again. app_server's plymouth.rs draws it; Olo Doctor and Olo Setup
//! install it.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

/// Where the theme is installed (its `ImageDir`).
pub const THEME_DIR: &str = "/usr/share/plymouth/themes/olo";
/// Plymouth's settings: which theme, and its device scale.
pub const CONF: &str = "/etc/plymouth/plymouthd.conf";
/// What was there before Olo's, kept for the way back.
pub const CONF_BEFORE: &str = "/etc/plymouth/plymouthd.conf.before-olo";
/// Olo's plymouthd.conf: its theme, device pixels (the pictures are
/// made for the screen, never stretched).
pub const OLO_CONF: &str = "# Olo's boot splash (Olo Doctor, Olo Setup or tools/install-login.sh\n# --plymouth; each can put back what was here).\n[Daemon]\nTheme=olo\nDeviceScale=1\n";
/// The plugin that draws it (installed with Plymouth, as Fedora's own
/// themes are; its package `plymouth-plugin-two-step`).
pub const PLUGIN: &str = "usr/lib64/plymouth/two-step.so";
/// Where Debian keeps it (its multiarch directory; package `plymouth-themes`).
pub const PLUGIN_MULTIARCH: [&str; 2] = ["usr/lib/x86_64-linux-gnu/plymouth/two-step.so", "usr/lib/aarch64-linux-gnu/plymouth/two-step.so"];
/// Whether the plugin is installed under `root`, wherever the system keeps it.
pub fn plugin_installed(root: &Path) -> bool {
    std::iter::once(PLUGIN).chain(PLUGIN_MULTIARCH).any(|p| root.join(p).exists())
}
pub const PLUGIN_PACKAGE: &str = "plymouth-plugin-two-step";
/// The stamp's name in the theme.
pub const STAMP: &str = "olo-made.json";
/// The drawing's version: one more each time plymouth.rs draws the
/// theme differently, so an installed one is seen to be old. (2: the
/// brand's logo, the mark and "Olo DESKTOP", where the old wordmark was.)
pub const FORMAT: u32 = 2;

/// What a theme was made with.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Made {
    pub format: u32,
    pub scale: f64,
}

/// How the boot splash is on the system under `root`.
#[derive(Debug, Clone, PartialEq)]
pub enum Installed {
    /// Plymouth shows another theme (its name, if it says).
    Not(Option<String>),
    /// Olo's, made by another drawing or at another scale (what it was
    /// made with: none from before the stamp).
    Old(Option<Made>),
    /// Olo's and current, but changed since the start-up image was made:
    /// not shown until it's made again.
    NotInImage,
    Current,
}

/// The theme Plymouth's settings under `root` name, if any.
pub fn theme(root: &Path) -> Option<String> {
    let text = std::fs::read_to_string(root.join(CONF.trim_start_matches('/'))).ok()?;
    text.lines().filter_map(|l| l.trim().strip_prefix("Theme=")).last().map(|t| t.trim().to_owned())
}

/// How Olo's boot splash is installed under `root`, against one made now
/// at `scale`, for the kernel running (`release`, its start-up image
/// /boot/initramfs-<release>.img, or Arch's /boot/initramfs-<package>.img).
pub fn installed(root: &Path, scale: f64, release: &str) -> Installed {
    let named = theme(root);
    let dir = root.join(THEME_DIR.trim_start_matches('/'));
    if named.as_deref() != Some("olo") || !dir.join("olo.plymouth").exists() {
        return Installed::Not(named.filter(|t| t != "olo"));
    }
    let made: Option<Made> = std::fs::read(dir.join(STAMP)).ok().and_then(|b| serde_json::from_slice(&b).ok());
    if made.is_none_or(|m| m.format != FORMAT || (m.scale - scale).abs() > 0.01) {
        return Installed::Old(made);
    }
    // (The theme's and the settings' newest change, against the image's.)
    let modified = |p: &Path| std::fs::metadata(p).and_then(|m| m.modified()).ok();
    let changed = [dir.join(STAMP), root.join(CONF.trim_start_matches('/'))].iter().filter_map(|p| modified(p)).max();
    // (Fedora's by the kernel's release; Arch's by the kernel's package,
    // which it writes beside its modules. Where /boot can't be read, as
    // Arch keeps it, the image's age isn't known and it's taken as made.)
    let package = std::fs::read_to_string(root.join(format!("usr/lib/modules/{release}/pkgbase"))).ok().map(|p| p.trim().to_owned());
    // (Debian's initramfs-tools names it initrd.img-RELEASE.)
    let image = [Some(release.to_owned()), package]
        .into_iter()
        .flatten()
        .find_map(|name| modified(&root.join(format!("boot/initramfs-{name}.img"))).or_else(|| modified(&root.join(format!("boot/initrd.img-{name}")))));
    match (changed, image) {
        (Some(c), Some(i)) if c > i => Installed::NotInImage,
        _ => Installed::Current,
    }
}

/// The scale the computer's own screen is at in Olo (`display`, app_server's
/// display settings): its built-in panel's (eDP, LVDS, DSI) when one is
/// connected, else the main display's, else Olo's default. A panel that
/// app_server hasn't set up yet, as when Olo is installed, gets the scale
/// app_server will give it (`DisplaySettings::scale_when_new`). `sys` is
/// /sys (a test's folder).
pub fn boot_scale(display: &olo_protocol::DisplaySettings, sys: &Path) -> f64 {
    if let Some(name) = built_in_panels(sys).into_iter().next() {
        let dir = connector_dir(sys, &name);
        let edid = dir.as_ref().and_then(|d| std::fs::read(d.join("edid")).ok()).filter(|b| b.len() >= 128);
        let (maker, model, serial) = edid.as_deref().and_then(crate::edid::parse).map(|e| (e.maker, e.model.unwrap_or_default(), e.serial.unwrap_or_default())).unwrap_or_default();
        let key = olo_protocol::display_key(&name, &maker, &model, &serial);
        // As app_server reads it from DRM: the preferred mode, first of the
        // connector's modes, and the EDID's size in whole centimetres.
        let preferred = dir.and_then(|d| std::fs::read_to_string(d.join("modes")).ok()).and_then(|m| {
            let (w, h) = m.lines().next()?.split_once('x')?;
            Some((w.parse().ok()?, h.trim_end_matches(|c: char| !c.is_ascii_digit()).parse().ok()?))
        });
        let fitted = preferred.zip(edid).and_then(|(mode, e)| olo_protocol::fitted_scale(mode, (i32::from(e[21]) * 10, i32::from(e[22]) * 10)));
        return display.scale_when_new(&key, &name, fitted).unwrap_or_else(|| display.scale_for(&key, &name));
    }
    match &display.main {
        Some(main) => display.scale_for(main, main),
        None => display.scale,
    }
}

/// The connected built-in panels' connectors ("eDP-1"), in order.
pub fn built_in_panels(sys: &Path) -> Vec<String> {
    let mut v: Vec<String> = std::fs::read_dir(sys.join("class/drm"))
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| {
            let name = e.file_name().to_string_lossy().into_owned();
            let (_, connector) = name.split_once('-')?;
            let built_in = ["eDP-", "LVDS-", "DSI-"].iter().any(|p| connector.starts_with(p));
            (built_in && std::fs::read_to_string(e.path().join("status")).is_ok_and(|s| s.trim() == "connected")).then(|| connector.to_owned())
        })
        .collect();
    v.sort();
    v
}

/// The connected connector's folder under `sys` ("class/drm/card1-eDP-1").
/// A laptop with two GPUs may have the connector on both, and only the
/// connected one has the panel's EDID.
fn connector_dir(sys: &Path, connector: &str) -> Option<PathBuf> {
    let dir = std::fs::read_dir(sys.join("class/drm")).ok()?;
    dir.flatten()
        .find(|e| {
            e.file_name().to_string_lossy().split_once('-').is_some_and(|(card, c)| card.starts_with("card") && c == connector)
                && std::fs::read_to_string(e.path().join("status")).is_ok_and(|s| s.trim() == "connected")
        })
        .map(|e| e.path())
}

/// The person's display settings, from app_server's file in their config
/// folder (`config`: ~/.config), as app_server reads them.
pub fn display_settings(config: &Path) -> olo_protocol::DisplaySettings {
    std::fs::read_to_string(config.join("olo/app_server.json")).ok().and_then(|t| serde_json::from_str::<olo_protocol::Settings>(&t).ok()).map(|s| s.display).unwrap_or_default()
}

/// The theme's folder under `root`.
pub fn theme_dir(root: &Path) -> PathBuf {
    root.join(THEME_DIR.trim_start_matches('/'))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write(root: &Path, path: &str, text: &str) {
        let p = root.join(path);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, text).unwrap();
    }

    /// Fedora's, then Olo's old and current, then changed after the
    /// image was made.
    #[test]
    fn how_it_is_installed() {
        let scratch = crate::test_dir::new("splash-");
        let root = scratch.path();
        write(root, "etc/plymouth/plymouthd.conf", "[Daemon]\nTheme=bgrt\n");
        assert_eq!(installed(root, 2.0, "6.1"), Installed::Not(Some("bgrt".into())));
        write(root, "etc/plymouth/plymouthd.conf", OLO_CONF);
        write(root, "usr/share/plymouth/themes/olo/olo.plymouth", "");
        assert_eq!(installed(root, 2.0, "6.1"), Installed::Old(None), "from before the stamp");
        write(root, "usr/share/plymouth/themes/olo/olo-made.json", &format!(r#"{{"format":{FORMAT},"scale":1.5}}"#));
        assert_eq!(installed(root, 2.0, "6.1"), Installed::Old(Some(Made { format: FORMAT, scale: 1.5 })), "made at another scale");
        write(root, "usr/share/plymouth/themes/olo/olo-made.json", &format!(r#"{{"format":{},"scale":2.0}}"#, FORMAT - 1));
        assert_eq!(installed(root, 2.0, "6.1"), Installed::Old(Some(Made { format: FORMAT - 1, scale: 2.0 })), "drawn by an older version (the wordmark from before the brand's logo)");
        write(root, "usr/share/plymouth/themes/olo/olo-made.json", &format!(r#"{{"format":{FORMAT},"scale":2.0}}"#));
        let stamp = std::fs::metadata(root.join("usr/share/plymouth/themes/olo/olo-made.json")).unwrap().modified().unwrap();
        let image = root.join("boot/initramfs-6.1.img");
        std::fs::create_dir(root.join("boot")).unwrap();
        let file = std::fs::File::create(image).unwrap();
        let minute = std::time::Duration::from_secs(60);
        file.set_modified(stamp - minute).unwrap();
        assert_eq!(installed(root, 2.0, "6.1"), Installed::NotInImage);
        file.set_modified(stamp + minute).unwrap();
        assert_eq!(installed(root, 2.0, "6.1"), Installed::Current);
    }

    /// The splash is made at the scale the built-in panel is at in Olo.
    /// Olo is installed before app_server has set the panel up, so a
    /// T460s's 14" 1080p panel gets the 1.25× app_server will give it,
    /// not 2×.
    #[test]
    fn the_splash_is_made_at_the_panels_scale() {
        let scratch = crate::test_dir::new("splash-scale-");
        let sys = scratch.path();
        // An LG panel's EDID: 31 × 17 cm, no serial (so its key is its connector's).
        let mut edid = vec![0u8; 128];
        edid[..8].copy_from_slice(&[0, 255, 255, 255, 255, 255, 255, 0]);
        edid[8..10].copy_from_slice(&0x30e4u16.to_be_bytes());
        (edid[21], edid[22]) = (31, 17);
        write(sys, "class/drm/card1-eDP-1/status", "connected\n");
        write(sys, "class/drm/card1-eDP-1/modes", "1920x1080\n1920x1080\n");
        std::fs::write(sys.join("class/drm/card1-eDP-1/edid"), &edid).unwrap();
        // The other GPU's connector for the panel, not connected: no EDID.
        write(sys, "class/drm/card0-eDP-1/status", "disconnected\n");
        write(sys, "class/drm/card0-eDP-1/modes", "");
        write(sys, "class/drm/card0-eDP-1/edid", "");
        let fresh = olo_protocol::DisplaySettings::default();
        assert_eq!(boot_scale(&fresh, sys), 1.25, "a panel app_server hasn't set up: the scale it will give it");
        let mut chosen = fresh.clone();
        chosen.config_mut("eDP-1", "eDP-1").scale = Some(1.5);
        assert_eq!(boot_scale(&chosen, sys), 1.5, "the scale kept for it");
        let old = olo_protocol::DisplaySettings { fits_new: false, ..Default::default() };
        assert_eq!(boot_scale(&old, sys), 2.0, "settings from before Olo fitted displays: the scale it has");
    }
}
