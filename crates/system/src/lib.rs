//! Talking to the system natively, in process: PAM (passwords), fprintd
//! (Touch ID), logind (power, inhibitors, backlight), the battery,
//! NetworkManager (Wi-Fi), BlueZ (Bluetooth), timedated (clock and time zone), UDisks2 (disks and partitions), polkit (the authentication agent), the keyring's password prompts, the D-Bus activation environment, dconf (the
//! settings GTK apps read) and the sound server (PulseAudio protocol, which
//! PipeWire speaks too). Everything here blocks, so call it from a worker
//! thread, never the UI thread.

#[cfg(test)]
#[path = "../../../tools/dev/test_dir.rs"]
mod test_dir;

pub mod accounts;
pub mod airpods;
pub mod audio;
pub mod auth;
pub mod background;
pub mod backlight;
pub mod battery;
pub mod bluetooth;
pub mod bolt;
pub mod btrfs;
pub mod camera;
pub mod caps;
pub mod cores;
pub mod cpu_tuning;
pub mod dconf;
pub mod disks;
pub mod dnf;
pub mod ec_storm;
pub mod edid;
pub mod env;
pub mod face;
pub mod fans;
pub mod fds;
pub mod fingerprint;
pub mod github;
pub mod gpu_load;
pub mod gpu_tuning;
pub mod gpus;
pub mod hid_monitor;
pub mod hosts;
pub mod kernel_tuning;
pub mod keyring_prompt;
pub mod light;
pub mod listening;
pub mod media;
pub mod memory_pressure;
pub mod meters;
pub mod netconf;
pub mod netdiag;
pub mod network;
pub mod nvme_power;
pub mod packages;
pub mod phone;
pub mod polkit;
pub mod power;
pub mod power_profile;
pub mod presence;
pub mod priority;
pub mod procs;
pub mod realtime;
pub mod recording;
pub mod rfkill;
pub mod sata_power;
pub mod scheduler;
pub mod secrets;
pub mod session_groups;
pub mod shaping;
pub mod splash;
pub mod systemd;
pub mod tilt;
pub mod time;

mod bus;

pub use zbus::Error;
pub type Result<T> = std::result::Result<T, Error>;

#[cfg(test)]
mod live {
    /// Prints what this machine reports (read-only). Run with
    /// `cargo test -p olo-system -- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn status() {
        println!("wifi: {:?}", crate::network::wifi());
        println!("network: {:#?}", crate::network::status());
        println!("bluetooth: {:#?}", crate::bluetooth::status());
        let me = std::env::var("FPRINT_USER").unwrap_or_else(|_| crate::auth::current_user().unwrap_or_default());
        println!("fingers of {me}: {:?}", crate::fingerprint::fingers(&me));
        println!("volume: {:?}", crate::audio::volume());
        println!("cards: {:?}", crate::audio::cards().map(|c| c.into_iter().map(|c| (c.name, c.profile, c.profiles.len())).collect::<Vec<_>>()));
        println!("time: {:?}", crate::time::status());
        println!("zones: {:?}", crate::time::timezones().map(|z| z.len()));
        if let Ok(s) = crate::disks::status() {
            for d in &s.disks {
                println!("disk {} {} {} {:?}: {:?}", d.device, d.kind(), d.size, d.table, d.volumes.iter().map(|v| (v.device.as_str(), v.content.as_str(), v.mounted())).collect::<Vec<_>>());
            }
            println!("filesystems: {:?}", s.filesystems);
        }
    }

    /// Writes the given dconf string key back (set DCONF_KEY and
    /// DCONF_VALUE to its current value to leave it unchanged).
    #[test]
    #[ignore]
    fn dconf_write() {
        let (Ok(k), Ok(v)) = (std::env::var("DCONF_KEY"), std::env::var("DCONF_VALUE")) else { return };
        crate::dconf::set_strings(&[(&k, &v)]).unwrap();
    }
}
