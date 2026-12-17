//! OS-level post-quantum cryptography (CNSA 2.0) audit, automated reversible
//! system upgrades, and guided key/tunnel migration helpers for Olo Doctor.
//!
//! Olo's own transports, vaults, backups, Secret Service, and keyring prompts
//! automatically migrate to post-quantum cryptography on upgrade (see
//! [`olo_pqc`]). This module inspects the surrounding Linux / Fedora OS layer
//! (system crypto policies, OpenSSH client & server, `systemd-resolved`
//! DNS-over-TLS, Chrome/Chromium managed PQ policy, local SSH keys,
//! WireGuard pre-shared keys, and LUKS encryption cipher strength) and reports
//! findings in Olo Doctor's standard [`Report`] as well as structured data for
//! the interactive Post-Quantum Transition Wizard ([`crate::pqc_wizard`]) and
//! `olo-doctor --pqc-audit`.

pub(crate) mod ssh;

use std::{
    os::unix::fs::PermissionsExt as _,
    path::{Path, PathBuf},
};

use base64::Engine as _;
use serde::{Deserialize, Serialize};
use zeroize::Zeroizing;

use crate::{
    checks::{Finding, Fine, Fix, Report, Roots, Severity},
    fix::{Step, UnitAction},
};

/// Drop-in configs installed by Olo Doctor's OS-level PQC upgrades.
pub const SSH_CLIENT_PQC_PATH: &str = "/etc/ssh/ssh_config.d/05-olo-pqc.conf";
pub const SSH_SERVER_PQC_PATH: &str = "/etc/ssh/sshd_config.d/05-olo-pqc.conf";
pub const RESOLVED_DNS_TLS_PATH: &str = "/etc/systemd/resolved.conf.d/60-olo-pqc-dns.conf";
pub const CHROME_PQC_POLICY_PATH: &str = "/etc/opt/chrome/policies/managed/50-olo-pqc.json";
pub const CHROMIUM_PQC_POLICY_PATH: &str = "/etc/chromium/policies/managed/50-olo-pqc.json";

/// OpenSSH client drop-in (used only when the OS's own crypto policy does not
/// already put ML-KEM first): prefers FIPS 203 ML-KEM hybrid key exchange and
/// 256-bit AEAD ciphers first, while preserving classical KEX, 128-bit cipher,
/// and 2048-bit RSA compatibility so older servers and keys are never blocked.
pub const SSH_CLIENT_PQC_CONF: &str = "\
# Managed by Olo Doctor: Post-Quantum OpenSSH client preferences (non-blocking).
# Prefers FIPS 203 ML-KEM hybrid key exchange and 256-bit AEAD ciphers first,
# while keeping classical KEX, 128-bit cipher, and 2048-bit RSA compatibility.
KexAlgorithms mlkem768x25519-sha256,mlkem1024nistp384-sha384,mlkem768nistp256-sha256,sntrup761x25519-sha512,sntrup761x25519-sha512@openssh.com,curve25519-sha256,curve25519-sha256@libssh.org,ecdh-sha2-nistp256,ecdh-sha2-nistp384,ecdh-sha2-nistp521,diffie-hellman-group-exchange-sha256,diffie-hellman-group16-sha512,diffie-hellman-group14-sha256
Ciphers chacha20-poly1305@openssh.com,aes256-gcm@openssh.com,aes256-ctr,aes128-gcm@openssh.com,aes128-ctr
MACs hmac-sha2-512-etm@openssh.com,hmac-sha2-256-etm@openssh.com,hmac-sha2-512,hmac-sha2-256
";

/// OpenSSH server drop-in (validated with `sshd -t` before restarting `sshd`;
/// non-blocking so older clients and 2048-bit RSA keys continue to work).
pub const SSH_SERVER_PQC_CONF: &str = "\
# Managed by Olo Doctor: Post-Quantum OpenSSH server preferences (non-blocking).
KexAlgorithms mlkem768x25519-sha256,mlkem1024nistp384-sha384,mlkem768nistp256-sha256,sntrup761x25519-sha512,sntrup761x25519-sha512@openssh.com,curve25519-sha256,curve25519-sha256@libssh.org,ecdh-sha2-nistp256,ecdh-sha2-nistp384,ecdh-sha2-nistp521,diffie-hellman-group-exchange-sha256,diffie-hellman-group16-sha512,diffie-hellman-group14-sha256
Ciphers chacha20-poly1305@openssh.com,aes256-gcm@openssh.com,aes256-ctr,aes128-gcm@openssh.com,aes128-ctr
MACs hmac-sha2-512-etm@openssh.com,hmac-sha2-256-etm@openssh.com,hmac-sha2-512,hmac-sha2-256
";

/// Opportunistic DNS-over-TLS for `systemd-resolved`: encrypts DNS queries
/// whenever the upstream resolver supports TLS, without breaking local LAN
/// resolvers or captive portals.
pub const RESOLVED_DNS_TLS_CONF: &str = "\
# Managed by Olo Doctor: encrypt DNS queries over TLS whenever supported.
[Resolve]
DNSOverTLS=opportunistic
";

/// Managed Chrome/Chromium policy enforcing Post-Quantum ML-KEM TLS key agreement.
pub const CHROME_PQC_POLICY_JSON: &str = "{\n  \"PostQuantumKeyAgreementEnabled\": true\n}\n";

/// A weak or legacy SSH key discovered in `~/.ssh`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WeakSshKey {
    pub path: String,
    pub algorithm: String,
    pub reason: String,
}

/// A WireGuard configuration lacking a 256-bit `PresharedKey` (standard
/// Curve25519 WireGuard without a PSK is vulnerable to Shor's algorithm).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WeakWireGuard {
    pub name: String,
    pub path: String,
    pub peers_missing_psk: usize,
}

/// A LUKS / dm-crypt volume using a 128-bit cipher or legacy LUKS1 header.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WeakLuks {
    pub name: String,
    pub detail: String,
}

/// One OS-level automated upgrade offered by Olo Doctor and the Transition Wizard.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct OsUpgrade {
    pub id: String,
    pub severity: Severity,
    pub title: String,
    pub summary: String,
    pub detail: String,
    pub fix: Fix,
}

/// One already-protected layer shown in the verification summary.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProtectedLayer {
    pub name: String,
    pub detail: String,
}

/// An SSH setting Doctor cannot change automatically.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SshReview {
    pub id: String,
    pub name: String,
    pub detail: String,
}

/// Complete structured PQC audit of Olo + the host OS (used by Doctor checks,
/// the interactive Transition Wizard, and `olo-doctor --pqc-audit`).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct PqcAudit {
    /// Olo's own built-in layers (automatically active on upgrade).
    pub olo_protected: Vec<ProtectedLayer>,
    /// OS-level layers that are already hardened.
    pub os_protected: Vec<ProtectedLayer>,
    /// OS-level automated upgrades Doctor can apply with one click (and Undo).
    pub os_upgrades: Vec<OsUpgrade>,
    /// Settings that need review before Doctor can make a recommendation.
    #[serde(default)]
    pub ssh_manual: Vec<SshReview>,
    /// Local SSH keys needing user-guided rotation (DSA or RSA < 3072 bits).
    pub weak_ssh_keys: Vec<WeakSshKey>,
    /// User `~/.ssh/config` classical-only `KexAlgorithms` override, if any.
    pub user_ssh_kex_override: Option<String>,
    /// WireGuard tunnels missing a 256-bit `PresharedKey`.
    pub weak_wireguard: Vec<WeakWireGuard>,
    /// LUKS / dm-crypt volumes using < 256-bit effective cipher strength.
    pub weak_luks: Vec<WeakLuks>,
    /// External hardware/protocol standards that cannot be changed unilaterally.
    pub external_standards: Vec<ProtectedLayer>,
}

impl PqcAudit {
    pub fn has_manual_items(&self) -> bool {
        !self.ssh_manual.is_empty() || !self.weak_ssh_keys.is_empty() || self.user_ssh_kex_override.is_some() || !self.weak_wireguard.is_empty() || !self.weak_luks.is_empty()
    }
}

/// Built-in Olo post-quantum layers (always active automatically after upgrade).
pub fn olo_builtin_layers() -> Vec<ProtectedLayer> {
    vec![
        ProtectedLayer {
            name: "HTTPS, Mail, Calendar & Updates (TLS 1.3)".into(),
            detail: "Hybrid X25519MLKEM768 key exchange preferred first with 256-bit AES-256-GCM / ChaCha20-Poly1305 (aws-lc-rs; ring removed).".into(),
        },
        ProtectedLayer {
            name: "Olo Rex QUIC Host Link".into(),
            detail: "Strict CNSA 2.0: ML-KEM-1024 key exchange, NIST FIPS 204 ML-DSA-87 certificates, AES-256-GCM-SHA384, and SHA-384 pinning.".into(),
        },
        ProtectedLayer {
            name: "Olo Rex SSH Transport".into(),
            detail: "Hybrid mlkem768x25519-sha256 and 256-bit AEAD ciphers preferred first, with non-blocking fallback and warning notifications for older hosts or keys.".into(),
        },
        ProtectedLayer {
            name: "Secret Service & Keyring Prompts".into(),
            detail: "Pure-Rust FIPS 203 ML-KEM-1024 + HKDF-SHA-384 + 256-bit XChaCha20-Poly1305 on D-Bus (seamless fallback for external apps).".into(),
        },
        ProtectedLayer {
            name: "Vaults, Backups & Releases".into(),
            detail: "256-bit XChaCha20-Poly1305 + Argon2id across Passwords, Secrets, Token Pool, Preferences, and DiskBackup; SHA-512 release checksums.".into(),
        },
    ]
}

/// Third-party / hardware-fixed standards documented transparently in the audit.
pub fn external_standard_notes() -> Vec<ProtectedLayer> {
    vec![
        ProtectedLayer { name: "Apple AirPlay & AirPods BLE".into(), detail: "Fixed by Apple hardware protocols (HomeKit HAP X25519/Ed25519 and AES-128 RPA).".into() },
        ProtectedLayer {
            name: "FIDO2 / WebAuthn Passkeys".into(),
            detail: "Fixed by CTAP2 hardware keys and WebAuthn ES256 relying parties (local Olo FIDO seal uses 256-bit XChaCha20-Poly1305).".into(),
        },
        ProtectedLayer { name: "Chrome Extensions (CRX3) & Telegram".into(), detail: "Fixed by Chromium's CRX3 P-256 manifest format and Telegram's MTProto 2.0 servers.".into() },
        ProtectedLayer { name: "External libsecret Apps (Chrome, Slack)".into(), detail: "Olo Secrets accepts legacy DH sessions only when third-party clients cannot negotiate ML-KEM-1024.".into() },
    ]
}

/// Full PQC audit of Olo and the system under `roots`.
pub fn audit(roots: &Roots) -> PqcAudit {
    let mut a = PqcAudit { olo_protected: olo_builtin_layers(), external_standards: external_standard_notes(), ..PqcAudit::default() };
    let home = home_dir(roots);
    check_crypto_policy(roots, &mut a);
    ssh::check(roots, &mut a);
    check_user_ssh(&home, &mut a);
    check_dns_tls(roots, &mut a);
    check_browser_policy(roots, &mut a);
    check_ssh_keys(&home, &mut a);
    check_wireguard(roots, &mut a);
    check_luks(roots, &mut a);
    a
}

/// Demo audit used when `OLO_DOCTOR_DEMO=pqc` so the Transition Wizard and
/// Doctor cards can be visually verified headlessly without modifying the host.
pub fn demo_audit() -> PqcAudit {
    PqcAudit {
        olo_protected: olo_builtin_layers(),
        os_protected: vec![
            ProtectedLayer {
                name: "System crypto policy is DEFAULT (post-quantum preferred)".into(),
                detail: "Prefers ML-KEM, ML-DSA, and 256-bit AEAD suites first with SHA-1 signatures disabled while staying compatible with 2048-bit public web certificates.".into(),
            },
        ],
        os_upgrades: vec![
            OsUpgrade {
                id: "pqc:openssh-client-unsupported".into(),
                severity: Severity::Problem,
                title: "OpenSSH client".into(),
                summary: ssh::REPAIR.into(),
                detail: ssh::REPAIR.into(),
                fix: Fix { label: "Update".into(), root: true, steps: Vec::new() },
            },
            OsUpgrade {
                id: "pqc:dns-tls".into(),
                severity: Severity::Suggestion,
                title: "System DNS queries are sent unencrypted".into(),
                summary: "Enable opportunistic DNS-over-TLS in systemd-resolved (optional).".into(),
                detail: "systemd-resolved is running without DNS-over-TLS, leaving DNS lookups visible in plaintext on the network. Opportunistic DNS-over-TLS encrypts lookups whenever your DNS resolver supports TLS and falls back on local networks or captive portals.".into(),
                fix: Fix {
                    label: "Enable DNS-over-TLS".into(),
                    root: true,
                    steps: vec![
                        Step::WriteFile { path: PathBuf::from(RESOLVED_DNS_TLS_PATH), content: RESOLVED_DNS_TLS_CONF.into(), mode: 0o644 },
                        Step::Unit { name: "systemd-resolved.service".into(), action: UnitAction::Restart },
                    ],
                },
            },
        ],
        weak_ssh_keys: vec![WeakSshKey {
            path: "~/.ssh/id_rsa.pub".into(),
            algorithm: "RSA 2048-bit".into(),
            reason: "RSA-2048 still works (Olo warns rather than blocking), but falls below post-quantum transition guidance. Generate an Ed25519 replacement when ready.".into(),
        }],
        ssh_manual: vec![SshReview { id: "pqc:openssh-server-review".into(), name: "OpenSSH server".into(), detail: ssh::ADMIN.into() }],
        user_ssh_kex_override: None,
        weak_wireguard: vec![WeakWireGuard {
            name: "wg0".into(),
            path: "/etc/wireguard/wg0.conf".into(),
            peers_missing_psk: 1,
        }],
        weak_luks: Vec::new(),
        external_standards: external_standard_notes(),
    }
}

/// Run all OS-level PQC checks and populate Doctor's [`Report`].
pub fn check(roots: &Roots, report: &mut Report) {
    let a = audit(roots);
    let has_os_surface = !a.os_protected.is_empty() || !a.os_upgrades.is_empty() || a.has_manual_items() || roots.fs.join("etc/crypto-policies/config").exists() || roots.fs.join("etc/ssh").is_dir();
    if has_os_surface {
        report.fine.push(Fine {
            title: "Olo uses post-quantum encryption".into(),
            detail: "TLS 1.3 X25519MLKEM768 + 256-bit AEAD, Rex QUIC ML-KEM-1024 + ML-DSA-87, SSH mlkem768x25519-sha256, Secret Service & prompts ML-KEM-1024 + XChaCha20-Poly1305, and 256-bit vaults and backups.".into(),
        });
    }
    for layer in &a.os_protected {
        report.fine.push(Fine { title: layer.name.clone(), detail: layer.detail.clone() });
    }
    for item in a.ssh_manual {
        report.findings.push(Finding { id: item.id, severity: Severity::Advice, title: item.name, detail: item.detail, fix: None });
    }
    for u in a.os_upgrades {
        report.findings.push(Finding { id: u.id, severity: u.severity, title: u.title, detail: u.detail, fix: Some(u.fix) });
    }
    if !a.weak_ssh_keys.is_empty() {
        let names: Vec<String> = a.weak_ssh_keys.iter().map(|k| format!("{} ({})", k.path, k.algorithm)).collect();
        report.findings.push(Finding {
            id: "pqc:ssh-keys".into(),
            severity: Severity::Problem,
            title: if a.weak_ssh_keys.len() == 1 {
                "An SSH key uses a weak legacy algorithm".into()
            } else {
                format!("{} SSH keys use weak legacy algorithms", a.weak_ssh_keys.len())
            },
            detail: format!(
                "Found {}. Rotating an SSH key requires adding the new public key to GitHub and your servers before retiring the old one. Open the Post-Quantum Transition Wizard to generate a replacement Ed25519 key.",
                names.join(", ")
            ),
            fix: Some(Fix { label: "Open Transition Wizard…".into(), root: false, steps: vec![Step::OpenPqcWizard] }),
        });
    }
    if let Some(line) = &a.user_ssh_kex_override {
        report.findings.push(Finding {
            id: "pqc:ssh-user-kex".into(),
            severity: Severity::Problem,
            title: "Your ~/.ssh/config overrides SSH key exchange without post-quantum algorithms".into(),
            detail: format!("~/.ssh/config sets `{line}`, which blocks OpenSSH from negotiating mlkem768x25519-sha256. Remove that line or place mlkem768x25519-sha256 first."),
            fix: Some(Fix { label: "Open Transition Wizard…".into(), root: false, steps: vec![Step::OpenPqcWizard] }),
        });
    }
    if !a.weak_wireguard.is_empty() {
        let names: Vec<String> = a.weak_wireguard.iter().map(|w| w.name.clone()).collect();
        report.findings.push(Finding {
            id: "pqc:wireguard-psk".into(),
            severity: Severity::Problem,
            title: "WireGuard tunnel has no quantum-resistant pre-shared key".into(),
            detail: format!(
                "WireGuard ({}) relies on Curve25519 alone without a 256-bit PresharedKey, leaving recorded traffic vulnerable to quantum decryption. Adding a matching PresharedKey on both ends makes the tunnel post-quantum safe.",
                names.join(", ")
            ),
            fix: Some(Fix { label: "Open Transition Wizard…".into(), root: false, steps: vec![Step::OpenPqcWizard] }),
        });
    }
    if !a.weak_luks.is_empty() {
        let names: Vec<String> = a.weak_luks.iter().map(|l| format!("{} ({})", l.name, l.detail)).collect();
        report.findings.push(Finding {
            id: "pqc:luks".into(),
            severity: Severity::Problem,
            title: "Disk encryption uses a 128-bit cipher".into(),
            detail: format!(
                "Encrypted volume {} uses 128-bit effective symmetric strength (64-bit post-quantum Grover security). Back up with Olo DiskBackup first, then follow the Transition Wizard's offline AES-256-XTS re-encryption guide.",
                names.join(", ")
            ),
            fix: Some(Fix { label: "Open Transition Wizard…".into(), root: false, steps: vec![Step::OpenPqcWizard] }),
        });
    }
}

fn home_dir(roots: &Roots) -> PathBuf {
    // `roots.bin` is `<home>/.local/bin` (both in real scans and in `Roots` tests).
    roots.bin.parent().and_then(Path::parent).map(Path::to_path_buf).unwrap_or_else(|| PathBuf::from(std::env::var_os("HOME").unwrap_or_default()))
}

fn check_crypto_policy(roots: &Roots, out: &mut PqcAudit) {
    let config_path = roots.fs.join("etc/crypto-policies/config");
    let Ok(raw) = std::fs::read_to_string(&config_path) else { return };
    let policy = raw.lines().map(str::trim).find(|l| !l.is_empty() && !l.starts_with('#')).unwrap_or("");
    if policy.is_empty() {
        return;
    }
    let upper = policy.to_ascii_uppercase();
    let has_no_pq = upper.split(':').any(|part| part == "NO-PQ");
    let base = upper.split(':').next().unwrap_or("");
    if has_no_pq || base == "LEGACY" {
        out.os_upgrades.push(OsUpgrade {
            id: "pqc:crypto-policy".into(),
            severity: Severity::Critical,
            title: format!("System crypto policy ({policy}) disables post-quantum or strong encryption"),
            summary: format!("Switch system crypto policy from {policy} to DEFAULT."),
            detail: format!(
                "The system crypto policy in /etc/crypto-policies/config is set to {policy}. This weakens or disables ML-KEM post-quantum key exchange and modern cipher preferences across OpenSSL, GnuTLS, NSS, and OpenSSH. Switching to DEFAULT restores post-quantum ML-KEM / ML-DSA and 256-bit AEAD priority system-wide without breaking 2048-bit web certificates, and can be undone from Olo Doctor."
            ),
            fix: Fix { label: "Set Policy to DEFAULT".into(), root: true, steps: vec![Step::SetCryptoPolicy { policy: "DEFAULT".into() }] },
        });
    } else if base == "FUTURE" {
        // Fix forward: earlier builds recommended FUTURE, which enforces
        // OpenSSL @SECLEVEL=3 (3072-bit RSA minimum) and breaks crates.io,
        // PyPI, 1Password, Slack, AWS, curl, cargo, pip, and git.
        out.os_upgrades.push(OsUpgrade {
            id: "pqc:crypto-policy-future".into(),
            severity: Severity::Problem,
            title: "System crypto policy (FUTURE) blocks 2048-bit web certificates".into(),
            summary: "Switch Fedora crypto policy from FUTURE back to DEFAULT (keeps ML-KEM & ML-DSA first without breaking developer tools).".into(),
            detail: "This computer uses Fedora's FUTURE crypto policy, which enforces OpenSSL @SECLEVEL=3 (3072-bit RSA minimum) and breaks everyday sites and tools that still serve 2048-bit TLS certificates (crates.io, PyPI, 1Password, Slack, AWS, cargo, pip, curl, git).\n\nFedora's DEFAULT policy already puts X25519MLKEM768, mlkem768x25519-sha256, ML-DSA, and 256-bit AEAD suites first with SHA-1 signatures disabled, without breaking web compatibility. Click Ignore if you intentionally want FUTURE.".into(),
            fix: Fix { label: "Switch to DEFAULT".into(), root: true, steps: vec![Step::SetCryptoPolicy { policy: "DEFAULT".into() }] },
        });
    } else if base == "DEFAULT" {
        out.os_protected.push(ProtectedLayer {
            name: format!("System crypto policy is {policy} (post-quantum preferred)"),
            detail: "Prefers ML-KEM, ML-DSA, and 256-bit AEAD suites first with SHA-1 signatures disabled while staying compatible with 2048-bit public web certificates.".into(),
        });
    } else if matches!(base, "FIPS" | "BSI") {
        out.os_protected.push(ProtectedLayer {
            name: format!("System crypto policy is {policy}"),
            detail: "Enforces strong ciphers and post-quantum ML-KEM / ML-DSA across OpenSSL, GnuTLS, NSS, and OpenSSH.".into(),
        });
    }
}

/// Whether the OS's own OpenSSH crypto-policy backend (either currently active
/// or in Fedora's `DEFAULT` policy that fix-forward restores) already puts
/// post-quantum `mlkem` key exchange first without blocking 2048-bit RSA keys.
fn system_openssh_prefers_pq(roots: &Roots, server: bool) -> bool {
    let candidates = if server {
        ["etc/crypto-policies/back-ends/opensshserver.config", "usr/share/crypto-policies/DEFAULT/opensshserver.config", "usr/share/crypto-policies/DEFAULT/openssh.txt"]
    } else {
        ["etc/crypto-policies/back-ends/openssh.config", "usr/share/crypto-policies/DEFAULT/openssh.txt", "usr/share/crypto-policies/DEFAULT/openssh.config"]
    };
    let config_policy = std::fs::read_to_string(roots.fs.join("etc/crypto-policies/config"))
        .ok()
        .and_then(|raw| raw.lines().map(str::trim).find(|l| !l.is_empty() && !l.starts_with('#')).map(|s| s.to_ascii_uppercase()))
        .unwrap_or_default();
    // Only trust DEFAULT's packaged template when active policy is DEFAULT or
    // FUTURE (about to switch back to DEFAULT); otherwise check only the active backend.
    let active_only = !(config_policy == "DEFAULT" || config_policy == "FUTURE");
    let slice = if active_only { &candidates[..1] } else { &candidates[..] };
    for rel in slice {
        let Ok(text) = std::fs::read_to_string(roots.fs.join(rel)) else { continue };
        let has_mlkem_first = text.lines().any(|line| {
            let t = line.trim();
            !t.starts_with('#') && t.to_ascii_lowercase().strip_prefix("kexalgorithms").map(|r| r.trim_start_matches(|c: char| c.is_whitespace() || c == '=').starts_with("mlkem")).unwrap_or(false)
        });
        if has_mlkem_first {
            return true;
        }
    }
    false
}

fn check_user_ssh(home: &Path, out: &mut PqcAudit) {
    // Check user ~/.ssh/config for a classical-only KexAlgorithms override.
    if let Ok(cfg) = std::fs::read_to_string(home.join(".ssh/config")) {
        for line in cfg.lines() {
            let trimmed = line.trim();
            if trimmed.starts_with('#') || trimmed.is_empty() {
                continue;
            }
            let lower = trimmed.to_ascii_lowercase();
            if let Some(rest) = lower.strip_prefix("kexalgorithms").filter(|r| r.starts_with(char::is_whitespace) || r.starts_with('=')) {
                let val = rest.trim_start_matches(|c: char| c.is_whitespace() || c == '=');
                // `+...` appends without removing defaults; `-...` removes.
                if !val.starts_with('+') && !val.starts_with('^') && !val.contains("mlkem") && !val.contains("sntrup") {
                    out.user_ssh_kex_override = Some(trimmed.to_owned());
                    break;
                }
            }
        }
    }
}

fn check_dns_tls(roots: &Roots, out: &mut PqcAudit) {
    let active = (roots.units)("systemd-resolved.service").ok().is_some_and(|u| u.active);
    if !active {
        return;
    }
    let mut enabled = false;
    let check_file = |p: &Path| -> Option<bool> {
        let text = std::fs::read_to_string(p).ok()?;
        let mut last = None;
        for line in text.lines().map(str::trim) {
            if line.starts_with('#') || line.starts_with(';') {
                continue;
            }
            if let Some((k, v)) = line.split_once('=')
                && k.trim().eq_ignore_ascii_case("DNSOverTLS")
            {
                let v = v.trim();
                last = Some(v.eq_ignore_ascii_case("yes") || v.eq_ignore_ascii_case("opportunistic"));
            }
        }
        last
    };
    if let Some(v) = check_file(&roots.fs.join("etc/systemd/resolved.conf")) {
        enabled = v;
    }
    let dir = roots.fs.join("etc/systemd/resolved.conf.d");
    let mut confs: Vec<PathBuf> = std::fs::read_dir(&dir).into_iter().flatten().flatten().map(|e| e.path()).filter(|p| p.extension().is_some_and(|e| e == "conf")).collect();
    confs.sort();
    for c in confs {
        if let Some(v) = check_file(&c) {
            enabled = v;
        }
    }
    if enabled {
        out.os_protected.push(ProtectedLayer { name: "System DNS-over-TLS is enabled".into(), detail: "systemd-resolved encrypts DNS queries over TLS when supported by your resolver.".into() });
    } else {
        out.os_upgrades.push(OsUpgrade {
            id: "pqc:dns-tls".into(),
            severity: Severity::Suggestion,
            title: "System DNS queries are sent unencrypted".into(),
            summary: "Enable opportunistic DNS-over-TLS in systemd-resolved (optional).".into(),
            detail: "systemd-resolved currently sends DNS lookups in plaintext UDP/53. Opportunistic DNS-over-TLS upgrades queries to TLS whenever your resolver supports it and falls back on captive portals and LAN DNS (note: a few routers that silently drop port 853 can add a brief initial delay before fallback).".into(),
            fix: Fix {
                label: "Enable DNS-over-TLS".into(),
                root: true,
                steps: vec![
                    Step::WriteFile { path: PathBuf::from(RESOLVED_DNS_TLS_PATH), content: RESOLVED_DNS_TLS_CONF.into(), mode: 0o644 },
                    Step::Unit { name: "systemd-resolved.service".into(), action: UnitAction::Restart },
                ],
            },
        });
    }
}

fn check_browser_policy(roots: &Roots, out: &mut PqcAudit) {
    let chrome = roots.fs.join("opt/google/chrome/chrome").exists() || roots.fs.join("usr/bin/google-chrome-stable").exists();
    let chromium = roots.fs.join("usr/bin/chromium-browser").exists() || roots.fs.join("usr/bin/chromium").exists();
    if !chrome && !chromium {
        return;
    }
    let policy_dirs: Vec<(&str, PathBuf)> =
        [chrome.then(|| (CHROME_PQC_POLICY_PATH, roots.fs.join("etc/opt/chrome/policies/managed"))), chromium.then(|| (CHROMIUM_PQC_POLICY_PATH, roots.fs.join("etc/chromium/policies/managed")))]
            .into_iter()
            .flatten()
            .collect();

    let mut explicitly_disabled = false;
    let mut enforced = true;
    for (target_path, dir) in &policy_dirs {
        let mut dir_enforced = false;
        for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
            if entry.path().extension().is_none_or(|e| e != "json") {
                continue;
            }
            if let Ok(text) = std::fs::read_to_string(entry.path())
                && let Ok(val) = serde_json::from_str::<serde_json::Value>(&text)
                && let Some(b) = val.get("PostQuantumKeyAgreementEnabled").and_then(|v| v.as_bool())
            {
                if !b {
                    explicitly_disabled = true;
                } else {
                    dir_enforced = true;
                }
            }
        }
        let target_exists = roots.fs.join(target_path.trim_start_matches('/')).exists();
        if !dir_enforced && !target_exists {
            enforced = false;
        }
    }

    if explicitly_disabled {
        let steps: Vec<Step> = policy_dirs.iter().map(|(p, _)| Step::WriteFile { path: PathBuf::from(p), content: CHROME_PQC_POLICY_JSON.into(), mode: 0o644 }).collect();
        out.os_upgrades.push(OsUpgrade {
            id: "pqc:browser".into(),
            severity: Severity::Critical,
            title: "Browser policy disables post-quantum TLS key exchange".into(),
            summary: "Re-enable PostQuantumKeyAgreementEnabled in Chrome/Chromium managed policies.".into(),
            detail: "A browser policy explicitly sets PostQuantumKeyAgreementEnabled to false, downgrading HTTPS connections in Chrome/Chromium to classical X25519. Writing Olo's managed policy restores ML-KEM hybrid TLS key exchange.".into(),
            fix: Fix { label: "Enable Browser PQC".into(), root: true, steps },
        });
    } else if enforced {
        out.os_protected
            .push(ProtectedLayer { name: "Browser enforces post-quantum TLS key exchange".into(), detail: "Managed policy keeps PostQuantumKeyAgreementEnabled on for Chrome/Chromium.".into() });
    } else {
        let steps: Vec<Step> = policy_dirs.iter().map(|(p, _)| Step::WriteFile { path: PathBuf::from(p), content: CHROME_PQC_POLICY_JSON.into(), mode: 0o644 }).collect();
        out.os_upgrades.push(OsUpgrade {
            id: "pqc:browser".into(),
            severity: Severity::Suggestion,
            title: "Chrome/Chromium post-quantum TLS policy isn't locked on".into(),
            summary: "Lock PostQuantumKeyAgreementEnabled on via managed browser policy (optional).".into(),
            detail: "Chrome/Chromium already negotiates ML-KEM hybrid TLS by default; installing Olo's managed policy locks PostQuantumKeyAgreementEnabled on so it cannot silently turn off if an experiment flag resets."
                .into(),
            fix: Fix { label: "Lock On Browser PQC".into(), root: true, steps },
        });
    }
}

fn check_ssh_keys(home: &Path, out: &mut PqcAudit) {
    let dir = home.join(".ssh");
    let Ok(entries) = std::fs::read_dir(&dir) else { return };
    let mut keys: Vec<PathBuf> = entries.flatten().map(|e| e.path()).filter(|p| p.extension().is_some_and(|e| e == "pub")).collect();
    keys.sort();
    for path in keys {
        let Ok(text) = std::fs::read_to_string(&path) else { continue };
        let Ok(pub_key) = ssh_key::PublicKey::from_openssh(text.trim()) else { continue };
        let display = format!("~/.ssh/{}", path.file_name().unwrap_or_default().to_string_lossy());
        match pub_key.key_data() {
            ssh_key::public::KeyData::Dsa(_) => {
                out.weak_ssh_keys.push(WeakSshKey {
                    path: display,
                    algorithm: "DSA (1024-bit)".into(),
                    reason: "DSA is cryptographically broken and disabled in modern OpenSSH. Generate a replacement Ed25519 key.".into(),
                });
            }
            ssh_key::public::KeyData::Rsa(rsa) => {
                let bits = olo_pqc::rsa_modulus_bits(rsa.n().as_bytes());
                if let Some(alg) = olo_pqc::weak_rsa_label(bits) {
                    out.weak_ssh_keys.push(WeakSshKey {
                        path: display,
                        algorithm: alg,
                        reason: "RSA keys smaller than 3072 bits still work (Olo warns rather than blocking), but fall short of transition guidance. Replace with Ed25519 when ready.".into(),
                    });
                }
            }
            _ => {}
        }
    }
}

fn check_wireguard(roots: &Roots, out: &mut PqcAudit) {
    // 1. /etc/wireguard/*.conf (readable when run as root or user-readable)
    let wg_dir = roots.fs.join("etc/wireguard");
    if let Ok(entries) = std::fs::read_dir(&wg_dir) {
        let mut files: Vec<PathBuf> = entries.flatten().map(|e| e.path()).filter(|p| p.extension().is_some_and(|e| e == "conf")).collect();
        files.sort();
        for f in files {
            if let Ok(text) = std::fs::read_to_string(&f) {
                let missing = count_wg_peers_missing_psk(&text, false);
                if missing > 0 {
                    let name = f.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(|| "wireguard".into());
                    out.weak_wireguard.push(WeakWireGuard { name, path: f.display().to_string(), peers_missing_psk: missing });
                }
            }
        }
    }
    // 2. NetworkManager WireGuard profiles
    let nm_dir = roots.fs.join("etc/NetworkManager/system-connections");
    if let Ok(entries) = std::fs::read_dir(&nm_dir) {
        let mut files: Vec<PathBuf> = entries.flatten().map(|e| e.path()).filter(|p| p.extension().is_some_and(|e| e == "nmconnection")).collect();
        files.sort();
        for f in files {
            if let Ok(text) = std::fs::read_to_string(&f)
                && text.contains("type=wireguard")
            {
                let missing = count_wg_peers_missing_psk(&text, true);
                if missing > 0 {
                    let name = f.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(|| "wireguard".into());
                    out.weak_wireguard.push(WeakWireGuard { name, path: f.display().to_string(), peers_missing_psk: missing });
                }
            }
        }
    }
}

/// Count `[Peer]` (wg-quick) or `[wireguard-peer.*]` (NetworkManager) sections
/// that do not define a non-empty `PresharedKey` / `preshared-key`.
pub fn count_wg_peers_missing_psk(text: &str, nm_format: bool) -> usize {
    let mut in_peer = false;
    let mut has_psk = false;
    let mut missing = 0usize;
    for raw in text.lines() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') || line.starts_with(';') {
            continue;
        }
        if let Some(section) = line.strip_prefix('[').and_then(|s| s.strip_suffix(']')) {
            if in_peer && !has_psk {
                missing += 1;
            }
            let s = section.trim();
            in_peer = if nm_format { s.starts_with("wireguard-peer.") } else { s.eq_ignore_ascii_case("Peer") };
            has_psk = false;
        } else if in_peer && let Some((k, v)) = line.split_once('=') {
            let key = k.trim();
            let val = v.trim();
            if !val.is_empty() && (key.eq_ignore_ascii_case("PresharedKey") || key.eq_ignore_ascii_case("preshared-key")) {
                has_psk = true;
            }
        }
    }
    if in_peer && !has_psk {
        missing += 1;
    }
    missing
}

fn check_luks(roots: &Roots, out: &mut PqcAudit) {
    // Check /etc/crypttab entries against live cryptsetup metadata when present,
    // or a test-injected snapshot under `etc/olo-doctor-luks-status` in `Roots` tests.
    let status_snap = roots.fs.join("etc/olo-doctor-luks-status");
    if let Ok(text) = std::fs::read_to_string(&status_snap) {
        parse_luks_status_block(&text, out);
        return;
    }
    let crypttab = roots.fs.join("etc/crypttab");
    let Ok(tab) = std::fs::read_to_string(&crypttab) else { return };
    let names: Vec<String> = tab.lines().map(str::trim).filter(|l| !l.is_empty() && !l.starts_with('#')).filter_map(|l| l.split_whitespace().next().map(str::to_owned)).collect();
    if names.is_empty() || roots.fs != Path::new("/") {
        return;
    }
    for name in names {
        let Ok(output) = std::process::Command::new("cryptsetup").args(["status", &name]).output() else { continue };
        if !output.status.success() {
            continue;
        }
        let text = String::from_utf8_lossy(&output.stdout);
        parse_single_luks_status(&name, &text, out);
    }
}

fn parse_luks_status_block(text: &str, out: &mut PqcAudit) {
    let mut current: Option<(String, String)> = None;
    for line in text.lines() {
        if let Some(name) = line.strip_prefix("VOLUME ") {
            if let Some((n, body)) = current.take() {
                parse_single_luks_status(&n, &body, out);
            }
            current = Some((name.trim().to_owned(), String::new()));
        } else if let Some((_, body)) = current.as_mut() {
            body.push_str(line);
            body.push('\n');
        }
    }
    if let Some((n, body)) = current {
        parse_single_luks_status(&n, &body, out);
    }
}

fn parse_single_luks_status(name: &str, text: &str, out: &mut PqcAudit) {
    let mut luks_type = "";
    let mut cipher = "";
    let mut keysize: Option<usize> = None;
    for line in text.lines().map(str::trim) {
        if let Some(v) = line.strip_prefix("type:") {
            luks_type = v.trim();
        } else if let Some(v) = line.strip_prefix("cipher:") {
            cipher = v.trim();
        } else if let Some(v) = line.strip_prefix("keysize:") {
            keysize = v.split_whitespace().next().and_then(|n| n.parse().ok());
        }
    }
    let effective_bits = match keysize {
        // XTS splits the key in half between the two AES keys: 256-bit XTS = AES-128!
        Some(bits) if cipher.to_ascii_lowercase().contains("xts") => bits / 2,
        Some(bits) => bits,
        None => return,
    };
    if effective_bits < 256 || luks_type.eq_ignore_ascii_case("LUKS1") {
        out.weak_luks.push(WeakLuks { name: name.to_owned(), detail: format!("{luks_type}, {cipher}, {effective_bits}-bit effective cipher") });
    } else {
        out.os_protected
            .push(ProtectedLayer { name: format!("Disk volume {name} uses {effective_bits}-bit encryption"), detail: format!("{luks_type} with {cipher} ({}-bit key).", keysize.unwrap_or(0)) });
    }
}

/// Output of [`generate_ed25519_ssh_key`].
#[derive(Debug, Clone)]
pub struct GeneratedSshKey {
    pub private_path: PathBuf,
    pub public_path: PathBuf,
    pub public_openssh: String,
    pub fingerprint: String,
}

/// Generate a fresh Ed25519 SSH key pair inside `ssh_dir` without overwriting
/// any existing key file, written with `0600` private / `0644` public perms.
pub fn generate_ed25519_ssh_key(ssh_dir: &Path, filename: &str, comment: &str, passphrase: &str) -> Result<GeneratedSshKey, String> {
    let filename = filename.trim();
    if filename.is_empty()
        || filename.contains('/')
        || filename.contains('\\')
        || filename == "."
        || filename == ".."
        || filename.starts_with('.')
        || !filename.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.'))
    {
        return Err("Key filename must use letters, digits, '-', '_' or '.' with no path separators.".into());
    }
    std::fs::create_dir_all(ssh_dir).map_err(|e| format!("{}: {e}", ssh_dir.display()))?;
    let _ = std::fs::set_permissions(ssh_dir, std::fs::Permissions::from_mode(0o700));
    let private_path = ssh_dir.join(filename);
    let public_path = ssh_dir.join(format!("{filename}.pub"));
    if private_path.exists() || public_path.exists() {
        return Err(format!("{} already exists; choose a new filename so existing keys are untouched.", private_path.display()));
    }

    let mut seed = Zeroizing::new([0u8; 32]);
    getrandom::fill(seed.as_mut()).map_err(|e| format!("system randomness failed: {e}"))?;
    let kp = ssh_key::private::Ed25519Keypair::from_seed(&seed);
    let mut priv_key = ssh_key::PrivateKey::new(ssh_key::private::KeypairData::Ed25519(kp), comment.trim()).map_err(|e| format!("creating SSH key: {e}"))?;
    if !passphrase.is_empty() {
        priv_key = priv_key.encrypt_with_cipher(&mut SystemRandom, ssh_key::Cipher::Aes256Ctr, passphrase).map_err(|e| format!("encrypting SSH key with passphrase: {e}"))?;
    }
    let priv_pem = priv_key.to_openssh(ssh_key::LineEnding::LF).map_err(|e| format!("encoding private key: {e}"))?;
    let pub_openssh = priv_key.public_key().to_openssh().map_err(|e| format!("encoding public key: {e}"))?;
    let fingerprint = priv_key.fingerprint(ssh_key::HashAlg::Sha256).to_string();

    {
        use std::io::Write as _;
        use std::os::unix::fs::OpenOptionsExt as _;
        let mut f = std::fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(&private_path).map_err(|e| format!("{}: {e}", private_path.display()))?;
        f.write_all(priv_pem.as_bytes()).map_err(|e| format!("{}: {e}", private_path.display()))?;
    }
    std::fs::write(&public_path, format!("{pub_openssh}\n")).map_err(|e| format!("{}: {e}", public_path.display()))?;
    let _ = std::fs::set_permissions(&public_path, std::fs::Permissions::from_mode(0o644));

    Ok(GeneratedSshKey { private_path, public_path, public_openssh: pub_openssh, fingerprint })
}

struct SystemRandom;

impl ssh_key::rand_core::TryRng for SystemRandom {
    type Error = core::convert::Infallible;

    fn try_next_u32(&mut self) -> Result<u32, Self::Error> {
        let mut b = [0u8; 4];
        self.try_fill_bytes(&mut b)?;
        Ok(u32::from_le_bytes(b))
    }

    fn try_next_u64(&mut self) -> Result<u64, Self::Error> {
        let mut b = [0u8; 8];
        self.try_fill_bytes(&mut b)?;
        Ok(u64::from_le_bytes(b))
    }

    fn try_fill_bytes(&mut self, dst: &mut [u8]) -> Result<(), Self::Error> {
        getrandom::fill(dst).expect("system randomness unavailable");
        Ok(())
    }
}

impl ssh_key::rand_core::TryCryptoRng for SystemRandom {}

/// Generate a cryptographically random 256-bit WireGuard `PresharedKey` (44-char base64).
pub fn generate_wireguard_psk() -> Result<Zeroizing<String>, String> {
    let mut raw = Zeroizing::new([0u8; 32]);
    getrandom::fill(raw.as_mut()).map_err(|e| format!("system randomness failed: {e}"))?;
    Ok(Zeroizing::new(base64::engine::general_purpose::STANDARD.encode(raw.as_ref())))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fix::UnitState;

    pub(super) fn test_roots(dir: &Path, sshd: bool, resolved: bool) -> Roots {
        Roots {
            fs: dir.to_path_buf(),
            bin: dir.join("home/u/.local/bin"),
            uid: 1000,
            scope: None,
            session_pid: None,
            gpu_first: None,
            units: Box::new(move |name| {
                Ok(UnitState { active: (name == "sshd.service" && sshd) || (name == "systemd-resolved.service" && resolved), enabled: name == "sshd.service" && sshd, loaded: true, path: None })
            }),
            airpods: false,
            phone: false,
            iphone: false,
            phone_connected: false,
            bluetooth_class: None,
            bluetooth_stuck: Vec::new(),
            packages: Box::new(|_| None),
            updates: Box::new(|| None),
            package_services: Box::new(Vec::new),
            temp: Default::default(),
            pool_port: 17891,
            kernels_bbr: None,
        }
    }

    #[test]
    fn audit_detects_os_pqc_gaps_and_clears_when_hardened() {
        // (Its settings written as on Fedora, not group-writable, before
        // any test's stand-ins set it: Debian gives a person the umask
        // 002, and Doctor refuses group-writable SSH settings.)
        // SAFETY: umask only sets the process's file-creation mask.
        unsafe { libc::umask(0o022) };
        let scratch = crate::test_dir::new("doctor-pqc-test-");
        let dir = scratch.path().to_owned();
        std::fs::create_dir_all(dir.join("etc/crypto-policies/back-ends")).unwrap();
        std::fs::create_dir_all(dir.join("usr/share/crypto-policies/DEFAULT")).unwrap();
        std::fs::create_dir_all(dir.join("etc/ssh/ssh_config.d")).unwrap();
        std::fs::create_dir_all(dir.join("etc/ssh/sshd_config.d")).unwrap();
        std::fs::create_dir_all(dir.join("etc/systemd/resolved.conf.d")).unwrap();
        std::fs::create_dir_all(dir.join("etc/wireguard")).unwrap();
        std::fs::create_dir_all(dir.join("home/u/.ssh")).unwrap();

        std::fs::write(dir.join("etc/crypto-policies/config"), "DEFAULT:NO-PQ\n").unwrap();
        std::fs::write(dir.join("home/u/.ssh/config"), "Host *\n  KexAlgorithms curve25519-sha256\n").unwrap();
        std::fs::write(dir.join("etc/wireguard/wg0.conf"), "[Interface]\nPrivateKey = x\n[Peer]\nPublicKey = y\n").unwrap();
        std::fs::write(dir.join("etc/olo-doctor-luks-status"), "VOLUME luks-root\n  type: LUKS2\n  cipher: aes-xts-plain64\n  keysize: 256 bits\n").unwrap();

        ssh::tests::stand_ins(&dir);
        let roots = test_roots(&dir, true, true);
        let a = audit(&roots);
        let policy_fix = a.os_upgrades.iter().find(|u| u.id == "pqc:crypto-policy").expect("NO-PQ flagged");
        assert_eq!(policy_fix.severity, Severity::Critical);
        assert_eq!(policy_fix.fix.steps, vec![Step::SetCryptoPolicy { policy: "DEFAULT".into() }]);
        assert!(a.os_upgrades.iter().any(|u| u.id == "pqc:openssh-client"));
        assert!(a.os_upgrades.iter().any(|u| u.id == "pqc:openssh-server"));
        assert!(a.os_upgrades.iter().any(|u| u.id == "pqc:dns-tls" && u.severity == Severity::Suggestion));
        assert!(a.user_ssh_kex_override.is_some());
        assert_eq!(a.weak_wireguard.len(), 1);
        assert_eq!(a.weak_luks.len(), 1);

        // Fedora DEFAULT with ML-KEM in its crypto-policy backend is already clean
        // — never recommends FUTURE or a restrictive SSH drop-in.
        std::fs::write(dir.join("etc/crypto-policies/config"), "DEFAULT\n").unwrap();
        std::fs::write(dir.join("etc/crypto-policies/back-ends/openssh.config"), "KexAlgorithms mlkem768x25519-sha256,curve25519-sha256\nRequiredRSASize 2048\n").unwrap();
        std::fs::write(dir.join("etc/crypto-policies/back-ends/opensshserver.config"), "KexAlgorithms mlkem768x25519-sha256,curve25519-sha256\nRequiredRSASize 2048\n").unwrap();
        std::fs::write(dir.join("etc/systemd/resolved.conf.d/60-olo-pqc-dns.conf"), RESOLVED_DNS_TLS_CONF).unwrap();
        std::fs::write(dir.join("home/u/.ssh/config"), "Host *\n  KexAlgorithms +mlkem768x25519-sha256\n").unwrap();
        std::fs::write(dir.join("etc/wireguard/wg0.conf"), "[Interface]\nPrivateKey = x\n[Peer]\nPublicKey = y\nPresharedKey = abc=\n").unwrap();
        std::fs::write(dir.join("etc/olo-doctor-luks-status"), "VOLUME luks-root\n  type: LUKS2\n  cipher: aes-xts-plain64\n  keysize: 512 bits\n").unwrap();

        let clean = audit(&roots);
        assert!(clean.os_upgrades.is_empty(), "DEFAULT with ML-KEM should have zero upgrades: {:?}", clean.os_upgrades);
        assert!(!clean.has_manual_items());
        assert!(clean.os_protected.len() >= 4);

        // Fix-forward: if a user previously applied FUTURE and the old strict
        // 05-olo-pqc.conf (RequiredRSASize 3072), Doctor detects both Problems
        // and offers to switch back to DEFAULT + remove the blocking drop-ins.
        std::fs::write(dir.join("etc/crypto-policies/config"), "FUTURE\n").unwrap();
        std::fs::write(dir.join("etc/ssh/ssh_config.d/05-olo-pqc.conf"), ssh::legacy(false)).unwrap();
        std::fs::write(dir.join("etc/ssh/sshd_config.d/05-olo-pqc.conf"), ssh::legacy(true)).unwrap();
        let strict = audit(&roots);
        let fut = strict.os_upgrades.iter().find(|u| u.id == "pqc:crypto-policy-future").expect("FUTURE flagged for fix-forward");
        assert_eq!(fut.severity, Severity::Problem);
        assert_eq!(fut.fix.steps, vec![Step::SetCryptoPolicy { policy: "DEFAULT".into() }]);
        let ssh_c = strict.os_upgrades.iter().find(|u| u.id == "pqc:openssh-client-strict").expect("strict SSH client flagged");
        assert_eq!(ssh_c.severity, Severity::Problem);
        assert!(matches!(&ssh_c.fix.steps[..], [Step::OpenSsh { server: false, after: None, .. }]));
        let ssh_s = strict.os_upgrades.iter().find(|u| u.id == "pqc:openssh-server-strict").expect("strict SSH server flagged");
        assert_eq!(ssh_s.severity, Severity::Problem);
        assert!(matches!(&ssh_s.fix.steps[..], [Step::OpenSsh { server: true, after: None, .. }]));
    }

    #[test]
    fn ssh_key_and_wireguard_psk_generators_produce_valid_outputs() {
        let scratch = crate::test_dir::new("doctor-pqc-gen-");
        let dir = scratch.path().to_owned();
        let key = generate_ed25519_ssh_key(&dir, "id_ed25519_pqc", "dana@example.invalid", "").unwrap();
        assert!(key.public_openssh.starts_with("ssh-ed25519 "));
        assert!(key.fingerprint.starts_with("SHA256:"));
        // Refuses to overwrite an existing key file or accept traversal names.
        assert!(generate_ed25519_ssh_key(&dir, "id_ed25519_pqc", "dana@example.invalid", "").is_err());
        assert!(generate_ed25519_ssh_key(&dir, "../evil", "dana@example.invalid", "").is_err());

        let psk = generate_wireguard_psk().unwrap();
        assert_eq!(base64::engine::general_purpose::STANDARD.decode(psk.as_bytes()).unwrap().len(), 32);
    }
}
