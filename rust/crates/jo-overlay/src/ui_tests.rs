//! egui_kittest coverage of the real views: every control is wired and
//! works (Python `test_wiring`), Settings round-trips the config, and the
//! secondary windows do what their Python counterparts did.

use std::collections::HashMap;
use std::fs;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use eframe::egui::{self, Role};
use egui_kittest::Harness;
use egui_kittest::kittest::{By, NodeT, Queryable};
use jo_core::config::{self, Config};
use serde_json::{Value, json};

use crate::app::{OPEN_HOLD_FRAMES, OPEN_IN, OPEN_OUT, OpenPhase, Options, OverlayApp, Services, UiEvent};
use crate::model::{Desk, Issue, Queue, Snapshot};
use crate::poll::PollEvent;
use crate::state::Tone;
use crate::testing::{FakeJira, FakePlatform, ok_json};

type Reasons = Arc<Mutex<Vec<(String, bool)>>>;

struct Fixture {
    harness: Harness<'static, OverlayApp<'static>>,
    platform: Arc<FakePlatform>,
    reasons: Reasons,
    dir: tempfile::TempDir,
}

fn cfg(v: Value) -> Config {
    v.as_object().unwrap().clone()
}

fn fixture_in(dir: tempfile::TempDir, config: Config, jira: FakeJira, latest: Option<&'static str>) -> Fixture {
    let platform = Arc::new(FakePlatform::default());
    let reasons: Reasons = Arc::default();
    let log = reasons.clone();
    let svc = Services {
        platform: platform.clone(),
        make_transport: jira.make(),
        latest_release: Arc::new(move || Ok(latest.map(str::to_owned))),
    };
    let app = OverlayApp::new(
        &egui::Context::default(),
        dir.path(),
        config,
        svc,
        Box::new(move |reason, quit| log.lock().unwrap().push((reason.to_owned(), quit))),
        Options { hwnd: None, tray: false, poller: false, hotkey: false },
    );
    let harness =
        Harness::builder().with_size([420.0, 1900.0]).with_accessibility_check(false).with_max_steps(8).build_ui_state(
            |ui, app: &mut OverlayApp<'static>| {
                app.logic(ui.ctx());
                app.ui(ui);
            },
            app,
        );
    Fixture { harness, platform, reasons, dir }
}

fn fixture(config: Value) -> Fixture {
    fixture_in(tempfile::tempdir().unwrap(), cfg(config), FakeJira::new(|_| ok_json(json!({}))), None)
}

fn wiring_config() -> Value {
    json!({"domain": "e.atlassian.net", "email": "a@b.c", "token": "t", "serviceDeskName": "Desk",
           "projectKey": "SD", "serviceDeskId": 1, "alertQueues": ["Open"], "alertQueuesAsked": true,
           "overlayWidth": 260, "alpha": 1.0, "alwaysVisible": true, "snapCorner": "bottom-right"})
}

fn snapshot(queues: &[(&str, u64)], issues: &[(&str, &str)]) -> Snapshot {
    Snapshot {
        queues: queues
            .iter()
            .enumerate()
            .map(|(i, (n, c))| Queue { name: (*n).into(), id: (i + 1).to_string(), issue_count: *c })
            .collect(),
        all_queue_names: queues.iter().map(|(n, _)| (*n).into()).collect(),
        new_issues: issues.iter().map(|(k, q)| Issue::new(k, Some(&format!("Printer {k}")), q)).collect(),
        alert_count: issues.len() as u64,
        completed_today: 5,
        sla_compliance: Some(98),
        ..Default::default()
    }
}

impl Fixture {
    fn app(&mut self) -> &mut OverlayApp<'static> {
        self.harness.state_mut()
    }

    fn feed(&mut self, snap: Snapshot) {
        let tx = self.app().tx.clone();
        tx.send(UiEvent::Poll(PollEvent::Fetched(Box::new(snap)))).unwrap();
        self.steps(3);
    }

    fn steps(&mut self, n: usize) {
        self.harness.run_steps(n);
    }

    fn click(&mut self, label: &str) {
        self.harness.get_by_label(label).click();
        self.steps(3);
    }

    fn labels(&self, role: Role) -> Vec<String> {
        self.harness.query_all(By::new().role(role)).filter_map(|n| n.accesskit_node().label()).collect()
    }

    fn texts(&self) -> Vec<String> {
        self.harness
            .query_all(By::new())
            .flat_map(|n| {
                let node = n.accesskit_node();
                [node.label(), node.value()]
            })
            .flatten()
            .collect()
    }

    fn has_text(&self, needle: &str) -> bool {
        self.texts().iter().any(|t| t.contains(needle))
    }

    /// Click every control of these roles, re-querying after each click
    /// because a click can change the tree.
    fn sweep(&mut self, roles: &[Role], skip: &[&str]) -> usize {
        let mut used = 0;
        for &role in roles {
            let mut i = 0;
            loop {
                let nodes: Vec<String> = self.labels(role);
                let Some(label) = nodes.get(i).cloned() else { break };
                i += 1;
                if skip.iter().any(|s| label == *s) {
                    continue;
                }
                let node = self.harness.query_all(By::new().role(role)).nth(i - 1);
                if let Some(node) = node {
                    node.click();
                    used += 1;
                }
                self.steps(3);
                assert!(!self.app().closing, "{label:?} must not tear down the app");
            }
        }
        used
    }
}

#[test]
fn every_control_in_the_overlay_and_settings_works() {
    let mut f = fixture(wiring_config());
    f.steps(2);
    f.feed(snapshot(&[("Open", 3), ("In Progress", 6)], &[]));
    assert_eq!(f.app().st.status.1, Tone::Ok, "the Live status is green, not dim");

    f.click("Open service desk in Jira");
    assert!(
        f.platform.with(|r| r.urls.contains(&"https://e.atlassian.net/jira/servicedesk/projects/SD/queues".to_owned()))
    );

    let compact = f.sweep(&[Role::Button], &["Quit", "Settings"]);
    let urls = f.platform.with(|r| r.urls.clone());
    assert!(
        urls.contains(&"https://e.atlassian.net/jira/servicedesk/projects/SD/queues/custom/1".to_owned()),
        "{urls:?}"
    );
    assert!(urls.iter().any(|u| u.starts_with("https://e.atlassian.net/issues/?jql=project%20%3D%20SD")), "{urls:?}");

    f.click("Settings");
    assert!(f.app().st.in_settings);
    std::thread::sleep(Duration::from_millis(300));
    f.steps(2);
    let settings =
        f.sweep(&[Role::CheckBox, Role::RadioButton, Role::Button], &["Quit", "Settings", "✓  Save", "✕  Cancel"]);
    assert!(compact + settings >= 30, "a useful number of controls was covered ({compact} + {settings})");
    assert!(!f.app().closing, "the app is still running afterwards");
    assert!(f.reasons.lock().unwrap().is_empty());
}

fn round_trip() -> Value {
    json!({
        "domain": "acme.atlassian.net", "email": "a@b.c", "token": "SECRET",
        "serviceDeskId": 11, "serviceDeskName": "Desk", "projectKey": "SD",
        "alertQueues": ["Open", "Escalated"], "alertQueue": "Open",
        "trayBadgeQueue": "Open", "hiddenQueues": ["Archive"],
        "skipKeywords": ["test", "spam"], "maxQueueSize": 500,
        "refreshSeconds": 15, "notificationsEnabled": true, "soundEnabled": false,
        "autoInstallUpdates": false,
        "alpha": 0.95, "overlayWidth": 300, "alwaysVisible": false,
        "slaField": "Time to resolution", "slaEnabled": true,
        "completedTodayFilter": "assignee in (\"Sam Carter\")",
        "lastX": 100, "lastY": 200,
        "reportUsers": [{"name": "Sam Carter", "accountId": "a1"}],
        "reportRange": "7 days", "reportBasis": "updated",
        "triageStatuses": ["With DEV"], "movedLabels": {"BUGS": "Product bug"}
    })
}

#[test]
fn saving_settings_unchanged_alters_nothing_already_stored() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join(config::FILE_NAME);
    fs::write(&path, round_trip().to_string()).unwrap();
    let loaded = config::load(&path).unwrap();
    let mut f = fixture_in(dir, loaded, FakeJira::new(|_| ok_json(json!({}))), None);
    f.steps(2);
    f.feed(snapshot(&[("Open", 1), ("Escalated", 1), ("Archive", 1)], &[]));
    f.click("Settings");
    f.click("✓  Save");
    assert!(!f.app().st.in_settings);
    let after: Value = serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
    let after = after.as_object().unwrap();
    let before = round_trip();
    let before = before.as_object().unwrap();
    let drift: Vec<&String> = before.keys().filter(|k| *k != "token" && before.get(*k) != after.get(*k)).collect();
    assert!(drift.is_empty(), "saving Settings unchanged alters nothing: {drift:?}");
    // What it adds: the settings that were on screen without a stored value.
    let shown = |k: &str| crate::settings::EXTRA_KEYS.contains(&k) || ["weekendsOff", "checkForUpdates"].contains(&k);
    let added = after.keys().filter(|k| !before.contains_key(*k) && *k != "tokenProtected");
    let odd: Vec<&String> = added.filter(|k| !shown(k)).collect();
    assert!(odd.is_empty(), "and adds only what it showed: {odd:?}");
    assert_eq!((&after["motionProfile"], &after["theme"]), (&json!("Balanced"), &json!("System")));
    assert_eq!(after["autoInstallUpdates"], false);
    assert_eq!(config::load(&path).unwrap()["token"], "SECRET", "the token still round-trips");
    assert_eq!(f.platform.with(|r| r.startup.clone()), [false], "the startup choice is applied on save");
}

#[test]
fn off_grid_slider_values_survive_an_untouched_save() {
    let mut config = wiring_config();
    config["alpha"] = json!(0.93);
    config["overlayWidth"] = json!(255);
    config["refreshSeconds"] = json!(15);
    let mut f = fixture(config);
    f.steps(2);
    f.click("Settings");
    f.steps(3);
    f.click("✓  Save");
    let saved = config::load(&f.dir.path().join(config::FILE_NAME)).unwrap();
    assert_eq!(saved["alpha"], 0.93);
    assert_eq!(saved["overlayWidth"], 255);
    assert_eq!(saved["refreshSeconds"], 15, "a deliberate value below the radio choices is kept");
}

#[test]
fn a_refused_startup_change_saves_nothing() {
    let mut f = fixture(wiring_config());
    *f.platform.startup_ok.lock().unwrap() = false;
    f.steps(2);
    f.click("Settings");
    f.click("✓  Save");
    assert!(f.app().st.in_settings, "settings stay open");
    assert!(f.platform.with(|r| r.messages.iter().any(|(t, _)| t == "Windows startup")));
    assert!(!f.dir.path().join(config::FILE_NAME).exists(), "other settings have not been saved");
}

#[test]
fn learner_health_and_recovery_render_in_settings() {
    let dir = tempfile::tempdir().unwrap();
    let now = chrono::Local::now().naive_local().format("%Y-%m-%dT%H:%M:%S").to_string();
    fs::write(
        dir.path().join("triage_status.json"),
        json!({"healthy": false, "refusals": [401, 403], "updatedAt": now,
               "provenance": {"trainedOnDecisions": 500, "lastTuneDate": "2026-08-01"},
               "accuracy": {"pct": 91.2},
               "drift": {"date": "2026-08-01", "detail": "balanced accuracy dropped 20% (90% -> 70%)"}})
        .to_string(),
    )
    .unwrap();
    fs::write(dir.path().join("unins000.exe"), b"").unwrap();
    fs::write(dir.path().join("JiraOverlay.exe"), b"").unwrap();
    let mut f = fixture_in(dir, cfg(wiring_config()), FakeJira::new(|_| ok_json(json!({}))), None);
    f.steps(2);
    f.click("Settings");
    assert!(f.has_text("Learner polling needs attention"), "an unhealthy learner renders");
    assert!(f.has_text("500 decisions learned · last tuned 2026-08-01 · 91% accurate"));
    assert!(f.has_text("balanced accuracy dropped 20%"), "the drift detail is shown");
    assert!(f.has_text("User-session recovery"), "native installs show recovery status");

    // Diagnostics: absent logs are not created just by viewing.
    f.click("Open local diagnostic logs");
    assert!(f.platform.with(|r| r.messages.last().unwrap().1.contains("No lifecycle logs")));
    assert!(!f.dir.path().join(".app-lifecycle").exists());
    let folder = jo_core::lifecycle::folder(f.dir.path(), true).unwrap();
    f.click("Open local diagnostic logs");
    assert_eq!(f.platform.with(|r| r.opened.clone()), [folder]);
    *f.platform.open_fails.lock().unwrap() = true;
    let before = f.platform.with(|r| r.messages.len());
    f.click("Open local diagnostic logs");
    assert_eq!(f.platform.with(|r| r.messages.len()), before + 1, "Explorer errors are visible");
}

#[test]
fn manual_update_check_and_download() {
    let mut f = fixture_in(
        tempfile::tempdir().unwrap(),
        cfg(wiring_config()),
        FakeJira::new(|_| ok_json(json!({}))),
        Some("2099.01.01"),
    );
    *f.platform.answer.lock().unwrap() = true;
    f.steps(2);
    f.click("Settings");
    assert!(f.harness.get_by_label("Open update download").accesskit_node().is_disabled(), "nothing to open yet");
    f.click("Check for updates");
    let until = Instant::now() + Duration::from_secs(5);
    while f.app().updates.busy && Instant::now() < until {
        std::thread::sleep(Duration::from_millis(10));
        f.steps(1);
    }
    assert!(f.has_text("Version 2099.01.01 is available"));
    assert_eq!(f.platform.with(|r| r.messages.last().cloned()).unwrap().0, "Application updates");
    f.click("Open update download");
    assert_eq!(
        f.platform.with(|r| r.urls.clone()),
        [format!("https://github.com/{}/releases/tag/v2099.01.01", jo_core::REPOSITORY)]
    );
    assert!(f.app().updates.status.starts_with("Release page opened"));
}

#[test]
fn alert_popup_lists_tickets_and_dismisses() {
    let mut f = fixture(wiring_config());
    f.steps(2);
    f.feed(snapshot(&[("Open", 2)], &[("SD-1", "Open"), ("SD-2", "Open")]));
    f.harness.get_by_label("Open 2").hover();
    f.steps(4);
    assert!(f.app().st.tooltip_open);
    assert!(f.has_text("ALERT QUEUE — click a ticket for details"));
    f.click("SD-2 Printer SD-2");
    assert_eq!(f.app().quick.as_ref().map(|q| q.key.as_str()), Some("SD-2"), "a ticket opens in quick view");
    assert!(f.platform.with(|r| r.urls.is_empty()), "not the browser");
    f.app().close_quick_view();
    f.steps(2);
    f.click("✓  Dismiss — hide until new tickets");
    assert!(!f.app().st.tooltip_open && f.app().st.dismissed && !f.app().st.visible);
}

#[test]
fn a_missing_mouse_release_finishes_the_drag_with_controls_inside_the_work_area() {
    let mut f = fixture(wiring_config());
    f.feed(snapshot(&[("Open", 0)], &[]));
    let app = f.app();
    app.rect = crate::placement::Rect { x: 750, y: 950, w: 260, h: 200 };
    app.drag = Some(crate::app::Drag { cursor0: (750, 950), win0: (750, 950), moved: true });

    app.update_drag(false, false, true, false);

    assert!(app.drag.is_none() && app.suppress_click);
    assert_eq!(app.rect.y + app.rect.h, 1032);
    assert_eq!(app.config().get("lastY"), Some(&json!(832)));
    f.click("Hide until new tickets arrive");
    assert!(f.app().st.dismissed && !f.app().st.visible);
}

#[test]
fn snooze_menu_and_footer_quit() {
    let mut f = fixture(wiring_config());
    f.steps(2);
    f.feed(snapshot(&[("Open", 0)], &[]));
    f.click("Snooze alerts");
    assert!(f.app().snooze_popup);
    f.click("Snooze 30 min");
    assert!(f.app().st.status.0.starts_with("Snoozed · ") && f.app().st.status.0.ends_with(" left"));
    // The moon now says the same, counting down, and is named as it reads.
    let moon = f
        .labels(Role::Button)
        .into_iter()
        .find(|l| l.starts_with("Snoozed · ") && l.ends_with(" left — click to resume alerts"))
        .expect("the snoozed moon button");
    f.click(&moon);
    assert!(f.app().st.snooze_until.is_none(), "a second click cancels the snooze");
    f.click("Quit");
    assert!(f.app().closing);
    assert_eq!(*f.reasons.lock().unwrap(), [("user-quit".to_owned(), true)]);
}

#[test]
fn reconfigure_removes_the_config_and_restarts() {
    let mut f = fixture(wiring_config());
    let path = f.dir.path().join(config::FILE_NAME);
    fs::write(&path, "{}").unwrap();
    f.steps(2);
    f.click("Settings");
    f.click("Reconfigure credentials…");
    assert!(path.exists() && !f.app().closing, "declining changes nothing");
    *f.platform.answer.lock().unwrap() = true;
    f.click("Reconfigure credentials…");
    assert!(!path.exists());
    assert_eq!(f.app().exit, crate::Exit::Restart);
    assert!(f.app().closing);
}

/// A node's text: labels carry it as their value.
fn text_of(node: &egui_kittest::Node<'_>) -> Option<String> {
    let n = node.accesskit_node();
    n.value().or_else(|| n.label())
}

fn offer_picker(f: &mut Fixture, names: &[&str]) {
    let tx = f.app().tx.clone();
    tx.send(UiEvent::Poll(PollEvent::OfferAlertPicker(names.iter().map(|n| (*n).to_owned()).collect()))).unwrap();
}

#[test]
fn first_run_alert_queue_picker() {
    let mut f = fixture(json!({"domain": "e.atlassian.net"}));
    f.steps(2);
    // The poller's real order: the offer, then the snapshot.
    offer_picker(&mut f, &["Open", "Closed"]);
    f.feed(snapshot(&[("Open", 1), ("Closed", 2)], &[]));
    assert!(f.has_text("Which queues should trigger alerts?"));
    f.harness
        .query_all(By::new().role(Role::CheckBox))
        .find(|n| n.accesskit_node().label().as_deref() == Some("Open"))
        .unwrap()
        .click();
    f.steps(3);
    f.click("✓  Save");
    let saved = config::load(&f.dir.path().join(config::FILE_NAME)).unwrap();
    assert_eq!(saved["alertQueues"], json!(["Open"]));
    assert_eq!(saved["alertQueue"], "Open");
    assert_eq!(saved["alertQueuesAsked"], true);

    // Declining is remembered too.
    let mut f = fixture(json!({"domain": "e.atlassian.net"}));
    f.steps(2);
    offer_picker(&mut f, &["Open"]);
    f.feed(snapshot(&[("Open", 1)], &[]));
    f.click("Don't alert me — just show the counts");
    let saved = config::load(&f.dir.path().join(config::FILE_NAME)).unwrap();
    assert_eq!(saved["alertQueuesAsked"], true);
    assert!(!saved.contains_key("alertQueues"));
}

#[test]
fn the_alert_picker_offered_before_any_snapshot_lists_the_queues() {
    let mut f = fixture(json!({"domain": "e.atlassian.net"}));
    f.steps(2);
    offer_picker(&mut f, &["Open", "Closed"]);
    f.steps(3);
    assert_eq!(f.app().alert_picker.as_ref().unwrap().names, ["Open", "Closed"], "never an empty list");
    let boxes: Vec<String> = f.labels(Role::CheckBox);
    assert_eq!(boxes, ["Open", "Closed"]);
    f.click("Don't alert me — just show the counts");
    assert!(f.app().alert_picker.is_none());
    // An offer the poller sent before the answer was saved is ignored.
    offer_picker(&mut f, &["Open", "Closed"]);
    f.steps(3);
    assert!(f.app().alert_picker.is_none(), "already asked and answered");
}

#[test]
fn hiding_with_settings_open_closes_them_and_the_overlay_comes_back() {
    let mut f = fixture(wiring_config());
    f.steps(2);
    f.feed(snapshot(&[("Open", 3)], &[]));
    f.steps(2);
    let compact = f.app().rect;
    f.click("Settings");
    std::thread::sleep(Duration::from_millis(300));
    f.steps(2);
    assert!(f.app().st.in_settings && f.app().rect != compact);
    let tx = f.app().tx.clone();
    tx.send(UiEvent::Hotkey).unwrap(); // tray Show/Hide does the same
    f.steps(2);
    assert!(!f.app().st.visible, "hidden");
    assert!(!f.app().st.in_settings && f.app().settings.is_none(), "Settings closed at once");
    assert_eq!(f.app().rect, compact, "back to the compact size");
    tx.send(UiEvent::Hotkey).unwrap();
    f.steps(2);
    assert!(f.app().st.visible && f.app().st.mapped, "showing it again works");
    assert!(f.has_text("Open 3"), "with its rows");
}

#[test]
fn settings_are_opaque_and_a_saved_transparency_applies_at_once() {
    let mut config = wiring_config();
    config["alpha"] = json!(0.8);
    let mut f = fixture(config);
    f.steps(2);
    f.feed(snapshot(&[("Open", 3)], &[]));
    std::thread::sleep(crate::state::FADE);
    f.steps(2);
    assert_eq!(f.app().st.alpha, 0.8);
    f.click("Settings");
    finish_opening(&mut f);
    assert_eq!(f.app().st.alpha, 1.0, "Settings never show the desktop through their text");
    f.app().settings.as_mut().unwrap().form.alpha = 0.6;
    f.click("✓  Save");
    finish_opening(&mut f);
    f.steps(3);
    assert!(!f.app().st.in_settings);
    assert!((f.app().st.alpha - 0.6).abs() < 1e-6, "the new transparency, without a hide/show: {}", f.app().st.alpha);
}

/// Run frames until the Settings fade-through (either way) is over. The
/// window only ever changes size or place while it is invisible.
fn finish_opening(f: &mut Fixture) {
    let until = Instant::now() + Duration::from_secs(5);
    while f.app().opening.is_some() {
        assert!(Instant::now() < until, "the opening finishes");
        std::thread::sleep(Duration::from_millis(5));
        let before = f.app().rect;
        f.steps(1);
        let app = f.app();
        assert!(app.rect == before || app.opening.is_none_or(|o| o.phase != OpenPhase::Out), "moved while visible");
        assert!(app.rect == before || app.st.alpha < 0.3, "moved at alpha {}", app.st.alpha);
    }
}

/// Pretend the current phase of the opening began `by` earlier.
fn age_opening(f: &mut Fixture, by: Duration) {
    let open = f.app().opening.as_mut().expect("opening");
    open.began -= by;
}

fn phase(f: &mut Fixture) -> Option<OpenPhase> {
    f.app().opening.map(|o| o.phase)
}

/// Exactly one frame of `logic` per tick (a kittest step can run several
/// passes when new widgets appear), so phases can be checked one by one.
fn tick(f: &mut Fixture, n: usize) {
    let ctx = f.harness.ctx.clone();
    for _ in 0..n {
        f.app().logic(&ctx);
    }
}

/// A shown overlay at 0.8 alpha with one queue row, settled.
fn translucent_overlay() -> (Fixture, crate::placement::Rect) {
    let mut config = wiring_config();
    config["alpha"] = json!(0.8);
    let mut f = fixture(config);
    f.steps(2);
    f.feed(snapshot(&[("Open", 3)], &[]));
    std::thread::sleep(crate::state::FADE);
    f.steps(3);
    assert_eq!(f.app().st.alpha, 0.8);
    let compact = f.app().rect;
    (f, compact)
}

#[test]
fn opening_settings_fades_through_to_the_settings_rect() {
    let (mut f, compact) = translucent_overlay();
    f.app().toggle_settings();
    assert_eq!(phase(&mut f), Some(OpenPhase::Out));
    assert_eq!(f.app().rect, compact, "no resize while it can be seen");
    assert!(f.app().st.fade.is_none(), "the fade-through owns the alpha");
    let target = f.app().opening.unwrap().target;
    assert_ne!(target, compact);
    f.steps(1);
    assert!(f.app().st.alpha <= 0.8 && f.app().st.mapped);
    assert!(!f.app().showing_settings() && f.has_text("Open 3"), "the compact view fades out");

    age_opening(&mut f, OPEN_OUT);
    tick(&mut f, 1);
    assert_eq!(phase(&mut f), Some(OpenPhase::Hold));
    assert_eq!((f.app().st.alpha, f.app().rect), (0.0, target), "jumped while invisible");
    assert!(f.app().showing_settings());
    tick(&mut f, OPEN_HOLD_FRAMES as usize);
    assert_eq!(phase(&mut f), Some(OpenPhase::In));
    age_opening(&mut f, OPEN_IN);
    tick(&mut f, 1);
    assert!(f.app().opening.is_none());
    assert_eq!((f.app().st.alpha, f.app().rect), (1.0, target), "opaque at the settings rect");
    assert!(!f.app().st.geom_animating);
    f.steps(1);
    assert!(f.app().st.in_settings && f.has_text("Reconfigure credentials…"));

    // Closing is the same the other way: nothing moves while it can be seen.
    f.app().toggle_settings();
    let close = f.app().opening.unwrap();
    assert!(!close.to_settings && close.target == compact && close.phase == OpenPhase::Out);
    assert!(f.app().rect == target && f.app().showing_settings(), "the Settings fade out first");
    f.app().close_settings();
    assert_eq!(f.app().opening.unwrap().began, close.began, "closing again does not start it over");
    age_opening(&mut f, OPEN_OUT);
    tick(&mut f, 1);
    assert_eq!((f.app().st.alpha, f.app().rect), (0.0, compact), "jumped while invisible");
    assert!(!f.app().showing_settings());
    finish_opening(&mut f);
    f.steps(3);
    assert_eq!((f.app().rect, f.app().st.alpha), (compact, 0.8));
    assert!(f.app().settings.is_none() && f.has_text("Open 3"));
}

#[test]
fn reduced_motion_opens_settings_at_once() {
    let (mut f, compact) = translucent_overlay();
    f.app().st.motion = false;
    f.app().toggle_settings();
    assert!(f.app().opening.is_none());
    assert_ne!(f.app().rect, compact);
    assert_eq!(f.app().st.alpha, 1.0);
    assert!(f.app().showing_settings());
    f.app().toggle_settings();
    assert_eq!((f.app().rect, f.app().st.alpha), (compact, 0.8));
    assert!(f.app().settings.is_none());
}

#[test]
fn closing_settings_mid_opening_carries_on_from_where_it_is() {
    // While still fading out: the window never moves, and the alpha turns
    // round from where it is.
    let (mut f, compact) = translucent_overlay();
    f.app().toggle_settings();
    age_opening(&mut f, OPEN_OUT / 4);
    tick(&mut f, 1);
    let alpha = f.app().st.alpha;
    assert!(alpha > 0.0 && alpha < 0.8);
    f.app().toggle_settings();
    assert_eq!((phase(&mut f), f.app().rect), (Some(OpenPhase::In), compact));
    assert!(!f.app().showing_settings() && f.has_text("Open 3"));
    tick(&mut f, 1);
    assert!((f.app().st.alpha - alpha).abs() < 0.25, "{alpha} then {}", f.app().st.alpha);
    finish_opening(&mut f);
    f.steps(3);
    assert!(!f.app().st.in_settings && !f.app().st.geom_animating && f.app().settings.is_none());
    assert_eq!((f.app().rect, f.app().st.alpha), (compact, 0.8), "back to its own transparency");

    // While invisible at the settings rect: straight back to compact.
    f.app().toggle_settings();
    age_opening(&mut f, OPEN_OUT);
    tick(&mut f, 1);
    assert_eq!(phase(&mut f), Some(OpenPhase::Hold));
    f.app().toggle_settings();
    assert_eq!((f.app().rect, f.app().st.alpha), (compact, 0.0));
    finish_opening(&mut f);
    f.steps(3);
    assert_eq!((f.app().rect, f.app().st.alpha), (compact, 0.8));

    // Once fading in: out again first, and reopening meanwhile brings the
    // Settings back without moving the window.
    f.app().toggle_settings();
    let target = f.app().opening.unwrap().target;
    age_opening(&mut f, OPEN_OUT);
    tick(&mut f, 1 + OPEN_HOLD_FRAMES as usize);
    age_opening(&mut f, OPEN_IN / 2);
    tick(&mut f, 1);
    assert_eq!(phase(&mut f), Some(OpenPhase::In));
    f.app().toggle_settings();
    assert_eq!((phase(&mut f), f.app().rect), (Some(OpenPhase::Out), target));
    assert!(f.app().showing_settings());
    f.app().toggle_settings();
    assert_eq!((phase(&mut f), f.app().rect), (Some(OpenPhase::In), target));
    finish_opening(&mut f);
    assert!(f.app().st.in_settings && f.app().showing_settings());
    assert_eq!((f.app().rect, f.app().st.alpha), (target, 1.0));
    f.app().toggle_settings();
    finish_opening(&mut f);
    f.steps(3);
    assert_eq!((f.app().rect, f.app().st.alpha), (compact, 0.8));
    assert!(f.app().settings.is_none());
}

#[test]
fn hiding_mid_opening_loses_nothing() {
    for phase_reached in [OpenPhase::Out, OpenPhase::Hold, OpenPhase::In] {
        let (mut f, compact) = translucent_overlay();
        f.app().toggle_settings();
        if phase_reached != OpenPhase::Out {
            age_opening(&mut f, OPEN_OUT);
            tick(&mut f, 1);
        }
        if phase_reached == OpenPhase::In {
            tick(&mut f, OPEN_HOLD_FRAMES as usize);
        }
        assert_eq!(phase(&mut f), Some(phase_reached));
        let tx = f.app().tx.clone();
        tx.send(UiEvent::Hotkey).unwrap();
        f.steps(1);
        assert!(f.app().opening.is_none() && !f.app().st.in_settings, "{phase_reached:?}");
        assert_eq!(f.app().rect, compact, "{phase_reached:?}");
        std::thread::sleep(crate::state::FADE);
        f.steps(2);
        assert!(!f.app().st.visible && !f.app().st.mapped && f.app().st.alpha == 0.0, "{phase_reached:?}");
        tx.send(UiEvent::Hotkey).unwrap();
        f.steps(1);
        std::thread::sleep(crate::state::FADE);
        f.steps(3);
        assert!(f.app().st.visible && f.app().st.mapped, "{phase_reached:?}");
        assert_eq!(f.app().st.alpha, 0.8, "{phase_reached:?}");
        assert!(f.has_text("Open 3"), "{phase_reached:?}");
    }
}

#[test]
fn opening_settings_while_hidden_skips_the_fade_out() {
    let mut config = wiring_config();
    config["alwaysVisible"] = json!(false);
    let mut f = fixture(config);
    f.steps(2);
    f.feed(snapshot(&[("Open", 3)], &[]));
    assert!(!f.app().st.visible);
    f.app().toggle_settings();
    let target = f.app().opening.unwrap().target;
    assert_eq!(phase(&mut f), Some(OpenPhase::Hold));
    assert_eq!(f.app().rect, target, "moved before it was ever visible");
    assert!(f.app().st.visible && f.app().st.mapped && f.app().st.alpha == 0.0);
    finish_opening(&mut f);
    assert_eq!((f.app().rect, f.app().st.alpha), (target, 1.0));
}

#[test]
fn an_error_closes_an_open_queue_preview() {
    let mut f = fixture(wiring_config());
    f.steps(2);
    f.feed(snapshot(&[("Open", 0), ("In Progress", 10)], &[]));
    f.app().preview_queue = Some(("2".into(), "In Progress".into()));
    f.app().preview_inside = Some(Instant::now() + Duration::from_secs(60));
    f.steps(2);
    assert!(f.app().preview_queue.is_some());
    f.feed(Snapshot { error_msg: Some("HTTP 500 — request failed".into()), ..Default::default() });
    assert!(f.app().preview_queue.is_none(), "the preview no longer outlives its rows");
    assert!(!f.has_text("IN PROGRESS — newest"));
}

#[test]
fn a_long_status_never_runs_under_the_footer_buttons() {
    let mut f = fixture(wiring_config());
    f.steps(2);
    let mut snap = snapshot(&[("Open", 3)], &[]);
    snap.alert_queues_missing = vec!["Escalations to the second line".into(), "Night shift overflow".into()];
    f.feed(snap);
    let status = f
        .harness
        .query_all(By::new().role(Role::Label))
        .find(|n| text_of(n).is_some_and(|l| l.starts_with("Alert queue not found")))
        .expect("the full status stays readable");
    let quit = f.harness.get_by_label("Quit");
    assert!(status.rect().left() >= quit.rect().right(), "{:?} overlaps {:?}", status.rect(), quit.rect());
    assert!(status.rect().right() <= f.harness.ctx.content_rect().right(), "and stays inside the window");
}

#[test]
fn footer_buttons_have_comfortable_hit_targets() {
    let mut f = fixture(wiring_config());
    f.steps(2);
    f.feed(snapshot(&[("Open", 3)], &[]));
    for label in ["Refresh now", "Snooze alerts", "Hide until new tickets arrive", "Quit", "Settings"] {
        let r = f.harness.get_by_label(label).rect();
        assert!(r.width() >= 26.0 && r.height() >= 26.0, "{label}: {r:?}");
    }
}

#[test]
fn learner_accuracy_grid_never_wraps_its_numbers() {
    let dir = tempfile::tempdir().unwrap();
    let now = chrono::Local::now().naive_local().format("%Y-%m-%dT%H:%M:%S").to_string();
    let long = "Product bug — platform services and integrations (ABC)";
    fs::write(
        dir.path().join("triage_status.json"),
        json!({"healthy": true, "updatedAt": now,
               "recentPerformance": {
                   "7": {"accuracy": {"predictions": 61, "correct": 54, "pct": 88.5}, "byPredicted": {long: [12, 9]}},
                   "30": {"accuracy": {"predictions": 254, "correct": 226, "pct": 89.0}, "byPredicted": {long: [44, 37]}}}})
        .to_string(),
    )
    .unwrap();
    let mut f = fixture_in(dir, cfg(wiring_config()), FakeJira::new(|_| ok_json(json!({}))), None);
    f.steps(2);
    f.click("Settings");
    std::thread::sleep(Duration::from_millis(300));
    f.steps(2);
    let cell = |f: &Fixture, text: &str| {
        f.harness
            .query_all(By::new().role(Role::Label))
            .find(|n| text_of(n).as_deref() == Some(text))
            .unwrap_or_else(|| panic!("{text}"))
            .rect()
    };
    let one_line = cell(&f, "Overall").height();
    for text in ["89% (254)", "84% (44)", "75% (12)", long] {
        assert!(cell(&f, text).height() <= one_line + 0.5, "{text} is on one line");
    }
    let (route, week, month) = (cell(&f, long), cell(&f, "75% (12)"), cell(&f, "84% (44)"));
    assert!(route.right() <= week.left() && week.right() <= month.left(), "columns never overlap");
    assert!((cell(&f, "89% (254)").right() - month.right()).abs() < 0.5, "numbers are right-aligned");
}

#[test]
fn desk_picker_answers_the_poller() {
    let mut f = fixture(json!({}));
    f.steps(2);
    let (reply, answer) = std::sync::mpsc::channel();
    let desks = vec![
        Desk { id: json!(5), project_name: "Help".into(), project_key: "HD".into() },
        Desk { id: json!(6), project_name: "Ops".into(), project_key: "OP".into() },
    ];
    let tx = f.app().tx.clone();
    tx.send(UiEvent::Poll(PollEvent::PickDesk { desks, reply })).unwrap();
    f.steps(3);
    f.click("Ops  (OP)");
    assert_eq!(answer.try_recv().unwrap().project_key, "OP");
    assert!(f.app().desk_picker.is_none());
}

fn report_jira() -> FakeJira {
    FakeJira::new(|req| {
        if req.url.ends_with("/user/assignable/search") {
            return ok_json(
                json!([{"displayName": "Ada", "accountId": "acc-ada"}, {"displayName": "Sam", "accountId": "acc-sam"}]),
            );
        }
        if req.url.ends_with("/search/jql") {
            let issue = |h: u32| {
                json!({"key": format!("SD-{h}"), "fields": {
                "created": "2026-11-02T09:00:00.000+0000",
                "resolutiondate": format!("2026-11-02T{:02}:00:00.000+0000", 9 + h)}})
            };
            return ok_json(json!({"issues": [issue(2), issue(4), issue(6)], "isLast": true}));
        }
        let jql = req.body.as_ref().and_then(|b| b["jql"].as_str()).unwrap_or_default().to_owned();
        let n = if jql.contains("everBreached") {
            1
        } else if jql.contains("acc-sam") || jql.contains("\"Sam\"") {
            4
        } else if jql.contains("IS EMPTY") {
            1
        } else if jql.contains("assignee =") {
            2
        } else {
            10
        };
        ok_json(json!({ "count": n }))
    })
}

fn wait_for(f: &mut Fixture, what: impl Fn(&mut Fixture) -> bool) {
    let until = Instant::now() + Duration::from_secs(5);
    while !what(f) && Instant::now() < until {
        std::thread::sleep(Duration::from_millis(10));
        f.steps(1);
    }
    f.steps(3);
}

#[test]
fn team_report_counts_exports_and_picks_people() {
    let config = cfg(json!({"domain": "e.atlassian.net", "projectKey": "SD", "serviceDeskName": "Desk",
                            "reportUsers": ["Sam"], "reportRange": "Fortnight"}));
    let mut f = fixture_in(tempfile::tempdir().unwrap(), config, report_jira(), None);
    f.steps(2);
    let ctx = f.harness.ctx.clone();
    f.app().open_report(&ctx);
    assert_eq!(f.app().report.as_ref().unwrap().range, "30 days", "an unknown range falls back");
    wait_for(&mut f, |f| f.app().report.as_ref().is_some_and(|r| !r.rows.is_empty()));
    assert!(f.has_text("4 of 10 completed (40%) · 1 had no assignee"));
    assert!(f.has_text("Sam · 4 · SLA 75% · 4.0h"), "per-person SLA and median resolution time");

    f.click("Export CSV");
    let report = f.app().report.as_ref().unwrap();
    let (start, end) = report.period().unwrap();
    let csv = crate::report::export_path(f.dir.path(), start, end);
    let text = fs::read_to_string(&csv).unwrap();
    assert!(text.starts_with("Person,Completed,SLA %,Median hours to resolution,"), "{text}");
    assert!(text.contains("Sam,4,75,4.0,"), "{text}");
    assert_eq!(f.platform.with(|r| r.opened.clone()), [csv]);

    f.click("People…");
    wait_for(&mut f, |f| f.app().report.as_ref().and_then(|r| r.picker.as_ref()).is_some_and(|p| p.rows.len() == 2));
    let ticks: HashMap<String, bool> = f
        .app()
        .report
        .as_ref()
        .unwrap()
        .picker
        .as_ref()
        .unwrap()
        .rows
        .iter()
        .map(|(p, t)| (p.name.clone(), *t))
        .collect();
    assert_eq!(ticks, HashMap::from([("Ada".into(), false), ("Sam".into(), true)]), "Sam is matched, not listed twice");
    f.harness
        .query_all(By::new().role(Role::CheckBox))
        .find(|n| n.accesskit_node().label().as_deref() == Some("Ada"))
        .unwrap()
        .click();
    f.steps(3);
    f.click("Save");
    let saved = config::load(&f.dir.path().join(config::FILE_NAME)).unwrap();
    assert_eq!(
        saved["reportUsers"],
        json!([{"name": "Ada", "accountId": "acc-ada"}, {"name": "Sam", "accountId": "acc-sam"}])
    );

    f.app().close_report();
    let saved = config::load(&f.dir.path().join(config::FILE_NAME)).unwrap();
    assert_eq!(saved["reportRange"], "30 days");
    assert_eq!(saved["reportBasis"], "resolved");
}

#[test]
fn at_risk_gets_its_own_line_under_the_completed_row_and_opens_its_jql() {
    use crate::model::{AtRisk, SlaTrend};
    let mut f = fixture(wiring_config());
    f.steps(2);
    let mut snap = snapshot(&[("Open", 0)], &[]);
    snap.at_risk =
        Some(AtRisk { count: 2, tickets: vec![("SD-1".into(), None), ("SD-2".into(), None)], breach_at_ms: None });
    snap.sla_trend = Some(SlaTrend { five: Some(94), twenty: Some(95), ..Default::default() });
    f.feed(snap);
    let risk = "⚠ 2 tickets near SLA breach";
    assert!(f.has_text(risk));
    assert_eq!(f.app().st.sla_trend.as_deref(), Some("5d 94% · 20d 95%"));
    let (line, done) = (f.harness.get_by_label(risk).rect(), f.harness.get_by_label("5 completed today").rect());
    assert!(line.top() >= done.bottom() - 0.5, "a line of its own, under the completed row: {line:?} {done:?}");
    assert_eq!(line.left(), done.left(), "with the same left edge");
    f.click(risk);
    let urls = f.platform.with(|r| r.urls.clone());
    assert_eq!(urls.len(), 1, "the at-risk label takes the click, not the completed row: {urls:?}");
    assert!(urls[0].contains("running%28%29") && urls[0].contains("remaining%28%2230m%22%29"), "{urls:?}");
    f.click("5 completed today");
    assert!(f.platform.with(|r| r.urls[1].contains("statusCategory%20%3D%20Done")), "the row still opens completed");
}

#[test]
fn hovering_a_queue_previews_its_newest_tickets() {
    let jira = FakeJira::new(|req| {
        if req.url.ends_with("/queue/2/issue") {
            let values: Vec<Value> = (1..=10)
                .map(|i| {
                    json!({"key": format!("SD-{i}"), "fields": {
                        "summary": format!("Laptop {i}"),
                        "created": format!("2026-11-27T{:02}:00:00.000+0000", i),
                        "assignee": {"displayName": "Sam Carter"}}})
                })
                .collect();
            return ok_json(json!({ "values": values }));
        }
        ok_json(json!({}))
    });
    let dir = tempfile::tempdir().unwrap();
    fs::write(
        dir.path().join("triage_suggestions.json"),
        json!({"SD-10": {"label": "With DEV · 92% — because: vpn", "review": false}}).to_string(),
    )
    .unwrap();
    let mut f = fixture_in(dir, cfg(wiring_config()), jira.clone(), None);
    f.steps(2);
    f.feed(snapshot(&[("Open", 0), ("In Progress", 10)], &[]));
    let fetches = |jira: &FakeJira| jira.requests().iter().filter(|r| r.url.ends_with("/queue/2/issue")).count();

    f.harness.get_by_label("In Progress 10").hover();
    f.steps(2);
    assert_eq!(fetches(&jira), 0, "a passing pointer fetches nothing");
    std::thread::sleep(crate::app::PREVIEW_DWELL + Duration::from_millis(50));
    f.steps(2);
    wait_for(&mut f, |f| f.app().preview.get("2").is_some());
    assert!(f.has_text("IN PROGRESS — newest"));
    assert!(f.has_text("SD-10 Laptop 10"), "newest first");
    assert!(!f.has_text("SD-2 Laptop 2"), "at most eight");
    assert!(f.has_text("→ With DEV · 92%"), "the learner's suggestion, inline");
    let request = jira.requests().into_iter().find(|r| r.url.ends_with("/queue/2/issue")).unwrap();
    assert_eq!(request.method, jo_jira::Method::Get, "read-only");
    f.click("SD-9 Laptop 9");
    assert_eq!(f.app().quick.as_ref().map(|q| q.key.as_str()), Some("SD-9"), "quick view, not the browser");

    // Hovering again within a minute reuses what was fetched.
    f.app().close_preview();
    f.harness.get_by_label("In Progress 10").hover();
    // (Embedded in the test harness the old popup covered the row for one frame.)
    f.steps(2);
    std::thread::sleep(crate::app::PREVIEW_DWELL + Duration::from_millis(50));
    f.steps(3);
    assert!(f.app().preview_queue.is_some());
    assert_eq!(fetches(&jira), 1, "cached per queue for 60 s");
}

#[test]
fn new_settings_save_and_take_effect() {
    let mut f = fixture(wiring_config());
    f.steps(2);
    f.click("Settings");
    std::thread::sleep(Duration::from_millis(300));
    f.steps(2);
    f.click("Light");
    f.click("1 hour");
    f.app().settings.as_mut().unwrap().form.hotkey = "Off".into();
    f.click("✓  Save");
    let saved = config::load(&f.dir.path().join(config::FILE_NAME)).unwrap();
    assert_eq!(saved["theme"], "Light");
    assert_eq!(saved["slaAtRiskMinutes"], 60);
    assert_eq!(saved["hotkey"], "Off");
    assert_eq!(saved["slaAtRiskToast"], true, "the others are stored as they were shown");
    f.steps(2);
    assert!(crate::theme::c::is_light(), "the light palette is applied right away");
    assert_eq!(f.harness.ctx.global_style().visuals.panel_fill, crate::theme::c::LIGHT.bg);

    // Dark again.
    f.click("Settings");
    std::thread::sleep(Duration::from_millis(300));
    f.steps(2);
    f.click("Dark");
    f.click("✓  Save");
    f.steps(2);
    assert!(!crate::theme::c::is_light());
    assert_eq!(config::load(&f.dir.path().join(config::FILE_NAME)).unwrap()["theme"], "Dark");
}

#[test]
fn learner_accuracy_table_renders_in_settings() {
    let dir = tempfile::tempdir().unwrap();
    let now = chrono::Local::now().naive_local().format("%Y-%m-%dT%H:%M:%S").to_string();
    fs::write(
        dir.path().join("triage_status.json"),
        json!({"healthy": true, "updatedAt": now,
               "recentPerformance": {
                   "7": {"accuracy": {"predictions": 40, "correct": 36, "pct": 90.0}, "byPredicted": {"IT": [30, 27]}},
                   "30": {"accuracy": {"predictions": 200, "correct": 184, "pct": 92.0}, "byPredicted": {"IT": [150, 139]}}},
               "performanceDrift": {"warnings": [{"label": "Overall accuracy", "dropPoints": 5.5}]},
               "routeSafety": {"With DEV": {"forceReview": true, "reason": "dormant"}}})
        .to_string(),
    )
    .unwrap();
    let mut f = fixture_in(dir, cfg(wiring_config()), FakeJira::new(|_| ok_json(json!({}))), None);
    f.steps(2);
    f.click("Settings");
    for text in [
        "Overall",
        "90% (40)",
        "92% (200)",
        "93% (150)",
        "Overall accuracy dropped 5.5 points",
        "With DEV: always suggested for review — dormant",
    ] {
        assert!(f.has_text(text), "{text}");
    }
}

#[test]
fn card_links_and_the_hotkeys() {
    let mut f = fixture(wiring_config());
    f.steps(2);
    let tx = f.app().tx.clone();
    for url in [
        "https://e.atlassian.net/browse/SD-1",
        "https://evil.example/browse/SD-1",
        "https://e.atlassian.net.evil.example/x",
    ] {
        f.app().card_target(crate::notify::Target::Url(url.into()));
    }
    f.steps(2);
    assert_eq!(
        f.platform.with(|r| r.urls.clone()),
        ["https://e.atlassian.net/browse/SD-1"],
        "only the Jira site opens"
    );

    let visible = f.app().st.visible;
    tx.send(UiEvent::Hotkey).unwrap();
    f.steps(2);
    assert_ne!(f.app().st.visible, visible, "the hotkey toggles the overlay");
    tx.send(UiEvent::Hotkey).unwrap();
    f.steps(2);
    assert_eq!(f.app().st.visible, visible);

    assert!(f.app().search.is_none());
    tx.send(UiEvent::SearchHotkey).unwrap();
    f.steps(2);
    assert!(f.app().search.is_some(), "the quick-search hotkey opens the search box");
}

#[test]
fn a_display_scale_change_refits_the_overlay() {
    let mut f = fixture(wiring_config());
    f.steps(2);
    f.feed(snapshot(&[("Open", 1), ("In Progress", 3)], &[]));
    f.steps(2);
    let before = f.app().rect;
    assert_eq!(before.w, 260);
    f.harness.set_pixels_per_point(1.5);
    f.steps(4);
    let after = f.app().rect;
    assert_eq!(after.w, 390, "width follows the new scale");
    assert!((after.h as f32 - before.h as f32 * 1.5).abs() <= 3.0, "{before:?} -> {after:?}");
}

#[test]
fn hard_errors_replace_the_rows() {
    let mut f = fixture(wiring_config());
    f.steps(2);
    f.feed(Snapshot { error_msg: Some("HTTP 401 — check credentials".into()), ..Default::default() });
    assert!(f.has_text("HTTP 401 — check credentials"));
    assert!(f.has_text("Tap ↻ to retry"));
}

#[test]
fn only_the_latest_of_rapid_report_refreshes_renders() {
    use crate::report::Person;
    use crate::windows::ReportWindow;
    let jira = FakeJira::new(|req| {
        let jql = req.body.as_ref().and_then(|b| b["jql"].as_str()).unwrap_or_default().to_owned();
        let jitter = jql.bytes().fold(0_u64, |a, b| a.wrapping_mul(31).wrapping_add(u64::from(b))) % 40;
        std::thread::sleep(Duration::from_millis(jitter));
        ok_json(json!({"count": 1}))
    });
    for _trial in 0..3 {
        let (tx, rx) = std::sync::mpsc::channel();
        let svc = Services {
            platform: Arc::new(FakePlatform::default()),
            make_transport: jira.make(),
            latest_release: Arc::new(|| Ok(None)),
        };
        let config = cfg(json!({"projectKey": "SD"}));
        let mut window = ReportWindow::new(&config);
        let waker: crate::app::Waker = Arc::new(|| {});
        for click in 0..5 {
            window.people = vec![Person::new(&format!("P{click}"), "")];
            window.refresh(&config, &svc, &tx, &waker);
        }
        let until = Instant::now() + Duration::from_secs(5);
        let mut rendered = Vec::new();
        while Instant::now() < until {
            if let Ok(UiEvent::ReportDone(outcome)) = rx.recv_timeout(Duration::from_millis(300)) {
                window.done(outcome);
                rendered.push(window.rows.first().map(|r| r.name.clone()).unwrap_or_default());
            } else if !rendered.is_empty() {
                break;
            }
        }
        assert_eq!(rendered, ["P4"], "only the last click's result ever renders");
    }
}

#[test]
fn setup_checks_then_saves_and_closes() {
    use crate::setup::SetupApp;
    use std::cell::RefCell;
    use std::rc::Rc;
    let dir = tempfile::tempdir().unwrap();
    let platform = Arc::new(FakePlatform::default());
    let result = Rc::new(RefCell::new(None));
    let jira = FakeJira::new(|req| {
        if req.authorization.is_empty() {
            return crate::testing::status(401);
        }
        ok_json(json!({"displayName": "Sam Carter"}))
    });
    let app = SetupApp::new(&egui::Context::default(), dir.path(), platform.clone(), jira.make(), result.clone());
    let mut harness = Harness::builder()
        .with_size([430.0, 320.0])
        .with_accessibility_check(false)
        .build_ui_state(|ui, app: &mut SetupApp| app.ui(ui), app);
    harness.run_steps(2);
    harness.get_by_label("Save & Launch").click();
    harness.run_steps(2);
    assert_eq!(platform.with(|r| r.messages.clone()), [("Missing".into(), "Jira Domain is required.".into())]);
    harness.state_mut().values = ["https://Acme.atlassian.net/browse/SD-1".into(), "a@b.c".into(), "tok".into()];
    harness.get_by_label("Save & Launch").click();
    let until = Instant::now() + Duration::from_secs(5);
    while !harness.state().done && Instant::now() < until {
        std::thread::sleep(Duration::from_millis(10));
        harness.run_steps(1);
    }
    assert!(harness.state().done);
    assert_eq!(
        platform.with(|r| r.messages.last().cloned()).unwrap(),
        ("Signed in".into(), "Connected to Jira as Sam Carter.".into())
    );
    let saved = result.borrow().clone().unwrap();
    assert_eq!(saved["domain"], "acme.atlassian.net");
    assert_eq!(saved["token"], "tok");
    let on_disk: Value =
        serde_json::from_str(&fs::read_to_string(dir.path().join(config::FILE_NAME)).unwrap()).unwrap();
    assert!(on_disk.get("token").is_none() && on_disk.get("tokenProtected").is_some(), "never written in plain text");
    assert_eq!(jira.requests()[0].url, "https://acme.atlassian.net/rest/api/3/myself");
}

/// A Jira whose queue-2 preview takes a moment, so the loading state shows.
fn slow_preview_jira() -> FakeJira {
    FakeJira::new(|req| {
        if req.url.ends_with("/queue/2/issue") {
            std::thread::sleep(Duration::from_millis(400));
            let values: Vec<Value> = (1..=5)
                .map(|i| {
                    json!({"key": format!("SD-{i}"), "fields": {
                        "summary": format!("A much longer summary for ticket {i} that runs on and on"),
                        "created": format!("2026-11-27T{:02}:00:00.000+0000", i)}})
                })
                .collect();
            return ok_json(json!({ "values": values }));
        }
        ok_json(json!({}))
    })
}

#[test]
fn the_preview_never_jumps_sideways_from_loading_to_loaded() {
    use crate::windows::{POPUP_W, popup_rect};
    let mut f = fixture_in(tempfile::tempdir().unwrap(), cfg(wiring_config()), slow_preview_jira(), None);
    f.steps(2);
    f.feed(snapshot(&[("Open", 0), ("In Progress", 5)], &[]));
    f.harness.get_by_label("In Progress 5").hover();
    f.steps(2);
    std::thread::sleep(crate::app::PREVIEW_DWELL + Duration::from_millis(30));
    f.steps(2);
    assert!(f.app().preview.get("2").is_none(), "still loading");
    let loading = f.app().preview_size.expect("the popup shows while loading");
    assert!(f.has_text("IN PROGRESS — newest"), "with its title at once");
    wait_for(&mut f, |f| f.app().preview.get("2").is_some());
    let loaded = f.app().preview_size.expect("and once loaded");
    assert_eq!(loading.x, POPUP_W, "a fixed width, decided before anything loaded");
    assert_eq!(loading, loaded, "five skeleton rows for five tickets: the same size throughout");
    let area = crate::platform::WorkArea { left: 0, top: 0, right: 1920, bottom: 1032 };
    let anchor = f.app().rect;
    for ppp in [1.0, 1.5] {
        let (a, _) = popup_rect(anchor, loading, ppp, area);
        let (b, _) = popup_rect(anchor, loaded, ppp, area);
        assert_eq!((a.x, a.w), (b.x, b.w), "same x and width at {ppp}");
        assert_eq!(a.x + a.w, anchor.x + anchor.w, "right edges aligned with the overlay");
    }
    assert!(f.has_text("SD-5 A much longer summary for ticket 5"), "the tickets replaced the skeleton");
}

#[test]
fn the_alert_popup_is_sized_from_its_tickets_before_it_shows() {
    let mut f = fixture(wiring_config());
    f.steps(2);
    f.feed(snapshot(&[("Open", 2)], &[("SD-1", "Open"), ("SD-2", "Open")]));
    f.harness.get_by_label("Open 2").hover();
    f.steps(2);
    let first = f.app().popup_size.expect("open");
    f.steps(4);
    assert_eq!(f.app().popup_size, Some(first), "never re-measured into another size");
    assert_eq!(first.x, crate::windows::POPUP_W);
}

#[test]
fn without_slas_the_status_line_shows_only_the_completed_count() {
    let mut config = wiring_config();
    config["slaEnabled"] = json!(false);
    let mut f = fixture(config);
    f.steps(2);
    let mut snap = snapshot(&[("Open", 1)], &[]);
    snap.sla_compliance = None;
    snap.sla_trend = None;
    snap.at_risk = None;
    f.feed(snap);
    assert!(f.app().st.sla.is_none() && f.app().st.at_risk.is_none());
    assert!(f.has_text("5 completed today"));
    let sla_text = |t: &String| t.contains("at risk") || t.contains("SLA breach") || t.starts_with("SLA");
    assert!(!f.texts().iter().any(sla_text), "no empty SLA placeholders");
}

#[test]
fn without_a_learner_there_are_no_hints_or_learner_settings() {
    let mut f = fixture_in(tempfile::tempdir().unwrap(), cfg(wiring_config()), slow_preview_jira(), None);
    f.steps(2);
    f.feed(snapshot(&[("Open", 0), ("In Progress", 5)], &[]));
    f.harness.get_by_label("In Progress 5").hover();
    f.steps(2);
    std::thread::sleep(crate::app::PREVIEW_DWELL + Duration::from_millis(30));
    f.steps(2);
    wait_for(&mut f, |f| f.app().preview.get("2").is_some());
    assert!(f.has_text("SD-1 A much longer summary"));
    assert!(!f.texts().iter().any(|t| t.starts_with("→") || t.starts_with("⚠\u{FE0E}")), "no learner hints");
    f.app().close_preview();
    f.click("Settings");
    assert!(!f.has_text("TRIAGE LEARNER"), "no learner section without its status file");
    assert!(!f.has_text("Accuracy"), "and no accuracy table");
}

#[test]
fn a_desk_with_no_queues_says_so() {
    let mut f = fixture(wiring_config());
    f.steps(2);
    f.feed(Snapshot::default());
    assert!(f.has_text("No queues found in this service desk"));
    assert!(f.has_text("0 completed today"), "the status line still shows");
    assert!(f.app().st.rows.is_empty());
}

#[test]
fn many_queues_scroll_inside_a_capped_overlay() {
    let mut f = fixture(wiring_config());
    f.steps(2);
    let names: Vec<String> = (0..60).map(|i| format!("Queue {i}")).collect();
    let queues: Vec<(&str, u64)> = names.iter().map(|n| (n.as_str(), 3)).collect();
    f.feed(snapshot(&queues, &[]));
    f.steps(3);
    let rect = f.app().rect;
    let work_h = 1032;
    assert!(rect.h <= work_h - 20, "the overlay stops growing at the work area ({} px)", rect.h);
    assert!(rect.h >= 400, "but does use the room ({} px)", rect.h);
    assert!(f.has_text("Queue 0 3"), "the first rows show");
    assert!(f.has_text("Quit"), "and the footer stays reachable");

    // Compact rows: the same list in less height.
    let mut config = wiring_config();
    config["compactRows"] = json!(true);
    let mut g = fixture(config);
    g.steps(2);
    g.feed(snapshot(&queues[..10], &[]));
    g.steps(2);
    f.feed(snapshot(&queues[..10], &[]));
    f.steps(2);
    assert!(g.app().rect.h < f.app().rect.h, "{} vs {}", g.app().rect.h, f.app().rect.h);
}

#[test]
fn long_names_and_huge_counts_stay_inside_the_overlay() {
    let mut config = wiring_config();
    config["overlayWidth"] = json!(200);
    config["serviceDeskName"] = json!("Global Infrastructure and Workplace Technology Service Desk");
    let mut f = fixture(config);
    f.steps(2);
    let long = "Customer escalations awaiting a second-line engineer in the regional office";
    f.feed(snapshot(&[(long, 99_999), ("Q", 123_456)], &[]));
    f.steps(2);
    let label = format!("{long} 99999");
    assert!(f.has_text(&label), "the full name stays readable to screen readers");
    assert!(f.has_text("Q 123456"), "the exact count stays readable to screen readers");
    assert_eq!(crate::view::count_text(123_456), "99,999+");
    let title = f.harness.get_by_label("Open service desk in Jira").rect();
    let gear = f.harness.get_by_label("Settings").rect();
    assert!(title.right() <= gear.left() + 4.0, "a long desk name is cut before the gear: {title:?} {gear:?}");
}

#[test]
fn the_overlay_is_compact_and_keeps_one_left_and_one_right_edge() {
    use crate::model::AtRisk;
    use crate::view::grid;
    let mut f = fixture(wiring_config());
    f.steps(2);
    let names = ["Assigned to me", "Open", "Newly Opened", "ON Hold", "In Progress", "Approval Needed", "Scheduled"];
    let queues: Vec<(&str, u64)> = names.iter().map(|n| (*n, 7)).collect();
    f.feed(snapshot(&queues, &[]));
    f.steps(2);
    let h = f.app().rect.h;
    assert!((240..=265).contains(&h), "seven queues at 260 px wide: about the older layout's height ({h} px)");

    let row = f.harness.get_by_label("In Progress 7").rect();
    let done = f.harness.get_by_label("5 completed today").rect();
    let title = f.harness.get_by_label("Open service desk in Jira").rect();
    let gear = f.harness.get_by_label("Settings").rect();
    let live =
        f.harness.query_all(By::new().role(Role::Label)).find(|n| text_of(n).is_some_and(|t| t.contains("Live")));
    let live = live.expect("the status").rect();
    assert_eq!(row.height(), grid::ROW_H);
    assert_eq!(done.height(), grid::STATUS_H);
    for (what, left) in [("title", title.left()), ("completed", done.left())] {
        assert_eq!(left, row.left(), "{what} starts on the rows' left edge");
    }
    for (what, right) in [("completed", done.right()), ("status", live.right())] {
        assert!((right - row.right()).abs() < 0.5, "{what} ends on the rows' right edge: {right} vs {}", row.right());
    }
    let glyph_right = gear.center().x + grid::ICON / 2.0;
    assert!((glyph_right - row.right()).abs() < 0.5, "the gear's glyph ends there too");

    // The at-risk warning is a slim line of its own, adding just its height.
    let mut snap = snapshot(&queues, &[]);
    snap.at_risk = Some(AtRisk { count: 1, tickets: vec![("SD-1".into(), None)], breach_at_ms: None });
    f.feed(snap);
    f.steps(2);
    let line = f.harness.get_by_label("⚠ 1 ticket near SLA breach").rect();
    assert_eq!(line.left(), row.left());
    assert_eq!(f.app().rect.h, h + grid::RISK_H as i32, "only the line's own height");
}

// ── Live texts, schedules and the first open ─────────────────────────────

#[test]
fn the_overlay_ticks_once_a_second_only_while_a_live_text_shows() {
    use chrono::TimeZone;
    let mut f = fixture(wiring_config());
    f.steps(2);
    f.feed(snapshot(&[("Open", 1)], &[]));
    f.steps(2);
    let now = Instant::now();
    let wall = chrono::Local.with_ymd_and_hms(2026, 11, 30, 14, 0, 7).unwrap() + chrono::Duration::milliseconds(400);
    assert!(f.app().st.visible && f.app().st.status_ticks, "shown, saying \"● Live · …\"");
    assert_eq!(f.app().next_tick(now, wall), Some(now + Duration::from_millis(602)), "just after the next second");

    // A status that doesn't tell the time: no ticking at all...
    f.app().st.status_ticks = false;
    assert_eq!(f.app().next_tick(now, wall), None);
    // ...unless a popup lists ticket ages: then once a minute.
    f.app().st.tooltip_open = true;
    assert_eq!(f.app().next_tick(now, wall), Some(now + Duration::from_millis(602) + Duration::from_secs(52)));
    f.app().st.tooltip_open = false;
    // Settings open (the next-refresh countdown): every second.
    f.app().settings = Some(f.app().build_settings());
    assert_eq!(f.app().next_tick(now, wall), Some(now + Duration::from_millis(602)));
    f.app().settings = None;

    // Hidden: nothing ticks, whatever it would show.
    f.app().st.status_ticks = true;
    f.app().st.visible = false;
    assert_eq!(f.app().next_tick(now, wall), None);
}

#[test]
fn ticket_ages_count_on_while_a_popup_is_open() {
    let mut issue = crate::model::Issue::new("SD-1", Some("Printer"), "Open");
    issue.created = Some("2026-11-30T12:00:00.000+0000".into());
    let at = |mins: i64| {
        crate::preview::parse_created("2026-11-30T12:00:00.000+0000").unwrap() + chrono::Duration::minutes(mins)
    };
    let detail =
        |mins| match &crate::alerts::popup_lines_at(std::slice::from_ref(&issue), &Default::default(), at(mins))[0] {
            crate::alerts::PopupLine::Ticket { detail, .. } => detail.clone(),
            _ => None,
        };
    assert_eq!(detail(14).as_deref(), Some("14m"));
    assert_eq!(detail(15).as_deref(), Some("15m"), "re-rendered a minute later, it has moved on");
    assert_eq!(detail(125).as_deref(), Some("2h"));
    assert_eq!(detail(60 * 24 + 1).as_deref(), Some("1d"));
}

#[test]
fn the_at_risk_line_counts_down_to_the_nearest_breach() {
    use crate::view::at_risk_line;
    let now = 1_000_000;
    assert_eq!(at_risk_line(1, None, now), "1 ticket near SLA breach", "no SLA clock known: the plain line");
    assert_eq!(at_risk_line(1, Some(now + 18 * 60_000 + 5_000), now), "1 ticket near SLA breach · 18m left");
    assert_eq!(at_risk_line(3, Some(now + 40_000), now), "3 tickets near SLA breach · <1m left");
    assert_eq!(at_risk_line(2, Some(now + 65 * 60_000), now), "2 tickets near SLA breach · 1h 05m left");
    assert_eq!(at_risk_line(1, Some(now - 1), now), "1 ticket near SLA breach · due now");
    assert_eq!(at_risk_line(123_456, None, now), "99,999+ tickets near SLA breach", "huge counts stay short");

    // On screen: the line and its accessible name carry the countdown.
    let mut f = fixture(wiring_config());
    f.steps(2);
    let mut snap = snapshot(&[("Open", 1)], &[]);
    let breach = chrono::Utc::now().timestamp_millis() + 18 * 60_000 + 30_000;
    snap.at_risk =
        Some(crate::model::AtRisk { count: 1, tickets: vec![("SD-1".into(), None)], breach_at_ms: Some(breach) });
    f.feed(snap);
    f.steps(2);
    assert!(f.has_text("⚠ 1 ticket near SLA breach · 18m left"));
    assert!(f.app().next_tick(Instant::now(), chrono::Local::now()).is_some(), "it ticks while shown");
}

#[test]
fn settings_explain_the_interval_and_count_down_to_the_next_refresh() {
    use crate::view::{REFRESH_NOTE, next_stats_text};
    assert_eq!(crate::poll::LIVE_POLL, Duration::from_secs(5), "the note says 5 s");
    assert_eq!(crate::poll::TREND_EVERY, Duration::from_secs(15 * 60), "the note says 15 min");
    assert!(REFRESH_NOTE.contains("every 5 s") && REFRESH_NOTE.contains("15 min"));
    assert_eq!(next_stats_text(Some(Duration::from_secs(42))), "Next stats refresh in 0:42");
    assert_eq!(next_stats_text(Some(Duration::from_secs(300))), "Next stats refresh in 5:00");
    assert_eq!(next_stats_text(Some(Duration::from_secs(7200))), "Next stats refresh in 2:00:00", "any interval");
    assert_eq!(next_stats_text(Some(Duration::ZERO)), "Stats refresh due with the next poll");
    assert_eq!(next_stats_text(None), "Stats refresh pending…");

    let mut f = fixture(wiring_config());
    f.steps(2);
    let mut snap = snapshot(&[("Open", 1)], &[]);
    snap.next_stats_in = Some(Duration::from_secs(42));
    f.feed(snap);
    f.click("Settings");
    finish_opening(&mut f);
    f.steps(1);
    assert!(
        f.has_text("Next stats refresh in 0:42") || f.has_text("Next stats refresh in 0:41"),
        "the countdown shows under the choices"
    );
    // Refresh now: pending until the forced refresh reports back.
    f.app().refresh();
    f.steps(2);
    assert!(f.has_text("Stats refresh pending…"));
}

#[test]
fn the_trend_tooltip_says_what_each_figure_is_based_on() {
    use crate::model::SlaTrend;
    use crate::view::trend_rows;
    let t = SlaTrend { five: Some(94), twenty: Some(101), five_total: Some(82), twenty_total: Some(1) };
    assert_eq!(
        trend_rows(&t, true),
        [
            ("5 working days".to_owned(), Some(94), Some("82 tickets".to_owned())),
            ("20 working days".to_owned(), Some(100), Some("1 ticket".to_owned()))
        ]
    );
    let none = trend_rows(&SlaTrend::default(), false);
    assert_eq!(none[0], ("5 days".to_owned(), None, None), "nothing fetched: no figure, no count");
}

#[test]
fn settings_never_read_files_or_the_registry_on_the_opening_frame() {
    let dir = tempfile::tempdir().unwrap();
    let now = chrono::Local::now().naive_local().format("%Y-%m-%dT%H:%M:%S").to_string();
    fs::write(
        dir.path().join("triage_status.json"),
        json!({"healthy": true, "updatedAt": now, "provenance": {"trainedOnDecisions": 12}}).to_string(),
    )
    .unwrap();
    let mut f = fixture_in(dir, cfg(wiring_config()), FakeJira::new(|_| ok_json(json!({}))), None);
    wait_for(&mut f, |f| f.app().settings_facts.is_some());
    // From here the panel is built from the background read: change the
    // file and the open shows the cached facts, then the fresh ones.
    let cached = f.app().settings_facts.clone().unwrap();
    assert!(cached.learner.is_some());
    fs::remove_file(f.dir.path().join("triage_status.json")).unwrap();
    f.app().toggle_settings();
    assert_eq!(f.app().settings.as_ref().unwrap().learner, cached.learner, "the opening frame used the cache");
    wait_for(&mut f, |f| f.app().settings.as_ref().is_some_and(|p| p.learner.is_none()));
    assert!(f.app().settings_facts.as_ref().unwrap().learner.is_none(), "and the cache is fresh for next time");
}

#[test]
fn the_settings_view_is_laid_out_once_unseen_before_the_first_open() {
    let mut f = fixture(wiring_config());
    f.steps(2);
    f.feed(snapshot(&[("Open", 1)], &[]));
    std::thread::sleep(crate::state::FADE);
    f.steps(2);
    let fonts_before = f.harness.ctx.fonts(|fonts| fonts.font_atlas_fill_ratio());
    f.app().prewarm_at = Some(Instant::now() - Duration::from_millis(1));
    f.steps(1);
    assert!(f.app().prewarm_at.is_none(), "done once");
    assert!(f.app().settings.is_none() && !f.app().st.in_settings, "and nothing opened");
    assert!(!f.has_text("Reconfigure credentials…"), "nothing of it is shown or announced");
    assert!(f.has_text("Open 1"), "the overlay is as it was");
    let fonts_after = f.harness.ctx.fonts(|fonts| fonts.font_atlas_fill_ratio());
    assert!(fonts_after > fonts_before, "glyphs went into the atlas: {fonts_before} -> {fonts_after}");
    // Busy (Settings already open): it waits rather than drawing over them.
    f.app().prewarm_at = Some(Instant::now() - Duration::from_millis(1));
    f.app().toggle_settings();
    assert!(f.app().prewarm_at.is_none(), "an open does the work itself");
}

/// A desk that shares nothing with this one: other queue names, another
/// project key, an SLA field under another name, a minimal config.
#[test]
fn a_minimal_config_against_a_different_desk_works_end_to_end() {
    let jira = FakeJira::new(|req| {
        let url = req.url.as_str();
        if url.ends_with("/queue") {
            ok_json(json!({"values": [
                {"id": 31, "name": "Triage Inbox", "issueCount": 2},
                {"id": 32, "name": "Escalations L2 — Network & Telephony", "issueCount": 41},
                {"id": 33, "name": "Waiting on vendor", "issueCount": 0}]}))
        } else if url.ends_with("/rest/api/3/field") {
            ok_json(json!([{"id": "customfield_900", "name": "Respond By"}]))
        } else if url.ends_with("approximate-count") {
            ok_json(json!({"count": 3}))
        } else if url.ends_with("/search/jql") {
            ok_json(json!({"issues": [], "isLast": true}))
        } else {
            ok_json(json!({"values": []}))
        }
    });
    let platform = Arc::new(FakePlatform::default());
    let svc =
        Services { platform: platform.clone(), make_transport: jira.make(), latest_release: Arc::new(|| Ok(None)) };
    let dir = tempfile::tempdir().unwrap();
    let config = cfg(json!({"domain": "helpdesk.example.org", "email": "x@example.org", "token": "t",
                            "serviceDeskId": 7, "projectKey": "HELP"}));
    let app = OverlayApp::new(
        &egui::Context::default(),
        dir.path(),
        config,
        svc,
        Box::new(|_, _| {}),
        Options { hwnd: None, tray: false, poller: true, hotkey: false },
    );
    let harness =
        Harness::builder().with_size([420.0, 1200.0]).with_accessibility_check(false).with_max_steps(8).build_ui_state(
            |ui, app: &mut OverlayApp<'static>| {
                app.logic(ui.ctx());
                app.ui(ui);
            },
            app,
        );
    let mut f = Fixture { harness, platform, reasons: Arc::default(), dir };
    wait_for(&mut f, |f| !f.app().st.rows.is_empty());
    f.steps(2);
    assert!(f.has_text("Triage Inbox 2") && f.has_text("Escalations L2 — Network & Telephony 41"));
    assert!(f.app().alert_picker.is_some(), "no alert queues yet: the first-run picker is offered");
    f.click("Don't alert me — just show the counts");
    f.steps(2);
    let status = f.app().st.status.0.clone();
    assert!(status.starts_with("● Live · "), "{status}");
    // The default SLA name doesn't exist on this desk: at-risk degrades.
    assert!(f.app().st.snap.at_risk.as_ref().is_none_or(|r| r.breach_at_ms.is_none()));
    assert!(f.app().stats_due.is_some(), "the next stats refresh is known");
    f.click("Settings");
    finish_opening(&mut f);
    f.steps(1);
    assert!(f.has_text("Triage Inbox"), "Settings list this desk's queues");
    assert!(
        !f.texts().iter().any(|t| t.contains("SD-") || t.contains("Newly Opened") && !t.contains("tray")),
        "nothing of another desk leaks in"
    );
    let ctx = f.harness.ctx.clone();
    f.app().close(&ctx);
}

// ── Notification cards, quick view, quick search and Mine ────────────────

fn new_ticket_snapshots(f: &mut Fixture) {
    f.feed(snapshot(&[("Open", 1)], &[("SD-1", "Open")]));
    f.feed(snapshot(&[("Open", 2)], &[("SD-1", "Open"), ("SD-2", "Open")]));
}

#[test]
fn new_tickets_raise_a_card_that_opens_quick_view() {
    let mut f = fixture(wiring_config());
    f.steps(2);
    new_ticket_snapshots(&mut f);
    assert_eq!(f.app().cards.stack.visible().len(), 1, "one card for the new ticket");
    assert_eq!(f.platform.with(|r| r.beeps), 1, "with the sound");
    let label = "New ticket in Open · SD-2 Printer SD-2";
    assert!(f.has_text(label), "the card shows (embedded in the test harness)");
    f.click(label);
    assert_eq!(f.app().quick.as_ref().map(|q| q.key.as_str()), Some("SD-2"));
    f.steps(2);
    let now = Instant::now() + crate::notify::ANIM;
    f.app().cards.stack.tick(now, false);
    assert!(f.app().cards.stack.visible().is_empty(), "a clicked card closes");
}

#[test]
fn a_settled_card_draws_by_itself_and_still_works() {
    let label = "New ticket in Open · SD-2 Printer SD-2";
    let card = || {
        let mut f = fixture(wiring_config());
        f.app().cards.windowless = true;
        f.steps(2);
        new_ticket_snapshots(&mut f);
        f.steps(4);
        assert!(f.app().cards.paints()[0].1 > 2, "past the first paints: {:?}", f.app().cards.paints());
        f
    };
    let mut f = card();
    assert!(f.has_text(label), "still shown");
    f.click(label);
    assert_eq!(f.app().quick.as_ref().map(|q| q.key.as_str()), Some("SD-2"), "a click opens the ticket");

    let mut f = card();
    f.harness.get_by_label(label).hover();
    f.steps(2);
    f.click("Close notification");
    f.steps(2);
    assert!(f.app().quick.is_none() && f.app().cards.stack.visible().is_empty(), "and ✕ only closes it");
}

#[test]
fn cards_close_on_their_x_and_respect_settings_and_quiet_hours() {
    let mut f = fixture(wiring_config());
    f.steps(2);
    new_ticket_snapshots(&mut f);
    f.harness.get_by_label("New ticket in Open · SD-2 Printer SD-2").hover();
    f.steps(2);
    f.click("Close notification");
    assert!(f.app().quick.is_none(), "the close button opens nothing");
    assert!(f.app().cards.stack.visible().is_empty());

    // Windows' "do not disturb": no cards (the overlay still updates).
    let mut f = fixture(wiring_config());
    f.steps(2);
    *f.platform.quiet.lock().unwrap() = true;
    new_ticket_snapshots(&mut f);
    assert!(f.app().cards.stack.is_empty());
    assert_eq!(f.app().st.rows[0].count, 2);

    // "Show notification cards" off.
    let mut c = wiring_config();
    c["notificationsEnabled"] = json!(false);
    let mut f = fixture(c);
    f.steps(2);
    new_ticket_snapshots(&mut f);
    assert!(f.app().cards.stack.is_empty());
}

#[test]
fn a_card_for_several_tickets_opens_the_alert_list() {
    let mut f = fixture(wiring_config());
    f.steps(2);
    f.feed(snapshot(&[("Open", 0)], &[]));
    f.app().st.user_hide(Instant::now());
    f.feed(snapshot(&[("Open", 3)], &[("SD-1", "Open"), ("SD-2", "Open"), ("SD-3", "Open")]));
    let card = f.app().cards.stack.visible()[0].notice.clone();
    assert_eq!(card.target, crate::notify::Target::AlertQueue);
    f.app().card_target(card.target);
    assert!(f.app().st.visible && f.app().st.tooltip_open, "the overlay shows with its alert list open");
}

fn ticket_jira() -> FakeJira {
    FakeJira::new(|req| {
        let path = req.url.trim_start_matches("https://e.atlassian.net");
        let now = chrono::Utc::now().timestamp_millis();
        match path {
            "/rest/api/3/issue/SD-7" => {
                // Slow enough for the skeleton to be seen.
                std::thread::sleep(Duration::from_millis(250));
                ok_json(json!({"key": "SD-7", "fields": {
                "summary": "VPN drops every hour",
                "status": {"name": "Waiting for support", "statusCategory": {"key": "indeterminate"}},
                "priority": {"name": "High"}, "reporter": {"displayName": "Ana Lima"},
                "created": "2026-11-29T09:00:00.000+0000",
                "description": {"type": "doc", "content": [{"type": "bulletList", "content": [
                    {"type": "listItem", "content": [{"type": "paragraph", "content": [{"type": "text", "text": "Drops at :00"}]}]}]}]},
                "issuelinks": [{"type": {"outward": "blocks"}, "outwardIssue": {"key": "SD-9", "fields": {"summary": "Firewall"}}}],
                "attachment": [{"filename": "vpn.log", "size": 2048}]}}))
            }
            "/rest/api/3/issue/SD-7/comment" => ok_json(json!({"comments": [
                {"id": "1", "author": {"displayName": "Ana Lima"}, "created": "2026-11-30T08:00:00.000+0000", "jsdPublic": true,
                 "body": {"type": "doc", "content": [{"type": "paragraph", "content": [{"type": "text", "text": "Still dropping"}]}]}},
                {"id": "2", "author": {"displayName": "Sam Carter"}, "created": "2026-11-30T09:00:00.000+0000", "jsdPublic": false,
                 "body": {"type": "doc", "content": [{"type": "paragraph", "content": [{"type": "text", "text": "Checking the tunnel"}]}]}}]})),
            "/rest/servicedeskapi/request/SD-7/sla" => ok_json(json!({"values": [
                {"name": "Time to first response", "ongoingCycle": {"breachTime": {"epochMillis": now + 65 * 60_000 + 30_000}}},
                {"name": "Time to resolution", "ongoingCycle": {"breached": true, "remainingTime": {"millis": -600_000}}}]})),
            "/rest/servicedeskapi/request/SD-7" => ok_json(json!({"requestType": {"name": "Get IT help"}})),
            _ => crate::testing::status(404),
        }
    })
}

#[test]
fn quick_view_shows_a_ticket_and_only_reads() {
    let jira = ticket_jira();
    let mut f = fixture_in(tempfile::tempdir().unwrap(), cfg(wiring_config()), jira.clone(), None);
    f.steps(2);
    f.app().open_ticket("sd-7");
    f.steps(2);
    assert!(f.has_text("Loading ticket…"), "a skeleton while it loads");
    wait_for(&mut f, |f| matches!(f.app().tickets.get("SD-7"), Some(Ok(_))));
    for text in [
        "VPN drops every hour",
        "Status: Waiting for support",
        "Priority: High",
        "Request type: Get IT help",
        "Reporter: Ana Lima",
        "Assignee: Unassigned",
        "Time to first response: 1h 05m left",
        "Time to resolution: Breached 10m ago",
        "Drops at :00",
        "Checking the tunnel",
        "blocks SD-9",
        "vpn.log 2 KB",
    ] {
        assert!(f.has_text(text), "{text}");
    }
    assert!(f.has_text("COMMENTS · 2"));
    assert!(jira.requests().iter().all(|r| r.method == jo_jira::Method::Get), "GETs only");
    f.click("Open in Jira");
    assert_eq!(f.platform.with(|r| r.urls.clone()), ["https://e.atlassian.net/browse/SD-7"]);
    f.click("Copy key");
    assert!(f.app().quick.is_some());
    assert!(f.app().quick_view_ticks(), "a running SLA ticks every second");
    // A linked ticket replaces it; Escape closes.
    // Below the fold in the scrolling body: clicked the way a screen reader would.
    f.harness.get_by_label("blocks SD-9").click_accesskit();
    f.steps(3);
    assert_eq!(f.app().quick.as_ref().map(|q| q.key.as_str()), Some("SD-9"));
    wait_for(&mut f, |f| f.app().tickets.get("SD-9").is_some());
    assert!(f.has_text("This ticket doesn't exist, or you can't see it"));
    f.harness.key_press(egui::Key::Escape);
    f.steps(2);
    assert!(f.app().quick.is_none());
    let fetched = jira.requests().iter().filter(|r| r.url.ends_with("/issue/SD-7")).count();
    f.app().open_ticket("SD-7");
    f.steps(2);
    assert_eq!(jira.requests().iter().filter(|r| r.url.ends_with("/issue/SD-7")).count(), fetched, "cached");
}

#[test]
fn quick_search_finds_and_opens_tickets() {
    let jira = FakeJira::new(|req| {
        if req.url.ends_with("/search/jql") {
            return ok_json(json!({"issues": [
                {"key": "SD-1", "fields": {"summary": "VPN down", "status": {"name": "Open", "statusCategory": {"key": "new"}}}},
                {"key": "SD-2", "fields": {"summary": "VPN slow", "assignee": {"displayName": "Sam Carter"}}}]}));
        }
        crate::testing::status(404)
    });
    let mut f = fixture_in(tempfile::tempdir().unwrap(), cfg(wiring_config()), jira.clone(), None);
    f.steps(2);
    f.click("Search tickets");
    assert!(f.app().search.is_some(), "the footer's search button opens the box");
    f.steps(2);
    f.harness.get_by_role(Role::TextInput).type_text("vpn \"x\"");
    f.steps(2);
    assert!(jira.requests().is_empty(), "debounced: nothing while typing");
    std::thread::sleep(crate::search::DEBOUNCE + Duration::from_millis(30));
    f.steps(2);
    wait_for(&mut f, |f| f.has_text("SD-2 VPN slow"));
    let body = jira.requests()[0].body.clone().unwrap();
    assert_eq!(body["jql"], r#"project = SD AND text ~ "vpn x" ORDER BY updated DESC"#);
    assert_eq!(jira.requests()[0].method, jo_jira::Method::Post);
    assert!(jira.requests()[0].url.ends_with("/rest/api/3/search/jql"), "the read-only search endpoint");
    f.harness.key_press(egui::Key::ArrowDown);
    f.steps(1);
    f.harness.key_press(egui::Key::Enter);
    f.steps(2);
    assert!(f.app().search.is_none(), "Enter closes the box...");
    assert_eq!(f.app().quick.as_ref().map(|q| q.key.as_str()), Some("SD-2"), "...and opens the highlighted ticket");
}

fn mine_update(tickets: Value, notices: Vec<crate::notify::Notice>) -> UiEvent {
    let now = chrono::Utc::now().timestamp_millis();
    let list = crate::mine::parse_tickets(&json!({ "issues": tickets }), &["cf_1".into()], now);
    UiEvent::Mine(Box::new(crate::mine::MineUpdate {
        me: Some(crate::mine::Me { account_id: "me".into(), name: "Me".into() }),
        list: list.map(crate::mine::MineList::new),
        notices,
    }))
}

fn my_tickets() -> Value {
    let soon = chrono::Utc::now().timestamp_millis() + 12 * 60_000 + 30_000;
    json!([
        {"key": "SD-3", "fields": {"summary": "Printer jam", "priority": {"name": "Low"}}},
        {"key": "SD-4", "fields": {"summary": "VPN for new starter", "cf_1": {"ongoingCycle": {"breachTime": {"epochMillis": soon}}}}}
    ])
}

#[test]
fn mine_lists_my_tickets_most_urgent_first() {
    let mut f = fixture(wiring_config());
    f.steps(2);
    f.feed(snapshot(&[("Open", 1)], &[]));
    assert!(!f.has_text("My tickets"), "no switch until Mine is known to work");
    let tx = f.app().tx.clone();
    tx.send(mine_update(my_tickets(), vec![])).unwrap();
    f.steps(3);
    f.click("My tickets");
    assert!(f.app().mine.showing());
    assert_eq!(f.app().config()["overlayView"], "Mine", "remembered");
    let labels = f.labels(Role::Button);
    let first = labels.iter().position(|l| l == "SD-4 VPN for new starter").unwrap();
    let second = labels.iter().position(|l| l == "SD-3 Printer jam").unwrap();
    assert!(first < second, "nearest breach first: {labels:?}");
    let now = Instant::now();
    let wall = chrono::Local::now();
    f.app().st.status_ticks = false;
    assert!(f.app().next_tick(now, wall).is_some(), "the time left ticks while Mine shows");
    f.click("SD-4 VPN for new starter");
    assert_eq!(f.app().quick.as_ref().map(|q| q.key.as_str()), Some("SD-4"));
    f.click("All queues");
    assert!(!f.app().mine.showing() && f.has_text("Open 1"));

    // An empty list says so; an unavailable Mine hides the switch.
    f.click("My tickets");
    tx.send(mine_update(json!([]), vec![])).unwrap();
    f.steps(3);
    assert!(f.has_text("No open tickets assigned to you"));
    tx.send(UiEvent::Mine(Box::new(crate::mine::MineUpdate { me: None, list: None, notices: vec![] }))).unwrap();
    f.steps(3);
    assert!(!f.app().mine.showing() && !f.has_text("My tickets") && f.has_text("Open 1"));
}

#[test]
fn smart_alerts_raise_cards_unless_snoozed_or_switched_off() {
    use crate::notify::{Kind, Line, Notice, Target};
    let notice = || {
        let lines = vec![Line::ticket("SD-4", Some("VPN"))];
        Notice::new(Kind::Assigned, "Assigned to you", lines, Target::Ticket("SD-4".into()), "assigned:SD-4".into())
    };
    let mut f = fixture(wiring_config());
    f.steps(2);
    let tx = f.app().tx.clone();
    tx.send(mine_update(my_tickets(), vec![notice()])).unwrap();
    f.steps(3);
    assert_eq!(f.app().cards.stack.visible().len(), 1);
    assert_eq!(f.platform.with(|r| r.beeps), 1);
    assert!(f.has_text("Assigned to you · SD-4 VPN"));

    f.app().snooze(15);
    let mut snoozed = notice();
    snoozed.dedupe = "assigned:SD-5".into();
    tx.send(mine_update(my_tickets(), vec![snoozed])).unwrap();
    f.steps(3);
    assert_eq!(f.app().cards.stack.len(), 1, "snoozed: no new card");

    let mut c = wiring_config();
    c["notificationsEnabled"] = json!(false);
    let mut f = fixture(c);
    f.steps(2);
    f.app().tx.clone().send(mine_update(my_tickets(), vec![notice()])).unwrap();
    f.steps(3);
    assert!(f.app().cards.stack.is_empty() && f.platform.with(|r| r.beeps == 0));
}

#[test]
fn the_new_settings_are_saved_as_shown() {
    let mut f = fixture(wiring_config());
    f.steps(2);
    f.click("Settings");
    finish_opening(&mut f);
    assert!(f.has_text("Show notification cards"));
    f.click("I'm mentioned in a comment");
    f.click("✓  Save");
    let saved = config::load(&f.dir.path().join(config::FILE_NAME)).unwrap();
    assert_eq!(saved["alertMentions"], false);
    for key in ["alertAssigned", "alertReplies", "alertMineAtRisk"] {
        assert_eq!(saved[key], true, "{key}, as shown");
    }
    assert_eq!(saved["searchHotkey"], "Ctrl+Alt+K");
}

#[test]
fn the_trend_rows_fit_inside_the_overlay_window() {
    use crate::model::SlaTrend;
    use crate::view::trend_rows;
    let t = SlaTrend { five: Some(94), twenty: Some(95), five_total: Some(152), twenty_total: Some(698) };
    let rows = trend_rows(&t, true);
    for width in [220.0_f32, 260.0, 400.0] {
        let used = Arc::new(Mutex::new(0.0_f32));
        let (seen, rows) = (used.clone(), rows.clone());
        let mut harness =
            Harness::builder().with_size([width, 120.0]).with_accessibility_check(false).build_ui(move |ui| {
                crate::theme::install_fonts(ui.ctx());
                let start = ui.cursor().left();
                widgets_trend(ui, &rows);
                *seen.lock().unwrap() = ui.min_rect().right() - start;
            });
        harness.run_steps(2);
        let used = *used.lock().unwrap();
        // The tooltip adds its own margins around the rows.
        assert!(used + 28.0 <= width + 0.5, "rows {used} pt wide in a {width} pt window");
    }
}

fn widgets_trend(ui: &mut egui::Ui, rows: &[(String, Option<u8>, Option<String>)]) {
    crate::widgets::trend_bars(ui, rows, |_| egui::Color32::GREEN);
}

/// A visible overlay that eases its resizes, with `queues` queues and Mine.
fn resizing_overlay(queues: usize) -> Fixture {
    let mut f = fixture(wiring_config());
    f.steps(2);
    let names: Vec<String> = (0..queues).map(|i| format!("Queue {i}")).collect();
    let rows: Vec<(&str, u64)> = names.iter().map(|n| (n.as_str(), 3)).collect();
    f.feed(snapshot(&rows, &[]));
    let tx = f.app().tx.clone();
    tx.send(mine_update(my_tickets(), vec![])).unwrap();
    f.steps(3);
    f.app().st.visible = true;
    f.app().st.mapped = true;
    f.app().smooth_resize = true;
    f.steps(2);
    f
}

/// Step until the resize settles; every rect on the way.
fn rects_until_settled(f: &mut Fixture) -> Vec<crate::placement::Rect> {
    let mut seen = vec![f.app().rect];
    let give_up = Instant::now() + Duration::from_secs(5);
    loop {
        f.steps(1);
        let now = Instant::now();
        let app = f.app();
        seen.push(app.rect);
        if !app.morph.running() {
            break;
        }
        assert!(now < give_up, "the resize never settled");
        std::thread::sleep(Duration::from_millis(5));
    }
    f.steps(2);
    seen.push(f.app().rect);
    seen
}

fn assert_smooth(seen: &[crate::placement::Rect], what: &str) {
    let (first, last) = (seen[0], *seen.last().unwrap());
    assert_ne!(first.h, last.h, "{what}: the height changes");
    let way = (last.h - first.h).signum();
    assert!(seen.windows(2).all(|w| (w[1].h - w[0].h) * way >= 0), "{what}: one direction only: {seen:?}");
    assert!(seen.iter().any(|r| r.h != first.h && r.h != last.h), "{what}: passes through sizes between: {seen:?}");
    assert!(
        seen.iter().all(|r| r.y + r.h == first.y + first.h && r.x == first.x && r.w == first.w),
        "{what}: the bottom-right corner never moves: {seen:?}"
    );
}

#[test]
fn switching_between_all_and_mine_resizes_smoothly_both_ways() {
    for queues in [12, 60] {
        let mut f = resizing_overlay(queues);
        let all = f.app().rect;
        f.app().set_mine_view(true);
        assert_smooth(&rects_until_settled(&mut f), "All to Mine");
        f.app().set_mine_view(false);
        assert_smooth(&rects_until_settled(&mut f), "Mine to All");
        assert_eq!(f.app().rect, all, "back to exactly the same place ({queues} queues)");
        assert!(f.has_text("Quit"));
    }
}

#[test]
fn the_at_risk_line_and_queue_changes_resize_smoothly() {
    let mut f = resizing_overlay(4);
    let mut snap = snapshot(&[("Queue 0", 3), ("Queue 1", 3), ("Queue 2", 3), ("Queue 3", 3)], &[]);
    snap.at_risk = Some(crate::model::AtRisk { count: 1, tickets: vec![("SD-1".into(), None)], breach_at_ms: None });
    let before = f.app().rect;
    let tx = f.app().tx.clone();
    tx.send(UiEvent::Poll(PollEvent::Fetched(Box::new(snap)))).unwrap();
    let mut seen = rects_until_settled(&mut f);
    seen.insert(0, before);
    assert_smooth(&seen, "the at-risk line");
    let before = f.app().rect;
    tx.send(UiEvent::Poll(PollEvent::Fetched(Box::new(snapshot(&[("Queue 0", 3)], &[]))))).unwrap();
    let mut seen = rects_until_settled(&mut f);
    seen.insert(0, before);
    assert_smooth(&seen, "fewer queues");
}

#[test]
fn resizes_are_instant_with_animations_off_or_hidden() {
    for hidden in [false, true] {
        let mut f = resizing_overlay(12);
        let before = f.app().rect.h;
        if hidden {
            f.app().st.mapped = false;
        } else {
            f.app().st.motion = false;
        }
        f.app().set_mine_view(true);
        f.steps(1);
        let after = f.app().rect.h;
        assert!(after < before && !f.app().morph.running(), "hidden: {hidden}");
        f.steps(2);
        assert_eq!(f.app().rect.h, after, "hidden: {hidden}");
    }
}

#[test]
fn settings_opened_mid_resize_return_to_the_final_size() {
    let mut f = resizing_overlay(12);
    f.app().set_mine_view(true);
    let settled = rects_until_settled(&mut f).pop().unwrap();
    f.app().set_mine_view(false);
    rects_until_settled(&mut f);
    f.app().set_mine_view(true);
    f.steps(1);
    assert!(f.app().morph.running() && f.app().rect != settled);
    f.app().toggle_settings();
    f.app().close_settings_now();
    assert_eq!(f.app().rect, settled, "not a size it was passing through");
}

#[test]
fn hidden_tickets_cannot_be_clicked_but_the_switch_can() {
    let mut f = resizing_overlay(12);
    f.app().set_mine_view(true);
    f.steps(2);
    assert!(f.app().morph.hides_text());
    f.harness.get_by_label("SD-4 VPN for new starter").click();
    f.steps(2);
    assert!(f.app().morph.hides_text() && f.app().quick.is_none(), "not on show yet: no click");
    f.harness.get_by_label("All queues").click();
    f.steps(2);
    assert!(!f.app().mine.showing(), "but changing your mind works at once");
    rects_until_settled(&mut f);
    f.app().set_mine_view(true);
    rects_until_settled(&mut f);
    f.click("SD-4 VPN for new starter");
    assert!(f.app().quick.is_some(), "and once it shows, it opens");
}

#[test]
fn a_theme_change_never_stalls_however_close_its_frames_are() {
    use eframe::egui::{Context, RawInput};
    // Not the PC's own theme: from light, a change to light is no change.
    let mut cfg = wiring_config();
    cfg["theme"] = json!("Dark");
    let mut f = fixture(cfg);
    let ctx = Context::default();
    let app = f.app();
    app.st.visible = true;
    app.st.mapped = true;
    // One frame at `time`: is another wanted at once?
    let frame = |app: &mut OverlayApp<'static>, time: f64| {
        let mut out = ctx.run_ui(RawInput { time: Some(time), ..Default::default() }, |ui| {
            // Only the theme, so every frame asked for is asked for by it.
            app.ensure_style(ui.ctx());
            app.follow_theme(ui.ctx(), Instant::now());
        });
        out.textures_delta.clear();
        out.viewport_output.values().any(|v| v.repaint_delay.is_zero())
    };
    // Past egui's own first frames.
    for i in 0..8 {
        frame(app, f64::from(i) * 0.1);
    }
    assert!(!frame(app, 1.0), "quiet before it starts");
    let dark = crate::theme::c::palette();
    app.shared().update(|c| c.insert("theme".into(), json!("Light")));
    app.theme_dirty = true;
    assert!(frame(app, 2.0));
    for i in 1..6 {
        assert!(frame(app, 2.0 + f64::from(i) * 1e-5), "frame {i}, ten microseconds later, still asks for the next");
    }
    assert_eq!(crate::theme::c::palette(), dark, "no colour had moved: the case that used to stall");
    frame(app, 2.1);
    let mid = crate::theme::c::palette();
    assert!(mid != dark && mid != crate::theme::c::LIGHT, "under way");
    for i in 0..5 {
        frame(app, 4.0 + f64::from(i) * 0.1);
    }
    assert_eq!(crate::theme::c::palette(), crate::theme::c::LIGHT);
    assert!(!frame(app, 5.0), "and quiet once it is done");
    crate::theme::c::set_light(false);
}

#[test]
fn saving_settings_keeps_the_rows_and_comes_back_at_the_new_size() {
    let (mut f, compact) = translucent_overlay();
    f.app().toggle_settings();
    finish_opening(&mut f);
    {
        let form = &mut f.app().settings.as_mut().unwrap().form;
        form.width = 320;
        form.compact_rows = true;
    }
    f.app().save_settings();
    assert!(!f.app().st.rows.is_empty(), "the rows stay until new ones arrive");
    // (This also checks that nothing moves while it can be seen.)
    finish_opening(&mut f);
    let back = f.app().rect;
    assert!(f.has_text("Open 3"));
    assert!(back.w > compact.w && back.h < compact.h, "wider and more compact: {compact:?} then {back:?}");
    assert_eq!((back.x + back.w, back.y + back.h), (compact.x + compact.w, compact.y + compact.h), "in its corner");
    f.steps(4);
    assert_eq!(f.app().rect, back, "and it was right the first time");
}
