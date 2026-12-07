//! The release side of signed share updates. Never shipped to users.
//!
//! * [`keygen`]: a new Ed25519 key pair; the private key file gets an
//!   owner-only DACL at creation and nothing is ever overwritten.
//! * [`publish`]: copy a `JiraOverlay-<version>-Setup.exe` into the share,
//!   then write `latest.json.sig` and `latest.json` atomically (signature
//!   first) and read the result back with the public key, exactly as the app
//!   does.
//! * [`prune`]: remove older installers from the share, keeping the
//!   published one and a few before it for a manual rollback.
//! * [`verify`]: check a share folder against a public key file.
//!
//! Verification reuses `jo_core::autoupdate`, the code the app runs.

pub mod acl;

use std::fs::{self, File};
use std::io::{self, Read};
use std::path::{Path, PathBuf};

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use ed25519_dalek::{Signer, SigningKey};
use jo_core::atomic::{WriteOptions, write_atomic};
use jo_core::autoupdate::{
    self, MANIFEST, MAX_INSTALLER, Manifest, SIGNATURE, TrustedKeys, installer_name, read_signed, verify_installer,
};
use jo_core::updates::version_key;
use sha2::{Digest, Sha256};

/// File names `keygen` writes.
pub const PRIVATE_FILE: &str = "update-signing.key";
pub const PUBLIC_FILE: &str = autoupdate::KEY_FILE;
/// Marks the private key line, so a private key can never pass as a public
/// key list (the app and the installer build both reject it).
pub const PRIVATE_PREFIX: &str = "private-ed25519:";

pub type Result<T> = std::result::Result<T, String>;

/// `%USERPROFILE%\.jira-overlay-signing`.
pub fn default_key_dir() -> Option<PathBuf> {
    std::env::var_os("USERPROFILE").map(|home| PathBuf::from(home).join(".jira-overlay-signing"))
}

/// A short, comparable fingerprint of a public key (for logs and docs).
pub fn fingerprint(key: &SigningKey) -> String {
    hex::encode(Sha256::digest(key.verifying_key().to_bytes()))[..16].to_owned()
}

pub fn public_line(key: &SigningKey) -> String {
    STANDARD.encode(key.verifying_key().to_bytes())
}

fn private_text(key: &SigningKey) -> String {
    format!(
        "# Jira Overlay update-signing PRIVATE key. Keep it secret and backed up offline (e.g. KeePass).\n\
         # Public key: {}\n{PRIVATE_PREFIX}{}\n",
        public_line(key),
        STANDARD.encode(key.to_bytes())
    )
}

fn public_text(key: &SigningKey) -> String {
    format!(
        "# Jira Overlay update-signing public key(s): one base64 Ed25519 key per line.\n\
         # Add the next key on its own line before rotating; remove a retired key after.\n{}\n",
        public_line(key)
    )
}

/// Paths written by [`keygen`].
#[derive(Debug)]
pub struct KeyFiles {
    pub private: PathBuf,
    pub public: PathBuf,
    pub fingerprint: String,
}

/// Create a key pair in `out`. Refuses to overwrite either file.
pub fn keygen(out: &Path) -> Result<KeyFiles> {
    let private = out.join(PRIVATE_FILE);
    let public = out.join(PUBLIC_FILE);
    for path in [&private, &public] {
        if fs::symlink_metadata(path).is_ok() {
            return Err(format!("{} already exists; refusing to overwrite a signing key", path.display()));
        }
    }
    fs::create_dir_all(out).map_err(|e| format!("Cannot create {} ({e})", out.display()))?;
    let mut seed = [0u8; 32];
    getrandom::fill(&mut seed).map_err(|e| format!("No secure random source ({e})"))?;
    let key = SigningKey::from_bytes(&seed);
    seed.fill(0);
    acl::create_private(&private, private_text(&key).as_bytes())
        .map_err(|e| format!("Cannot create {} ({e})", private.display()))?;
    fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&public)
        .and_then(|mut file| io::Write::write_all(&mut file, public_text(&key).as_bytes()))
        .map_err(|e| format!("Cannot create {} ({e})", public.display()))?;
    Ok(KeyFiles { private, public, fingerprint: fingerprint(&key) })
}

/// Read a private key written by [`keygen`].
pub fn load_private(path: &Path) -> Result<SigningKey> {
    let text = fs::read_to_string(path).map_err(|e| format!("Cannot read {} ({e})", path.display()))?;
    let encoded = text
        .lines()
        .find_map(|line| line.trim().strip_prefix(PRIVATE_PREFIX))
        .ok_or_else(|| format!("{} is not an update-signing private key", path.display()))?;
    let seed: [u8; 32] = STANDARD
        .decode(encoded)
        .ok()
        .and_then(|bytes| bytes.try_into().ok())
        .ok_or_else(|| format!("{} holds a malformed private key", path.display()))?;
    Ok(SigningKey::from_bytes(&seed))
}

/// Read a public key file (the format the app trusts).
pub fn load_public(path: &Path) -> Result<TrustedKeys> {
    let text = fs::read_to_string(path).map_err(|e| format!("Cannot read {} ({e})", path.display()))?;
    TrustedKeys::parse(&text).map_err(|e| e.to_string())
}

fn sha256_file(path: &Path) -> Result<(u64, String)> {
    let mut file = File::open(path).map_err(|e| format!("Cannot read {} ({e})", path.display()))?;
    let mut hasher = Sha256::new();
    let mut buffer = vec![0u8; 1 << 20];
    let mut total = 0u64;
    loop {
        let n = file.read(&mut buffer).map_err(|e| format!("Cannot read {} ({e})", path.display()))?;
        if n == 0 {
            break;
        }
        hasher.update(&buffer[..n]);
        total += n as u64;
    }
    Ok((total, hex::encode(hasher.finalize())))
}

/// The version in a `JiraOverlay-<version>-Setup.exe` file name.
pub fn installer_version(installer: &Path) -> Result<String> {
    let name = installer.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    name.strip_prefix("JiraOverlay-")
        .and_then(|rest| rest.strip_suffix("-Setup.exe"))
        .filter(|version| installer_name(version) == name)
        .map(str::to_owned)
        .ok_or_else(|| format!("{name} is not named JiraOverlay-<version>-Setup.exe"))
}

/// Publish `installer` to the folder `to`, signed with `key`, stamped
/// `published` (RFC 3339). Returns the manifest that now verifies there.
pub fn publish(installer: &Path, key: &SigningKey, to: &Path, published: &str) -> Result<Manifest> {
    if !to.is_dir() {
        return Err(format!("{} is not an existing folder", to.display()));
    }
    let version = installer_version(installer)?;
    let size = fs::metadata(installer).map_err(|e| format!("Cannot read {} ({e})", installer.display()))?.len();
    if size == 0 || size > MAX_INSTALLER {
        return Err(format!("{} must be between 1 byte and 150 MB", installer.display()));
    }
    let (size, sha256) = sha256_file(installer)?;
    let manifest = Manifest::new(&version, &sha256, size, published).map_err(|e| e.to_string())?;

    // Never move the share backwards or change a published version's bytes.
    if let Ok(bytes) = fs::read(to.join(MANIFEST))
        && let Ok(current) = Manifest::parse(&bytes)
    {
        if version_key(&current.version).ok() > version_key(&version).ok() {
            return Err(format!("{} is already published; refusing to publish the older {version}", current.version));
        }
        if current.version == version && current.sha256 != sha256 {
            return Err(format!("{version} is already published with different bytes; publish a new version"));
        }
    }

    let target = to.join(&manifest.installer);
    if target.exists() {
        if sha256_file(&target)? != (size, sha256.clone()) {
            return Err(format!("{} already exists with different bytes; refusing to replace it", target.display()));
        }
    } else {
        let mut temp = tempfile::Builder::new()
            .prefix(".publish-")
            .suffix(".tmp")
            .tempfile_in(to)
            .map_err(|e| format!("Cannot write to {} ({e})", to.display()))?;
        let mut input = File::open(installer).map_err(|e| format!("Cannot read {} ({e})", installer.display()))?;
        io::copy(&mut input, temp.as_file_mut()).map_err(|e| format!("Copy failed ({e})"))?;
        temp.as_file().sync_all().map_err(|e| format!("Copy failed ({e})"))?;
        if sha256_file(temp.path())? != (size, sha256.clone()) {
            return Err("The copied installer does not match the original; nothing was published".into());
        }
        temp.persist_noclobber(&target).map_err(|e| format!("Cannot store {} ({})", target.display(), e.error))?;
    }

    let bytes = manifest.to_bytes();
    let signature = format!("{}\n", STANDARD.encode(key.sign(&bytes).to_bytes()));
    let options = WriteOptions { prefix: Some(".publish-"), sync: true, ..Default::default() };
    // Signature first, then the manifest: readers retry a momentary mismatch.
    write_atomic(&to.join(SIGNATURE), signature.as_bytes(), options)
        .and_then(|()| write_atomic(&to.join(MANIFEST), &bytes, options))
        .map_err(|e| format!("Cannot write the manifest ({e})"))?;

    let keys = TrustedKeys::parse(&public_line(key)).map_err(|e| e.to_string())?;
    let read_back = verify_with(to, &keys)?;
    if read_back != manifest {
        return Err("The published manifest changed while it was written; publish again".into());
    }
    Ok(manifest)
}

/// Verify the signed manifest and installer in `from` with `keys`.
pub fn verify_with(from: &Path, keys: &TrustedKeys) -> Result<Manifest> {
    let signed = read_signed(from, keys).map_err(|e| e.to_string())?;
    verify_installer(&from.join(&signed.manifest.installer), &signed.manifest).map_err(|e| e.to_string())?;
    Ok(signed.manifest)
}

/// `verify --from <dir> --pub <file>`.
pub fn verify(from: &Path, public: &Path) -> Result<Manifest> {
    verify_with(from, &load_public(public)?)
}

/// Installers [`prune`] keeps by default: the published one and two before
/// it, for a manual rollback (every version also stays on GitHub).
pub const KEEP_INSTALLERS: usize = 3;

/// Remove older installers from the share folder `from`, keeping the newest
/// `keep` (at least 1). Clients only ever download the installer the signed
/// `latest.json` names, so older ones are never fetched.
///
/// Deletes nothing unless the folder's manifest verifies with `keys`, and
/// then only plain files (no links) named exactly `JiraOverlay-<v>-Setup.exe`
/// for a version older than the published one; the published installer,
/// anything newer, `latest.json`, its signature and every other file or
/// folder are left alone. Returns the names it removed, oldest first.
pub fn prune(from: &Path, keys: &TrustedKeys, keep: usize) -> Result<Vec<String>> {
    use std::os::windows::fs::MetadataExt;
    const REPARSE_POINT: u32 = 0x400;

    let current = verify_with(from, keys).map_err(|e| format!("Nothing was pruned: {e}"))?;
    let current_key = version_key(&current.version).map_err(|e| e.0)?;
    let entries = fs::read_dir(from).map_err(|e| format!("Cannot list {} ({e})", from.display()))?;
    let mut older = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        let Ok(version) = installer_version(&path) else { continue };
        let Ok(key) = version_key(&version) else { continue };
        let plain = fs::symlink_metadata(&path)
            .is_ok_and(|m| m.file_type().is_file() && m.file_attributes() & REPARSE_POINT == 0);
        if key < current_key && plain {
            older.push((key, path));
        }
    }
    // Newest first; the published installer is one of the `keep`.
    older.sort_by_key(|(key, _)| std::cmp::Reverse(*key));
    let mut removed = Vec::new();
    for (_, path) in older.into_iter().skip(keep.max(1) - 1) {
        let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        fs::remove_file(&path).map_err(|e| format!("Cannot remove {name} ({e})"))?;
        removed.push(name);
    }
    removed.reverse();
    Ok(removed)
}

/// Now, as the manifest's `published` value.
pub fn now_rfc3339() -> String {
    chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true)
}
