//! Opt-in, signed automatic updates from an IT-managed folder or file share.
//!
//! IT publishes `latest.json`, its detached Ed25519 signature
//! `latest.json.sig` and `JiraOverlay-<version>-Setup.exe` to one folder
//! (with the non-shipped `jo-release` tool). The folder is the `updateSource`
//! setting in `jira_config.json` or, when the setting is absent, the
//! installer's `/UPDATESOURCE=` preset in `update_source.txt`. An update is
//! accepted only when the manifest bytes carry a valid signature from a key in
//! the installation's `update-signing.pub`, it names a strictly newer version
//! and the installer's size and SHA-256 match. Without a source, or without a
//! key file, nothing here runs and the app stays notify-only.
//!
//! Defender-relevant choices: no script host, PowerShell, scheduled task,
//! service or policy change; nothing is downloaded from the internet. The
//! installer is staged in the app-owned `.app-updates\staged` folder (never
//! `%TEMP%`), re-verified under a write-denying handle and started directly
//! as an ordinary child process. Setup's own Prepare step asks the apps to
//! close through the existing per-root stop event (never force-killed) and
//! `/RELAUNCH` starts them again after a successful install.
//!
//! Everything here is UI-free. The overlay drives a [`Schedule`] and calls
//! [`run_cycle`] (background thread), [`apply`] and [`install_now`]; the
//! launcher calls [`apply_at_startup`].

use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::os::windows::fs::OpenOptionsExt;
use std::os::windows::process::CommandExt;
use std::path::{Component, Path, PathBuf, Prefix};
use std::process::{Command, Stdio};
use std::sync::LazyLock;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use ed25519_dalek::{Signature, VerifyingKey};
use regex::Regex;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::os::windows::fs::MetadataExt;
use windows::Win32::Storage::FileSystem::{
    FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_OPEN_REPARSE_POINT, FILE_SHARE_READ,
};
use windows::Win32::System::SystemInformation::GetTickCount;
use windows::Win32::UI::Input::KeyboardAndMouse::{GetLastInputInfo, LASTINPUTINFO};

use crate::atomic::{WriteOptions, canonical, inside_file, read_object, write_atomic};
use crate::config::{self, Config};
use crate::lifecycle::{self, Role};
use crate::updates::{self, version_key};
use crate::{VERSION, fields, ipc, security_hold};

/// `product` in every manifest.
pub const PRODUCT: &str = "JiraOverlay";
/// The signed manifest and its detached signature, in the source folder.
pub const MANIFEST: &str = "latest.json";
pub const SIGNATURE: &str = "latest.json.sig";
/// Trusted public keys, one base64 key per line, in the installation folder.
pub const KEY_FILE: &str = "update-signing.pub";
/// Install-time source preset written by setup's `/UPDATESOURCE=`.
pub const PRESET_FILE: &str = "update_source.txt";
/// `jira_config.json` keys. An empty `updateSource` disables the preset.
pub const SOURCE_KEY: &str = "updateSource";
pub const INTERVAL_KEY: &str = "updateCheckHours";
/// App-owned working folder: staged installer and setup logs.
pub const FOLDER: &str = ".app-updates";
const STAGED: &str = "staged";
/// `channel` in `app_update_status.json` records written by this module.
pub const CHANNEL: &str = "share";

pub const MAX_INSTALLER: u64 = 150 * 1024 * 1024;
const MAX_MANIFEST: u64 = 16 * 1024;
const MAX_SIGNATURE: u64 = 1024;
const MAX_KEY_FILE: u64 = 4096;
const MAX_PRESET: u64 = 4096;
const MAX_KEYS: usize = 16;

pub const CHECK_EVERY: Duration = Duration::from_secs(3 * 60 * 60);
pub const STARTUP_CHECK_DELAY: Duration = Duration::from_secs(20);
pub const IDLE_BEFORE_APPLY: Duration = Duration::from_secs(10 * 60);
pub const FAILURE_BACKOFF: Duration = Duration::from_secs(6 * 60 * 60);
/// How long an `applying` record may wait for setup to start before it counts
/// as failed (setup holds its mutex while it runs).
const APPLY_GRACE: f64 = 2.0 * 60.0;
/// The publisher writes the signature, then the manifest; a reader that
/// lands between the two swaps retries.
const PAIR_RETRY: Duration = Duration::from_secs(2);
/// Inno Setup's `SetupMutex`.
const SETUP_MUTEX: &str = "Local\\JiraOverlaySetup";

/// Automatic attempts at one version before the PC stops retrying it (a
/// newer release, "Install now" or `--update-now` still install).
const MAX_ATTEMPTS: u64 = 3;
/// How long the launcher waits for a start-up install's setup to appear.
const SETUP_APPEARS: Duration = Duration::from_secs(30);

/// Trusted keys compiled into the executable by `build_installer_rust.py
/// --update-key` (the public key file's text). When present they are the
/// only trust anchor: a key file beside a copied executable is ignored.
const EMBEDDED_KEYS: Option<&str> = option_env!("JIRA_UPDATE_KEYS");

static ANY_ROOT: AtomicBool = AtomicBool::new(false);

/// Tests only: treat any folder as this executable's own installation.
#[doc(hidden)]
pub fn allow_any_root_for_tests() {
    ANY_ROOT.store(true, Ordering::Relaxed);
}

/// `root` is the folder this executable is installed in. Automatic updates
/// never act for another folder (`--root`, or a copy of the executable).
fn own_install(root: &Path) -> bool {
    if ANY_ROOT.load(Ordering::Relaxed) {
        return true;
    }
    let exe_dir = std::env::current_exe().ok().and_then(|exe| exe.parent().map(Path::to_path_buf));
    matches!((canonical(root), exe_dir.map(|d| canonical(&d))), (Ok(a), Some(Ok(b))) if a == b)
}

const DETACHED_PROCESS: u32 = 0x0000_0008;
const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;

const NO_KEY: &str =
    "Automatic installation is disabled: this installation has no trusted update key (update-signing.pub)";
const HOLD: &str = "The security hold is in place; updates are neither staged nor installed";

static INSTALLER_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^JiraOverlay-[0-9.]+-Setup\.exe$").expect("valid regex"));
static PLAIN_VERSION_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^\d{4}\.\d{2}\.\d{2}(?:\.\d+)?$").expect("valid regex"));
static SHA256_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[0-9a-f]{64}$").expect("valid regex"));
/// Standard base64 of exactly 32 bytes: nothing else may appear on a key line.
static KEY_LINE_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[A-Za-z0-9+/]{43}=$").expect("valid regex"));

/// Diagnostic codes (documented in docs/INSTALLATION.md).
pub mod code {
    /// The source folder or its `latest.json` is unreachable (offline, VPN
    /// down, nothing published yet). Transient: not recorded, no back-off.
    pub const SOURCE: &str = "JIRA-U300";
    /// `updateSource`, the preset or `update-signing.pub` is missing or invalid.
    pub const CONFIG: &str = "JIRA-U301";
    /// The signed manifest is malformed or not acceptable.
    pub const MANIFEST: &str = "JIRA-U302";
    /// No signature, or not signed by a trusted key.
    pub const SIGNATURE: &str = "JIRA-U303";
    /// Copying the installer into the staging folder failed.
    pub const COPY: &str = "JIRA-U310";
    /// The published installer does not match the signed size or SHA-256.
    pub const INTEGRITY: &str = "JIRA-U311";
    /// The staged installer failed re-verification before it was started.
    pub const STAGED: &str = "JIRA-U320";
    /// Windows could not start the staged installer.
    pub const LAUNCH: &str = "JIRA-U321";
    /// Setup ran but the installed version did not change.
    pub const INSTALL: &str = "JIRA-U322";
    /// Refused by policy (security hold, setup already running, not newer).
    pub const REFUSED: &str = "JIRA-U330";
}

/// A failure with its diagnostic code.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("[{code}] {detail}")]
pub struct AutoUpdateError {
    pub code: &'static str,
    pub detail: String,
}

impl AutoUpdateError {
    /// Recorded in `app_update_status.json` and backed off from. Unreachable
    /// sources, configuration and policy refusals are not failures of an
    /// update attempt.
    pub fn recorded(&self) -> bool {
        !matches!(self.code, code::SOURCE | code::CONFIG | code::REFUSED)
    }
}

fn fail(code: &'static str, detail: impl Into<String>) -> AutoUpdateError {
    AutoUpdateError { code, detail: detail.into() }
}

/// Read at most `limit` bytes; `InvalidData` when the file is larger.
fn read_capped(path: &Path, limit: u64) -> io::Result<Vec<u8>> {
    let mut data = Vec::new();
    File::open(path)?.take(limit + 1).read_to_end(&mut data)?;
    if data.len() as u64 > limit {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "file exceeds its size limit"));
    }
    Ok(data)
}

/// Stream at most `limit + 1` bytes from `reader` into `sink`; size and
/// lowercase SHA-256 of what was read.
fn digest_copy(mut reader: impl Read, limit: u64, mut sink: impl Write) -> io::Result<(u64, String)> {
    let mut hasher = Sha256::new();
    let mut buffer = vec![0u8; 1 << 20];
    let mut total = 0u64;
    loop {
        let want = usize::try_from((limit + 1 - total).min(buffer.len() as u64)).unwrap_or(buffer.len());
        if want == 0 {
            break;
        }
        let n = match reader.read(&mut buffer[..want]) {
            Ok(0) => break,
            Ok(n) => n,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
        };
        hasher.update(&buffer[..n]);
        sink.write_all(&buffer[..n])?;
        total += n as u64;
    }
    Ok((total, hex::encode(hasher.finalize())))
}

/// Is `version` strictly newer than the running build?
fn newer(version: &str) -> bool {
    matches!((version_key(version), version_key(VERSION)), (Ok(a), Ok(b)) if a > b)
}

// ---------------------------------------------------------------------------
// Keys and signatures

/// The public keys an installation trusts (`update-signing.pub`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TrustedKeys(Vec<VerifyingKey>);

impl TrustedKeys {
    /// One standard-base64 Ed25519 public key per line; blank lines and `#`
    /// comments are ignored. Any other line fails the whole file (closed).
    pub fn parse(text: &str) -> Result<Self, AutoUpdateError> {
        let bad = || fail(code::CONFIG, "update-signing.pub holds a line that is not an Ed25519 public key");
        let mut keys = Vec::new();
        for line in text.trim_start_matches('\u{feff}').lines().map(str::trim) {
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            if !KEY_LINE_RE.is_match(line) {
                return Err(bad());
            }
            let bytes: [u8; 32] = STANDARD.decode(line).ok().and_then(|b| b.try_into().ok()).ok_or_else(bad)?;
            let key = VerifyingKey::from_bytes(&bytes).map_err(|_| bad())?;
            if key.is_weak() {
                return Err(bad());
            }
            if !keys.contains(&key) {
                keys.push(key);
            }
        }
        if keys.is_empty() {
            return Err(fail(code::CONFIG, "update-signing.pub lists no keys"));
        }
        if keys.len() > MAX_KEYS {
            return Err(fail(code::CONFIG, "update-signing.pub lists too many keys"));
        }
        Ok(Self(keys))
    }

    /// The keys compiled into this build, else the installation's key file;
    /// `Ok(None)` when there are none.
    pub fn load(root: &Path) -> Result<Option<Self>, AutoUpdateError> {
        if let Some(text) = EMBEDDED_KEYS.filter(|t| !t.trim().is_empty()) {
            return Self::parse(text).map(Some);
        }
        if fs::symlink_metadata(root.join(KEY_FILE)).is_err_and(|e| e.kind() == io::ErrorKind::NotFound) {
            return Ok(None);
        }
        let unreadable =
            |e: &dyn std::fmt::Display| fail(code::CONFIG, format!("Cannot read update-signing.pub ({e})"));
        let path = inside_file(root, KEY_FILE).map_err(|e| unreadable(&e))?;
        let data = read_capped(&path, MAX_KEY_FILE).map_err(|e| unreadable(&e))?;
        let text = String::from_utf8(data).map_err(|e| unreadable(&e))?;
        Self::parse(&text).map(Some)
    }

    pub fn keys(&self) -> &[VerifyingKey] {
        &self.0
    }

    /// `signature_file` (base64, surrounding whitespace ignored) is a strict
    /// Ed25519 signature over exactly `message` by one of the keys.
    pub fn verify(&self, message: &[u8], signature_file: &[u8]) -> Result<(), AutoUpdateError> {
        let bad = || fail(code::SIGNATURE, "latest.json is not signed by a trusted update key");
        let text = std::str::from_utf8(signature_file).map_err(|_| bad())?.trim();
        let bytes: [u8; 64] = STANDARD.decode(text).ok().and_then(|b| b.try_into().ok()).ok_or_else(bad)?;
        let signature = Signature::from_bytes(&bytes);
        if self.0.iter().any(|key| key.verify_strict(message, &signature).is_ok()) { Ok(()) } else { Err(bad()) }
    }
}

// ---------------------------------------------------------------------------
// Manifest

/// `latest.json`, schema 1.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Manifest {
    pub version: String,
    pub installer: String,
    pub sha256: String,
    pub size: u64,
    pub published: String,
}

/// The only installer name a manifest may name for `version`.
pub fn installer_name(version: &str) -> String {
    format!("{PRODUCT}-{version}-Setup.exe")
}

impl Manifest {
    pub fn new(version: &str, sha256: &str, size: u64, published: &str) -> Result<Self, AutoUpdateError> {
        let manifest = Self {
            version: version.to_owned(),
            installer: installer_name(version),
            sha256: sha256.to_owned(),
            size,
            published: published.to_owned(),
        };
        manifest.validate()?;
        Ok(manifest)
    }

    /// Parse and validate manifest bytes (whether the version is newer than
    /// the running build is the caller's question).
    pub fn parse(bytes: &[u8]) -> Result<Self, AutoUpdateError> {
        let bad = |what: &str| fail(code::MANIFEST, format!("latest.json {what}"));
        if bytes.len() as u64 > MAX_MANIFEST {
            return Err(bad("exceeds 16 KB"));
        }
        let value: Value = serde_json::from_slice(bytes).map_err(|_| bad("is not valid JSON"))?;
        let object = value.as_object().ok_or_else(|| bad("is not a JSON object"))?;
        if object.get("schema").and_then(Value::as_u64) != Some(1) {
            return Err(bad("has an unsupported schema"));
        }
        if object.get("product").and_then(Value::as_str) != Some(PRODUCT) {
            return Err(bad("is for another product"));
        }
        let text = |key: &str| {
            object.get(key).and_then(Value::as_str).map(str::to_owned).ok_or_else(|| bad(&format!("has no {key}")))
        };
        let manifest = Self {
            version: text("version")?,
            installer: text("installer")?,
            sha256: text("sha256")?,
            size: object.get("size").and_then(Value::as_u64).ok_or_else(|| bad("has no valid size"))?,
            published: text("published")?,
        };
        manifest.validate()?;
        Ok(manifest)
    }

    pub fn validate(&self) -> Result<(), AutoUpdateError> {
        let bad = |what: &str| fail(code::MANIFEST, format!("latest.json {what}"));
        if !PLAIN_VERSION_RE.is_match(&self.version) || version_key(&self.version).is_err() {
            return Err(bad("has an invalid version (YYYY.MM.DD[.N])"));
        }
        // A bare file name: the regex admits no separators, drive or `..`.
        if !INSTALLER_RE.is_match(&self.installer) || self.installer != installer_name(&self.version) {
            return Err(bad("names an unexpected installer file"));
        }
        if !SHA256_RE.is_match(&self.sha256) {
            return Err(bad("has an invalid sha256"));
        }
        if self.size == 0 || self.size > MAX_INSTALLER {
            return Err(bad("has an installer size outside 1 byte to 150 MB"));
        }
        if self.published.len() > 64 || chrono::DateTime::parse_from_rfc3339(&self.published).is_err() {
            return Err(bad("has an invalid published time (RFC 3339)"));
        }
        Ok(())
    }

    /// The canonical bytes `jo-release publish` signs.
    pub fn to_bytes(&self) -> Vec<u8> {
        let value = json!({"schema": 1, "product": PRODUCT, "version": self.version, "installer": self.installer,
                           "sha256": self.sha256, "size": self.size, "published": self.published});
        let mut out = serde_json::to_vec_pretty(&value).expect("a manifest always serialises");
        out.push(b'\n');
        out
    }
}

/// A manifest whose signature verified, with the exact bytes involved.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Signed {
    pub manifest: Manifest,
    pub manifest_bytes: Vec<u8>,
    pub signature: Vec<u8>,
}

/// Read and verify `latest.json` + `latest.json.sig` in `dir`. The JSON is
/// parsed only after its signature verified.
pub fn read_signed(dir: &Path, keys: &TrustedKeys) -> Result<Signed, AutoUpdateError> {
    let manifest_path = dir.join(MANIFEST);
    let manifest_bytes = match read_capped(&manifest_path, MAX_MANIFEST) {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == io::ErrorKind::InvalidData => {
            return Err(fail(code::MANIFEST, "latest.json exceeds 16 KB"));
        }
        Err(e) => return Err(fail(code::SOURCE, format!("Cannot read {} ({e})", manifest_path.display()))),
    };
    let signature = match read_capped(&dir.join(SIGNATURE), MAX_SIGNATURE) {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            return Err(fail(code::SIGNATURE, "latest.json has no signature (latest.json.sig)"));
        }
        Err(e) if e.kind() == io::ErrorKind::InvalidData => {
            return Err(fail(code::SIGNATURE, "latest.json.sig is not a signature"));
        }
        Err(e) => return Err(fail(code::SOURCE, format!("Cannot read latest.json.sig ({e})"))),
    };
    keys.verify(&manifest_bytes, &signature)?;
    let manifest = Manifest::parse(&manifest_bytes)?;
    Ok(Signed { manifest, manifest_bytes, signature })
}

fn read_signed_retrying(dir: &Path, keys: &TrustedKeys, delay: Duration) -> Result<Signed, AutoUpdateError> {
    let mut attempt = 0;
    loop {
        match read_signed(dir, keys) {
            Err(e) if e.code == code::SIGNATURE && attempt < 2 => {
                attempt += 1;
                thread::sleep(delay);
            }
            result => return result,
        }
    }
}

/// Size and SHA-256 of a file against a manifest; for `jo-release verify`.
pub fn verify_installer(path: &Path, manifest: &Manifest) -> Result<(), AutoUpdateError> {
    let file = File::open(path).map_err(|e| fail(code::INTEGRITY, format!("Cannot read {} ({e})", path.display())))?;
    let (size, digest) = digest_copy(file, manifest.size, io::sink())
        .map_err(|e| fail(code::INTEGRITY, format!("Cannot read {} ({e})", path.display())))?;
    if size != manifest.size || digest != manifest.sha256 {
        return Err(fail(
            code::INTEGRITY,
            format!("{} does not match the signed size and SHA-256", manifest.installer),
        ));
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Settings

/// Automatic installation is configured for this installation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Settings {
    pub source: PathBuf,
    pub check_every: Duration,
}

/// `Ok(None)`: not configured (no source, an explicitly empty `updateSource`,
/// a Git/source checkout or a portable folder): stay notify-only. `Err`: a
/// source is configured but it or the key file is unusable.
pub fn settings(root: &Path, cfg: &Config) -> Result<Option<Settings>, AutoUpdateError> {
    if updates::source_checkout(root) || !updates::native_install(root) || !own_install(root) {
        return Ok(None);
    }
    let Some(source) = source_setting(root, cfg)? else { return Ok(None) };
    if TrustedKeys::load(root)?.is_none() {
        return Err(fail(code::CONFIG, NO_KEY));
    }
    Ok(Some(Settings { source, check_every: check_interval(cfg) }))
}

/// `updateSource` from the config; when the key is absent (or null), the
/// install-time preset. An empty string disables the preset.
pub fn source_setting(root: &Path, cfg: &Config) -> Result<Option<PathBuf>, AutoUpdateError> {
    let text = match cfg.get(SOURCE_KEY) {
        Some(Value::String(text)) => text.clone(),
        None | Some(Value::Null) => match read_preset(root)? {
            Some(text) => text,
            None => return Ok(None),
        },
        Some(_) => return Err(fail(code::CONFIG, "updateSource must be a folder path")),
    };
    let text = text.trim();
    if text.is_empty() {
        return Ok(None);
    }
    parse_source(text).map(Some).ok_or_else(|| {
        fail(
            code::CONFIG,
            format!("The update source must be a UNC (\\\\server\\share\\folder) or drive (X:\\folder) path: {text}"),
        )
    })
}

fn read_preset(root: &Path) -> Result<Option<String>, AutoUpdateError> {
    if fs::symlink_metadata(root.join(PRESET_FILE)).is_err_and(|e| e.kind() == io::ErrorKind::NotFound) {
        return Ok(None);
    }
    let unreadable = |e: &dyn std::fmt::Display| fail(code::CONFIG, format!("Cannot read update_source.txt ({e})"));
    let path = inside_file(root, PRESET_FILE).map_err(|e| unreadable(&e))?;
    let data = read_capped(&path, MAX_PRESET).map_err(|e| unreadable(&e))?;
    let text = String::from_utf8(data).map_err(|e| unreadable(&e))?;
    Ok(text
        .trim_start_matches('\u{feff}')
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty() && !line.starts_with('#'))
        .map(str::to_owned))
}

/// An absolute UNC (`\\server\share\...`) or drive (`X:\...`) folder, with no
/// `..`, device/verbatim prefixes, wildcards or control characters.
pub fn parse_source(text: &str) -> Option<PathBuf> {
    if text.len() > 1024 || text.contains('/') || text.chars().any(|c| c.is_control() || "\"<>|?*".contains(c)) {
        return None;
    }
    let path = PathBuf::from(text);
    let mut components = path.components();
    let prefix_ok = matches!(components.next(), Some(Component::Prefix(p)) if matches!(p.kind(), Prefix::UNC(..) | Prefix::Disk(_)));
    let rest_ok = components.all(|c| matches!(c, Component::RootDir | Component::Normal(_)));
    (prefix_ok && rest_ok && path.has_root()).then_some(path)
}

/// `updateCheckHours`, clamped to 15 minutes .. 1 week; default 3 hours.
pub fn check_interval(cfg: &Config) -> Duration {
    cfg.get(INTERVAL_KEY)
        .and_then(Value::as_f64)
        .filter(|h| h.is_finite() && *h > 0.0)
        .map_or(CHECK_EVERY, |h| Duration::from_secs_f64(h.clamp(0.25, 168.0) * 3600.0))
}

// ---------------------------------------------------------------------------
// Status records

fn record(root: &Path, version: &str, phase: &str, detail: &str, code: &str, notified: bool) {
    record_counted(root, version, phase, detail, code, notified, 0);
}

fn record_counted(root: &Path, version: &str, phase: &str, detail: &str, code: &str, notified: bool, failures: u64) {
    let mut extra = fields! {"channel": CHANNEL, "code": code, "updatedAt": lifecycle::now_epoch()};
    if failures > 0 {
        extra.insert("failures".into(), json!(failures));
    }
    let _ = updates::record_update_with(root, version, phase, detail, notified, extra);
}

/// Failed automatic attempts recorded for `version` so far.
fn failures_of(root: &Path, version: &str) -> u64 {
    let state = updates::update_state(root);
    if state_text(&state, "channel") != Some(CHANNEL) || state_text(&state, "version") != Some(version) {
        return 0;
    }
    // `failed` records carry the count; an `applying` record keeps it.
    state.get("failures").and_then(Value::as_u64).unwrap_or(0)
}

fn record_error(root: &Path, version: Option<&str>, error: &AutoUpdateError, notified: bool) {
    if error.recorded() {
        let version = version.filter(|v| version_key(v).is_ok()).unwrap_or(VERSION);
        let failures = failures_of(root, version) + 1;
        record_counted(root, version, "failed", &error.to_string(), error.code, notified, failures);
    }
}

fn state_text<'a>(state: &'a serde_json::Map<String, Value>, key: &str) -> Option<&'a str> {
    state.get(key).and_then(Value::as_str)
}

/// The version of a recorded share-update failure less than 6 hours old (at
/// epoch `now`).
fn failed_recently(root: &Path, now: f64) -> Option<String> {
    let state = updates::update_state(root);
    let at = state.get("updatedAt").and_then(Value::as_f64).unwrap_or(f64::NAN);
    let recent = state_text(&state, "channel") == Some(CHANNEL)
        && state_text(&state, "phase") == Some("failed")
        && at <= now
        && now - at < FAILURE_BACKOFF.as_secs_f64();
    recent.then(|| state_text(&state, "version").unwrap_or(VERSION).to_owned())
}

/// A recorded share-update failure less than 6 hours old (at epoch `now`).
pub fn backing_off(root: &Path, now: f64) -> bool {
    failed_recently(root, now).is_some()
}

/// An install whose outcome [`reconcile`] has not settled yet (never start
/// setup twice).
fn applying(root: &Path) -> bool {
    let state = updates::update_state(root);
    state_text(&state, "channel") == Some(CHANNEL) && state_text(&state, "phase") == Some("applying")
}

/// No automatic staging or installing of `version` now: an unsettled
/// install, or a recent failure of this version (or of a newer one). A fixed
/// release published after a failed one is not held back by the back-off.
fn paused_for(root: &Path, now: f64, version: &str) -> bool {
    applying(root)
        || failures_of(root, version) >= MAX_ATTEMPTS
        || failed_recently(root, now).is_some_and(|failed| match (version_key(version), version_key(&failed)) {
            (Ok(offered), Ok(failed)) => offered <= failed,
            _ => true,
        })
}

fn setup_running() -> bool {
    ipc::component_running(SETUP_MUTEX).unwrap_or(true)
}

/// Settle the outcome of the last [`apply`] and discard staged installers that
/// are no longer newer. Cheap and local; called before every check and by the
/// launcher.
pub fn reconcile(root: &Path) {
    reconcile_at(root, lifecycle::now_epoch(), setup_running());
}

fn reconcile_at(root: &Path, now: f64, setup: bool) {
    let state = updates::update_state(root);
    if state_text(&state, "channel") == Some(CHANNEL)
        && state_text(&state, "phase") == Some("applying")
        && let Some(version) = state_text(&state, "version")
    {
        let at = state.get("updatedAt").and_then(Value::as_f64).unwrap_or(0.0);
        if !newer(version) {
            record(root, version, "installed", &format!("Installed {version} automatically"), "", true);
        } else if !setup && (now - at > APPLY_GRACE || now < at) {
            let log = root.join(FOLDER).join(format!("install-{version}.log"));
            let error = fail(code::INSTALL, format!("Setup did not install {version}; see {}", log.display()));
            record_error(root, Some(version), &error, false);
        }
    }
    if let Ok(dir) = staged_dir(root, false) {
        let current = read_capped(&dir.join(MANIFEST), MAX_MANIFEST).ok().and_then(|b| Manifest::parse(&b).ok());
        if current.is_none_or(|m| !newer(&m.version)) {
            prune(&dir, None);
        }
    }
}

// ---------------------------------------------------------------------------
// Check, stage, apply

/// A verified, newer release offered by the source.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UpdateOffer {
    pub source: PathBuf,
    pub signed: Signed,
}

impl UpdateOffer {
    pub fn version(&self) -> &str {
        &self.signed.manifest.version
    }
}

/// Read and verify the source's manifest against the installation's trusted
/// keys. `Ok(None)` when it is not newer than the running build. Blocking
/// (the source may be a slow share). Records nothing.
pub fn check(source: &Path, root: &Path) -> Result<Option<UpdateOffer>, AutoUpdateError> {
    check_with(source, root, PAIR_RETRY)
}

fn check_with(source: &Path, root: &Path, retry: Duration) -> Result<Option<UpdateOffer>, AutoUpdateError> {
    let keys = TrustedKeys::load(root)?.ok_or_else(|| fail(code::CONFIG, NO_KEY))?;
    let signed = read_signed_retrying(source, &keys, retry)?;
    if !newer(&signed.manifest.version) {
        return Ok(None);
    }
    Ok(Some(UpdateOffer { source: source.to_path_buf(), signed }))
}

/// A verified installer in `<root>\.app-updates\staged`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Staged {
    pub version: String,
    pub path: PathBuf,
    pub sha256: String,
    pub size: u64,
}

impl Staged {
    fn from_manifest(dir: &Path, manifest: &Manifest) -> Self {
        Self {
            version: manifest.version.clone(),
            path: dir.join(&manifest.installer),
            sha256: manifest.sha256.clone(),
            size: manifest.size,
        }
    }
}

/// `parent\name`, refusing links and anything that is not a plain directory
/// directly under `parent`. Created only when `create`.
fn child_dir(parent: &Path, name: &str, create: bool) -> io::Result<PathBuf> {
    let path = parent.join(name);
    let unsafe_dir = || io::Error::other("Refusing a linked or non-directory update folder");
    match fs::symlink_metadata(&path) {
        Ok(meta) if meta.file_type().is_symlink() || !meta.is_dir() => Err(unsafe_dir()),
        Ok(_) if canonical(&path)?.parent() != Some(canonical(parent)?.as_path()) => Err(unsafe_dir()),
        Ok(_) => Ok(path),
        Err(e) if e.kind() == io::ErrorKind::NotFound && create => {
            fs::create_dir(&path)?;
            Ok(path)
        }
        Err(e) => Err(e),
    }
}

/// `<root>\.app-updates` (staging and setup logs).
pub fn updates_dir(root: &Path, create: bool) -> io::Result<PathBuf> {
    child_dir(root, FOLDER, create)
}

fn staged_dir(root: &Path, create: bool) -> io::Result<PathBuf> {
    child_dir(&updates_dir(root, create)?, STAGED, create)
}

/// Delete our files in the staging folder except `keep` and its manifest.
fn prune(dir: &Path, keep: Option<&str>) {
    let Ok(entries) = fs::read_dir(dir) else { return };
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        let pair = name == MANIFEST || name == SIGNATURE;
        if keep.is_some_and(|k| pair || k == name) {
            continue;
        }
        let ours = pair || INSTALLER_RE.is_match(&name) || (name.starts_with(".staging-") && name.ends_with(".tmp"));
        if ours && fs::symlink_metadata(entry.path()).is_ok_and(|m| m.is_file()) {
            let _ = fs::remove_file(entry.path());
        }
    }
}

fn discard_staged(root: &Path) {
    if let Ok(dir) = staged_dir(root, false) {
        prune(&dir, None);
    }
}

/// Open `staged` read-only with a share mode that denies writers, deleters
/// and renamers, and check its size and SHA-256. The returned handle keeps
/// the file unchangeable while it is held.
fn verify_staged(staged: &Staged) -> Result<File, AutoUpdateError> {
    let unreadable = |e: io::Error| fail(code::STAGED, format!("Cannot read the staged installer ({e})"));
    // Open the link itself, never what it points to: a staged installer is
    // always a plain file.
    let mut file = OpenOptions::new()
        .read(true)
        .share_mode(FILE_SHARE_READ.0)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT.0)
        .open(&staged.path)
        .map_err(unreadable)?;
    let meta = file.metadata().map_err(unreadable)?;
    if meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT.0 != 0 || !meta.is_file() {
        return Err(fail(code::STAGED, "The staged installer is not a plain file; it was discarded"));
    }
    let (size, digest) = digest_copy(&mut file, staged.size, io::sink()).map_err(unreadable)?;
    if size != staged.size || digest != staged.sha256 {
        return Err(fail(code::STAGED, "The staged installer no longer matches its signed manifest; it was discarded"));
    }
    Ok(file)
}

/// Copy the offered installer from the source into the staging folder (temp
/// file + atomic rename), verify its size and SHA-256, keep the verified
/// manifest pair beside it and remove any other staged installer. Records
/// `staged` or `failed`. Never runs under the security hold.
pub fn stage(offer: &UpdateOffer, root: &Path) -> Result<Staged, AutoUpdateError> {
    let result = stage_inner(offer, root);
    match &result {
        Ok(staged) => {
            record(root, &staged.version, "staged", &format!("Verified installer {} staged", staged.version), "", true)
        }
        Err(e) => record_error(root, Some(offer.version()), e, true),
    }
    result
}

fn stage_inner(offer: &UpdateOffer, root: &Path) -> Result<Staged, AutoUpdateError> {
    if security_hold(root) {
        return Err(fail(code::REFUSED, HOLD));
    }
    let manifest = &offer.signed.manifest;
    let copy_failed = |what: &str, e: &dyn std::fmt::Display| fail(code::COPY, format!("{what} ({e})"));
    let dir = staged_dir(root, true).map_err(|e| copy_failed("Cannot prepare the staging folder", &e))?;
    let staged = Staged::from_manifest(&dir, manifest);
    let same_manifest =
        read_capped(&dir.join(MANIFEST), MAX_MANIFEST).ok().as_deref() == Some(offer.signed.manifest_bytes.as_slice());
    if same_manifest && verify_staged(&staged).is_ok() {
        return Ok(staged);
    }

    let source = offer.source.join(&manifest.installer);
    let mut input = File::open(&source).map_err(|e| copy_failed(&format!("Cannot read {}", source.display()), &e))?;
    let length = input.metadata().map_err(|e| copy_failed("Cannot read the installer size", &e))?.len();
    if length != manifest.size {
        return Err(fail(
            code::INTEGRITY,
            format!(
                "{} is {length} bytes but the signed manifest says {}; it was not staged",
                manifest.installer, manifest.size
            ),
        ));
    }
    let mut temp = tempfile::Builder::new()
        .prefix(".staging-")
        .suffix(".tmp")
        .tempfile_in(&dir)
        .map_err(|e| copy_failed("Cannot create a staging file", &e))?;
    let (size, digest) = digest_copy(&mut input, manifest.size, temp.as_file_mut())
        .map_err(|e| copy_failed("Copying the installer failed", &e))?;
    if size != manifest.size || digest != manifest.sha256 {
        // The temporary copy is deleted when `temp` drops.
        return Err(fail(
            code::INTEGRITY,
            format!("{} does not match the signed size and SHA-256; it was not staged", manifest.installer),
        ));
    }
    temp.as_file().sync_all().map_err(|e| copy_failed("Cannot flush the staged installer", &e))?;
    temp.persist(&staged.path).map_err(|e| copy_failed("Cannot store the staged installer", &e.error))?;
    let options = WriteOptions { prefix: Some(".staging-"), sync: true, ..Default::default() };
    write_atomic(&dir.join(SIGNATURE), &offer.signed.signature, options)
        .and_then(|()| write_atomic(&dir.join(MANIFEST), &offer.signed.manifest_bytes, options))
        .map_err(|e| copy_failed("Cannot store the verified manifest", &e))?;
    prune(&dir, Some(&manifest.installer));
    Ok(staged)
}

/// The staged installer, if its manifest still verifies against the trusted
/// keys, it is newer than the running build and its size and SHA-256 match.
/// Local only (no source access).
pub fn find_staged(root: &Path) -> Option<Staged> {
    let keys = TrustedKeys::load(root).ok()??;
    let dir = staged_dir(root, false).ok()?;
    let signed = read_signed(&dir, &keys).ok()?;
    if !newer(&signed.manifest.version) {
        return None;
    }
    let staged = Staged::from_manifest(&dir, &signed.manifest);
    verify_staged(&staged).ok()?;
    Some(staged)
}

/// The exact setup command line for a silent in-place update of `root`.
pub fn installer_command(installer: &Path, root: &Path, log: &Path) -> Command {
    let mut command = Command::new(installer);
    for flag in ["/VERYSILENT", "/SUPPRESSMSGBOXES", "/NORESTART", "/NOMIGRATE", "/RELAUNCH"] {
        command.arg(flag);
    }
    // Inno's own parser takes `/DIR="path"`; paths cannot contain quotes.
    command.raw_arg(format!("/DIR=\"{}\"", root.display().to_string().trim_end_matches('\\')));
    command.raw_arg(format!("/LOG=\"{}\"", log.display()));
    command
        .env_remove(lifecycle::SUPERVISED_ENV)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .creation_flags(DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP);
    command
}

/// Start the staged installer silently for this installation and return
/// immediately. Setup then asks the apps to close through the per-root stop
/// event, installs, and `/RELAUNCH`es `JiraOverlay.exe` after success. The
/// staged file's hash is re-verified under a write-denying handle that is
/// held until the process has been created. Records `applying` or `failed`.
pub fn apply(staged: &Staged, root: &Path) -> Result<(), AutoUpdateError> {
    apply_with(staged, root, |command| command.spawn().map(drop))
}

fn apply_with(
    staged: &Staged,
    root: &Path,
    spawn: impl FnOnce(&mut Command) -> io::Result<()>,
) -> Result<(), AutoUpdateError> {
    if security_hold(root) {
        return Err(fail(code::REFUSED, HOLD));
    }
    // The user or IT may have switched automatic installation off since the
    // update was staged.
    let cfg = read_object(&root.join(config::FILE_NAME));
    if !matches!(settings(root, &cfg), Ok(Some(_))) {
        return Err(fail(code::REFUSED, "Automatic installation is no longer configured"));
    }
    if !newer(&staged.version) {
        return Err(fail(code::REFUSED, format!("{} is not newer than the installed {VERSION}", staged.version)));
    }
    if setup_running() {
        return Err(fail(code::REFUSED, "Setup is already running"));
    }
    let root = canonical(root).map_err(|e| fail(code::STAGED, format!("Cannot resolve the installation ({e})")))?;
    if root.to_string_lossy().contains('"') {
        return Err(fail(code::REFUSED, "Unsupported installation path"));
    }
    let dir = staged_dir(&root, false).map_err(|e| fail(code::STAGED, format!("No staging folder ({e})")))?;
    let in_place = canonical(&staged.path).is_ok_and(|p| p.parent() == Some(dir.as_path()))
        && staged.path.file_name().is_some_and(|n| n.to_string_lossy() == installer_name(&staged.version));
    if !in_place {
        return Err(fail(code::STAGED, "The installer is not in this installation's staging folder"));
    }
    let held = match verify_staged(staged) {
        Ok(file) => file,
        Err(e) => {
            prune(&dir, None);
            record_error(&root, Some(&staged.version), &e, false);
            return Err(e);
        }
    };
    let updates = updates_dir(&root, false).map_err(|e| fail(code::STAGED, format!("No update folder ({e})")))?;
    let log = updates.join(format!("install-{}.log", staged.version));
    let detail = format!("Setup started silently; log: {}", log.display());
    let failures = failures_of(&root, &staged.version);
    record_counted(&root, &staged.version, "applying", &detail, "", true, failures);
    let mut command = installer_command(&staged.path, &root, &log);
    command.current_dir(&updates);
    if let Err(e) = spawn(&mut command) {
        let error = fail(code::LAUNCH, format!("Windows could not start the staged installer ({e})"));
        record_error(&root, Some(&staged.version), &error, false);
        return Err(error);
    }
    drop(held);
    Ok(())
}

// ---------------------------------------------------------------------------
// Entry points

/// The source folder is reachable but publishes nothing: IT withdrew the
/// release (deleted `latest.json`). A staged copy is then discarded; only an
/// unreachable folder (offline) keeps it.
fn withdrawn(source: &Path) -> bool {
    source.is_dir() && fs::symlink_metadata(source.join(MANIFEST)).is_err_and(|e| e.kind() == io::ErrorKind::NotFound)
}

/// One background pass (start-up, then every [`Settings::check_every`]):
/// settle the last install, check the source and stage a verified newer
/// installer. Returns the staged update ready for [`apply`]; `Ok(None)` when
/// there is nothing to do, including when automatic installation is not
/// configured. Honours the security hold and the 6-hour failure back-off. An
/// unreachable source falls back to an already staged, still valid update; a
/// source that no longer offers a newer version discards it. Blocking: call
/// it off the UI thread.
pub fn run_cycle(root: &Path, cfg: &Config) -> Result<Option<Staged>, AutoUpdateError> {
    let Some(settings) = settings(root, cfg)? else { return Ok(None) };
    reconcile(root);
    if security_hold(root) || applying(root) {
        return Ok(None);
    }
    let now = lifecycle::now_epoch();
    match check(&settings.source, root) {
        Ok(Some(offer)) if paused_for(root, now, offer.version()) => Ok(None),
        Ok(Some(offer)) => stage(&offer, root).map(Some),
        Ok(None) => {
            discard_staged(root);
            Ok(None)
        }
        Err(e) if e.code == code::SOURCE && withdrawn(&settings.source) => {
            discard_staged(root);
            Ok(None)
        }
        Err(e) if e.code == code::SOURCE => Ok(find_staged(root).filter(|s| !paused_for(root, now, &s.version))),
        // Already backing off: the failure is on record; do not re-record
        // (and so extend) it.
        Err(_) if backing_off(root, now) => Ok(None),
        Err(e) => {
            record_error(root, None, &e, true);
            Err(e)
        }
    }
}

/// "Install now": check, stage and apply immediately, ignoring the back-off
/// and the idle rule (not the security hold). `Ok(Some(version))`: setup has
/// started and will close and relaunch the apps. `Ok(None)`: up to date.
/// Blocking: call it off the UI thread.
pub fn install_now(root: &Path, cfg: &Config) -> Result<Option<String>, AutoUpdateError> {
    let settings = settings(root, cfg)?
        .ok_or_else(|| fail(code::CONFIG, "No update source is configured for this installed copy"))?;
    if security_hold(root) {
        return Err(fail(code::REFUSED, HOLD));
    }
    reconcile(root);
    let staged = match check(&settings.source, root) {
        Ok(Some(offer)) => stage(&offer, root)?,
        Ok(None) => {
            discard_staged(root);
            return Ok(None);
        }
        Err(e) if e.code == code::SOURCE && withdrawn(&settings.source) => {
            discard_staged(root);
            return Ok(None);
        }
        Err(e) if e.code == code::SOURCE => find_staged(root).ok_or(e)?,
        Err(e) => {
            record_error(root, None, &e, true);
            return Err(e);
        }
    };
    apply(&staged, root)?;
    Ok(Some(staged.version))
}

/// Launcher hook, before any app starts: apply an update that is already
/// staged and verified. Only for a configured, installed copy with nothing of
/// it running, no security hold and no failure back-off. Never touches the
/// source. Returns the version setup is installing.
pub fn apply_at_startup(root: &Path) -> Option<String> {
    if security_hold(root) || !updates::native_install(root) {
        return None;
    }
    let running = |name: &str| ipc::component_running(name).unwrap_or(true);
    let busy = running(ipc::GUARD_MUTEX) || Role::ALL.iter().any(|role| running(role.mutex()));
    let version = startup_apply(root, busy, |command| command.spawn().map(drop))?;
    // Setup relaunches the apps once it has run. If it never gets going
    // (blocked, or killed before it started), start them normally instead of
    // leaving them closed for the whole sign-in.
    let started = Instant::now();
    while started.elapsed() < SETUP_APPEARS {
        if ipc::component_running(SETUP_MUTEX).unwrap_or(false) {
            return Some(version);
        }
        thread::sleep(Duration::from_millis(250));
    }
    let error = fail(code::LAUNCH, format!("Setup for {version} did not start"));
    record_error(root, Some(&version), &error, false);
    None
}

fn startup_apply(root: &Path, busy: bool, spawn: impl FnOnce(&mut Command) -> io::Result<()>) -> Option<String> {
    if busy || security_hold(root) || !updates::native_install(root) {
        return None;
    }
    reconcile(root);
    let cfg = read_object(&root.join(config::FILE_NAME));
    if !matches!(settings(root, &cfg), Ok(Some(_))) {
        return None;
    }
    let staged = find_staged(root)?;
    if paused_for(root, lifecycle::now_epoch(), &staged.version) {
        return None;
    }
    apply_with(&staged, root, spawn).ok()?;
    Some(staged.version)
}

/// How long the user has been idle (no keyboard or mouse input).
pub fn idle_time() -> Duration {
    let mut info = LASTINPUTINFO { cbSize: size_of::<LASTINPUTINFO>() as u32, dwTime: 0 };
    // SAFETY: `info` is a valid, correctly sized LASTINPUTINFO.
    if !unsafe { GetLastInputInfo(&mut info) }.as_bool() {
        return Duration::ZERO;
    }
    // SAFETY: no preconditions.
    let now = unsafe { GetTickCount() };
    Duration::from_millis(u64::from(now.wrapping_sub(info.dwTime)))
}

/// What the overlay should do now.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Step {
    /// Run [`run_cycle`] on a worker thread, then call [`Schedule::checked`].
    Check,
    /// Call [`apply`]; on success setup closes and relaunches the apps.
    Apply(Staged),
}

/// The overlay's timing policy: check shortly after start-up and every
/// `check_every`; apply a staged update only once the user has been idle for
/// [`IDLE_BEFORE_APPLY`] and no alert is showing. (Otherwise the launcher
/// applies it at the next start-up.)
#[derive(Debug)]
pub struct Schedule {
    check_every: Duration,
    next_check: Option<Instant>,
    checking: bool,
    staged: Option<Staged>,
}

impl Schedule {
    pub fn new(now: Instant, check_every: Duration) -> Self {
        Self { check_every, next_check: Some(now + STARTUP_CHECK_DELAY), checking: false, staged: None }
    }

    pub fn staged(&self) -> Option<&Staged> {
        self.staged.as_ref()
    }

    pub fn set_interval(&mut self, check_every: Duration) {
        if check_every != self.check_every
            && let Some(due) = self.next_check
        {
            // Move the pending check to the new interval's pace.
            self.next_check = Some(due.checked_sub(self.check_every).map_or(due, |last| last + check_every));
        }
        self.check_every = check_every;
    }

    /// Check at the next [`Schedule::poll`] ("Check for updates").
    pub fn check_now(&mut self, now: Instant) {
        if !self.checking {
            self.next_check = Some(now);
        }
    }

    /// A check is running on a worker.
    pub fn checking(&self) -> bool {
        self.checking
    }

    /// When the next check is due (`None` while one runs).
    pub fn next_check(&self) -> Option<Instant> {
        self.next_check
    }

    /// Call from a UI timer (e.g. every 30 s) with [`idle_time`].
    pub fn poll(&mut self, now: Instant, idle: Duration, alerts_showing: bool) -> Option<Step> {
        if self.checking {
            return None;
        }
        if self.staged.is_some() && idle >= IDLE_BEFORE_APPLY && !alerts_showing {
            return self.staged.take().map(Step::Apply);
        }
        if self.next_check.is_some_and(|due| now >= due) {
            self.checking = true;
            self.next_check = None;
            return Some(Step::Check);
        }
        None
    }

    /// A [`Step::Check`] finished (`run_cycle(..).ok().flatten()`).
    pub fn checked(&mut self, now: Instant, staged: Option<Staged>) {
        self.checking = false;
        self.staged = staged;
        self.next_check = Some(now + self.check_every);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ed25519_dalek::{Signer, SigningKey};

    const NEW: &str = "2099.01.01";

    fn signing(seed: u8) -> SigningKey {
        SigningKey::from_bytes(&[seed; 32])
    }

    fn public_line(key: &SigningKey) -> String {
        STANDARD.encode(key.verifying_key().to_bytes())
    }

    struct Fixture {
        _dir: tempfile::TempDir,
        root: PathBuf,
        share: PathBuf,
        key: SigningKey,
    }

    impl Fixture {
        fn new() -> Self {
            allow_any_root_for_tests();
            let dir = tempfile::tempdir().unwrap();
            let root = canonical(dir.path()).unwrap().join("app");
            let share = canonical(dir.path()).unwrap().join("share");
            fs::create_dir(&root).unwrap();
            fs::create_dir(&share).unwrap();
            // Placeholders that make the folder look installed; never executed.
            fs::write(root.join("unins000.exe"), b"placeholder").unwrap();
            fs::write(root.join("JiraOverlay.exe"), b"placeholder").unwrap();
            let key = signing(7);
            fs::write(root.join(KEY_FILE), format!("# test key\n{}\n", public_line(&key))).unwrap();
            Self { _dir: dir, root, share, key }
        }

        /// Publish `payload` as `version`, signed by `key`.
        fn publish(&self, version: &str, payload: &[u8], key: &SigningKey) -> Manifest {
            let manifest = Manifest::new(
                version,
                &hex::encode(Sha256::digest(payload)),
                payload.len() as u64,
                "2099-01-01T00:00:00Z",
            )
            .unwrap();
            fs::write(self.share.join(&manifest.installer), payload).unwrap();
            let bytes = manifest.to_bytes();
            fs::write(self.share.join(SIGNATURE), STANDARD.encode(key.sign(&bytes).to_bytes())).unwrap();
            fs::write(self.share.join(MANIFEST), bytes).unwrap();
            manifest
        }

        fn cfg(&self) -> Config {
            fields! {"updateSource": self.share.to_string_lossy()}
        }

        /// Save [`Fixture::cfg`] as the installation's config.
        fn configure(&self) {
            fs::write(self.root.join(config::FILE_NAME), serde_json::to_vec(&self.cfg()).unwrap()).unwrap();
        }

        fn state(&self) -> serde_json::Map<String, Value> {
            updates::update_state(&self.root)
        }

        fn check(&self) -> Result<Option<UpdateOffer>, AutoUpdateError> {
            check_with(&self.share, &self.root, Duration::ZERO)
        }
    }

    #[test]
    fn trusted_keys_parse_strictly() {
        let (a, b) = (signing(1), signing(2));
        let keys = TrustedKeys::parse(&format!(
            "\u{feff}# rotation\n\n{}\r\n{}\n{}\n",
            public_line(&a),
            public_line(&b),
            public_line(&a)
        ))
        .unwrap();
        assert_eq!(keys.keys().len(), 2, "rotation: several keys, duplicates folded");
        assert_eq!(TrustedKeys::parse("# nothing\n").unwrap_err().code, code::CONFIG);
        let seed = STANDARD.encode([7u8; 32]);
        assert!(TrustedKeys::parse(&format!("private:{seed}")).is_err(), "a private key file is never a key list");
        assert!(TrustedKeys::parse(&format!("{} trailing", public_line(&a))).is_err());
        assert!(TrustedKeys::parse(&STANDARD.encode([1u8; 31])).is_err());
        let mut identity = [0u8; 32];
        identity[0] = 1;
        assert!(TrustedKeys::parse(&STANDARD.encode(identity)).is_err(), "weak (small-order) keys are refused");
    }

    #[test]
    fn signatures_verify_strictly() {
        let keys = TrustedKeys::parse(&public_line(&signing(1))).unwrap();
        let message = b"{\"schema\": 1}";
        let good = STANDARD.encode(signing(1).sign(message).to_bytes());
        keys.verify(message, format!("{good}\r\n").as_bytes()).unwrap();
        assert!(keys.verify(b"{\"schema\": 2}", good.as_bytes()).is_err(), "covers the exact bytes");
        let other = STANDARD.encode(signing(2).sign(message).to_bytes());
        assert_eq!(keys.verify(message, other.as_bytes()).unwrap_err().code, code::SIGNATURE);
        assert!(keys.verify(message, b"not base64!").is_err());
        assert!(keys.verify(message, b"").is_err());
    }

    #[test]
    fn manifest_validation() {
        let sha = "a".repeat(64);
        let good = Manifest::new(NEW, &sha, 10, "2099-01-01T00:00:00Z").unwrap();
        assert_eq!(good.installer, "JiraOverlay-2099.01.01-Setup.exe");
        assert_eq!(Manifest::parse(&good.to_bytes()).unwrap(), good);
        let edit = |key: &str, value: Value| {
            let mut v: Value = serde_json::from_slice(&good.to_bytes()).unwrap();
            v[key] = value;
            Manifest::parse(&serde_json::to_vec(&v).unwrap())
        };
        for (key, value) in [
            ("schema", json!(2)),
            ("product", json!("Other")),
            ("version", json!("2026.13.01")),
            ("version", json!("v2099.01.01")),
            ("version", json!("2099.01.01-beta")),
            ("installer", json!(r"..\JiraOverlay-2099.01.01-Setup.exe")),
            ("installer", json!(r"sub\JiraOverlay-2099.01.01-Setup.exe")),
            ("installer", json!("JiraOverlay-2099.01.01-Setup.exe.exe")),
            ("installer", json!("JiraOverlay-2099.01.02-Setup.exe")),
            ("installer", json!("JiraOverlay-2099.01.01-Setup.msi")),
            ("sha256", json!("A".repeat(64))),
            ("sha256", json!("a".repeat(63))),
            ("size", json!(0)),
            ("size", json!(MAX_INSTALLER + 1)),
            ("size", json!(-1)),
            ("size", json!("10")),
            ("published", json!("yesterday")),
        ] {
            assert_eq!(edit(key, value.clone()).unwrap_err().code, code::MANIFEST, "{key} = {value}");
        }
        assert!(Manifest::parse(b"[]").is_err());
        assert!(Manifest::parse(&vec![b' '; MAX_MANIFEST as usize + 1]).is_err());
        assert!(edit("extra", json!("ignored")).is_ok(), "unknown signed fields are ignored");
    }

    #[test]
    fn check_accepts_only_signed_newer_manifests() {
        let f = Fixture::new();
        assert_eq!(f.check().unwrap_err().code, code::SOURCE, "nothing published yet");
        f.publish(NEW, b"installer v1", &f.key);
        let offer = f.check().unwrap().unwrap();
        assert_eq!(offer.version(), NEW);

        f.publish(VERSION, b"same", &f.key);
        assert_eq!(f.check().unwrap(), None, "the running version is not an update");
        f.publish("2001.01.01", b"old", &f.key);
        assert_eq!(f.check().unwrap(), None, "an older signed manifest is not a downgrade");

        f.publish(NEW, b"installer v1", &signing(9));
        assert_eq!(f.check().unwrap_err().code, code::SIGNATURE, "wrong key");
        f.publish(NEW, b"installer v1", &f.key);
        let mut bytes = fs::read(f.share.join(MANIFEST)).unwrap();
        bytes.push(b' ');
        fs::write(f.share.join(MANIFEST), &bytes).unwrap();
        assert_eq!(f.check().unwrap_err().code, code::SIGNATURE, "any change to the signed bytes");
        fs::remove_file(f.share.join(SIGNATURE)).unwrap();
        assert_eq!(f.check().unwrap_err().code, code::SIGNATURE, "unsigned");

        // Rotation: a second trusted key verifies too.
        let next = signing(8);
        fs::write(f.root.join(KEY_FILE), format!("{}\n{}\n", public_line(&f.key), public_line(&next))).unwrap();
        f.publish(NEW, b"installer v1", &next);
        assert!(f.check().unwrap().is_some());

        fs::remove_file(f.root.join(KEY_FILE)).unwrap();
        assert_eq!(f.check().unwrap_err().code, code::CONFIG, "no key file: never trusted");
        assert_eq!(check_with(&f.share.join("missing"), &f.root, Duration::ZERO).unwrap_err().code, code::CONFIG);
    }

    #[test]
    fn stage_copies_verifies_and_keeps_only_the_newest() {
        let f = Fixture::new();
        f.publish(NEW, b"installer v1", &f.key);
        let first = stage(&f.check().unwrap().unwrap(), &f.root).unwrap();
        assert_eq!(fs::read(&first.path).unwrap(), b"installer v1");
        assert!(first.path.starts_with(f.root.join(FOLDER).join(STAGED)), "app-owned folder, never %TEMP%");
        assert_eq!(f.state()["phase"], "staged");
        assert_eq!(find_staged(&f.root), Some(first.clone()));
        assert_eq!(stage(&f.check().unwrap().unwrap(), &f.root).unwrap(), first, "already staged: no re-copy");

        f.publish("2099.02.01", b"installer v2", &f.key);
        let second = stage(&f.check().unwrap().unwrap(), &f.root).unwrap();
        assert!(!first.path.exists(), "older staged installers are removed");
        let names: Vec<String> = fs::read_dir(second.path.parent().unwrap())
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(names.len(), 3, "{names:?}");
        assert_eq!(find_staged(&f.root).unwrap().version, "2099.02.01");
    }

    #[test]
    fn tampered_installers_are_never_staged() {
        let f = Fixture::new();
        f.publish(NEW, b"installer v1", &f.key);
        let offer = f.check().unwrap().unwrap();
        fs::write(f.share.join(installer_name(NEW)), b"installer v2").unwrap();
        let error = stage(&offer, &f.root).unwrap_err();
        assert_eq!(error.code, code::INTEGRITY, "same size, different bytes");
        fs::write(f.share.join(installer_name(NEW)), b"evil").unwrap();
        assert_eq!(stage(&offer, &f.root).unwrap_err().code, code::INTEGRITY, "different size");
        let dir = f.root.join(FOLDER).join(STAGED);
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 0, "no staged or temporary file is left");
        assert_eq!(find_staged(&f.root), None);
        let state = f.state();
        assert_eq!((state["phase"].as_str(), state["code"].as_str()), (Some("failed"), Some(code::INTEGRITY)));
        assert!(backing_off(&f.root, lifecycle::now_epoch()));
        assert!(!backing_off(&f.root, lifecycle::now_epoch() + FAILURE_BACKOFF.as_secs_f64() + 1.0));
        assert_eq!(run_cycle(&f.root, &f.cfg()).unwrap(), None, "backs off for 6 hours");
        f.publish("2099.03.01", b"fixed", &f.key);
        let fixed = run_cycle(&f.root, &f.cfg()).unwrap().expect("a newer fixed release is not held back");
        assert_eq!(fixed.version, "2099.03.01");
    }

    #[test]
    fn security_hold_blocks_staging_and_applying() {
        let f = Fixture::new();
        f.publish(NEW, b"installer v1", &f.key);
        let offer = f.check().unwrap().unwrap();
        let staged = stage(&offer, &f.root).unwrap();
        fs::write(f.root.join(crate::SECURITY_HOLD), b"held").unwrap();
        assert_eq!(stage(&offer, &f.root).unwrap_err().code, code::REFUSED);
        let mut spawned = false;
        let error = apply_with(&staged, &f.root, |_| {
            spawned = true;
            Ok(())
        })
        .unwrap_err();
        assert_eq!(error.code, code::REFUSED);
        assert!(!spawned);
        assert_eq!(run_cycle(&f.root, &f.cfg()).unwrap(), None);
        assert_eq!(install_now(&f.root, &f.cfg()).unwrap_err().code, code::REFUSED);
        assert_eq!(apply_at_startup(&f.root), None);
        assert_eq!(f.state()["phase"], "staged", "refusals are not recorded as failures");
    }

    #[test]
    fn apply_reverifies_and_starts_setup_with_the_documented_flags() {
        let f = Fixture::new();
        f.publish(NEW, b"installer v1", &f.key);
        let staged = stage(&f.check().unwrap().unwrap(), &f.root).unwrap();
        let never = |_: &mut Command| -> io::Result<()> { panic!("not configured: setup must not start") };
        assert_eq!(apply_with(&staged, &f.root, never).unwrap_err().code, code::REFUSED);
        f.configure();
        let mut seen = None;
        apply_with(&staged, &f.root, |command| {
            // While setup starts, nobody can rewrite or rename the verified file.
            assert!(OpenOptions::new().write(true).open(&staged.path).is_err());
            assert!(fs::rename(&staged.path, staged.path.with_extension("old")).is_err());
            // Windows opens an image for read + execute sharing read/delete.
            OpenOptions::new()
                .access_mode(0x0001 | 0x0020)
                .share_mode(0x0001 | 0x0004)
                .open(&staged.path)
                .expect("process creation can still open the image");
            let args: Vec<String> = command.get_args().map(|a| a.to_string_lossy().into_owned()).collect();
            seen = Some((command.get_program().to_owned(), args, command.get_current_dir().map(Path::to_path_buf)));
            Ok(())
        })
        .unwrap();
        let (program, args, cwd) = seen.unwrap();
        assert_eq!(Path::new(&program), staged.path);
        let log = f.root.join(FOLDER).join(format!("install-{NEW}.log"));
        assert_eq!(
            args,
            [
                "/VERYSILENT".to_owned(),
                "/SUPPRESSMSGBOXES".into(),
                "/NORESTART".into(),
                "/NOMIGRATE".into(),
                "/RELAUNCH".into(),
                format!("/DIR=\"{}\"", f.root.display()),
                format!("/LOG=\"{}\"", log.display()),
            ]
        );
        assert_eq!(cwd, Some(f.root.join(FOLDER)));
        assert_eq!(f.state()["phase"], "applying");

        let error = apply_with(&staged, &f.root, |_| Err(io::Error::other("blocked by policy"))).unwrap_err();
        assert_eq!(error.code, code::LAUNCH);
        assert_eq!(f.state()["notified"], false, "a failed install is reported once");
    }

    #[test]
    fn apply_discards_a_staged_installer_that_changed() {
        let f = Fixture::new();
        f.configure();
        f.publish(NEW, b"installer v1", &f.key);
        let staged = stage(&f.check().unwrap().unwrap(), &f.root).unwrap();
        fs::write(&staged.path, b"installer v2").unwrap();
        assert_eq!(find_staged(&f.root), None);
        let error = apply_with(&staged, &f.root, |_| panic!("never started")).unwrap_err();
        assert_eq!(error.code, code::STAGED);
        assert!(!staged.path.exists());
        assert_eq!(f.state()["code"], code::STAGED);

        let elsewhere = Staged { path: f.share.join(installer_name(NEW)), ..staged.clone() };
        assert_eq!(apply_with(&elsewhere, &f.root, |_| panic!("never started")).unwrap_err().code, code::STAGED);
        let old = Staged { version: VERSION.into(), ..staged };
        assert_eq!(apply_with(&old, &f.root, |_| panic!("never started")).unwrap_err().code, code::REFUSED);
    }

    #[test]
    fn staged_manifest_must_still_verify() {
        let f = Fixture::new();
        f.publish(NEW, b"installer v1", &f.key);
        stage(&f.check().unwrap().unwrap(), &f.root).unwrap();
        let staged_manifest = f.root.join(FOLDER).join(STAGED).join(MANIFEST);
        let original = fs::read(&staged_manifest).unwrap();
        let mut edited = original.clone();
        edited.push(b'\n');
        fs::write(&staged_manifest, edited).unwrap();
        assert_eq!(find_staged(&f.root), None, "a local edit breaks the signature");
        fs::write(&staged_manifest, original).unwrap();
        assert!(find_staged(&f.root).is_some());
        fs::write(f.root.join(KEY_FILE), format!("{}\n", public_line(&signing(3)))).unwrap();
        assert_eq!(find_staged(&f.root), None, "a key no longer trusted");
    }

    #[test]
    fn reconcile_settles_the_last_install() {
        let f = Fixture::new();
        let applying = |version: &str, at: f64| {
            let extra = fields! {"channel": CHANNEL, "code": "", "updatedAt": at};
            updates::record_update_with(&f.root, version, "applying", "", true, extra).unwrap();
        };
        let now = lifecycle::now_epoch();
        applying(NEW, now - 60.0);
        reconcile_at(&f.root, now, false);
        assert_eq!(f.state()["phase"], "applying", "setup may still be starting");
        applying(NEW, now - APPLY_GRACE - 1.0);
        reconcile_at(&f.root, now, true);
        assert_eq!(f.state()["phase"], "applying", "setup is still running");
        reconcile_at(&f.root, now, false);
        let state = f.state();
        assert_eq!((state["phase"].as_str(), state["code"].as_str()), (Some("failed"), Some(code::INSTALL)));
        assert_eq!(state["notified"], false);

        applying(VERSION, now - 5.0);
        let dir = f.root.join(FOLDER).join(STAGED);
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join(installer_name("2001.01.01")), b"old").unwrap();
        reconcile_at(&f.root, now, false);
        assert_eq!(f.state()["phase"], "installed");
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 0, "installed or older staged files are removed");
    }

    #[test]
    fn settings_and_sources() {
        let f = Fixture::new();
        let none = Config::new();
        assert_eq!(settings(&f.root, &none).unwrap(), None, "no source: notify-only as before");
        fs::write(f.root.join(PRESET_FILE), format!("\u{feff}{}\r\n", f.share.display())).unwrap();
        let preset = settings(&f.root, &none).unwrap().unwrap();
        assert_eq!((preset.source.as_path(), preset.check_every), (f.share.as_path(), CHECK_EVERY));
        let off = fields! {"updateSource": ""};
        assert_eq!(settings(&f.root, &off).unwrap(), None, "an empty setting overrides the preset");
        let custom = fields! {"updateSource": r"\\server\share\Jira Overlay", "updateCheckHours": 1};
        let s = settings(&f.root, &custom).unwrap().unwrap();
        assert_eq!(
            (s.source, s.check_every),
            (PathBuf::from(r"\\server\share\Jira Overlay"), Duration::from_secs(3600))
        );
        assert_eq!(check_interval(&fields! {"updateCheckHours": 0.01}), Duration::from_secs(900));
        assert_eq!(check_interval(&fields! {"updateCheckHours": "x"}), CHECK_EVERY);
        assert_eq!(settings(&f.root, &fields! {"updateSource": "share"}).unwrap_err().code, code::CONFIG);
        assert_eq!(settings(&f.root, &fields! {"updateSource": 5}).unwrap_err().code, code::CONFIG);

        fs::remove_file(f.root.join(KEY_FILE)).unwrap();
        assert_eq!(settings(&f.root, &none).unwrap_err().code, code::CONFIG, "a source without a key");
        fs::remove_file(f.root.join("unins000.exe")).unwrap();
        assert_eq!(settings(&f.root, &none).unwrap(), None, "portable folders are never auto-updated");
    }

    #[test]
    fn source_paths() {
        for good in [r"\\server\share\Tools\Jira Overlay", r"\\server\share", r"X:\Tools\Jira Overlay", r"C:\"] {
            assert!(parse_source(good).is_some(), "{good}");
        }
        for bad in [
            "relative",
            r"C:relative",
            r"\rooted",
            r"\\server\share\..\other",
            r"I:\x\..\y",
            r"\\?\C:\x",
            r"\\.\pipe\x",
            "I:/x",
            r"I:\x*",
            "I:\\x\n",
            "https://example.invalid/x",
        ] {
            assert!(parse_source(bad).is_none(), "{bad}");
        }
    }

    #[test]
    fn run_cycle_stages_falls_back_offline_and_follows_withdrawals() {
        let f = Fixture::new();
        assert_eq!(run_cycle(&f.root, &Config::new()).unwrap(), None, "unconfigured");
        assert_eq!(run_cycle(&f.root, &f.cfg()).unwrap(), None, "nothing published (not an error)");
        assert!(f.state().is_empty(), "an unreachable source is not recorded");
        f.publish(NEW, b"installer v1", &f.key);
        let staged = run_cycle(&f.root, &f.cfg()).unwrap().unwrap();
        assert_eq!(staged.version, NEW);

        let offline = fields! {"updateSource": f.share.join("offline").to_string_lossy()};
        assert_eq!(run_cycle(&f.root, &offline).unwrap(), Some(staged.clone()), "offline: the staged update stays");

        f.publish("2001.01.01", b"withdrawn", &f.key);
        assert_eq!(run_cycle(&f.root, &f.cfg()).unwrap(), None);
        assert!(!staged.path.exists(), "a withdrawn release is not installed later");

        f.publish(NEW, b"installer v1", &signing(9));
        assert_eq!(run_cycle(&f.root, &f.cfg()).unwrap_err().code, code::SIGNATURE);
        assert_eq!(f.state()["code"], code::SIGNATURE);
        assert_eq!(run_cycle(&f.root, &f.cfg()).unwrap(), None, "backing off");
    }

    #[test]
    fn deleting_the_release_withdraws_a_staged_copy() {
        let f = Fixture::new();
        f.publish(NEW, b"installer v1", &f.key);
        let staged = run_cycle(&f.root, &f.cfg()).unwrap().unwrap();
        fs::remove_file(f.share.join(MANIFEST)).unwrap();
        assert_eq!(run_cycle(&f.root, &f.cfg()).unwrap(), None);
        assert!(!staged.path.exists(), "a release IT deleted from the share is not installed later");
        assert_eq!(install_now(&f.root, &f.cfg()).unwrap(), None);
    }

    #[test]
    fn a_version_that_keeps_failing_is_not_retried_for_ever() {
        let f = Fixture::new();
        f.publish(NEW, b"installer v1", &f.key);
        // From each check, not once: writing the records can take over a second.
        let later = || lifecycle::now_epoch() + FAILURE_BACKOFF.as_secs_f64() + 1.0;
        for attempt in 1..=MAX_ATTEMPTS {
            assert!(!paused_for(&f.root, later(), NEW), "attempt {attempt} is allowed after the back-off");
            record_counted(&f.root, NEW, "applying", "", "", true, failures_of(&f.root, NEW));
            record_error(&f.root, Some(NEW), &fail(code::INSTALL, "x"), false);
            assert_eq!(failures_of(&f.root, NEW), attempt);
        }
        assert!(paused_for(&f.root, later(), NEW), "stopped after {MAX_ATTEMPTS} failed installs");
        assert!(!paused_for(&f.root, later(), "2099.02.01"), "a newer release still installs");
        updates::mark_notified(&f.root).unwrap();
        assert_eq!(failures_of(&f.root, NEW), MAX_ATTEMPTS, "reporting the failure keeps the count");
        assert_eq!(f.state()["notified"], true);
    }

    #[test]
    fn startup_applies_only_a_configured_verified_update_when_idle() {
        let f = Fixture::new();
        f.publish(NEW, b"installer v1", &f.key);
        stage(&f.check().unwrap().unwrap(), &f.root).unwrap();
        let never = |_: &mut Command| -> io::Result<()> { panic!("must not start setup") };
        assert_eq!(startup_apply(&f.root, false, never), None, "no source configured: notify-only");
        let config = f.root.join(config::FILE_NAME);
        fs::write(&config, serde_json::to_vec(&f.cfg()).unwrap()).unwrap();
        assert_eq!(startup_apply(&f.root, true, never), None, "apps already running");
        let mut started = false;
        let version = startup_apply(&f.root, false, |_| {
            started = true;
            Ok(())
        });
        assert_eq!((version.as_deref(), started), (Some(NEW), true));
        assert_eq!(startup_apply(&f.root, false, never), None, "an unsettled install is never started twice");
        assert_eq!(run_cycle(&f.root, &f.cfg()).unwrap(), None);
        record_error(&f.root, Some(NEW), &fail(code::INSTALL, "x"), false);
        assert_eq!(startup_apply(&f.root, false, never), None, "back-off after a failed install");
        fs::write(&config, br#"{"updateSource": ""}"#).unwrap();
        record(&f.root, NEW, "staged", "", "", true);
        assert_eq!(startup_apply(&f.root, false, never), None, "opted out");
    }

    #[test]
    fn schedule_policy() {
        let start = Instant::now();
        let mut s = Schedule::new(start, CHECK_EVERY);
        let idle = IDLE_BEFORE_APPLY;
        assert_eq!(s.poll(start, idle, false), None, "start-up check after a short delay");
        assert_eq!(s.poll(start + STARTUP_CHECK_DELAY, Duration::ZERO, false), Some(Step::Check));
        assert_eq!(s.poll(start + STARTUP_CHECK_DELAY, idle, false), None, "one check at a time");
        let staged = Staged { version: NEW.into(), path: PathBuf::from("x"), sha256: String::new(), size: 1 };
        let t = start + Duration::from_secs(60);
        s.checked(t, Some(staged.clone()));
        assert_eq!(s.staged(), Some(&staged));
        assert_eq!(s.poll(t, idle - Duration::from_secs(1), false), None, "user active");
        assert_eq!(s.poll(t, idle, true), None, "an alert is showing");
        assert_eq!(s.poll(t, idle, false), Some(Step::Apply(staged)));
        assert_eq!(s.poll(t, idle, false), None, "applied once");
        assert_eq!(s.poll(t + CHECK_EVERY, Duration::ZERO, false), Some(Step::Check), "then every 3 hours");
        s.set_interval(Duration::from_secs(3600));
        s.checked(t + CHECK_EVERY, None);
        assert_eq!(s.poll(t + CHECK_EVERY + Duration::from_secs(3600), Duration::ZERO, false), Some(Step::Check));
        let _ = idle_time();
    }
}
