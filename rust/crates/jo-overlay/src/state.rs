//! The overlay's UI-free state machine: what each poll result means for the
//! rows, status line, tray badge, notification cards and visibility (Python
//! `_update_ui`, show/hide with fades, snooze and the row flash).

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::{Duration, Instant};

use chrono::{DateTime, Local};
use jo_core::config::{self, Config};
use serde_json::{Map, Value};

use crate::alerts::{self, SeenSet};
use crate::clock;
use crate::learner::Suggestions;
use crate::links;
use crate::model::Snapshot;
use crate::motion::Timing;
use crate::notify::Notice;
use crate::platform::Platform;
use crate::poll::Shared;
use crate::profile::Token;
use crate::stats;
use crate::util;

/// Delay before the overlay appears for a genuinely new ticket, so the
/// notification card lands first.
pub const NEW_ALERT_SHOW_DELAY: Duration = Duration::from_millis(2500);
/// The longest fade on the Balanced profile (see `Token::WindowIn`).
#[cfg(test)]
pub const FADE: Duration = Duration::from_millis(240);
/// The row-change highlight: an accent tint easing back to the row.
pub const FLASH: Duration = Duration::from_millis(14 * 28);
/// An alert row's accent bar pulses this long after new tickets arrive.
pub const ALERT_PULSE: Duration = Duration::from_millis(2400);
/// The "at risk" label's attention pulse when it first appears.
pub const RISK_PULSE: Duration = Duration::from_millis(1800);
/// The "Live" dot's one-shot pulse after a poll that changed something
/// (or, at most once a minute, any good poll), only while shown.
pub const LIVE_PULSE: Duration = Duration::from_millis(900);
pub const LIVE_HEARTBEAT: Duration = Duration::from_secs(60);
/// Data older than this reads "Updated Nm ago" instead of "Live".
pub const STALE_AFTER: Duration = Duration::from_secs(90);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tone {
    Dim,
    Ok,
    Warn,
    Alert,
}

/// One queue row as displayed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RowView {
    pub name: String,
    pub id: String,
    pub count: u64,
    pub is_alert: bool,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Fade {
    start: f32,
    target: f32,
    began: Instant,
    timing: Timing,
    unmap_when_done: bool,
}

/// Tray badge state: `(count, alert, queue name)`.
pub type TrayState = (u64, bool, String);

pub struct OverlayState {
    pub shared: Arc<Shared>,
    /// The latest poll result.
    pub snap: Snapshot,
    /// A hard error replacing the rows until the next good poll.
    pub body_error: Option<String>,
    pub rows: Vec<RowView>,
    pub empty_note: Option<&'static str>,
    pub status: (String, Tone),
    /// Completed count and its day ("today", or "Fri" at weekends) once a
    /// poll has landed.
    pub done: Option<(u64, String)>,
    pub sla: Option<(String, Tone)>,
    /// `"5d 94% · 20d 95%"` beside today's SLA %, once fetched.
    pub sla_trend: Option<String>,
    /// `"⚠ 3 at risk"` while any open ticket's SLA is about to breach.
    pub at_risk: Option<String>,
    /// At-risk keys from the last reading (`None` before the first, which
    /// never raises a card).
    at_risk_seen: Option<HashSet<String>>,
    /// Tickets that arrived while snoozed, in arrival order.
    pub snoozed_arrivals: Vec<String>,
    prev_counts: HashMap<String, u64>,
    pub flashes: HashMap<String, Instant>,
    pub seen: SeenSet,
    pub prev_newly: Option<u64>,
    pub dismissed: bool,
    pub manual_show: bool,
    pub snooze_until: Option<DateTime<Local>>,
    pub last_refresh: Option<Instant>,
    pub suggestions: Map<String, Value>,
    suggestions_file: Suggestions,
    tray_last: Option<TrayState>,
    /// A tray change for the UI thread to apply.
    pub tray_pending: Option<TrayState>,
    /// Logically shown (Python `_visible`).
    pub visible: bool,
    /// Pending delayed show (Python `_show_job`).
    pub show_at: Option<Instant>,
    /// Current window alpha and whether the window is mapped at all.
    pub alpha: f32,
    pub mapped: bool,
    pub fade: Option<Fade>,
    pub in_settings: bool,
    pub geom_animating: bool,
    /// Fit the window to its content and re-place it (Python `_resize`).
    pub resize_requested: bool,
    pub tooltip_open: bool,
    /// Animate fades, flashes and pulses (false when Windows' animation
    /// effects are off: changes then apply at once).
    pub motion: bool,
    /// Alert rows whose count just went up, and since when (accent pulse).
    pub pulses: HashMap<String, Instant>,
    /// When the at-risk label appeared (its one-off attention pulse).
    pub at_risk_since: Option<Instant>,
    /// A good poll has landed (the status can read "Live").
    live: bool,
    /// The wall-clock second the status text was last rendered for.
    status_second: i64,
    /// The status tells the time (clock, countdown or age), so it ticks.
    pub status_ticks: bool,
    /// When the "Live" dot last pulsed.
    pub live_pulse: Option<Instant>,
    /// Times the overlay has been shown (each show fades the rows in again).
    pub shows: u64,
    /// Notification cards raised since the UI last collected them.
    pub notices: Vec<Notice>,
}

impl OverlayState {
    pub fn new(shared: Arc<Shared>) -> Self {
        Self {
            shared,
            snap: Snapshot::default(),
            body_error: None,
            rows: Vec::new(),
            empty_note: None,
            status: ("Connecting…".into(), Tone::Dim),
            done: None,
            sla: None,
            sla_trend: None,
            at_risk: None,
            at_risk_seen: None,
            snoozed_arrivals: Vec::new(),
            prev_counts: HashMap::new(),
            flashes: HashMap::new(),
            seen: SeenSet::default(),
            prev_newly: None,
            dismissed: false,
            manual_show: false,
            snooze_until: None,
            last_refresh: None,
            suggestions: Map::new(),
            suggestions_file: Suggestions::default(),
            tray_last: None,
            tray_pending: None,
            visible: false,
            show_at: None,
            alpha: 0.0,
            mapped: false,
            fade: None,
            in_settings: false,
            geom_animating: false,
            resize_requested: false,
            tooltip_open: false,
            motion: true,
            pulses: HashMap::new(),
            at_risk_since: None,
            live: false,
            status_second: i64::MIN,
            status_ticks: false,
            live_pulse: None,
            shows: 0,
            notices: Vec::new(),
        }
    }

    pub fn config(&self) -> Config {
        self.shared.config()
    }

    pub fn is_snoozed(&mut self) -> bool {
        match self.snooze_until {
            Some(until) if Local::now() < until => true,
            _ => {
                self.snooze_until = None;
                false
            }
        }
    }

    /// A poll landed: rows, alerts, stats and tray, then the status line and
    /// visibility (Python `_update_ui`). Only polls feed the seen-set and
    /// alert state; snoozing re-presents without touching them.
    pub fn update_ui(&mut self, now: Instant, platform: &dyn Platform) {
        let cfg = self.config();
        if self.snap.conn_error {
            // Transient network loss: keep the rows, say so quietly.
            self.present(now, false);
            return;
        }
        self.suggestions = self.suggestions_file.load(&self.shared.root, &cfg);

        if let Some(err) = self.snap.error_msg.clone() {
            self.rows.clear();
            self.flashes.clear();
            self.pulses.clear();
            self.empty_note = None;
            self.body_error = Some(err);
            self.resize_requested = true;
            self.present(now, false);
            return;
        }
        self.body_error = None;

        let current: HashSet<String> = self.snap.queues.iter().map(|q| q.name.clone()).collect();
        self.flashes.retain(|name, _| current.contains(name));
        self.pulses.retain(|name, _| current.contains(name));
        // An empty box is ambiguous: say whether the desk has no queues or
        // the user's filters hid them all.
        self.empty_note = self.snap.queues.is_empty().then_some(if self.snap.all_queue_names.is_empty() {
            "No queues found in this service desk"
        } else {
            "All queues are hidden — see Settings"
        });

        let alert_qs: HashSet<String> = util::alert_queues(&cfg).into_iter().collect();
        let mut rows = Vec::with_capacity(self.snap.queues.len());
        let mut changed = false;
        for q in &self.snap.queues {
            let is_alert = alert_qs.contains(&q.name);
            // Alert queues use the live reconciled count: JSM's cached
            // includeCount can be a stale non-zero for an empty queue.
            let count = if is_alert {
                self.snap.reconciled.get(&q.name).copied().unwrap_or(q.issue_count)
            } else {
                q.issue_count
            };
            if let Some(prev) = self.prev_counts.get(&q.name).copied()
                && prev != count
                && self.motion
            {
                changed = true;
                self.flashes.insert(q.name.clone(), now);
                if is_alert && count > prev {
                    self.pulses.insert(q.name.clone(), now);
                }
            }
            self.prev_counts.insert(q.name.clone(), count);
            rows.push(RowView { name: q.name.clone(), id: q.id.clone(), count, is_alert });
        }
        self.rows = rows;

        let newly_count = self.snap.alert_count;
        let truly_new = self.seen.update(&self.snap.new_issues);
        // A genuinely new ticket cancels any manual dismissal.
        if !truly_new.is_empty() {
            self.dismissed = false;
        }
        let snoozed = self.is_snoozed();
        // The first poll never alerts: everything in the queue is "new" then.
        let has_new_alert = !truly_new.is_empty() && self.prev_newly.is_some();
        let notify = config::truthy(&cfg, "notificationsEnabled", true);
        if has_new_alert && !snoozed {
            if notify {
                self.notices.push(alerts::new_tickets_notice(&truly_new, &self.snap.new_issues, &self.suggestions));
            }
            if config::truthy(&cfg, "soundEnabled", true) {
                platform.beep();
            }
        } else if has_new_alert {
            // Snoozed: no individual alerts, but remembered for the catch-up.
            for key in truly_new {
                if !self.snoozed_arrivals.contains(&key) {
                    self.snoozed_arrivals.push(key);
                }
            }
        }
        if !snoozed && !self.snoozed_arrivals.is_empty() {
            self.snooze_catch_up(notify);
        }
        self.prev_newly = Some(newly_count);
        self.last_refresh = Some(now);
        self.live = true;

        let day = stats::working_day_window(stats::today(), stats::weekends_off(&cfg)).1;
        self.done = Some((self.snap.completed_today, day.to_string()));
        let due = self.live_pulse.is_none_or(|at| now.saturating_duration_since(at) >= LIVE_HEARTBEAT);
        if self.motion && self.visible && (changed || due) {
            self.live_pulse = Some(now);
        }
        self.sla = self.snap.sla_compliance.map(|pct| (format!("SLA {pct}%"), sla_tone(pct)));
        self.sla_trend = self.sla.as_ref().and(self.snap.sla_trend.as_ref()).map(stats::trend_text);
        self.at_risk_update(&cfg, notify && !snoozed, now);

        let tray_queue = tray_queue(&cfg, &self.snap.queues);
        let wanted = tray_queue.to_lowercase();
        let tray_count = self
            .snap
            .queues
            .iter()
            .find(|q| tray_queue != ALERT_TOTAL && q.name.to_lowercase().contains(&wanted))
            .map_or(newly_count, |q| self.snap.reconciled.get(&q.name).copied().unwrap_or(q.issue_count));
        self.set_tray((tray_count, newly_count > 0, tray_queue));

        self.present(now, has_new_alert);
    }

    /// The status line and visibility from what is already known (a poll,
    /// or a snooze change). Before the first good poll and during errors
    /// only a snooze acts on visibility: it still hides the overlay.
    fn present(&mut self, now: Instant, has_new_alert: bool) {
        let cfg = self.config();
        let snoozed = self.is_snoozed();
        self.redo_status(now);

        // Settings and transitions manage the window themselves.
        if self.in_settings || self.geom_animating {
            return;
        }
        let settled = !self.snap.conn_error && self.body_error.is_none() && self.last_refresh.is_some();
        if !settled {
            if snoozed {
                self.show_at = None;
                if self.visible {
                    self.do_hide(now);
                }
            }
            return;
        }
        let newly_count = self.snap.alert_count;
        let show = self.manual_show
            || (!self.dismissed && !snoozed && (newly_count > 0 || config::truthy(&cfg, "alwaysVisible", false)));
        if show {
            self.resize_requested = true;
            if !self.visible && self.show_at.is_none() {
                self.show_at = Some(now + if has_new_alert { NEW_ALERT_SHOW_DELAY } else { Duration::ZERO });
            }
        } else {
            self.show_at = None;
            if self.visible {
                self.do_hide(now);
            }
        }
    }

    /// The Jira queue holding the first of `keys`, else the desk's queues.
    pub fn queue_link(&self, cfg: &Config, keys: &[String]) -> String {
        let queue = keys
            .iter()
            .find_map(|k| self.snap.new_issues.iter().find(|i| &i.key == k))
            .and_then(|i| self.snap.alert_queue_ids.get(&i.queue));
        match queue {
            Some(id) => links::queue(cfg, id),
            None => links::desk(cfg),
        }
    }

    /// The snooze ended: one summary card for the tickets that arrived
    /// meanwhile and are still waiting (never individual alerts).
    fn snooze_catch_up(&mut self, notify: bool) {
        let present: HashSet<&str> = self.snap.new_issues.iter().map(|i| i.key.as_str()).collect();
        let arrivals = std::mem::take(&mut self.snoozed_arrivals);
        let waiting: Vec<String> = arrivals.into_iter().filter(|k| present.contains(k.as_str())).collect();
        if waiting.is_empty() || !notify {
            return;
        }
        self.notices.push(alerts::catch_up_notice(&waiting, &self.snap.new_issues));
    }

    /// The "⚠ n at risk" label, and a card for tickets newly at risk.
    fn at_risk_update(&mut self, cfg: &Config, may_toast: bool, now: Instant) {
        let Some(risk) = &self.snap.at_risk else {
            self.at_risk = None;
            self.at_risk_seen = None;
            self.at_risk_since = None;
            return;
        };
        let label = (risk.count > 0).then(|| format!("⚠ {} at risk", risk.count));
        if label.is_none() {
            self.at_risk_since = None;
        } else if self.at_risk.is_none() && self.motion {
            self.at_risk_since = Some(now); // first appearance: one gentle pulse
        }
        self.at_risk = label;
        let keys: HashSet<String> = risk.tickets.iter().map(|(k, _)| k.clone()).collect();
        if let Some(previous) = &self.at_risk_seen {
            let newly: Vec<(String, Option<String>)> =
                risk.tickets.iter().filter(|(k, _)| !previous.contains(k)).cloned().collect();
            if !newly.is_empty() && may_toast && config::truthy(cfg, "slaAtRiskToast", true) {
                let open = stats::sla_at_risk_jql(cfg).map(|jql| links::jql(cfg, &jql));
                self.notices.push(alerts::at_risk_notice(&newly, stats::at_risk_minutes(cfg), open));
            }
        }
        self.at_risk_seen = Some(keys);
    }

    fn set_tray(&mut self, state: TrayState) {
        if self.tray_last.as_ref() != Some(&state) {
            self.tray_last = Some(state.clone());
            self.tray_pending = Some(state);
        }
    }

    /// Start a fade-in over from `now`, whatever it has got to: nothing of
    /// it is on screen yet. False when there is none to hold.
    pub fn hold_fade_in(&mut self, now: Instant) -> bool {
        let Some(fade) = self.fade.as_mut().filter(|f| f.target > f.start) else { return false };
        fade.began = now;
        self.alpha = fade.start;
        true
    }

    /// Show/hide timers and fades; returns true while something animates.
    pub fn tick(&mut self, now: Instant) -> bool {
        if self.show_at.is_some_and(|at| now >= at) {
            self.do_show(now);
        }
        if let Some(f) = self.fade {
            let elapsed = now.saturating_duration_since(f.began).as_secs_f64();
            if elapsed >= f64::from(f.timing.end()) {
                self.alpha = f.target;
                self.fade = None;
                if f.unmap_when_done {
                    self.mapped = false;
                }
            } else {
                self.alpha = (f.start + (f.target - f.start) * f.timing.at(elapsed)).clamp(0.0, 1.0);
            }
        }
        self.flashes.retain(|_, began| now.saturating_duration_since(*began) < FLASH);
        self.pulses.retain(|_, began| now.saturating_duration_since(*began) < ALERT_PULSE);
        if self.at_risk_since.is_some_and(|t| now.saturating_duration_since(t) >= RISK_PULSE) {
            self.at_risk_since = None;
        }
        let pulsing = self.live_pulse.is_some_and(|t| now.saturating_duration_since(t) < LIVE_PULSE);
        self.fade.is_some()
            || !self.flashes.is_empty()
            || !self.pulses.is_empty()
            || self.at_risk_since.is_some()
            || pulsing
    }

    /// A row's flash progress (0 = just changed, 1 = settled back).
    pub fn flash_t(&self, name: &str, now: Instant) -> Option<f32> {
        let began = self.flashes.get(name)?;
        Some((now.saturating_duration_since(*began).as_secs_f32() / FLASH.as_secs_f32()).min(1.0))
    }

    /// An alert row's pulse progress (0..1) while new tickets are fresh.
    pub fn pulse_t(&self, name: &str, now: Instant) -> Option<f32> {
        let began = self.pulses.get(name)?;
        Some((now.saturating_duration_since(*began).as_secs_f32() / ALERT_PULSE.as_secs_f32()).min(1.0))
    }

    /// The at-risk label's pulse progress (0..1) just after it appeared.
    pub fn risk_pulse_t(&self, now: Instant) -> Option<f32> {
        let began = self.at_risk_since?;
        Some((now.saturating_duration_since(began).as_secs_f32() / RISK_PULSE.as_secs_f32()).min(1.0))
    }

    /// The "Live" dot's pulse progress (0..1) just after a poll.
    pub fn live_pulse_t(&self, now: Instant) -> Option<f32> {
        let began = self.live_pulse?;
        let t = now.saturating_duration_since(began).as_secs_f32() / LIVE_PULSE.as_secs_f32();
        (t < 1.0).then_some(t)
    }

    /// The configured alpha (clamped: never an invisible window).
    pub fn target_alpha(&self) -> f32 {
        util::overlay_alpha(&self.config())
    }

    /// Python `_do_show`.
    pub fn do_show(&mut self, now: Instant) {
        self.show_at = None;
        if self.in_settings || self.geom_animating {
            return; // the settings panel manages its own visibility
        }
        if self.visible && self.fade.is_none() {
            return;
        }
        if !self.visible {
            self.shows += 1;
        }
        self.visible = true;
        self.mapped = true;
        self.resize_requested = true;
        let target = self.target_alpha();
        self.animate_alpha(target, false, now);
    }

    /// Python `_do_hide`.
    pub fn do_hide(&mut self, now: Instant) {
        self.show_at = None;
        if !self.visible && self.fade.is_none() {
            return;
        }
        self.tooltip_open = false;
        self.visible = false;
        self.animate_alpha(0.0, true, now);
    }

    pub fn animate_alpha(&mut self, target: f32, unmap_when_done: bool, now: Instant) {
        self.fade = None;
        if (target - self.alpha).abs() < 0.001 || !self.motion {
            self.alpha = target;
            if unmap_when_done {
                self.mapped = false;
            }
            return;
        }
        let timing = if unmap_when_done { Token::WindowOut.timing() } else { Token::WindowIn.fade() };
        self.fade = Some(Fade { start: self.alpha, target, began: now, timing, unmap_when_done });
    }

    /// Explicit show (tray): stays up until hidden by hand.
    pub fn user_show(&mut self, now: Instant) {
        self.manual_show = true;
        self.dismissed = false;
        self.do_show(now);
    }

    /// Explicit hide (footer, tray, Dismiss): stays hidden until a NEW ticket.
    pub fn user_hide(&mut self, now: Instant) {
        self.manual_show = false;
        self.dismissed = true;
        self.do_hide(now);
    }

    /// "Dismiss — hide until new tickets": displayed tickets are already in
    /// the seen-set, so nothing re-notifies.
    pub fn mark_all_seen(&mut self, now: Instant) {
        self.tooltip_open = false;
        self.user_hide(now);
    }

    /// Snooze: status and visibility only (polls own the alert state).
    pub fn snooze(&mut self, minutes: i64, now: Instant) {
        self.snooze_until = Some(Local::now() + chrono::Duration::minutes(minutes));
        self.manual_show = false; // snoozing means "get out of my way"
        self.present(now, false);
    }

    /// End a snooze early: the catch-up summary for tickets that arrived
    /// meanwhile, then status and visibility.
    pub fn cancel_snooze(&mut self, now: Instant) {
        self.snooze_until = None;
        if !self.snoozed_arrivals.is_empty() {
            let notify = config::truthy(&self.config(), "notificationsEnabled", true);
            self.snooze_catch_up(notify);
        }
        self.present(now, false);
    }

    /// Time left in the snooze (`None`: not snoozed).
    pub fn snooze_left(&mut self) -> Option<Duration> {
        let until = self.snooze_until?;
        let left = (until - Local::now()).to_std().ok().filter(|d| !d.is_zero());
        if left.is_none() {
            self.snooze_until = None;
        }
        left
    }

    /// `"Snoozed · 14:32 left"` while snoozed.
    pub fn snooze_text(&mut self) -> Option<String> {
        self.snooze_left().map(|left| format!("Snoozed · {} left", clock::countdown_text(left)))
    }

    /// Re-render the status line now, whatever second it is.
    pub fn redo_status(&mut self, now: Instant) {
        self.status_second = i64::MIN;
        self.refresh_status(now);
    }

    /// Re-render the status line once per wall-clock second (the live
    /// clock, the snooze countdown and "Updated Nm ago" all tell the time).
    pub fn refresh_status(&mut self, now: Instant) {
        let wall = Local::now();
        if wall.timestamp() == self.status_second {
            return;
        }
        self.status_second = wall.timestamp();
        let (status, ticks) = self.status_at(now, wall);
        self.status_ticks = ticks;
        if self.status != status {
            self.status = status;
        }
    }

    /// The status line now, and whether it tells the time.
    fn status_at(&mut self, now: Instant, wall: DateTime<Local>) -> ((String, Tone), bool) {
        if self.snap.conn_error {
            return (("Reconnecting…".into(), Tone::Warn), false);
        }
        if self.body_error.is_some() {
            return (("Tap ↻ to retry".into(), Tone::Alert), false);
        }
        if let Some(text) = self.snooze_text() {
            return ((text, Tone::Warn), true);
        }
        let age = self.last_refresh.map(|last| now.saturating_duration_since(last));
        if let Some(age) = age.filter(|a| *a >= STALE_AFTER) {
            return ((format!("Updated {} ago", stale_age(age)), Tone::Warn), true);
        }
        if !self.snap.alert_queues_missing.is_empty() {
            let text = format!("Alert queue not found: {}", self.snap.alert_queues_missing.join(", "));
            return ((text, Tone::Warn), false);
        }
        if self.live {
            return ((format!("● Live · {}", clock::clock_text(wall, clock::twelve_hour())), Tone::Ok), true);
        }
        (self.status.clone(), false)
    }
}

/// How old stale data is: `"2m"` under an hour, then `"2h"`.
pub fn stale_age(age: Duration) -> String {
    let secs = age.as_secs();
    if secs < 3600 { format!("{}m", secs / 60) } else { format!("{}h", secs / 3600) }
}

/// An SLA percentage's colour: 95+ good, 80+ a warning, else an alert.
pub fn sla_tone(pct: i64) -> Tone {
    if pct >= 95 {
        Tone::Ok
    } else if pct >= 80 {
        Tone::Warn
    } else {
        Tone::Alert
    }
}

/// The tray badge's name when it counts every alert queue together.
pub const ALERT_TOTAL: &str = "Alert queues";

/// The tray badge's queue: `trayBadgeQueue`. When that is absent or empty
/// (an empty name used to match every queue): a queue called "Newly Opened"
/// if this desk has one (the long-standing default), else the first alert
/// queue, else every alert queue together ([`ALERT_TOTAL`]), so a desk
/// with other queue names never shows a name it doesn't have.
pub fn tray_queue(cfg: &Config, queues: &[crate::model::Queue]) -> String {
    match config::get_str(cfg, "trayBadgeQueue", "") {
        "" => {
            let legacy = queues.iter().any(|q| q.name.eq_ignore_ascii_case("Newly Opened"));
            if legacy {
                return "Newly Opened".to_owned();
            }
            util::alert_queues(cfg).into_iter().next().unwrap_or_else(|| ALERT_TOTAL.to_owned())
        }
        name => name.to_owned(),
    }
}

/// Tray tooltip text.
pub fn tray_tooltip(state: &TrayState) -> String {
    let (count, _, name) = state;
    if *count == 0 {
        format!("Jira — {name}: 0")
    } else {
        format!("Jira — {name}: {count} {}", if *count == 1 { "ticket" } else { "tickets" })
    }
}

/// Header label sized to the space available: letter-spaced if it fits,
/// else plain caps, else cut with an ellipsis.
pub fn fit_title(desk: &str, avail: f32, measure: impl Fn(&str) -> f32) -> String {
    let mut name: Vec<char> =
        if desk.is_empty() { "JIRA".chars().collect() } else { desk.to_uppercase().chars().collect() };
    let plain: String = name.iter().collect();
    for candidate in [format!("● {}", crate::theme::track(&plain)), format!("● {plain}")] {
        if measure(&candidate) <= avail {
            return candidate;
        }
    }
    while !name.is_empty() && measure(&format!("● {}…", name.iter().collect::<String>())) > avail {
        name.pop();
    }
    format!("● {}…", name.iter().collect::<String>())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{Issue, Queue};
    use crate::notify::Target;
    use crate::testing::FakePlatform;
    use serde_json::json;

    /// The cards raised so far, as text.
    fn cards(s: &OverlayState) -> Vec<String> {
        s.notices.iter().map(Notice::text).collect()
    }

    fn state(cfg: Value) -> (OverlayState, tempfile::TempDir) {
        let dir = tempfile::tempdir().unwrap();
        let shared = Arc::new(Shared::new(dir.path(), cfg.as_object().unwrap().clone()));
        (OverlayState::new(shared), dir)
    }

    fn snap(queues: &[(&str, u64)], issues: &[&str], alert_count: u64) -> Snapshot {
        Snapshot {
            queues: queues
                .iter()
                .enumerate()
                .map(|(i, (n, c))| Queue { name: (*n).into(), id: i.to_string(), issue_count: *c })
                .collect(),
            all_queue_names: queues.iter().map(|(n, _)| (*n).into()).collect(),
            new_issues: issues.iter().map(|k| Issue::new(k, Some(&format!("about {k}")), "Open")).collect(),
            alert_count,
            completed_today: 5,
            sla_compliance: Some(98),
            ..Default::default()
        }
    }

    #[test]
    fn first_poll_never_alerts_and_new_tickets_do() {
        let (mut s, _d) = state(json!({"alertQueues": ["Open"]}));
        let p = FakePlatform::default();
        let now = Instant::now();
        s.snap = snap(&[("Open", 2)], &["SD-1", "SD-2"], 2);
        s.update_ui(now, &p);
        assert!(s.notices.is_empty() && p.with(|r| r.beeps == 0), "first poll never alerts");
        assert_eq!(s.show_at, Some(now), "shown at once for tickets already waiting");
        s.tick(now);
        assert!(s.visible && s.mapped);

        s.snap = snap(&[("Open", 3)], &["SD-1", "SD-2", "SD-3"], 3);
        s.update_ui(now, &p);
        assert_eq!(cards(&s), ["New ticket in Open\nSD-3 about SD-3"]);
        assert_eq!(p.with(|r| r.beeps), 1);
        assert!(s.flashes.contains_key("Open"), "a changed count flashes its row");
        assert_eq!(s.status.1, Tone::Ok);
        assert!(s.status.0.starts_with("● Live · "));
        assert_eq!(s.done, Some((5, "today".into())));
        assert_eq!(s.sla, Some(("SLA 98%".into(), Tone::Ok)));
    }

    #[test]
    fn new_alert_shows_after_delay_and_dismiss_holds_until_new() {
        let (mut s, _d) = state(json!({"alertQueues": ["Open"], "soundEnabled": false, "notificationsEnabled": false}));
        let p = FakePlatform::default();
        let now = Instant::now();
        s.snap = snap(&[("Open", 0)], &[], 0);
        s.update_ui(now, &p);
        assert!(s.show_at.is_none(), "nothing to show");
        s.snap = snap(&[("Open", 1)], &["SD-7"], 1);
        s.update_ui(now, &p);
        assert_eq!(s.show_at, Some(now + NEW_ALERT_SHOW_DELAY), "2.5 s so the card lands first");
        assert!(s.notices.is_empty() && p.with(|r| r.beeps == 0), "both switched off");
        s.tick(now + NEW_ALERT_SHOW_DELAY);
        assert!(s.visible);

        s.mark_all_seen(now);
        assert!(!s.visible && s.dismissed);
        s.update_ui(now, &p);
        assert!(s.show_at.is_none(), "dismissed stays hidden while the same tickets wait");
        s.snap = snap(&[("Open", 2)], &["SD-7", "SD-8"], 2);
        s.update_ui(now, &p);
        assert!(!s.dismissed && s.show_at.is_some(), "a genuinely new ticket cancels the dismissal");
    }

    #[test]
    fn hiding_the_dashboard_survives_a_poll_without_new_tickets() {
        let (mut s, _d) = state(json!({"alertQueues": ["Open"], "alwaysVisible": true}));
        let p = FakePlatform::default();
        let now = Instant::now();
        s.snap = snap(&[("Open", 0)], &[], 0);
        s.update_ui(now, &p);
        s.tick(now);
        assert!(s.visible);

        s.user_hide(now);
        s.update_ui(now + Duration::from_secs(5), &p);
        assert!(!s.visible && s.show_at.is_none());

        s.snap = snap(&[("Open", 1)], &["SD-1"], 1);
        s.update_ui(now + Duration::from_secs(10), &p);
        assert!(s.show_at.is_some());
    }

    #[test]
    fn snooze_hides_and_suppresses() {
        let (mut s, _d) = state(json!({"alertQueues": ["Open"], "alwaysVisible": true}));
        let p = FakePlatform::default();
        let now = Instant::now();
        s.snap = snap(&[("Open", 1)], &["SD-1"], 1);
        s.update_ui(now, &p);
        s.tick(now);
        assert!(s.visible);
        s.snooze(15, now);
        assert!(!s.visible, "snooze hides even dashboard mode");
        assert!(s.status.0.starts_with("Snoozed · ") && s.status.1 == Tone::Warn);
        s.snap = snap(&[("Open", 2)], &["SD-1", "SD-2"], 2);
        s.update_ui(now, &p);
        assert!(s.notices.is_empty() && p.with(|r| r.beeps == 0), "no card or sound while snoozed");
        assert_eq!(s.snoozed_arrivals, ["SD-2"], "but the arrival is remembered");
        s.cancel_snooze(now);
        assert_eq!(
            cards(&s),
            ["1 ticket arrived while snoozed\nSD-2 about SD-2"],
            "one catch-up summary, never the individual alert"
        );
        assert_eq!(p.with(|r| r.beeps), 0);
        assert!(s.snoozed_arrivals.is_empty());
        s.update_ui(now, &p);
        assert_eq!(s.notices.len(), 1, "the catch-up fires once");
        assert!(s.show_at.is_some());
    }

    #[test]
    fn snooze_expiry_catches_up_on_tickets_still_waiting() {
        let (mut s, _d) = state(json!({"alertQueues": ["Open"], "domain": "e.atlassian.net", "projectKey": "SD"}));
        let p = FakePlatform::default();
        let now = Instant::now();
        s.snap = snap(&[("Open", 0)], &[], 0);
        s.snap.alert_queue_ids.insert("Open".into(), "7".into());
        s.update_ui(now, &p);
        s.snooze(15, now);
        let ids = s.snap.alert_queue_ids.clone();
        for keys in [&["SD-1"][..], &["SD-1", "SD-2"], &["SD-2", "SD-3", "SD-4", "SD-5"]] {
            s.snap = snap(&[("Open", keys.len() as u64)], keys, keys.len() as u64);
            s.snap.alert_queue_ids = ids.clone();
            s.update_ui(now, &p);
        }
        assert!(s.notices.is_empty());
        // The snooze runs out on its own; SD-1 was handled meanwhile.
        s.snooze_until = Some(Local::now() - chrono::Duration::seconds(1));
        s.update_ui(now, &p);
        assert_eq!(cards(&s), ["4 tickets arrived while snoozed\nSD-2 about SD-2\nand 3 more"]);
        assert_eq!(s.notices[0].target, Target::AlertQueue, "clicking it opens the alert queue's list");
        assert_eq!(
            s.queue_link(&s.config(), &["SD-2".into()]),
            "https://e.atlassian.net/jira/servicedesk/projects/SD/queues/custom/7"
        );

        // Nothing still waiting: no catch-up at all.
        s.notices.clear();
        s.snooze(15, now);
        s.snap = snap(&[("Open", 5)], &["SD-2", "SD-3", "SD-4", "SD-5", "SD-9"], 5);
        s.update_ui(now, &p);
        s.snap = snap(&[("Open", 0)], &[], 0);
        s.cancel_snooze(now);
        assert!(s.notices.is_empty());
    }

    #[test]
    fn cards_open_the_ticket_or_the_queue() {
        let (mut s, _d) = state(json!({"alertQueues": ["Open"], "domain": "e.atlassian.net", "projectKey": "SD"}));
        let p = FakePlatform::default();
        let now = Instant::now();
        s.snap = snap(&[("Open", 0)], &[], 0);
        s.update_ui(now, &p);
        s.snap = snap(&[("Open", 1)], &["SD-1"], 1);
        s.update_ui(now, &p);
        s.snap = snap(&[("Open", 3)], &["SD-1", "SD-2", "SD-3"], 3);
        s.snap.alert_queue_ids.insert("Open".into(), "12".into());
        s.update_ui(now, &p);
        let targets: Vec<Target> = s.notices.iter().map(|n| n.target.clone()).collect();
        assert_eq!(targets, [Target::Ticket("SD-1".into()), Target::AlertQueue]);
    }

    #[test]
    fn at_risk_label_and_cards() {
        use crate::model::AtRisk;
        let risk = |keys: &[&str]| AtRisk {
            count: keys.len() as u64,
            tickets: keys.iter().map(|k| ((*k).to_owned(), Some(format!("about {k}")))).collect(),
            breach_at_ms: None,
        };
        let (mut s, _d) = state(json!({"domain": "e.atlassian.net", "projectKey": "SD"}));
        let p = FakePlatform::default();
        let now = Instant::now();
        s.snap.at_risk = Some(risk(&["SD-1"]));
        s.update_ui(now, &p);
        assert_eq!(s.at_risk.as_deref(), Some("⚠ 1 at risk"));
        assert!(s.notices.is_empty(), "already at risk at start-up: no card");
        s.snap.at_risk = Some(risk(&["SD-1", "SD-2"]));
        s.update_ui(now, &p);
        assert_eq!(s.at_risk.as_deref(), Some("⚠ 2 at risk"));
        assert_eq!(cards(&s), ["SLA at risk\nSD-2 about SD-2\nUnder 30 min of SLA left"]);
        assert_eq!(s.notices[0].target, Target::Ticket("SD-2".into()));
        s.update_ui(now, &p);
        assert_eq!(s.notices.len(), 1, "the same tickets don't raise another card");
        // Several at once: one card, opening the at-risk list in Jira.
        s.snap.at_risk = Some(risk(&["SD-1", "SD-2", "SD-3", "SD-4"]));
        s.update_ui(now, &p);
        let Target::Url(url) = s.notices[1].target.clone() else { panic!("{:?}", s.notices[1].target) };
        assert!(
            url.starts_with("https://e.atlassian.net/issues/?jql=project%20%3D%20SD%20AND%20statusCategory"),
            "{url}"
        );
        assert!(url.contains("remaining%28%2230m%22%29"), "{url}");
        s.snap.at_risk = Some(risk(&[]));
        s.update_ui(now, &p);
        assert_eq!(s.at_risk, None, "nothing at risk, no label");
        s.snap.at_risk = None;
        s.update_ui(now, &p);
        assert_eq!(s.at_risk, None);

        // The card can be switched off on its own, and snoozing silences it.
        for extra in [json!({"slaAtRiskToast": false}), json!({"notificationsEnabled": false})] {
            let mut c = json!({"projectKey": "SD"});
            c.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
            let (mut s, _d) = state(c);
            let p = FakePlatform::default();
            s.snap.at_risk = Some(risk(&[]));
            s.update_ui(now, &p);
            s.snap.at_risk = Some(risk(&["SD-5"]));
            s.update_ui(now, &p);
            assert!(s.notices.is_empty() && s.at_risk.is_some());
        }
        let (mut s, _d) = state(json!({"projectKey": "SD"}));
        let p = FakePlatform::default();
        s.snap.at_risk = Some(risk(&[]));
        s.update_ui(now, &p);
        s.snooze(15, now);
        s.snap.at_risk = Some(risk(&["SD-5"]));
        s.update_ui(now, &p);
        s.cancel_snooze(now);
        assert!(s.notices.is_empty(), "at risk while snoozed: no card, then or later");
    }

    #[test]
    fn sla_trend_text_follows_the_sla_figure() {
        use crate::model::SlaTrend;
        let (mut s, _d) = state(json!({}));
        let p = FakePlatform::default();
        s.snap.sla_compliance = Some(97);
        s.snap.sla_trend = Some(SlaTrend { five: Some(94), twenty: Some(95), ..Default::default() });
        s.update_ui(Instant::now(), &p);
        assert_eq!(s.sla_trend.as_deref(), Some("5d 94% · 20d 95%"));
        s.snap.sla_compliance = None;
        s.update_ui(Instant::now(), &p);
        assert_eq!(s.sla_trend, None, "no SLA figure, no trend");
        s.snap.completed_today = 12;
        s.update_ui(Instant::now(), &p);
        assert_eq!(s.done.as_ref().map(|d| d.0), Some(12));
    }

    #[test]
    fn errors_and_reconnecting() {
        let (mut s, _d) = state(json!({}));
        let p = FakePlatform::default();
        let now = Instant::now();
        s.snap = snap(&[("Q", 4)], &[], 0);
        s.update_ui(now, &p);
        assert_eq!(s.rows.len(), 1);
        s.snap.conn_error = true;
        s.update_ui(now, &p);
        assert_eq!(s.status, ("Reconnecting…".into(), Tone::Warn));
        assert_eq!(s.rows.len(), 1, "rows stay during a reconnect");
        s.snap.conn_error = false;
        s.snap.error_msg = Some("HTTP 401 — check credentials".into());
        s.update_ui(now, &p);
        assert!(s.rows.is_empty() && s.body_error.is_some());
        assert_eq!(s.status, ("Tap ↻ to retry".into(), Tone::Alert));
        s.snap = Snapshot { all_queue_names: vec!["Hidden".into()], ..Default::default() };
        s.update_ui(now, &p);
        assert_eq!(s.empty_note, Some("All queues are hidden — see Settings"));
        s.snap = Snapshot::default();
        s.update_ui(now, &p);
        assert_eq!(s.empty_note, Some("No queues found in this service desk"));
        s.snap.alert_queues_missing = vec!["Gone".into()];
        s.update_ui(now, &p);
        assert_eq!(s.status, ("Alert queue not found: Gone".into(), Tone::Warn));
    }

    #[test]
    fn sla_colours_and_weekend_label() {
        let (mut s, _d) = state(json!({}));
        let p = FakePlatform::default();
        for (pct, tone) in [(95, Tone::Ok), (94, Tone::Warn), (80, Tone::Warn), (79, Tone::Alert)] {
            s.snap.sla_compliance = Some(pct);
            s.update_ui(Instant::now(), &p);
            assert_eq!(s.sla.clone().unwrap().1, tone, "{pct}");
        }
        s.snap.sla_compliance = None;
        s.update_ui(Instant::now(), &p);
        assert!(s.sla.is_none());
    }

    #[test]
    fn tray_badge() {
        let (mut s, _d) = state(json!({"alertQueues": ["Newly Opened"]}));
        let p = FakePlatform::default();
        s.snap = snap(&[("Newly Opened", 9), ("Other", 4)], &[], 3);
        s.snap.reconciled.insert("Newly Opened".into(), 3);
        s.update_ui(Instant::now(), &p);
        let badge = s.tray_pending.take().unwrap();
        assert_eq!(badge, (3, true, "Newly Opened".into()), "the reconciled count, like the row");
        assert_eq!(tray_tooltip(&badge), "Jira — Newly Opened: 3 tickets");
        s.update_ui(Instant::now(), &p);
        assert!(s.tray_pending.is_none(), "unchanged state is not redrawn");
        assert_eq!(tray_tooltip(&(1, true, "Q".into())), "Jira — Q: 1 ticket");
        assert_eq!(tray_tooltip(&(0, false, "Q".into())), "Jira — Q: 0");

        // Deliberate change 6: an empty badge queue means "Newly Opened".
        let (mut s, _d) = state(json!({"trayBadgeQueue": ""}));
        s.snap = snap(&[("Alpha", 7), ("Newly Opened", 2)], &[], 0);
        s.update_ui(Instant::now(), &p);
        assert_eq!(s.tray_pending.take().unwrap(), (2, false, "Newly Opened".into()));
        // A desk without that queue: its first alert queue, else the total.
        let (mut s, _d) = state(json!({"alertQueues": ["Triage Inbox"]}));
        s.snap = snap(&[("Triage Inbox", 4), ("Other", 9)], &[], 4);
        s.update_ui(Instant::now(), &p);
        assert_eq!(s.tray_pending.take().unwrap(), (4, true, "Triage Inbox".into()));
        let (mut s, _d) = state(json!({}));
        s.snap = snap(&[("Alpha", 7)], &[], 0);
        s.update_ui(Instant::now(), &p);
        assert_eq!(s.tray_pending.take().unwrap(), (0, false, ALERT_TOTAL.into()), "no alert queues: the total");
        let (mut s, _d) = state(json!({"trayBadgeQueue": "alp"}));
        s.snap = snap(&[("Alpha", 7)], &[], 0);
        s.update_ui(Instant::now(), &p);
        assert_eq!(s.tray_pending.take().unwrap().0, 7, "case-insensitive substring match");
    }

    #[test]
    fn a_held_fade_in_loses_none_of_its_time_and_a_fade_out_is_never_held() {
        let (mut s, _dir) = state(json!({"alpha": 1.0}));
        let now = Instant::now();
        s.user_show(now);
        for ms in [40, 90, 130] {
            let at = now + Duration::from_millis(ms);
            s.tick(at); // a frame gets to it before the window is mapped
            assert!(s.alpha > 0.0, "under way at {ms} ms");
            assert!(s.hold_fade_in(at));
            assert_eq!(s.alpha, 0.0, "and back to its start");
        }
        s.tick(now + Duration::from_millis(146));
        assert!(s.alpha > 0.0 && s.alpha < 0.6, "then it starts from the beginning: {}", s.alpha);
        s.tick(now + Duration::from_millis(130) + FADE);
        assert_eq!(s.alpha, 1.0);
        let hide = now + Duration::from_secs(2);
        s.user_hide(hide);
        assert!(!s.hold_fade_in(hide + FADE));
        s.tick(hide + FADE);
        assert!(s.alpha == 0.0 && !s.mapped, "hiding always finishes");
    }

    #[test]
    fn fades_and_relative_time() {
        let (mut s, _d) = state(json!({"alpha": 0.8}));
        let now = Instant::now();
        s.user_show(now);
        assert!(s.manual_show && s.mapped);
        assert!(s.tick(now + FADE / 2));
        assert!(s.alpha > 0.0 && s.alpha < 0.8);
        s.tick(now + FADE);
        assert_eq!(s.alpha, 0.8);
        s.user_hide(now + FADE);
        s.tick(now + FADE * 3);
        assert!(!s.mapped && s.alpha == 0.0, "unmapped once faded out");

        // The status counts live: every refresh re-renders it.
        let p = FakePlatform::default();
        s.update_ui(now, &p);
        s.redo_status(now + Duration::from_secs(89));
        assert!(s.status.0.starts_with("● Live") && s.status_ticks);
        s.redo_status(now + Duration::from_secs(150));
        assert_eq!(s.status, ("Updated 2m ago".into(), Tone::Warn));
        s.redo_status(now + Duration::from_secs(210));
        assert_eq!(s.status.0, "Updated 3m ago", "the age keeps counting");
        s.redo_status(now + Duration::from_secs(7300));
        assert_eq!(s.status.0, "Updated 2h ago");
        assert!(s.status_ticks);
    }

    #[test]
    fn the_live_status_tells_the_current_time_and_ticks() {
        let (mut s, _d) = state(json!({}));
        let p = FakePlatform::default();
        let now = Instant::now();
        assert!(!s.status_ticks, "\"Connecting…\" doesn't tick");
        s.snap = snap(&[("Q", 1)], &[], 0);
        s.update_ui(now, &p);
        let wall = Local::now();
        let shown = s.status.0.trim_start_matches("● Live · ").to_owned();
        let expected = [wall, wall + chrono::Duration::seconds(1)].map(|t| clock::clock_text(t, clock::twelve_hour()));
        assert!(expected.contains(&shown), "the clock shows now ({shown}), not the poll time");
        assert!(s.status_ticks && s.status.1 == Tone::Ok);
        // Within the same wall second nothing is re-rendered (no churn).
        let before = s.status.clone();
        s.refresh_status(now);
        assert_eq!(s.status, before);
        // Reconnecting and errors keep their texts and don't tick.
        s.snap.conn_error = true;
        s.update_ui(now, &p);
        assert_eq!(s.status, ("Reconnecting…".into(), Tone::Warn));
        assert!(!s.status_ticks);
    }

    #[test]
    fn the_snooze_counts_down() {
        let (mut s, _d) = state(json!({"alwaysVisible": true}));
        let p = FakePlatform::default();
        let now = Instant::now();
        s.snap = snap(&[("Q", 1)], &[], 0);
        s.update_ui(now, &p);
        s.snooze(15, now);
        assert!(s.status_ticks);
        let text = s.status.0.clone();
        assert!(text == "Snoozed · 15:00 left" || text == "Snoozed · 14:59 left", "{text}");
        s.snooze_until = Some(Local::now() + chrono::Duration::seconds(90));
        s.redo_status(now);
        assert!(matches!(s.status.0.as_str(), "Snoozed · 1:30 left" | "Snoozed · 1:29 left"), "{}", s.status.0);
        s.snooze_until = Some(Local::now() + chrono::Duration::minutes(75));
        s.redo_status(now);
        assert!(s.status.0.starts_with("Snoozed · 1:1") && s.status.0.ends_with(" left"), "{}", s.status.0);
        s.snooze_until = Some(Local::now() - chrono::Duration::seconds(1));
        s.redo_status(now);
        assert!(s.status.0.starts_with("● Live"), "the snooze ran out: {}", s.status.0);
        assert_eq!(s.snooze_text(), None);
    }

    #[test]
    fn settings_block_show() {
        let (mut s, _d) = state(json!({"alwaysVisible": true}));
        s.in_settings = true;
        s.update_ui(Instant::now(), &FakePlatform::default());
        assert!(s.show_at.is_none());
        s.do_show(Instant::now());
        assert!(!s.visible);
    }

    #[test]
    fn snoozing_never_advances_the_alert_state() {
        let (mut s, _d) = state(json!({"alertQueues": ["Open"], "alwaysVisible": true}));
        let p = FakePlatform::default();
        let now = Instant::now();
        // Before the first poll: snoozing must not count as a poll.
        s.snooze(15, now);
        s.cancel_snooze(now);
        assert_eq!(s.prev_newly, None, "no poll has happened yet");
        assert!(s.show_at.is_none() && !s.visible, "nothing is shown before the first poll");
        s.snap = snap(&[("Open", 2)], &["SD-1", "SD-2"], 2);
        s.update_ui(now, &p);
        assert!(s.notices.is_empty(), "the first poll still alerts nothing");

        // SD-1 is missing from one poll (its grace), then the user snoozes
        // and un-snoozes: that must not use up the grace.
        s.snap = snap(&[("Open", 1)], &["SD-2"], 1);
        s.update_ui(now, &p);
        s.snooze(15, now);
        s.cancel_snooze(now);
        s.snooze(15, now);
        s.cancel_snooze(now);
        s.snap = snap(&[("Open", 2)], &["SD-1", "SD-2"], 2);
        s.update_ui(now, &p);
        assert!(s.notices.is_empty(), "SD-1 came back within its grace: not new");
    }

    #[test]
    fn snooze_hides_the_overlay_even_during_errors() {
        let (mut s, _d) = state(json!({"alertQueues": ["Open"]}));
        let p = FakePlatform::default();
        let now = Instant::now();
        s.snap = snap(&[("Open", 1)], &["SD-1"], 1);
        s.update_ui(now, &p);
        s.tick(now);
        assert!(s.visible);
        s.snap.error_msg = Some("HTTP 500 — request failed".into());
        s.update_ui(now, &p);
        assert!(s.visible && s.body_error.is_some(), "an error alone changes nothing about visibility");
        s.snooze(30, now);
        assert!(!s.visible, "snoozing during an error still gets the overlay out of the way");
        assert_eq!(s.status, ("Tap ↻ to retry".into(), Tone::Alert), "the error stays the status");
        s.snap.error_msg = None;
        s.snap.conn_error = true;
        s.update_ui(now, &p);
        assert!(!s.visible && s.show_at.is_none(), "and stays hidden while reconnecting");
        assert_eq!(s.status.0, "Reconnecting…");
    }

    #[test]
    fn new_alert_tickets_pulse_their_row_and_the_at_risk_label_pulses_once() {
        use crate::model::AtRisk;
        let (mut s, _d) = state(json!({"alertQueues": ["Open"]}));
        let p = FakePlatform::default();
        let now = Instant::now();
        s.snap = snap(&[("Open", 1), ("Other", 3)], &["SD-1"], 1);
        s.update_ui(now, &p);
        assert!(s.pulses.is_empty(), "nothing pulses on the first poll");
        s.snap = snap(&[("Open", 2), ("Other", 4)], &["SD-1", "SD-2"], 2);
        s.snap.at_risk = Some(AtRisk { count: 1, tickets: vec![("SD-9".into(), None)], breach_at_ms: None });
        s.update_ui(now, &p);
        assert!(s.pulse_t("Open", now).is_some(), "the alert row pulses");
        assert!(s.pulse_t("Other", now).is_none(), "ordinary rows only flash");
        assert_eq!(s.risk_pulse_t(now), Some(0.0), "the at-risk label pulses when it appears");
        s.update_ui(now, &p);
        assert_eq!(s.risk_pulse_t(now), Some(0.0), "not restarted while it stays");
        assert!(s.tick(now + Duration::from_millis(100)), "animating");
        assert!(!s.tick(now + ALERT_PULSE + FLASH), "and every animation stops by itself");
        assert!(s.pulses.is_empty() && s.at_risk_since.is_none());

        // Windows' animation effects off: nothing pulses or fades.
        let (mut s, _d) = state(json!({"alertQueues": ["Open"], "alpha": 0.8}));
        s.motion = false;
        s.snap = snap(&[("Open", 1)], &["SD-1"], 1);
        s.update_ui(now, &p);
        s.snap = snap(&[("Open", 2)], &["SD-1", "SD-2"], 2);
        s.update_ui(now, &p);
        assert!(s.pulses.is_empty() && s.flashes.is_empty());
        s.user_show(now);
        assert_eq!((s.alpha, s.fade), (0.8, None), "shown at once");
    }

    #[test]
    fn the_title_fits_its_space() {
        // (Row names are cut by measured width in the view; see the
        // long-names UI test.)
        let measure = |s: &str| s.chars().count() as f32 * 7.0;
        assert_eq!(fit_title("Desk", 200.0, measure), "● D\u{2009}E\u{2009}S\u{2009}K");
        assert_eq!(fit_title("", 200.0, measure), "● J\u{2009}I\u{2009}R\u{2009}A");
        assert_eq!(fit_title("Service Desk", 120.0, measure), "● SERVICE DESK");
        let cut = fit_title("A very long service desk name", 100.0, measure);
        assert!(cut.ends_with('…') && measure(&cut) <= 100.0, "{cut}");
    }
}
