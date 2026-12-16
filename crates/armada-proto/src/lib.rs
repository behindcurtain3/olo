//! Shared wire protocol, durable manifests, typed agent states, event inbox,
//! multi-user profiles, and `op://` credential resolution for Olo Agent Armada.
//!
//! 100% platform-neutral (Linux + macOS) so both `olo-armadad` / `oa` and the
//! cross-platform `olo-armada` desktop client share exact types.

pub mod about;
pub mod account_login;
pub mod activity;
pub mod helm;
pub mod bridge;
pub mod brings;
pub mod events;
pub mod fds;
pub mod handover;
pub mod harness_change;
pub mod files;
pub mod folders;
pub mod helm_preview;
pub mod holds;
pub mod integrations;
pub mod job_log;
pub mod keys;
pub mod op_cli;
pub mod pin_source;
pub mod pin_kinds;
pub mod pin_view;
pub mod ports;
pub mod presence;
pub mod programs;
pub mod project;
pub mod provider_accounts;
pub mod quick;
pub mod release;
pub mod release_manifest;
pub mod state;
pub mod types;
pub mod wait;
pub mod wire;

pub use about::{ABOUT_ID_MAX, BoardViewShown, MESSAGE_HISTORY_MAX, MessageBarPlace, PLACE_AGENT_TAB, PLACE_PINS_TAB, PLACE_STATUS_TAB, PLACE_STATUS_TAB_PREFIX, SentAbout, SentMessage};
pub use brings::*;
pub mod elevation;
pub use elevation::*;
pub use events::*;
pub use state::*;
pub use types::*;
pub use wait::*;
pub use wire::*;

/// Current wire protocol revision spoken between `olo-armada`, `oa`, and `olo-armadad`.
pub const PROTOCOL_VERSION: u32 = 1;

/// ALPN identifier for CNSA 2.0 QUIC connections to `olo-armadad`.
pub const QUIC_ALPN: &[u8] = b"olo-armada/1";

pub use olo_armada_host_identity::{DEFAULT_HOST_USER, INSTALL_BIN_PATH, SERVICE_NAME};

/// The role of an agent that is a terminal: a shell of the account's own, opened by a
/// person, with nothing to resume once it has ended.
pub const TERMINAL_ROLE: &str = "terminal";

/// Default socket filename inside the daemon state directory.
pub const SOCKET_NAME: &str = "armadad.sock";

/// Environment variables exported into spawned agents. `OLO_ARMADA_SOCK` is the agent's
/// own socket, which is what the daemon knows it by; the others are for what it runs to
/// read, never believed by the daemon.
pub const ENV_SOCK: &str = "OLO_ARMADA_SOCK";
pub const ENV_TREE: &str = "OLO_ARMADA_TREE";
pub const ENV_AGENT: &str = "OLO_ARMADA_AGENT";
pub const ENV_SESSION: &str = "OLO_ARMADA_SESSION";

/// Generate a monotonic, time-ordered durable ID (UUIDv7 string).
pub fn new_id() -> String {
    uuid::Uuid::now_v7().to_string()
}

/// The full, hyphenated UUID form used for durable IDs.
pub fn is_full_id(id: &str) -> bool {
    id.len() == 36 && uuid::Uuid::try_parse(id).is_ok()
}

/// A short id to say and to type ("vi-3f9c21a07b4e"): `prefix`, and twelve digits of a new
/// id's random end. (Its first eight were used, which are the time to within 65 seconds:
/// a second password added, or shared, in the same minute as another was refused with
/// "UNIQUE constraint failed", and a second screen replaced the first.)
pub fn short_id(prefix: &str) -> String {
    let id = uuid::Uuid::now_v7().simple().to_string();
    format!("{prefix}-{}", &id[20..])
}

/// Current Unix timestamp in milliseconds.
pub fn now_ms() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as i64).unwrap_or(0)
}

#[cfg(test)]
#[path = "../tests/starts/read.rs"]
mod starts_read;

#[cfg(test)]
mod tests {
    /// Every program the daemon starts is made by `fds::command`, which closes in the child
    /// what the daemon has open (its doc says why), read in this crate's own sources: a
    /// program started otherwise fails here, not as a terminal held open or the people's
    /// socket kept by a job after an update.
    /// (The one here is that function's own.)
    #[test]
    fn every_program_the_daemon_starts_is_made_by_fds_command() {
        let found = crate::starts_read::starts_otherwise(std::path::Path::new(env!("CARGO_MANIFEST_DIR")));
        assert_eq!(found, [
            "src/fds.rs: let mut cmd = std::process::Command::new(program);",
        ], "a program started other than by `olo_armada_proto::fds::command`");
    }
}
