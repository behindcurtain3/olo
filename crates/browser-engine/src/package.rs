//! Browser checks one immutable engine directory before starting Hub.
//! The selected directory stays open until its last worker exits.

use crate::{HUB_PROTOCOL, REVISION, VERSION};
use ed25519_dalek::{Signature, VerifyingKey};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    env,
    fs::{self, File, OpenOptions},
    io::{self, Read, Write},
    os::unix::fs::{MetadataExt, OpenOptionsExt, symlink},
    path::{Path, PathBuf},
};

pub const MANIFEST: &str = "Browser.json";
pub const SIGNATURE: &str = "Browser.sig";
pub const WORKER: &str = "bin/olo-browser-engine";
const BROWSER: &str = "bin/olo-browser";
const REQUIRED: &[&str] = &[
    BROWSER,
    WORKER,
    "lib/libolo-ladybird.so",
    "lib/libavcodec-ladybird.so.63",
    "lib/libavformat-ladybird.so.63",
    "lib/libavutil-ladybird.so.61",
    "lib/libswresample-ladybird.so.7",
    "share/Lagom/themes/Default.ini",
    "share/Lagom/themes/Dark.ini",
    "libexec/ladybird-hub",
    "libexec/ladybird-render",
    "libexec/ladybird-gpu",
    "libexec/ladybird-audio",
    "libexec/ladybird-camera",
    "libexec/ladybird-video",
    "libexec/ladybird-media",
    "libexec/ladybird-image",
    "libexec/ladybird-net",
    "libexec/ladybird-probe",
    "libexec/ladybird-webrtc",
    "share/Lagom/ladybird/ladybird.css",
    "share/Lagom/ladybird/WebCompat.json",
    "share/licenses/Ladybird",
    "share/licenses/ThirdParty.txt",
    "share/Browser/build.json",
    "share/Browser/Shield.txt",
    "share/olo/icons/svg/browser.svg",
    "share/olo/words/de.txt",
    "share/olo/words/en.txt",
    "share/olo/words/es.txt",
    "share/olo/words/fr.txt",
    "share/olo/words/hi.txt",
    "share/olo/words/it.txt",
    "share/olo/words/ja.txt",
    "share/olo/words/ko.txt",
    "share/olo/words/nl.txt",
    "share/olo/words/pt-BR.txt",
    "share/olo/words/ru.txt",
    "share/olo/words/zh-Hans.txt",
    "share/olo/words/zh-Hant.txt",
];
const MAX_MANIFEST: u64 = 4 * 1024 * 1024;
const PROFILE: u32 = 1;

#[derive(Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
struct Artifact {
    size: u64,
    sha256: String,
    executable: bool,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Manifest {
    format: u32,
    engine: String,
    revision: String,
    hub: String,
    abi: u32,
    profile: u32,
    architecture: String,
    files: BTreeMap<String, Artifact>,
}

fn invalid(reason: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, reason)
}

struct Scan<'a> {
    signed: Option<&'a Manifest>,
    buffer: Vec<u8>,
    done: u64,
    total: u64,
    update: &'a mut dyn FnMut(u64, u64) -> bool,
}

impl<'a> Scan<'a> {
    fn new(signed: Option<&'a Manifest>, total: u64, update: &'a mut dyn FnMut(u64, u64) -> bool) -> Self {
        Self { signed, buffer: vec![0; 128 * 1024], done: 0, total, update }
    }

    fn progress(&mut self, read: u64) -> io::Result<()> {
        self.done = self.done.saturating_add(read);
        if !(self.update)(self.done, self.total) {
            return Err(io::Error::new(io::ErrorKind::Interrupted, "Browser package check cancelled"));
        }
        Ok(())
    }
}

fn artifact(path: &Path, name: &str, scan: &mut Scan<'_>) -> io::Result<Artifact> {
    let mut file = OpenOptions::new().read(true).custom_flags((rustix::fs::OFlags::NOFOLLOW | rustix::fs::OFlags::NONBLOCK).bits() as i32).open(path)?;
    let info = file.metadata()?;
    if !info.is_file() || info.mode() & 0o6022 != 0 {
        return Err(invalid("Unexpected file or permissions in Browser package"));
    }
    if let Some(manifest) = scan.signed
        && manifest.files.get(name).is_none_or(|a| a.size != info.len())
    {
        return Err(invalid("Unexpected file or size in Browser package"));
    }
    // An incomplete update can still be growing as we read it.
    let mut left = info.len();
    let mut hash = Sha256::new();
    loop {
        let n = file.read(&mut scan.buffer)?;
        if n == 0 && left == 0 {
            break;
        }
        if n == 0 || n as u64 > left {
            return Err(invalid("Browser component changed size during verification"));
        }
        left -= n as u64;
        scan.progress(n as u64)?;
        hash.update(&scan.buffer[..n]);
    }
    Ok(Artifact { size: info.len(), sha256: hex::encode(hash.finalize()), executable: info.mode() & 0o111 != 0 })
}

fn check_directory(info: &fs::Metadata) -> io::Result<()> {
    if !info.is_dir() || info.mode() & 0o022 != 0 {
        return Err(invalid("A Browser package directory must only be writable by its owner"));
    }
    Ok(())
}

fn collect(root: &Path, dir: &Path, files: &mut BTreeMap<String, Artifact>, scan: &mut Scan<'_>) -> io::Result<()> {
    if dir.components().count() > 24 || files.len() > 16384 {
        return Err(invalid("Browser package has too many entries"));
    }
    let path = root.join(dir);
    check_directory(&path.symlink_metadata()?)?;
    for entry in fs::read_dir(path)? {
        let entry = entry?;
        let name = dir.join(entry.file_name());
        let relative = name.to_str().ok_or_else(|| invalid("Invalid Browser package path"))?;
        let ty = entry.file_type()?;
        if ty.is_dir() {
            collect(root, &name, files, scan)?;
        } else if !ty.is_file() {
            return Err(invalid("A Browser package must contain only directories and regular files"));
        } else if !matches!(relative, MANIFEST | SIGNATURE) {
            files.insert(relative.to_owned(), artifact(&entry.path(), relative, scan)?);
        }
    }
    Ok(())
}

fn inventory(root: &Path, scan: &mut Scan<'_>) -> io::Result<BTreeMap<String, Artifact>> {
    let mut files = BTreeMap::new();
    collect(root, Path::new(""), &mut files, scan)?;
    for &name in REQUIRED {
        let executable = name.starts_with("bin/") || name.starts_with("libexec/");
        if files.get(name).is_none_or(|a| a.size == 0 || (executable && !a.executable)) {
            return Err(io::Error::new(io::ErrorKind::InvalidData, format!("Missing or unusable Browser component {name}")));
        }
    }
    Ok(files)
}

/// Release tooling submits these exact bytes for detached Ed25519 signing.
pub fn prepare(root: &Path) -> io::Result<Vec<u8>> {
    let files = inventory(root, &mut Scan::new(None, 0, &mut |_, _| true))?;
    let body = serde_json::to_vec_pretty(&Manifest {
        format: 1,
        engine: VERSION.into(),
        revision: REVISION.into(),
        hub: HUB_PROTOCOL.into(),
        abi: 1,
        profile: PROFILE,
        architecture: env::consts::ARCH.into(),
        files,
    })?;
    if body.len() as u64 > MAX_MANIFEST {
        return Err(invalid("Browser package manifest is too large"));
    }
    let mut out = File::create_new(root.join(MANIFEST))?;
    out.write_all(&body)?;
    out.sync_all()?;
    Ok(body)
}

fn trust() -> io::Result<VerifyingKey> {
    let mut key = option_env!("OLO_BROWSER_SIGNING_PUBLIC").map(str::to_owned);
    if cfg!(any(debug_assertions, feature = "development"))
        && let Ok(public) = env::var("OLO_BROWSER_ENGINE_DEV_KEY")
    {
        key = Some(public);
    }
    let mut raw = [0; 32];
    hex::decode_to_slice(key.ok_or_else(|| invalid("This Browser build has no engine signing key"))?, &mut raw).map_err(|_| invalid("Invalid Browser signing key"))?;
    VerifyingKey::from_bytes(&raw).map_err(|_| invalid("Invalid Browser signing key"))
}

fn bounded(path: PathBuf, limit: u64) -> io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    let file = OpenOptions::new().read(true).custom_flags((rustix::fs::OFlags::NOFOLLOW | rustix::fs::OFlags::NONBLOCK).bits() as i32).open(path)?;
    if !file.metadata()?.is_file() {
        return Err(invalid("Expected a regular file in Browser package"));
    }
    file.take(limit + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > limit {
        return Err(invalid("Oversized Browser manifest or signature"));
    }
    Ok(bytes)
}

pub struct Installation {
    pub root: PathBuf,
    pub digest: String,
    pub bytes: u64,
    _reader: File,
}

fn installed_digest(root: &Path) -> Option<&str> {
    let name = root.file_name()?.to_str()?;
    (root.parent()?.file_name()? == "Versions" && name.len() == 64 && name.bytes().all(|c| c.is_ascii_hexdigit())).then_some(name)
}

/// The installer can switch Current while a Start Page is waiting for
/// its first navigation. Keep that window with its own executable.
pub fn running_version() -> Option<PathBuf> {
    let exe = env::current_exe().ok()?;
    let root = exe.parent()?.parent()?;
    installed_digest(root)?;
    exe.ends_with(BROWSER).then(|| root.to_owned())
}

impl Installation {
    pub fn verify(root: &Path) -> io::Result<Self> {
        Self::open(root, &trust()?, None)
    }

    pub(crate) fn for_browser(root: &Path, mut progress: impl FnMut(u64, u64) -> bool) -> io::Result<Self> {
        Self::inspect(root, &trust()?, Some(&env::current_exe()?), &mut progress)
    }

    /// About Browser uses the same checks as launch. Call on a worker.
    /// Return false from the progress callback to stop reading the package.
    pub fn check_for_browser(root: &Path, progress: impl FnMut(u64, u64) -> bool) -> io::Result<()> {
        Self::for_browser(root, progress).map(drop)
    }

    fn open(root: &Path, key: &VerifyingKey, ui: Option<&Path>) -> io::Result<Self> {
        Self::inspect(root, key, ui, &mut |_, _| true)
    }

    fn inspect(root: &Path, key: &VerifyingKey, ui: Option<&Path>, progress: &mut dyn FnMut(u64, u64) -> bool) -> io::Result<Self> {
        let root = root.canonicalize()?;
        let lock = File::open(&root)?;
        check_directory(&lock.metadata()?)?;
        lock.try_lock_shared()?;
        let body = bounded(root.join(MANIFEST), MAX_MANIFEST)?;
        let sig = bounded(root.join(SIGNATURE), 64)?;
        let signature = Signature::from_slice(&sig).map_err(|_| invalid("Invalid Browser signature"))?;
        key.verify_strict(&body, &signature).map_err(|_| invalid("Browser package signature did not verify"))?;
        let digest = hex::encode(Sha256::digest(&body));
        if installed_digest(&root).is_some_and(|name| name != digest) {
            return Err(invalid("Browser version directory does not match its manifest"));
        }
        let manifest: Manifest = serde_json::from_slice(&body)?;
        if manifest.format != 1
            || manifest.revision != REVISION
            || manifest.hub != HUB_PROTOCOL
            || manifest.engine != VERSION
            || manifest.abi != 1
            || manifest.profile != PROFILE
            || manifest.architecture != env::consts::ARCH
        {
            return Err(invalid("Browser needs a matching engine and profile format"));
        }
        let bytes = manifest.files.values().try_fold(0u64, |size, artifact| size.checked_add(artifact.size)).ok_or_else(|| invalid("Invalid Browser package size"))?;
        // The signed inventory includes the window executable. Hash it
        // separately only when the caller runs a different copy.
        let ui = ui.filter(|path| *path != root.join(BROWSER));
        let ui_size = if ui.is_some() { manifest.files.get(BROWSER).map_or(0, |file| file.size) } else { 0 };
        let mut scan = Scan::new(Some(&manifest), bytes.saturating_add(ui_size), progress);
        scan.progress(0)?;
        if inventory(&root, &mut scan)? != manifest.files {
            return Err(invalid("Browser package contents changed after signing"));
        }
        if let Some(path) = ui
            && artifact(path, BROWSER, &mut scan)? != manifest.files[BROWSER]
        {
            return Err(invalid("Browser and the installed engine belong to different builds"));
        }
        Ok(Self { root, digest, bytes, _reader: lock })
    }

    /// Switch a complete staged copy on the same filesystem. An interrupted
    /// activation can leave a verified version next to the old selection.
    pub fn activate(&self, base: &Path) -> io::Result<()> {
        // Reject a destination inside the signed tree before creating
        // even the first missing directory there.
        let base = std::path::absolute(base)?;
        let mut parent = base.as_path();
        while !parent.try_exists()? {
            if parent.file_name().is_none() {
                return Err(invalid("Invalid Browser installation directory"));
            }
            parent = parent.parent().ok_or_else(|| invalid("Missing installation parent"))?;
        }
        if parent.canonicalize()?.starts_with(&self.root) {
            return Err(invalid("The engine directory cannot be inside a version"));
        }
        fs::create_dir_all(&base)?;
        let base = base.canonicalize()?;
        let dir = File::open(&base)?;
        dir.try_lock()?;
        let versions = base.join("Versions");
        fs::create_dir_all(&versions)?;
        if !versions.symlink_metadata()?.is_dir() {
            return Err(invalid("Browser needs a local Versions directory"));
        }
        let target = versions.join(&self.digest);
        if self.root != target {
            if target.try_exists()? {
                return Err(io::Error::new(io::ErrorKind::AlreadyExists, "Version already installed"));
            }
            sync_version(&self.root)?;
            fs::rename(&self.root, &target)?;
            File::open(&versions)?.sync_all()?;
        }
        let staging = tempfile::Builder::new().prefix(".activate-").tempdir_in(&base)?;
        symlink(Path::new("Versions").join(&self.digest), staging.path().join("Current"))?;
        fs::rename(staging.path().join("Current"), base.join("Current"))?;
        dir.sync_all()
    }
}

// The selection must survive a power loss with every file it names.
// Only the installer pays this cost, once per newly downloaded version.
fn sync_version(path: &Path) -> io::Result<()> {
    for entry in fs::read_dir(path)? {
        let entry = entry?;
        let ty = entry.file_type()?;
        if ty.is_dir() {
            sync_version(&entry.path())?;
        } else if ty.is_file() {
            File::open(entry.path())?.sync_all()?;
        } else {
            return Err(invalid("Unexpected entry in a Browser version"));
        }
    }
    File::open(path)?.sync_all()
}

const MARKER: &str = "OloProfile";

/// A fresh profile needs a durable format number before Hub can write.
/// Keep the file private until the package check has passed and the
/// selected tab still needs this profile.
pub(crate) struct ProfileMarker(tempfile::NamedTempFile);

impl ProfileMarker {
    pub(crate) fn missing(path: &Path) -> io::Result<bool> {
        Ok(!path.join(MARKER).try_exists()?)
    }

    pub(crate) fn stage(path: &Path) -> io::Result<Self> {
        use std::os::unix::fs::DirBuilderExt;
        fs::DirBuilder::new().recursive(true).mode(0o700).create(path)?;
        let mut file = tempfile::NamedTempFile::new_in(path)?;
        writeln!(file, "{PROFILE}")?;
        file.as_file().sync_all()?;
        Ok(Self(file))
    }

    pub(crate) fn publish(self, path: &Path) -> io::Result<()> {
        if self.0.path().parent() != Some(path) {
            return Err(invalid("Browser profile changed during launch"));
        }
        if let Err(e) = self.0.persist_noclobber(path.join(MARKER))
            && e.error.kind() != io::ErrorKind::AlreadyExists
        {
            return Err(e.error);
        }
        File::open(path)?.sync_all()
    }
}

/// The worker checks the file on disk even if the window prepared it.
/// Another version can have created the profile in the meantime.
pub(crate) fn check_profile(path: &Path) -> io::Result<()> {
    if ProfileMarker::missing(path)? {
        ProfileMarker::stage(path)?.publish(path)?;
    }
    if bounded(path.join(MARKER), 32)? != format!("{PROFILE}\n").as_bytes() {
        return Err(invalid("This profile needs a different version of Browser"));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use ed25519_dalek::{Signer, SigningKey};
    use std::os::unix::fs::PermissionsExt;

    fn staged(base: &Path, name: &str, key: &SigningKey) -> PathBuf {
        let root = base.join(name);
        for component in REQUIRED {
            let path = root.join(component);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(&path, format!("{component} {name}")).unwrap();
            fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
        }
        let sig = key.sign(&prepare(&root).unwrap());
        fs::write(root.join(SIGNATURE), sig.to_bytes()).unwrap();
        root
    }

    #[test]
    fn activation_keeps_the_running_set_and_rejects_partial_or_mixed_updates() {
        let dir = tempfile::tempdir().unwrap();
        let base = dir.path();
        let key = SigningKey::from_bytes(&[3; 32]);
        let open = |path: &Path| Installation::open(path, &key.verifying_key(), None);
        let current = base.join("Current");
        let first = staged(base, "one", &key);
        assert!(open(&first).unwrap().activate(&first).is_err());
        assert!(!first.join("Versions").exists());
        let nested = first.join("new-store");
        assert!(open(&first).unwrap().activate(&nested).is_err());
        assert!(!nested.exists());
        let versions = base.join("Versions");
        symlink(&first, &versions).unwrap();
        assert!(open(&first).unwrap().activate(base).is_err());
        assert!(!current.exists());
        fs::remove_file(versions).unwrap();
        open(&first).unwrap().activate(base).unwrap();
        let running = open(&current).unwrap();
        let update = staged(base, "two", &key);
        for (dir, mode) in [(update.clone(), 0o775), (update.join("bin"), 0o757)] {
            let original = dir.metadata().unwrap().permissions();
            fs::set_permissions(&dir, fs::Permissions::from_mode(mode)).unwrap();
            assert!(open(&update).is_err());
            fs::set_permissions(&dir, original).unwrap();
        }
        let mislabeled = base.join("Versions").join("0".repeat(64));
        fs::rename(&update, &mislabeled).unwrap();
        assert!(open(&mislabeled).is_err());
        fs::rename(&mislabeled, &update).unwrap();
        let attempt = Installation::inspect(&update, &key.verifying_key(), None, &mut |done, total| done < total / 2);
        assert_eq!(attempt.err().unwrap().kind(), io::ErrorKind::Interrupted);
        assert_eq!(open(&current).unwrap().digest, running.digest);
        assert!(Installation::open(&update, &key.verifying_key(), Some(&running.root.join(BROWSER))).is_err());
        let window = update.join(BROWSER);
        let signed_window = fs::read(&window).unwrap();
        fs::copy(running.root.join(BROWSER), &window).unwrap();
        assert!(Installation::open(&update, &key.verifying_key(), Some(&window)).is_err());
        fs::write(&window, signed_window).unwrap();
        let rules = update.join("share/Browser/Shield.txt");
        let approved = fs::read(&rules).unwrap();
        File::options().write(true).open(&rules).unwrap().set_len(256 * 1024).unwrap();
        let oversized = Installation::inspect(&update, &key.verifying_key(), None, &mut |checked, total| {
            assert!(checked <= total, "Verification read past the signed package size");
            true
        });
        assert!(oversized.is_err());
        fs::write(&rules, vec![b'x'; approved.len()]).unwrap();
        assert!(open(&update).is_err());
        assert_eq!(open(&current).unwrap().digest, running.digest);
        fs::write(&rules, approved).unwrap();
        let helper = update.join("libexec/ladybird-render");
        let good = fs::read(&helper).unwrap();
        fs::copy(running.root.join("libexec/ladybird-render"), &helper).unwrap();
        assert!(open(&update).is_err());
        fs::remove_file(&helper).unwrap();
        assert!(open(&update).is_err());
        symlink(running.root.join(WORKER), &helper).unwrap();
        assert!(open(&update).is_err());
        fs::remove_file(&helper).unwrap();
        fs::write(&helper, good).unwrap();
        fs::set_permissions(&helper, fs::Permissions::from_mode(0o755)).unwrap();
        assert_eq!(open(&current).unwrap().digest, running.digest);
        open(&update).unwrap().activate(base).unwrap();
        assert_ne!(open(&current).unwrap().digest, running.digest);
        assert_eq!(open(&running.root).unwrap().digest, running.digest);
        open(&running.root).unwrap().activate(base).unwrap();
        assert_eq!(open(&current).unwrap().digest, running.digest);
        let untrusted = staged(base, "three", &SigningKey::from_bytes(&[4; 32]));
        assert!(open(&untrusted).is_err());
    }

    #[test]
    fn an_older_engine_leaves_a_newer_profile_intact() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("Profile");
        check_profile(&path).unwrap();
        check_profile(&path).unwrap();
        let fresh = temp.path().join("New");
        let pending = ProfileMarker::stage(&fresh).unwrap();
        assert!(!fresh.join(MARKER).exists());
        fs::write(fresh.join(MARKER), b"2\n").unwrap();
        pending.publish(&fresh).unwrap();
        assert!(check_profile(&fresh).is_err());
        assert_eq!(fs::read(fresh.join(MARKER)).unwrap(), b"2\n");
    }
}
