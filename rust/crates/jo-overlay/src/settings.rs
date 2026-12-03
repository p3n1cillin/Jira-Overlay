//! The Settings panel's values and its save rules.

use jo_core::config::{self, Config};
use serde_json::{Value, json};

use crate::profile::Choice;
use crate::{hotkey, stats, theme, util};

/// Settings this build added after `jo_core::config::OVERLAY_KEYS` was
/// fixed. The shared save treats unknown keys as another tool's and keeps
/// the copy on disk, so `Shared::save` writes these explicitly.
pub const EXTRA_KEYS: [&str; 14] = [
    "slaAtRiskMinutes",
    "slaAtRiskToast",
    "hotkey",
    "theme",
    "compactRows",
    "searchHotkey",
    "alertAssigned",
    "alertReplies",
    "alertMentions",
    "alertMineAtRisk",
    "overlayView",
    "motionProfile",
    "motionSpeed",
    "windowShadows",
];

/// The smart alerts' switches: `(config key, Settings label)`, all on by
/// default.
pub const SMART_ALERTS: [(&str, &str); 4] = [
    ("alertAssigned", "A ticket is assigned to me"),
    ("alertReplies", "A customer replies on one of my tickets"),
    ("alertMentions", "I'm mentioned in a comment"),
    ("alertMineAtRisk", "One of my tickets nears its SLA breach"),
];

/// At-risk warning choices (minutes left; 0 = off).
pub const AT_RISK_CHOICES: [(i64, &str); 4] = [(0, "Off"), (15, "15 min"), (30, "30 min"), (60, "1 hour")];

/// The setting naming shared learning's team folder (read by the learner).
pub const TEAM_FOLDER: &str = "teamLearningFolder";

/// Explorer's "Copy as path" wraps the full path in double quotes.
fn team_folder_path(folder: &str) -> &str {
    let path = folder.trim();
    path.strip_prefix('"').and_then(|inner| inner.strip_suffix('"')).unwrap_or(path)
}

/// Why `folder` can't be shared learning's team folder, if it can't: it must
/// be a full path, `\\server\share\...` or `X:\...`, so every learner (and
/// every teammate) means the same folder by it. Empty means off.
pub fn team_folder_problem(folder: &str) -> Option<&'static str> {
    let folder = team_folder_path(folder);
    if folder.is_empty() {
        return None;
    }
    let bytes = folder.as_bytes();
    let unc = folder.starts_with(r"\\") && !folder.starts_with(r"\\?\") && !folder.starts_with(r"\\.\");
    let drive = bytes.len() >= 3 && bytes[0].is_ascii_alphabetic() && &bytes[1..3] == br":\";
    if !(unc || drive) || folder.contains('"') {
        return Some(r"Use a full folder path, like \\server\share\Team or X:\Team.");
    }
    None
}

/// Every control in the Settings panel.
#[derive(Clone, Debug, PartialEq)]
pub struct SettingsForm {
    pub refresh: i64,
    pub notifications: bool,
    pub sound: bool,
    pub alpha: f64,
    pub width: i64,
    pub always_visible: bool,
    pub skip_keywords: String,
    pub max_queue: String,
    /// Queue names listed (before the hidden filter), with "show" ticks.
    pub queue_names: Vec<String>,
    pub show: Vec<bool>,
    pub tray_badge: String,
    pub alerts: Vec<bool>,
    /// Shared learning's team folder (`teamLearningFolder`); empty is off.
    pub team_folder: String,
    pub sla_enabled: bool,
    pub weekends_off: bool,
    pub sla_field: String,
    pub completed_filter: String,
    pub check_updates: bool,
    pub startup: bool,
    pub at_risk_minutes: i64,
    pub at_risk_toast: bool,
    pub hotkey: String,
    pub theme: String,
    /// Tighter queue rows for long lists (`compactRows`).
    pub compact_rows: bool,
    /// The quick-search hotkey (`searchHotkey`).
    pub search_hotkey: String,
    /// The smart alerts, in [`SMART_ALERTS`] order.
    pub smart: [bool; 4],
    /// Motion and effects (see `profile`).
    pub effects: Choice,
    was_effects: Choice,
    was_width: i64,
    was_search_hotkey: String,
    was_smart: [bool; 4],
    was_at_risk_minutes: i64,
    was_at_risk_toast: bool,
    was_hotkey: String,
    was_theme: String,
    was_compact_rows: bool,
    was_sla_enabled: bool,
    was_sla_field: String,
    previous_hidden: Vec<String>,
    previous_alerts: Vec<String>,
}

/// Refresh-interval choices offered as radio buttons.
pub const REFRESH_CHOICES: [(i64, &str); 4] = [(30, "30 s"), (60, "1 min"), (120, "2 min"), (300, "5 min")];

impl SettingsForm {
    pub fn from_config(cfg: &Config, queue_names: Vec<String>, startup: bool) -> Self {
        let hidden = util::cfg_strings(cfg, "hiddenQueues");
        // Python: cfg.get("alertQueues", [alertQueue] if alertQueue else [])
        let alerts = if cfg.contains_key("alertQueues") {
            util::cfg_strings(cfg, "alertQueues")
        } else {
            util::alert_queues(cfg)
        };
        let show = queue_names.iter().map(|n| !hidden.contains(n)).collect();
        let alert_ticks = queue_names.iter().map(|n| alerts.contains(n)).collect();
        Self {
            refresh: util::cfg_int(cfg, "refreshSeconds", 60),
            notifications: config::truthy(cfg, "notificationsEnabled", true),
            sound: config::truthy(cfg, "soundEnabled", true),
            alpha: util::cfg_float(cfg, "alpha", 0.93),
            width: util::cfg_int(cfg, "overlayWidth", 260),
            always_visible: config::truthy(cfg, "alwaysVisible", false),
            skip_keywords: util::cfg_strings(cfg, "skipKeywords").join(", "),
            max_queue: util::cfg_int(cfg, "maxQueueSize", 0).to_string(),
            show,
            tray_badge: config::get_str(cfg, "trayBadgeQueue", "").to_owned(),
            alerts: alert_ticks,
            team_folder: config::get_str(cfg, TEAM_FOLDER, "").to_owned(),
            sla_enabled: config::truthy(cfg, "slaEnabled", true),
            weekends_off: config::is_true(cfg, "weekendsOff"),
            sla_field: config::get_str(cfg, "slaField", "Time to resolution").to_owned(),
            completed_filter: config::get_str(cfg, "completedTodayFilter", "").to_owned(),
            check_updates: config::truthy(cfg, "checkForUpdates", true),
            startup,
            at_risk_minutes: stats::at_risk_minutes(cfg),
            at_risk_toast: config::truthy(cfg, "slaAtRiskToast", true),
            hotkey: hotkey::configured(cfg),
            theme: theme::theme_choice(cfg).to_owned(),
            compact_rows: config::is_true(cfg, "compactRows"),
            search_hotkey: hotkey::configured_search(cfg),
            smart: SMART_ALERTS.map(|(key, _)| config::truthy(cfg, key, true)),
            effects: Choice::from_config(cfg),
            was_effects: Choice::from_config(cfg),
            was_width: util::cfg_int(cfg, "overlayWidth", 260),
            was_search_hotkey: hotkey::configured_search(cfg),
            was_smart: SMART_ALERTS.map(|(key, _)| config::truthy(cfg, key, true)),
            was_at_risk_minutes: stats::at_risk_minutes(cfg),
            was_at_risk_toast: config::truthy(cfg, "slaAtRiskToast", true),
            was_hotkey: hotkey::configured(cfg),
            was_theme: theme::theme_choice(cfg).to_owned(),
            was_compact_rows: config::is_true(cfg, "compactRows"),
            was_sla_enabled: config::truthy(cfg, "slaEnabled", true),
            was_sla_field: config::get_str(cfg, "slaField", "").trim().to_owned(),
            previous_hidden: hidden,
            previous_alerts: alerts,
            queue_names,
        }
    }

    /// The max-queue spinbox: junk typed into it means "no limit".
    fn max_queue_value(&self) -> i64 {
        self.max_queue.trim().parse::<i64>().map(|n| n.max(0)).unwrap_or(0)
    }

    /// Step the max-queue spinbox by its 1,000 increment within 0..=999,999.
    pub fn step_max_queue(&mut self, up: bool) {
        let n = self.max_queue_value();
        let next = if up { (n + 1000).min(999_999) } else { (n - 1000).max(0) };
        self.max_queue = next.to_string();
    }

    /// Transparency as saved: the slider's value box accepts anything, but
    /// below 0.3 the overlay would be an invisible click trap.
    pub fn alpha_value(&self) -> f64 {
        let a = if self.alpha.is_finite() { self.alpha } else { 0.93 };
        a.clamp(*util::ALPHA_RANGE.start(), *util::ALPHA_RANGE.end())
    }

    /// Width as saved: a value typed into the slider box is held to the
    /// slider's range; an untouched hand-edited width only to the core's.
    pub fn width_value(&self) -> i64 {
        let range = if self.width == self.was_width { util::WIDTH_LIMITS } else { util::WIDTH_SLIDER };
        self.width.clamp(*range.start(), *range.end())
    }

    /// Ticked names, keeping configured names this panel doesn't list
    /// (filtered out by keyword/size, or missing in Jira) in their place.
    /// Deliberate change: the Python build dropped those on every save, which
    /// silently switched off an alert the moment its queue got busy.
    fn merged(&self, previous: &[String], ticked: impl Fn(usize) -> bool) -> Vec<String> {
        let listed = |name: &String| self.queue_names.iter().position(|n| n == name);
        let mut out: Vec<String> =
            previous.iter().filter(|n| listed(n).is_none_or(&ticked)).cloned().collect::<Vec<_>>();
        for (i, name) in self.queue_names.iter().enumerate() {
            if ticked(i) && !out.contains(name) {
                out.push(name.clone());
            }
        }
        out
    }

    pub fn hidden_queues(&self) -> Vec<String> {
        self.merged(&self.previous_hidden, |i| !self.show[i])
    }

    pub fn alert_queues(&self) -> Vec<String> {
        self.merged(&self.previous_alerts, |i| self.alerts[i])
    }

    /// Write the form into `cfg` with the Python save rules. Returns true
    /// when an SLA setting changed (drop the "no such field" latch).
    pub fn apply(&self, cfg: &mut Config) -> bool {
        let alert_list = self.alert_queues();
        let values = [
            ("refreshSeconds", json!(self.refresh)),
            ("notificationsEnabled", json!(self.notifications)),
            ("soundEnabled", json!(self.sound)),
            ("hiddenQueues", json!(self.hidden_queues())),
            ("trayBadgeQueue", json!(self.tray_badge)),
            ("alpha", json!((self.alpha_value() * 100.0).round() / 100.0)),
            ("overlayWidth", json!(self.width_value())),
            ("alwaysVisible", json!(self.always_visible)),
            ("alertQueue", json!(alert_list.first().cloned().unwrap_or_default())),
            ("alertQueues", json!(alert_list)),
            ("slaEnabled", json!(self.sla_enabled)),
            // No fallback to the default: that made it impossible to turn off.
            ("slaField", json!(self.sla_field.trim())),
            ("completedTodayFilter", json!(self.completed_filter.trim())),
            (
                "skipKeywords",
                json!(self.skip_keywords.split(',').map(str::trim).filter(|k| !k.is_empty()).collect::<Vec<_>>()),
            ),
            ("maxQueueSize", json!(self.max_queue_value())),
        ];
        for (key, value) in values {
            cfg.insert(key.into(), value);
        }
        // These two are stored as they are shown, whether or not they are
        // already in the file.
        cfg.insert("weekendsOff".into(), Value::Bool(self.weekends_off));
        cfg.insert("checkForUpdates".into(), Value::Bool(self.check_updates));
        if cfg.contains_key("autoInstallUpdates") {
            cfg.insert("autoInstallUpdates".into(), Value::Bool(false));
        }
        // Newer settings: stored once changed, or when the file has no value
        // yet. Someone who saw "Balanced" and pressed Save keeps Balanced
        // even if a later version has another default. A value already there
        // and not changed here (edited by hand, or a choice only a newer
        // version knows) stays exactly as it was.
        let (now, was) = (self.effects, self.was_effects);
        let mut newer = vec![
            ("slaAtRiskMinutes", json!(self.at_risk_minutes.max(0)), self.at_risk_minutes != self.was_at_risk_minutes),
            ("slaAtRiskToast", json!(self.at_risk_toast), self.at_risk_toast != self.was_at_risk_toast),
            ("hotkey", json!(self.hotkey), self.hotkey != self.was_hotkey),
            ("searchHotkey", json!(self.search_hotkey), self.search_hotkey != self.was_search_hotkey),
            ("theme", json!(self.theme), self.theme != self.was_theme),
            ("compactRows", json!(self.compact_rows), self.compact_rows != self.was_compact_rows),
            ("motionProfile", json!(now.profile.name()), now.profile != was.profile),
            ("motionSpeed", json!(now.speed), now.speed != was.speed),
            ("windowShadows", json!(now.shadows), now.shadows != was.shadows),
        ];
        for (i, (key, _)) in SMART_ALERTS.iter().enumerate() {
            newer.push((*key, json!(self.smart[i]), self.smart[i] != self.was_smart[i]));
        }
        for (key, value, changed) in newer {
            if changed || !cfg.contains_key(key) {
                cfg.insert(key.into(), value);
            }
        }
        // Off unless someone sets a folder: never written as "" for everyone.
        let team = team_folder_path(&self.team_folder);
        if !team.is_empty() || cfg.contains_key(TEAM_FOLDER) {
            cfg.insert(TEAM_FOLDER.into(), json!(team));
        }
        self.sla_enabled != self.was_sla_enabled
            || self.sla_field.trim() != self.was_sla_field
            || self.at_risk_minutes != self.was_at_risk_minutes
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::profile::Profile;

    fn cfg(v: Value) -> Config {
        v.as_object().unwrap().clone()
    }

    fn round_trip() -> Config {
        cfg(json!({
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
        }))
    }

    fn names(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| (*s).to_owned()).collect()
    }

    #[test]
    fn saving_unchanged_alters_nothing_and_stores_what_was_shown() {
        let original = round_trip();
        let queues = || names(&["Open", "Escalated", "Archive"]);
        let form = SettingsForm::from_config(&original, queues(), false);
        let mut saved = original.clone();
        assert!(!form.apply(&mut saved), "no SLA change");
        for (key, value) in &original {
            assert_eq!(saved.get(key), Some(value), "{key} is exactly as it was");
        }
        // Every newer setting that was on screen now has the value it
        // showed, so another version's defaults cannot change it.
        // (`overlayView` is the header's switch, not part of this form.)
        for key in EXTRA_KEYS.iter().filter(|k| **k != "overlayView").chain(&["weekendsOff", "checkForUpdates"]) {
            assert!(saved.contains_key(*key), "{key} is stored");
        }
        let shown = SettingsForm::from_config(&saved, queues(), false);
        assert_eq!((shown.effects, shown.theme.as_str()), (form.effects, form.theme.as_str()));
        assert_eq!(
            (shown.hotkey.as_str(), shown.search_hotkey.as_str()),
            (form.hotkey.as_str(), form.search_hotkey.as_str())
        );
        assert_eq!((shown.smart, shown.compact_rows), (form.smart, form.compact_rows));
        assert_eq!((shown.at_risk_minutes, shown.at_risk_toast), (form.at_risk_minutes, form.at_risk_toast));
        let once = saved.clone();
        shown.apply(&mut saved);
        assert_eq!(saved, once, "and saving again changes nothing at all");
    }

    /// Settings must come through any order of versions: up, down and up
    /// again, whichever of them saves.
    #[test]
    fn choices_survive_an_older_version_saving_and_coming_back() {
        for older_keeps_what_it_read in [true, false] {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join(config::FILE_NAME);
            let mut cfg = round_trip();
            cfg.shift_remove("token");
            let mut form = SettingsForm::from_config(&cfg, vec![], false);
            form.effects = Choice { profile: Profile::Premium, speed: "Slower", shadows: false };
            form.theme = "Light".into();
            form.compact_rows = true;
            form.search_hotkey = "Ctrl+Shift+F11".into();
            form.smart = [false, true, false, true];
            form.apply(&mut cfg);
            // What a version after this one might have stored.
            cfg.insert("settingFromTheFuture".into(), json!({"level": 3}));
            config::save(&path, &cfg).unwrap();
            let before = config::load(&path).unwrap();

            // An older version changes something it knows and saves, either
            // with everything it read or with only the keys it knows.
            let mut older = before.clone();
            if !older_keeps_what_it_read {
                older.retain(|key, _| config::OVERLAY_KEYS.contains(&key.as_str()));
            }
            older.insert("refreshSeconds".into(), json!(120));
            config::save(&path, &older).unwrap();

            let after = config::load(&path).unwrap();
            assert_eq!(after["refreshSeconds"], 120, "its own change is kept");
            for (key, value) in before.iter().filter(|(key, _)| *key != "refreshSeconds") {
                assert_eq!(after.get(key), Some(value), "{key} (older keeps all it read: {older_keeps_what_it_read})");
            }
            // Back on this version: shown, and saved again, just the same.
            let mut again = after.clone();
            let shown = SettingsForm::from_config(&after, vec![], false);
            assert_eq!((shown.effects, shown.theme.as_str()), (form.effects, "Light"));
            assert_eq!((shown.smart, shown.compact_rows), (form.smart, true));
            assert_eq!(shown.search_hotkey, "Ctrl+Shift+F11");
            shown.apply(&mut again);
            assert_eq!(again, after);
        }
    }

    #[test]
    fn a_choice_only_a_newer_version_knows_is_kept() {
        let mut cfg = cfg(json!({"motionProfile": "Cinematic", "theme": "Sepia", "motionSpeed": "Warp"}));
        let mut form = SettingsForm::from_config(&cfg, vec![], false);
        assert_eq!((form.effects.profile, form.theme.as_str()), (Profile::Balanced, "System"), "shown as the default");
        form.refresh = 120;
        form.apply(&mut cfg);
        assert_eq!((&cfg["motionProfile"], &cfg["theme"]), (&json!("Cinematic"), &json!("Sepia")), "but not lost");
        assert_eq!(cfg["motionSpeed"], "Warp");
    }

    #[test]
    fn motion_choices_already_stored_change_only_when_chosen() {
        let original = cfg(json!({"motionProfile": "minimal", "motionSpeed": "Warp"}));
        let mut form = SettingsForm::from_config(&original, vec![], false);
        assert_eq!((form.effects.profile, form.effects.speed), (Profile::Minimal, "Normal"));
        let mut saved = original.clone();
        form.apply(&mut saved);
        for key in ["motionProfile", "motionSpeed"] {
            assert_eq!(saved.get(key), original.get(key), "{key} is left exactly as it was");
        }
        assert_eq!(saved["windowShadows"], true, "the one with no value yet is stored as shown");
        form.effects = Choice { profile: Profile::Premium, speed: "Faster", shadows: false };
        form.apply(&mut saved);
        assert_eq!((&saved["motionProfile"], &saved["motionSpeed"]), (&json!("Premium"), &json!("Faster")));
        assert_eq!(saved["windowShadows"], false);
        assert_eq!(Choice::from_config(&saved), form.effects, "and reads back the same");
        for key in ["motionProfile", "motionSpeed", "windowShadows"] {
            assert!(EXTRA_KEYS.contains(&key), "{key} is saved");
        }
    }

    #[test]
    fn the_opt_ins_are_stored_as_shown() {
        let mut c = cfg(json!({}));
        let form = SettingsForm::from_config(&c, vec![], false);
        form.apply(&mut c);
        assert_eq!((&c["weekendsOff"], &c["checkForUpdates"]), (&json!(false), &json!(true)));
        assert!(!c.contains_key("autoInstallUpdates"), "retired: never added");
        assert_eq!(c["trayBadgeQueue"], "", "an absent badge queue stays empty; the tray falls back at use");

        let mut form = SettingsForm::from_config(&c, vec![], false);
        form.weekends_off = true;
        form.check_updates = false;
        form.apply(&mut c);
        assert_eq!(c["weekendsOff"], true);
        assert_eq!(c["checkForUpdates"], false);

        let mut form = SettingsForm::from_config(&c, vec![], false);
        form.weekends_off = false;
        form.check_updates = true;
        form.apply(&mut c);
        assert_eq!(c["weekendsOff"], false);
        assert_eq!(c["checkForUpdates"], true);

        let mut legacy = cfg(json!({"autoInstallUpdates": true}));
        SettingsForm::from_config(&legacy, vec![], false).apply(&mut legacy);
        assert_eq!(legacy["autoInstallUpdates"], false, "an old opt-in is always forced off");
    }

    #[test]
    fn filtered_or_missing_queues_survive_a_save() {
        // Deliberate change 1.
        let mut c = cfg(json!({"alertQueues": ["Busy", "Open", "Gone"], "alertQueue": "Busy",
                               "hiddenQueues": ["Spam", "Archive"]}));
        // "Busy" is over maxQueueSize, "Gone" was renamed in Jira, "Spam" is
        // keyword-filtered: none of them is listed in the panel.
        let mut form = SettingsForm::from_config(&c, names(&["Open", "Archive", "New"]), false);
        assert_eq!(form.alerts, [true, false, false]);
        assert_eq!(form.show, [true, false, true]);
        form.alerts[2] = true; // tick "New"
        form.show[1] = true; // show "Archive" again
        form.apply(&mut c);
        assert_eq!(c["alertQueues"], json!(["Busy", "Open", "Gone", "New"]));
        assert_eq!(c["alertQueue"], "Busy");
        assert_eq!(c["hiddenQueues"], json!(["Spam"]));

        let mut form = SettingsForm::from_config(&c, names(&["Open", "Archive", "New"]), false);
        form.alerts[0] = false; // untick "Open"
        form.apply(&mut c);
        assert_eq!(c["alertQueues"], json!(["Busy", "Gone", "New"]), "a listed queue can still be removed");
    }

    #[test]
    fn newer_settings_are_stored_as_shown_and_hand_edits_are_kept() {
        let original = round_trip();
        let mut saved = original.clone();
        let form = SettingsForm::from_config(&original, vec![], false);
        assert_eq!(
            (form.at_risk_minutes, form.at_risk_toast, form.hotkey.as_str(), form.theme.as_str()),
            (30, true, "Ctrl+Alt+J", "System"),
            "the defaults"
        );
        form.apply(&mut saved);
        assert_eq!((&saved["slaAtRiskMinutes"], &saved["slaAtRiskToast"]), (&json!(30), &json!(true)));
        assert_eq!((&saved["hotkey"], &saved["theme"]), (&json!("Ctrl+Alt+J"), &json!("System")));

        let mut form = SettingsForm::from_config(&saved, vec![], false);
        form.at_risk_minutes = 60;
        form.at_risk_toast = false;
        form.hotkey = "Off".into();
        form.theme = "Light".into();
        assert!(form.apply(&mut saved), "the at-risk threshold is an SLA setting (drops the latch)");
        assert_eq!(saved["slaAtRiskMinutes"], 60);
        assert_eq!(saved["slaAtRiskToast"], false);
        assert_eq!(saved["hotkey"], "Off");
        assert_eq!(saved["theme"], "Light");

        let mut form = SettingsForm::from_config(&saved, vec![], false);
        assert_eq!((form.search_hotkey.as_str(), form.smart), ("Ctrl+Alt+K", [true; 4]), "on by default");
        form.search_hotkey = "Ctrl+Shift+F11".into();
        form.smart[1] = false;
        form.apply(&mut saved);
        assert_eq!(saved["searchHotkey"], "Ctrl+Shift+F11");
        assert_eq!(saved["alertReplies"], false);
        assert_eq!((&saved["alertAssigned"], &saved["alertMentions"]), (&json!(true), &json!(true)));
        let form = SettingsForm::from_config(&saved, vec![], false);
        assert_eq!(form.smart, [true, false, true, true]);

        // Hand-edited values the form can't show survive an untouched save.
        let mut odd = cfg(json!({"slaAtRiskMinutes": 7, "hotkey": "Ctrl+Alt+Nope", "theme": "neon",
                                 "slaField": "Time to resolution"}));
        let before = odd.clone();
        let form = SettingsForm::from_config(&odd, vec![], false);
        assert_eq!((form.at_risk_minutes, form.hotkey.as_str(), form.theme.as_str()), (7, "Off", "System"));
        assert!(!form.apply(&mut odd));
        for (key, value) in before.iter().filter(|(key, _)| EXTRA_KEYS.contains(&key.as_str())) {
            assert_eq!(odd.get(key), Some(value), "{key}");
        }
    }

    #[test]
    fn values_and_sla_latch() {
        let mut c = cfg(json!({"slaField": "Time to resolution"}));
        let mut form = SettingsForm::from_config(&c, vec![], true);
        assert!(form.startup);
        form.skip_keywords = " test , , spam ".into();
        form.max_queue = "junk".into();
        form.alpha = 0.4499999;
        form.sla_field = "  ".into();
        assert!(form.apply(&mut c), "clearing the SLA field resets the latch");
        assert_eq!(c["skipKeywords"], json!(["test", "spam"]));
        assert_eq!(c["maxQueueSize"], 0);
        assert_eq!(c["alpha"], 0.45);
        assert_eq!(c["slaField"], "", "cleared on purpose, not forced back to the default");

        let mut form = SettingsForm::from_config(&c, vec![], false);
        form.max_queue = "-5".into();
        form.apply(&mut c);
        assert_eq!(c["maxQueueSize"], 0);
        form.max_queue = "999000".into();
        form.step_max_queue(true);
        assert_eq!(form.max_queue, "999999");
        form.max_queue = "500".into();
        form.step_max_queue(false);
        assert_eq!(form.max_queue, "0");
    }

    #[test]
    fn typed_transparency_and_width_are_clamped_on_save() {
        let mut c = cfg(json!({"alpha": 0.9, "overlayWidth": 260}));
        let mut form = SettingsForm::from_config(&c, vec![], false);
        form.alpha = 0.0;
        form.width = 5000;
        form.apply(&mut c);
        assert_eq!(c["alpha"], 0.3, "an alpha of 0 would be an invisible window that swallows clicks");
        assert_eq!(c["overlayWidth"], 420, "a typed width is held to the slider's range");
        let mut form = SettingsForm::from_config(&c, vec![], false);
        form.alpha = f64::NAN;
        form.width = -40;
        form.apply(&mut c);
        assert_eq!((c["alpha"].clone(), c["overlayWidth"].clone()), (json!(0.93), json!(200)));
        // An untouched hand-edited width outside the slider stays (core limits apply).
        let mut wide = cfg(json!({"overlayWidth": 600}));
        SettingsForm::from_config(&wide, vec![], false).apply(&mut wide);
        assert_eq!(wide["overlayWidth"], 600);
    }

    #[test]
    fn the_team_folder_is_off_unless_set_and_must_be_a_full_path() {
        let mut empty = cfg(json!({"domain": "a.b"}));
        SettingsForm::from_config(&empty, vec![], false).apply(&mut empty);
        assert!(!empty.contains_key(TEAM_FOLDER), "never written for someone who doesn't use it");

        let mut c = cfg(json!({"domain": "a.b"}));
        let mut form = SettingsForm::from_config(&c, vec![], false);
        form.team_folder = r#"  "\\server\share\Team"  "#.into();
        form.apply(&mut c);
        assert_eq!(c[TEAM_FOLDER], json!(r"\\server\share\Team"));
        let mut form = SettingsForm::from_config(&c, vec![], false);
        assert_eq!(form.team_folder, r"\\server\share\Team");
        form.team_folder.clear();
        form.apply(&mut c);
        assert_eq!(c[TEAM_FOLDER], json!(""), "clearing it turns sharing off");

        for good in ["", r"\\server\share\Team", r"X:\Team", r"c:\shared\jira learning", r#""X:\Jira learning""#] {
            assert_eq!(team_folder_problem(good), None, "{good}");
        }
        for bad in [
            "Team",
            r"share\Team",
            r"\server\Team",
            r"\\?\C:\Team",
            r"\\.\pipe\x",
            "X:Team",
            r#"X:\"Team""#,
            "/tmp/team",
        ] {
            assert!(team_folder_problem(bad).is_some(), "{bad}");
        }
    }
}
