//! Update checks. Without an IT update folder: notify-only GitHub checks
//! 15 s after start, then every 6 hours, plus "Check for updates" on demand;
//! nothing is ever downloaded or run, and a confirmed update opens only the
//! version-bound release page. With one ([`ShareUi`]): signed releases from
//! that folder install automatically.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use jo_core::autoupdate::{self, Schedule, Staged, Step};
use jo_core::config::{self, Config};
use jo_core::updates;
use serde_json::Value;

use crate::notify::{Kind, Line, Notice, Target, Tone};
use crate::platform::Platform;
use crate::util;

pub const FIRST_CHECK: Duration = Duration::from_secs(15);
pub const RECHECK: Duration = Duration::from_secs(6 * 60 * 60);
pub const REPORT_PREVIOUS_AFTER: Duration = Duration::from_secs(2);

/// Looks up the newest published version newer than this build.
pub type LatestRelease = Arc<dyn Fn() -> Result<Option<String>, String> + Send + Sync>;

/// The real check: public GitHub releases, no Jira credentials involved.
pub fn github() -> LatestRelease {
    Arc::new(|| {
        let client = updates::GitHub::new().map_err(|e| e.0)?;
        updates::latest_release(&client, jo_core::REPOSITORY, jo_core::VERSION)
            .map(|found| found.map(|r| r.version))
            .map_err(|e| e.0)
    })
}

pub struct UpdateUi {
    pub release: Option<String>,
    pub status: String,
    pub busy: bool,
    notice: Option<String>,
    pub next_check: Option<Instant>,
}

impl UpdateUi {
    pub fn new(now: Instant) -> Self {
        Self {
            release: None,
            status: "Updates have not been checked yet".into(),
            busy: false,
            notice: None,
            next_check: Some(now + FIRST_CHECK),
        }
    }

    /// "Open update download" is enabled only with a release and no check running.
    pub fn can_open(&self) -> bool {
        self.release.is_some() && !self.busy
    }

    /// Start a check; true when the caller should run the lookup.
    pub fn begin(&mut self, manual: bool, cfg: &Config, now: Instant) -> bool {
        if self.busy {
            return false;
        }
        self.next_check = None;
        if !manual && !config::truthy(cfg, "checkForUpdates", true) {
            self.next_check = Some(now + RECHECK);
            return false;
        }
        self.busy = true;
        self.status = "Checking for updates…".into();
        true
    }

    /// A check finished. A background check that found a version not
    /// announced yet returns its notification card.
    pub fn finished(
        &mut self,
        release: Option<String>,
        error: Option<String>,
        manual: bool,
        cfg: &Config,
        now: Instant,
        platform: &dyn Platform,
    ) -> Option<Notice> {
        self.busy = false;
        self.release = release.clone();
        let text = match (&error, &release) {
            (Some(e), _) => format!("Update check unavailable: {}", util::take_chars(e, 180)),
            (None, Some(v)) => format!("Version {v} is available"),
            (None, None) => format!("No newer published release (installed {})", jo_core::VERSION),
        };
        self.status = text.clone();
        self.next_check = Some(now + RECHECK);
        if manual {
            platform.info("Application updates", &text);
        } else if let Some(v) = release
            && self.notice.as_ref() != Some(&v)
        {
            self.notice = Some(v.clone());
            if config::truthy(cfg, "notificationsEnabled", true) {
                let lines = vec![Line::text(text, Tone::Plain), Line::text("Open Settings to update", Tone::Dim)];
                return Some(Notice::new(
                    Kind::Update,
                    "Update available",
                    lines,
                    Target::Settings,
                    format!("update:{v}"),
                ));
            }
        }
        None
    }

    /// "Open update download". `automatic` never acts: background checks
    /// only ever announce.
    pub fn open_download(&mut self, root: &Path, automatic: bool, platform: &dyn Platform) {
        let Some(version) = self.release.clone() else { return };
        if self.busy || automatic {
            return;
        }
        if updates::source_checkout(root) {
            platform.info(
                "Git checkout",
                "Close both apps and use git pull --ff-only to update this checkout. Automatic updates never overwrite Git working files.",
            );
            return;
        }
        let page = match updates::release_page(&version) {
            Ok(page) => page,
            Err(e) => return self.failed(&e.0, false, root, platform),
        };
        if !platform.ask_yes_no(
            "Application update",
            "Open the release page? Download and run the reviewed installer manually under your IT policy. The app will not execute downloads or restart automatically.",
        ) {
            return;
        }
        if !platform.open_url(&page) {
            return self.failed("Windows could not open the release page", false, root, platform);
        }
        self.status = "Release page opened. Installation requires explicit user/IT approval.".into();
    }

    pub fn failed(&mut self, detail: &str, record: bool, root: &Path, platform: &dyn Platform) {
        let detail = if detail.contains("[JIRA-") { detail.to_owned() } else { format!("[JIRA-U100] {detail}") };
        self.busy = false;
        self.status = format!("Update failed: {detail}");
        if record && let Some(version) = &self.release {
            let _ = updates::record_update(root, version, "failed", &detail, true);
        }
        platform.error("Application update", &detail);
    }

    /// A failed update recorded by an earlier run is reported exactly once.
    pub fn report_previous(&mut self, root: &Path, platform: &dyn Platform) {
        let previous = updates::update_state(root);
        let failed = previous.get("phase").and_then(Value::as_str) == Some("failed");
        if !failed || util::truthy(previous.get("notified")) {
            return;
        }
        let detail = previous.get("detail").and_then(Value::as_str).unwrap_or("Update failed").to_owned();
        // Keep the share updater's fields: they carry its failure back-off.
        let _ = updates::mark_notified(root);
        self.failed(&detail, false, root, platform);
    }
}

/// How often the overlay asks the share schedule what to do.
pub const SHARE_POLL: Duration = Duration::from_secs(30);

/// Outcome of a share check run on a worker.
#[derive(Debug)]
pub struct ShareChecked {
    /// The source in use; `Ok(None)`: none configured.
    pub source: Result<Option<PathBuf>, String>,
    pub staged: Result<Option<Staged>, String>,
}

/// Run one share check (blocking: call off the UI thread).
pub fn share_check(root: &Path, cfg: &Config) -> ShareChecked {
    let source = autoupdate::settings(root, cfg).map(|s| s.map(|s| s.source)).map_err(|e| e.to_string());
    let staged = match &source {
        Ok(Some(_)) => autoupdate::run_cycle(root, cfg).map_err(|e| e.to_string()),
        _ => Ok(None),
    };
    ShareChecked { source, staged }
}

/// Signed automatic updates from the IT share (`jo_core::autoupdate`):
/// checked on the configured interval, installed once the user has been
/// away for 10 minutes (or at the next start-up), or straight away with
/// "Install now". While a share is configured, GitHub notices are
/// suppressed: only releases IT published to the share are offered.
pub struct ShareUi {
    schedule: Schedule,
    next_poll: Instant,
    /// The source in use, once known.
    pub source: Option<PathBuf>,
    /// A configured source or key file that cannot be used.
    pub problem: Option<String>,
    pub status: String,
    /// Checking, applying or installing on a worker.
    pub busy: bool,
    /// The running check was asked for by the user.
    manual: bool,
}

impl ShareUi {
    pub fn new(root: &Path, cfg: &Config, now: Instant) -> Self {
        let (source, problem) = match autoupdate::settings(root, cfg) {
            Ok(s) => (s.map(|s| s.source), None),
            Err(e) => (None, Some(e.to_string())),
        };
        let status = match &problem {
            Some(p) => format!("Automatic updates unavailable: {}", util::take_chars(p, 180)),
            None => "Not checked yet".into(),
        };
        Self {
            schedule: Schedule::new(now, autoupdate::check_interval(cfg)),
            next_poll: now + autoupdate::STARTUP_CHECK_DELAY,
            source,
            problem,
            status,
            busy: false,
            manual: false,
        }
    }

    /// A share is configured: it, not GitHub, decides what is offered.
    pub fn active(&self) -> bool {
        self.source.is_some() || self.problem.is_some()
    }

    /// An update is staged and will install when the user is away.
    pub fn staged(&self) -> Option<&str> {
        self.schedule.staged().map(|s| s.version.as_str())
    }

    pub fn next_due(&self) -> Instant {
        self.next_poll
    }

    /// "Check for updates" with a share configured.
    pub fn check_now(&mut self, now: Instant) {
        if !self.busy {
            self.manual = true;
            self.schedule.check_now(now);
            self.next_poll = now;
        }
    }

    /// Ask the schedule what to do (at most every [`SHARE_POLL`]).
    pub fn poll(&mut self, now: Instant, cfg: &Config, idle: impl FnOnce() -> Duration, busy_ui: bool) -> Option<Step> {
        if self.busy || now < self.next_poll {
            return None;
        }
        self.next_poll = now + SHARE_POLL;
        self.schedule.set_interval(autoupdate::check_interval(cfg));
        let step = self.schedule.poll(now, idle(), busy_ui);
        match &step {
            Some(Step::Check) => {
                self.busy = true;
                self.status = "Checking the update folder…".into();
            }
            Some(Step::Apply(staged)) => {
                self.busy = true;
                self.status = format!("Installing {}…", staged.version);
            }
            None => {}
        }
        step
    }

    /// A check finished. A manual check reports its outcome.
    pub fn checked(&mut self, now: Instant, outcome: ShareChecked, platform: &dyn Platform) {
        self.busy = false;
        let manual = std::mem::take(&mut self.manual);
        (self.source, self.problem) = match outcome.source {
            Ok(source) => (source, None),
            Err(e) => (None, Some(e)),
        };
        let staged = outcome.staged.as_ref().ok().cloned().flatten();
        self.status = match (&self.problem, &outcome.staged, &staged) {
            (Some(p), _, _) => format!("Automatic updates unavailable: {}", util::take_chars(p, 180)),
            (None, Err(e), _) => format!("Update failed: {}", util::take_chars(e, 180)),
            (None, Ok(_), Some(s)) => format!("Version {} is ready; it installs when you're away", s.version),
            (None, Ok(_), None) => format!("Up to date (installed {})", jo_core::VERSION),
        };
        self.schedule.checked(now, staged);
        if manual && self.active() {
            platform.info("Application updates", &self.status);
        }
    }

    /// Applying or "Install now" finished. `Ok(Some(v))`: setup is running
    /// and will close and relaunch the apps.
    pub fn installed(&mut self, outcome: Result<Option<String>, String>, platform: &dyn Platform) {
        self.busy = false;
        match outcome {
            Ok(Some(v)) => self.status = format!("Installing {v}; Jira Overlay restarts in a moment"),
            Ok(None) => {
                self.status = format!("Up to date (installed {})", jo_core::VERSION);
                platform.info("Application updates", &self.status);
            }
            Err(e) => {
                self.status = format!("Update failed: {}", util::take_chars(&e, 180));
                platform.error("Application update", &e);
            }
        }
    }

    /// "Install now": the caller runs [`autoupdate::install_now`] on a worker.
    pub fn begin_install(&mut self) -> bool {
        if self.busy || self.source.is_none() {
            return false;
        }
        self.busy = true;
        self.status = "Checking and installing…".into();
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::FakePlatform;
    use serde_json::json;

    fn cfg(v: Value) -> Config {
        v.as_object().unwrap().clone()
    }

    #[test]
    fn schedule_and_manual_check() {
        let now = Instant::now();
        let p = FakePlatform::default();
        let mut u = UpdateUi::new(now);
        assert_eq!(u.next_check, Some(now + FIRST_CHECK), "first check 15 s after start");
        assert!(!u.can_open());
        assert!(u.begin(true, &cfg(json!({})), now));
        assert_eq!(u.status, "Checking for updates…");
        assert!(!u.begin(true, &cfg(json!({})), now), "one check at a time");
        u.finished(Some("2099.01.01".into()), None, true, &cfg(json!({})), now, &p);
        assert!(u.status.contains("2099.01.01") && u.can_open());
        assert_eq!(u.next_check, Some(now + RECHECK), "then every 6 hours");
        assert_eq!(
            p.with(|r| r.messages.clone()),
            [("Application updates".into(), "Version 2099.01.01 is available".into())]
        );

        let off = cfg(json!({"checkForUpdates": false}));
        assert!(!u.begin(false, &off, now), "background checks honour the opt-out");
        assert_eq!(u.next_check, Some(now + RECHECK));
        assert!(u.begin(true, &off, now), "a manual check still runs");
        u.finished(None, Some("offline".into()), false, &off, now, &p);
        assert_eq!(u.status, "Update check unavailable: offline");
        u.finished(None, None, false, &off, now, &p);
        assert_eq!(u.status, format!("No newer published release (installed {})", jo_core::VERSION));
    }

    #[test]
    fn background_notice_once_per_version() {
        let now = Instant::now();
        let p = FakePlatform::default();
        let mut u = UpdateUi::new(now);
        let cards: Vec<Notice> = (0..2)
            .filter_map(|_| u.finished(Some("2099.01.01".into()), None, false, &cfg(json!({})), now, &p))
            .collect();
        assert_eq!(cards.len(), 1, "announced once");
        assert_eq!(
            cards[0].text(),
            "Update available
Version 2099.01.01 is available
Open Settings to update"
        );
        assert_eq!(cards[0].target, Target::Settings);
        let mut u = UpdateUi::new(now);
        let off = cfg(json!({"notificationsEnabled": false}));
        assert!(u.finished(Some("2099.01.02".into()), None, false, &off, now, &p).is_none());
        assert!(p.with(|r| r.messages.is_empty()), "never a dialog for a background check");
    }

    #[test]
    fn opening_the_download_is_confirmed_and_bound_to_the_version() {
        let dir = tempfile::tempdir().unwrap();
        let p = FakePlatform::default();
        *p.answer.lock().unwrap() = true;
        let mut u = UpdateUi::new(Instant::now());
        u.release = Some("2099.01.01".into());
        u.open_download(dir.path(), true, &p);
        assert!(p.with(|r| r.urls.is_empty() && r.questions.is_empty()), "background checks never open anything");
        u.open_download(dir.path(), false, &p);
        assert_eq!(
            p.with(|r| r.urls.clone()),
            [format!("https://github.com/{}/releases/tag/v2099.01.01", jo_core::REPOSITORY)]
        );
        assert!(u.status.starts_with("Release page opened"));
        *p.answer.lock().unwrap() = false;
        u.open_download(dir.path(), false, &p);
        assert_eq!(p.with(|r| r.urls.len()), 1, "declining causes no action");
        *p.answer.lock().unwrap() = true;
        u.release = Some("2099.01.02".into());
        u.open_download(dir.path(), false, &p);
        assert!(p.with(|r| r.urls.last().unwrap().ends_with("/v2099.01.02")));

        u.release = Some("../../evil".into());
        u.open_download(dir.path(), false, &p);
        assert!(u.status.starts_with("Update failed: [JIRA-U100]"), "{}", u.status);

        std::fs::create_dir(dir.path().join(".git")).unwrap();
        u.release = Some("2099.01.03".into());
        u.open_download(dir.path(), false, &p);
        assert!(p.with(|r| r.messages.iter().any(|(_, m)| m.contains("git pull --ff-only"))));
        assert_eq!(p.with(|r| r.urls.len()), 2, "source checkouts get instructions, not a browser");
    }

    #[test]
    fn previous_failure_is_reported_once() {
        let dir = tempfile::tempdir().unwrap();
        updates::record_update(dir.path(), "2099.01.01", "failed", "disk full", false).unwrap();
        let p = FakePlatform::default();
        let mut u = UpdateUi::new(Instant::now());
        u.report_previous(dir.path(), &p);
        assert_eq!(u.status, "Update failed: [JIRA-U100] disk full");
        assert_eq!(p.with(|r| r.messages.len()), 1);
        u.report_previous(dir.path(), &p);
        assert_eq!(p.with(|r| r.messages.len()), 1, "reported once");
        assert_eq!(updates::update_state(dir.path())["notified"], true);
    }
    #[test]
    fn share_updates_check_then_install_only_when_away() {
        jo_core::autoupdate::allow_any_root_for_tests();
        let dir = tempfile::tempdir().unwrap();
        let (root, share) = (dir.path().join("app"), dir.path().join("share"));
        std::fs::create_dir(&root).unwrap();
        std::fs::create_dir(&share).unwrap();
        // Placeholders that make the folder look installed; never executed.
        std::fs::write(root.join("unins000.exe"), b"placeholder").unwrap();
        std::fs::write(root.join("JiraOverlay.exe"), b"placeholder").unwrap();
        let key = ed25519_dalek::SigningKey::from_bytes(&[5; 32]);
        std::fs::write(root.join("update-signing.pub"), jo_release::public_line(&key)).unwrap();
        let installer = dir.path().join("JiraOverlay-2099.01.01-Setup.exe");
        std::fs::write(&installer, b"installer").unwrap();
        jo_release::publish(&installer, &key, &share, "2099-01-01T00:00:00Z").unwrap();

        let off = cfg(json!({"updateSource": ""}));
        assert!(!ShareUi::new(&root, &off, Instant::now()).active(), "an empty updateSource opts out");
        let bad = cfg(json!({"updateSource": "relative-folder"}));
        let broken = ShareUi::new(&root, &bad, Instant::now());
        assert!(broken.active() && broken.problem.is_some(), "a bad source is shown, and GitHub stays quiet");

        let c = cfg(json!({"updateSource": share.to_string_lossy()}));
        let p = FakePlatform::default();
        let start = Instant::now();
        let mut ui = ShareUi::new(&root, &c, start);
        assert!(ui.active());
        let away = || autoupdate::IDLE_BEFORE_APPLY;
        assert_eq!(ui.poll(start, &c, away, false), None, "the first check waits a moment after start");
        let t = start + autoupdate::STARTUP_CHECK_DELAY;
        assert_eq!(ui.poll(t, &c, away, false), Some(Step::Check));
        assert!(ui.busy);
        assert_eq!(ui.poll(t + SHARE_POLL, &c, away, false), None, "one thing at a time");
        ui.checked(t, share_check(&root, &c), &p);
        assert_eq!(ui.staged(), Some("2099.01.01"), "{}", ui.status);
        assert!(p.log.lock().unwrap().messages.is_empty(), "background checks are quiet");
        assert_eq!(ui.poll(t + SHARE_POLL, &c, || Duration::ZERO, false), None, "not while the user is working");
        assert_eq!(ui.poll(t + SHARE_POLL * 2, &c, away, true), None, "not while a card is showing");
        match ui.poll(t + SHARE_POLL * 3, &c, away, false) {
            Some(Step::Apply(staged)) => assert_eq!(staged.version, "2099.01.01"),
            other => panic!("expected the staged update to install, got {other:?}"),
        }
        ui.installed(Err("[JIRA-U321] test".into()), &p);
        assert!(!ui.busy && ui.status.contains("JIRA-U321"));

        ui.check_now(t + SHARE_POLL * 4);
        assert_eq!(ui.poll(t + SHARE_POLL * 4, &c, || Duration::ZERO, false), Some(Step::Check));
        ui.checked(t + SHARE_POLL * 4, share_check(&root, &c), &p);
        assert_eq!(p.log.lock().unwrap().messages.len(), 2, "a manual check reports its outcome");
    }
}
