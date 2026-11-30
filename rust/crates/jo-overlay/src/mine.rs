//! "Mine": the signed-in user's open tickets in the desk's project, most
//! urgent SLA first, and the smart alerts about them (newly assigned, a
//! customer reply, a mention, nearing SLA breach).
//!
//! A dedicated thread polls on its own light cadence (once a minute at
//! most, never on the 5 s queue poll) with its own client, read-only: one
//! `myself` lookup, one search for the user's tickets, one for recently
//! updated tickets they watch (mentions only), and the latest comments of
//! the few tickets that changed since the last poll. Nothing is requested
//! when neither the Mine view nor any smart alert wants it. Alerts never
//! fire on the first poll after start, and what was alerted is remembered
//! (bounded) in `jira_overlay_seen.json`, so a restart doesn't repeat them.

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::time::Duration;

use jo_core::config::{self, Config};
use jo_core::jql;
use jo_jira::{Jira, Method, Retry};
use serde_json::{Value, json};

use crate::alerts::ticket_lines;
use crate::notify::{Kind, Line, Notice, Target, Tone};
use crate::poll::{MakeTransport, Shared};
use crate::stats;
use crate::ticket::{self, Comment, SlaState, SlaTone, Status};

/// The polling cadence's floor (the Settings interval applies above it).
pub const EVERY: Duration = Duration::from_secs(60);
/// Tickets listed at most.
pub const PAGE: usize = 50;
/// Changed tickets whose comments are read per poll at most.
pub const COMMENT_CHECKS: usize = 10;
/// Watched tickets checked for mentions per poll at most.
pub const WATCHED: usize = 10;
/// The remembered-alerts file, in the config folder.
pub const SEEN_FILE: &str = "jira_overlay_seen.json";
/// Ids remembered per kind of alert.
pub const SEEN_CAP: usize = 400;

/// The signed-in user (`/rest/api/3/myself`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Me {
    pub account_id: String,
    pub name: String,
}

pub fn parse_myself(v: &Value) -> Option<Me> {
    let account_id = ticket::text(v.get("accountId"))?;
    let name = ticket::text(v.get("displayName")).unwrap_or_else(|| "you".into());
    Some(Me { account_id, name })
}

fn project_scope(cfg: &Config) -> Option<String> {
    let pk = config::get_str(cfg, "projectKey", "");
    jql::safe_project_key(pk).then(|| format!("project = {pk}"))
}

/// The team filter (completed-today's), in parentheses so a well-formed
/// `OR` in it stays inside. That is not a boundary: an unbalanced filter can
/// close the parentheses and widen the search. The filter is the user's own
/// setting and Jira still applies their permissions; this is read-only.
fn with_team_filter(cfg: &Config, base: String) -> String {
    match config::get_str(cfg, "completedTodayFilter", "").trim() {
        "" => base,
        extra => format!("{base} AND ({extra})"),
    }
}

/// The user's open tickets in the project (with the team filter), in
/// Jira's priority order then most recently updated.
pub fn mine_jql(cfg: &Config) -> Option<String> {
    let base = format!("{} AND assignee = currentUser() AND statusCategory != Done", project_scope(cfg)?);
    Some(format!("{} ORDER BY priority DESC, updated DESC", with_team_filter(cfg, base)))
}

/// Recently updated tickets the user watches but isn't assigned (where a
/// mention of them would otherwise go unnoticed). `assignee is EMPTY` is
/// spelled out: `!=` alone leaves unassigned tickets out.
pub fn watched_jql(cfg: &Config) -> Option<String> {
    Some(format!(
        "{} AND watcher = currentUser() AND (assignee != currentUser() OR assignee is EMPTY) AND updated >= -30m ORDER BY updated DESC",
        project_scope(cfg)?
    ))
}

/// One running or finished SLA clock on a ticket.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Clock {
    /// The SLA field's id.
    pub field: String,
    pub state: SlaState,
    /// Identifies the cycle (a new cycle may alert again).
    pub cycle: String,
}

/// One of the user's tickets.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MineTicket {
    pub key: String,
    pub summary: String,
    pub status: Option<Status>,
    pub priority: Option<String>,
    /// `fields.updated` as Jira sent it (changes mean "look at comments").
    pub updated: Option<String>,
    pub reporter_id: Option<String>,
    pub clocks: Vec<Clock>,
}

impl MineTicket {
    /// When its nearest running SLA breaches (Unix ms, possibly past).
    pub fn breach_at(&self) -> Option<i64> {
        self.clocks
            .iter()
            .filter_map(|c| match c.state {
                SlaState::Running { breach_at_ms } | SlaState::Overdue { breach_at_ms: Some(breach_at_ms) } => {
                    Some(breach_at_ms)
                }
                _ => None,
            })
            .min()
    }

    /// The time-left text and tone for its nearest running SLA, short for
    /// the list: `"17m"`, `"3h 24m"`, `"25m over"`.
    pub fn remaining(&self, now_ms: i64, warn_minutes: i64) -> Option<(String, SlaTone)> {
        let at = self.breach_at()?;
        if at <= now_ms {
            let over =
                crate::clock::left_text(Duration::from_millis(u64::try_from(now_ms.saturating_sub(at)).unwrap_or(0)));
            return Some((if over == "<1m" { "due now".into() } else { format!("{over} over") }, SlaTone::Alert));
        }
        let (text, tone) = ticket::sla_text(&SlaState::Running { breach_at_ms: at }, now_ms, warn_minutes);
        Some((text.trim_end_matches(" left").to_owned(), tone))
    }
}

/// One SLA field's value on a search result (`ongoingCycle`, else the
/// last `completedCycles` entry).
fn clock(field: &str, v: &Value, now_ms: i64) -> Option<Clock> {
    let flag = |c: &Value, k: &str| c.get(k).and_then(Value::as_bool);
    if let Some(c) = v.get("ongoingCycle").filter(|c| c.is_object()) {
        let left = c.get("remainingTime").and_then(|r| r.get("millis")).and_then(Value::as_i64);
        let at = c
            .get("breachTime")
            .and_then(|b| b.get("epochMillis"))
            .and_then(Value::as_i64)
            .or(left.map(|l| now_ms.saturating_add(l)));
        let start = c.get("startTime").and_then(|s| s.get("epochMillis")).and_then(Value::as_i64);
        let state = if flag(c, "breached") == Some(true) {
            SlaState::Overdue { breach_at_ms: at }
        } else if flag(c, "paused") == Some(true) || flag(c, "withinCalendarHours") == Some(false) {
            SlaState::Paused { left_ms: left }
        } else {
            SlaState::Running { breach_at_ms: at? }
        };
        return Some(Clock { field: field.to_owned(), state, cycle: format!("{field}@{}", start.unwrap_or(0)) });
    }
    let last = v.get("completedCycles")?.as_array()?.last()?;
    let state = if flag(last, "breached") == Some(true) { SlaState::Missed } else { SlaState::Met };
    Some(Clock { field: field.to_owned(), state, cycle: format!("{field}@done") })
}

/// A search page of the user's tickets (Jira's order kept).
pub fn parse_tickets(body: &Value, sla_ids: &[String], now_ms: i64) -> Option<Vec<MineTicket>> {
    let issues = body.get("issues")?.as_array()?;
    Some(
        issues
            .iter()
            .filter_map(|i| {
                let f = i.get("fields").filter(|f| f.is_object()).unwrap_or(&Value::Null);
                Some(MineTicket {
                    key: ticket::text(i.get("key"))?,
                    summary: ticket::text(f.get("summary")).unwrap_or_else(|| "(no summary)".into()),
                    status: Status::from_json(f.get("status")),
                    priority: ticket::text(f.get("priority").and_then(|p| p.get("name"))),
                    updated: ticket::text(f.get("updated")),
                    reporter_id: ticket::text(f.get("reporter").and_then(|r| r.get("accountId"))),
                    clocks: sla_ids.iter().filter_map(|id| clock(id, f.get(id)?, now_ms)).collect(),
                })
            })
            .collect(),
    )
}

/// Nearest breach first (already-breached ones lead); tickets with no
/// running SLA keep Jira's priority-then-updated order after them.
pub fn sort_by_urgency(tickets: &mut [MineTicket]) {
    tickets.sort_by_key(|t| match t.breach_at() {
        Some(at) => (0, at),
        None => (1, 0),
    });
}

/// The list the Mine view shows.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MineList {
    pub tickets: Vec<MineTicket>,
    /// Any ticket has an SLA (else the time-left column is left out).
    pub has_sla: bool,
}

impl MineList {
    pub fn new(mut tickets: Vec<MineTicket>) -> Self {
        let has_sla = tickets.iter().any(|t| !t.clocks.is_empty());
        if has_sla {
            sort_by_urgency(&mut tickets);
        }
        Self { tickets, has_sla }
    }
}

/// Which smart alerts are on (each can be switched off in Settings).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Prefs {
    pub assigned: bool,
    pub replies: bool,
    pub mentions: bool,
    pub at_risk: bool,
    /// The at-risk threshold (0: off).
    pub minutes: i64,
}

impl Prefs {
    pub fn from_config(cfg: &Config) -> Self {
        let minutes = if stats::sla_wanted(cfg) { stats::at_risk_minutes(cfg) } else { 0 };
        Self {
            assigned: config::truthy(cfg, "alertAssigned", true),
            replies: config::truthy(cfg, "alertReplies", true),
            mentions: config::truthy(cfg, "alertMentions", true),
            at_risk: config::truthy(cfg, "alertMineAtRisk", true) && minutes > 0,
            minutes,
        }
    }

    pub fn any(&self) -> bool {
        self.assigned || self.replies || self.mentions || self.at_risk
    }
}

/// What has been alerted already, per kind, oldest first (bounded).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Seen {
    kinds: BTreeMap<String, Vec<String>>,
    dirty: bool,
}

impl Seen {
    pub fn load(path: &Path) -> Self {
        let raw = jo_core::atomic::read_object(path);
        let kinds = raw
            .iter()
            .filter_map(|(k, v)| {
                let ids: Vec<String> = v.as_array()?.iter().filter_map(Value::as_str).map(str::to_owned).collect();
                Some((k.clone(), ids))
            })
            .collect();
        Self { kinds, dirty: false }
    }

    pub fn save(&mut self, path: &Path) {
        if !self.dirty {
            return;
        }
        let value: serde_json::Map<String, Value> = self.kinds.iter().map(|(k, v)| (k.clone(), json!(v))).collect();
        if jo_core::atomic::write_json_atomic(path, &value, 1, jo_core::atomic::WriteOptions::default()).is_ok() {
            self.dirty = false;
        }
    }

    pub fn contains(&self, kind: &str, id: &str) -> bool {
        self.kinds.get(kind).is_some_and(|ids| ids.iter().any(|i| i == id))
    }

    /// Remember `id`; true when it is new.
    pub fn insert(&mut self, kind: &str, id: &str) -> bool {
        let ids = self.kinds.entry(kind.to_owned()).or_default();
        if ids.iter().any(|i| i == id) {
            return false;
        }
        ids.push(id.to_owned());
        if ids.len() > SEEN_CAP {
            let extra = ids.len() - SEEN_CAP;
            ids.drain(..extra);
        }
        self.dirty = true;
        true
    }
}

/// Tickets newly assigned to the user. The first poll only remembers.
pub fn assigned_notices(tickets: &[MineTicket], seen: &mut Seen, first: bool, on: bool) -> Vec<Notice> {
    let new: Vec<&MineTicket> = tickets.iter().filter(|t| seen.insert("assigned", &t.key)).collect();
    if first || !on || new.is_empty() {
        return Vec::new();
    }
    if let [t] = new.as_slice() {
        let mut lines = vec![Line::ticket(&t.key, Some(&t.summary))];
        let detail: Vec<&str> =
            [t.priority.as_deref(), t.status.as_ref().map(|s| s.name.as_str())].into_iter().flatten().collect();
        if !detail.is_empty() {
            lines.push(Line::text(detail.join(" · "), Tone::Dim));
        }
        return vec![Notice::new(
            Kind::Assigned,
            "Assigned to you",
            lines,
            Target::Ticket(t.key.clone()),
            format!("assigned:{}", t.key),
        )];
    }
    let keys: Vec<String> = new.iter().map(|t| t.key.clone()).collect();
    let lines = ticket_lines(&keys, |k| new.iter().find(|t| t.key == k).map(|t| t.summary.clone()));
    vec![Notice::new(
        Kind::Assigned,
        format!("{} tickets assigned to you", keys.len()),
        lines,
        Target::Mine,
        format!("assigned:{}", keys.join(",")),
    )]
}

/// The user's tickets newly within `minutes` of an SLA breach (per SLA
/// cycle). The first poll only remembers.
pub fn at_risk_notices(
    tickets: &[MineTicket],
    prefs: &Prefs,
    now_ms: i64,
    seen: &mut Seen,
    first: bool,
) -> Vec<Notice> {
    if prefs.minutes <= 0 {
        return Vec::new();
    }
    let limit = prefs.minutes.saturating_mul(60_000);
    let mut new: Vec<(&MineTicket, i64)> = Vec::new();
    for t in tickets {
        for c in &t.clocks {
            if let SlaState::Running { breach_at_ms } = c.state
                && breach_at_ms > now_ms
                && breach_at_ms.saturating_sub(now_ms) < limit
                && seen.insert("risk", &format!("{}:{}", t.key, c.cycle))
                && !new.iter().any(|(n, _)| n.key == t.key)
            {
                new.push((t, breach_at_ms.saturating_sub(now_ms)));
            }
        }
    }
    if first || !prefs.at_risk || new.is_empty() {
        return Vec::new();
    }
    let left = |ms: i64| crate::clock::left_text(Duration::from_millis(u64::try_from(ms).unwrap_or(0)));
    if let [(t, ms)] = new.as_slice() {
        let lines =
            vec![Line::ticket(&t.key, Some(&t.summary)), Line::text(format!("{} of SLA left", left(*ms)), Tone::Warn)];
        // The same id as the team's at-risk card: one card, whichever came first.
        return vec![Notice::new(
            Kind::MineAtRisk,
            "Your ticket is near SLA breach",
            lines,
            Target::Ticket(t.key.clone()),
            format!("risk:{}", t.key),
        )];
    }
    let keys: Vec<String> = new.iter().map(|(t, _)| t.key.clone()).collect();
    let soonest = new.iter().map(|(_, ms)| *ms).min().unwrap_or(0);
    let lines = vec![
        Line::ticket(&new[0].0.key, Some(&new[0].0.summary)),
        Line::text(format!("and {} more · soonest {} left", keys.len() - 1, left(soonest)), Tone::Warn),
    ];
    vec![Notice::new(
        Kind::MineAtRisk,
        format!("{} of your tickets near SLA breach", keys.len()),
        lines,
        Target::Mine,
        format!("risk:{}", keys.join(",")),
    )]
}

/// A ticket whose comments are being checked.
pub struct Checked<'a> {
    pub key: &'a str,
    pub summary: &'a str,
    /// Assigned to the user (replies count only there).
    pub mine: bool,
    pub reporter_id: Option<&'a str>,
}

/// Replies and mentions among a ticket's latest comments (newest first):
/// comments by someone else, newer than `since_ms` and not seen before. A
/// mention of the user wins over a reply; replies count on the user's own
/// tickets only, when public (JSM's flag, where there is one) and newer than
/// the user's own last comment. At most one reply card per ticket.
pub fn comment_notices(
    t: &Checked<'_>,
    comments: &[Comment],
    me: &Me,
    since_ms: i64,
    prefs: &Prefs,
    seen: &mut Seen,
) -> Vec<Notice> {
    let mine_last = comments
        .iter()
        .filter(|c| c.author_id.as_deref() == Some(me.account_id.as_str()))
        .filter_map(|c| c.created)
        .max();
    let mut out = Vec::new();
    let mut replied = false;
    for c in comments {
        if !seen.insert("comment", &c.id) || c.author_id.as_deref() == Some(me.account_id.as_str()) {
            continue;
        }
        if c.created.is_none_or(|at| at.timestamp_millis() < since_ms) {
            continue; // an old comment on a ticket that changed for another reason
        }
        let author = c.author.clone().unwrap_or_else(|| "Someone".into());
        let said = if c.preview.is_empty() { author.clone() } else { format!("{author}: {}", c.preview) };
        let lines = vec![Line::ticket(t.key, Some(t.summary)), Line::text(said, Tone::Dim)];
        if c.mentions.contains(&me.account_id) {
            if prefs.mentions {
                out.push(Notice::new(
                    Kind::Mention,
                    format!("{author} mentioned you"),
                    lines,
                    Target::Ticket(t.key.to_owned()),
                    format!("mention:{}", c.id),
                ));
            }
            continue;
        }
        let newer_than_mine = mine_last.is_none_or(|m| c.created.is_some_and(|at| at > m));
        if t.mine && prefs.replies && !replied && c.public != Some(false) && newer_than_mine {
            replied = true;
            let customer = c.author_type.as_deref() == Some("customer")
                || (c.author_id.is_some() && c.author_id.as_deref() == t.reporter_id);
            let title = if customer { "Customer replied" } else { "New comment on your ticket" };
            out.push(Notice::new(
                Kind::Reply,
                title,
                lines,
                Target::Ticket(t.key.to_owned()),
                format!("reply:{}", c.id),
            ));
        }
    }
    out
}

/// What one poll found.
#[derive(Clone, Debug, PartialEq)]
pub struct MineUpdate {
    pub me: Option<Me>,
    /// `None`: Mine can't work here (no project key, or Jira won't say who
    /// the user is); the view hides itself.
    pub list: Option<MineList>,
    pub notices: Vec<Notice>,
}

/// Commands for the Mine thread.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MineCmd {
    /// Poll now (the Mine view opened, or "Refresh").
    Refresh,
    /// Settings changed (the SLA fields may be different).
    Settings,
    Quit,
}

/// The Mine poller's state.
pub struct MinePoller {
    shared: Arc<Shared>,
    jira: Jira,
    me: Option<Me>,
    /// `(id, name)` of the configured SLA fields, looked up once.
    sla_ids: Option<Vec<String>>,
    /// `updated` per ticket at the last poll (mine and watched).
    previous: HashMap<String, String>,
    polls: u64,
    last_poll_ms: Option<i64>,
    seen: Seen,
    seen_path: PathBuf,
    /// The Mine view is showing (it wants data even with alerts off).
    pub view: Arc<AtomicBool>,
}

impl MinePoller {
    pub fn new(shared: Arc<Shared>, make: &MakeTransport, view: Arc<AtomicBool>) -> Self {
        let jira = crate::poll::client(&shared.config(), make);
        let seen_path = shared.root.join(SEEN_FILE);
        Self {
            jira,
            me: None,
            sla_ids: None,
            previous: HashMap::new(),
            polls: 0,
            last_poll_ms: None,
            seen: Seen::load(&seen_path),
            seen_path,
            view,
            shared,
        }
    }

    fn search(&self, jql: &str, fields: &[String], max: usize) -> Result<Value, u16> {
        let body = json!({"jql": jql, "fields": fields, "maxResults": max});
        let r = self
            .jira
            .send(Method::Post, jo_jira::SEARCH_PATHS[0], &[], Some(&body), Duration::from_secs(15), Retry::Once)
            .map_err(|_| 0_u16)?;
        if !r.ok() {
            return Err(r.status);
        }
        r.json().ok_or(r.status)
    }

    /// One poll. `None`: nothing to report (nothing wanted, or a transient
    /// failure: the last list stays).
    pub fn poll(&mut self, now_ms: i64) -> Option<MineUpdate> {
        let cfg = self.shared.config();
        let prefs = Prefs::from_config(&cfg);
        if !prefs.any() && !self.view.load(Ordering::SeqCst) {
            return None;
        }
        let unavailable = || Some(MineUpdate { me: None, list: None, notices: Vec::new() });
        let Some(jql) = mine_jql(&cfg) else { return unavailable() };
        if self.me.is_none() {
            let r = self
                .jira
                .send(Method::Get, "/rest/api/3/myself", &[], None, Duration::from_secs(10), Retry::Once)
                .ok()?;
            match r.status {
                200..=299 => self.me = Some(r.json().as_ref().and_then(parse_myself)?),
                401 | 403 | 404 => return unavailable(),
                _ => return None,
            }
        }
        let me = self.me.clone()?;
        if self.sla_ids.is_none() && stats::sla_wanted(&cfg) {
            self.sla_ids = crate::report::field_ids(&self.jira, &stats::sla_fields(&cfg));
        }
        let sla_ids = self.sla_ids.clone().unwrap_or_default();
        let mut fields: Vec<String> =
            ["summary", "status", "priority", "updated", "reporter"].map(String::from).to_vec();
        fields.extend(sla_ids.iter().cloned());
        let body = match self.search(&jql, &fields, PAGE) {
            Ok(body) => body,
            // A filter Jira rejects can't be fixed by retrying.
            Err(400) => return unavailable(),
            Err(_) => return None,
        };
        let tickets = parse_tickets(&body, &sla_ids, now_ms)?;
        let first = self.polls == 0;
        let mut notices = assigned_notices(&tickets, &mut self.seen, first, prefs.assigned);
        notices.extend(at_risk_notices(&tickets, &prefs, now_ms, &mut self.seen, first));

        // Comments: only for tickets that changed since the last poll.
        let mut checks: Vec<(String, String, bool, Option<String>, String)> = tickets
            .iter()
            .map(|t| {
                (t.key.clone(), t.summary.clone(), true, t.reporter_id.clone(), t.updated.clone().unwrap_or_default())
            })
            .collect();
        if prefs.mentions
            && !first
            && let Some(watched) = watched_jql(&cfg)
            && let Ok(body) = self.search(&watched, &["summary".into(), "updated".into(), "reporter".into()], WATCHED)
            && let Some(found) = parse_tickets(&body, &[], now_ms)
        {
            checks.extend(
                found.into_iter().map(|t| (t.key, t.summary, false, t.reporter_id, t.updated.unwrap_or_default())),
            );
        }
        if !first && (prefs.replies || prefs.mentions) {
            let since = self.last_poll_ms.unwrap_or(now_ms).saturating_sub(120_000);
            let mut changed: Vec<&(String, String, bool, Option<String>, String)> =
                checks.iter().filter(|(key, .., updated)| self.previous.get(key) != Some(updated)).collect();
            changed.sort_by(|a, b| b.4.cmp(&a.4));
            for (key, summary, mine, reporter, _) in changed.into_iter().take(COMMENT_CHECKS) {
                // Only a real issue key ever goes into the path.
                let Some(valid) = crate::util::issue_key(key) else { continue };
                let query = [("orderBy", "-created".to_owned()), ("maxResults", ticket::COMMENTS.to_string())];
                let path = format!("/rest/api/3/issue/{}/comment", jql::path_segment(&valid));
                let Ok(r) = self.jira.send(Method::Get, &path, &query, None, Duration::from_secs(10), Retry::Once)
                else {
                    continue;
                };
                let Some(comments) = r.json().filter(|_| r.ok()).as_ref().and_then(ticket::parse_comments) else {
                    continue;
                };
                let t = Checked { key, summary, mine: *mine, reporter_id: reporter.as_deref() };
                notices.extend(comment_notices(&t, &comments, &me, since, &prefs, &mut self.seen));
            }
        }
        self.previous = checks.into_iter().map(|(key, .., updated)| (key, updated)).collect();
        self.polls += 1;
        self.last_poll_ms = Some(now_ms);
        self.seen.save(&self.seen_path);
        Some(MineUpdate { me: Some(me), list: Some(MineList::new(tickets)), notices })
    }

    /// Settings changed: look the SLA fields up again.
    pub fn settings_changed(&mut self) {
        self.sla_ids = None;
    }

    /// Poll every [`EVERY`] (or the Settings interval, if longer) until
    /// [`MineCmd::Quit`] or the UI goes away.
    pub fn run(mut self, commands: Receiver<MineCmd>, emit: impl Fn(MineUpdate)) {
        loop {
            if let Some(update) = self.poll(chrono::Utc::now().timestamp_millis()) {
                emit(update);
            }
            let secs = crate::util::cfg_int(&self.shared.config(), "refreshSeconds", 60).max(0) as u64;
            let wait = Duration::from_secs(secs).max(EVERY);
            match commands.recv_timeout(wait) {
                Ok(MineCmd::Refresh) | Err(RecvTimeoutError::Timeout) => {}
                Ok(MineCmd::Settings) => self.settings_changed(),
                Ok(MineCmd::Quit) | Err(RecvTimeoutError::Disconnected) => return,
            }
        }
    }
}

/// Start the Mine thread; returns its command channel.
pub fn spawn(poller: MinePoller, emit: impl Fn(MineUpdate) + Send + 'static) -> Sender<MineCmd> {
    let (tx, rx) = mpsc::channel();
    let _ = std::thread::Builder::new().name("mine-poller".into()).spawn(move || poller.run(rx, emit));
    tx
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{FakeJira, ok_json, status};
    use std::sync::Mutex;

    const NOW: i64 = 1_800_000_000_000;

    fn cfg(v: Value) -> Config {
        v.as_object().unwrap().clone()
    }

    fn me() -> Me {
        Me { account_id: "me".into(), name: "Me".into() }
    }

    fn ticket(key: &str, breach_in_min: Option<i64>) -> MineTicket {
        MineTicket {
            key: key.into(),
            summary: format!("about {key}"),
            status: Some(Status { name: "Open".into(), category: ticket::Category::ToDo }),
            priority: Some("High".into()),
            updated: Some("2026-11-30T10:00:00.000+0000".into()),
            reporter_id: Some("cust".into()),
            clocks: breach_in_min
                .map(|m| Clock {
                    field: "cf_1".into(),
                    state: SlaState::Running { breach_at_ms: NOW + m * 60_000 },
                    cycle: "cf_1@1".into(),
                })
                .into_iter()
                .collect(),
        }
    }

    fn comment(id: &str, author: &str, minutes_ago: i64, public: Option<bool>, mentions: &[&str]) -> Comment {
        Comment {
            id: id.into(),
            author: Some(format!("{author} name")),
            author_id: Some(author.into()),
            author_type: Some(if author == "cust" { "customer" } else { "atlassian" }.into()),
            created: chrono::DateTime::from_timestamp_millis(NOW - minutes_ago * 60_000),
            public,
            body: Vec::new(),
            mentions: mentions.iter().map(|m| (*m).to_owned()).collect(),
            preview: "It is still broken".into(),
        }
    }

    fn all_on() -> Prefs {
        Prefs { assigned: true, replies: true, mentions: true, at_risk: true, minutes: 30 }
    }

    #[test]
    fn jql_is_scoped_quoted_and_team_filtered() {
        let c = cfg(json!({"projectKey": "SD"}));
        assert_eq!(
            mine_jql(&c).unwrap(),
            "project = SD AND assignee = currentUser() AND statusCategory != Done ORDER BY priority DESC, updated DESC"
        );
        let c = cfg(json!({"projectKey": "SD", "completedTodayFilter": "team = A OR team = B"}));
        assert!(mine_jql(&c).unwrap().contains("statusCategory != Done AND (team = A OR team = B) ORDER BY"));
        assert!(watched_jql(&c).unwrap().contains("(assignee != currentUser() OR assignee is EMPTY)"));
        assert_eq!(mine_jql(&cfg(json!({}))), None, "no project: no Mine");
        assert_eq!(mine_jql(&cfg(json!({"projectKey": "SD OR 1=1"}))), None, "an unsafe key is never interpolated");
    }

    #[test]
    fn tickets_parse_and_sort_by_urgency() {
        let body = json!({"issues": [
            {"key": "SD-1", "fields": {"summary": "no sla", "priority": {"name": "Highest"}}},
            {"key": "SD-2", "fields": {"summary": "later", "cf_1": {"ongoingCycle": {"breachTime": {"epochMillis": NOW + 3_600_000}, "startTime": {"epochMillis": 5}}}}},
            {"key": "SD-3", "fields": {"summary": "soon", "cf_1": {"ongoingCycle": {"remainingTime": {"millis": 600_000}}}}},
            {"key": "SD-4", "fields": {"summary": "breached", "cf_1": {"ongoingCycle": {"breached": true, "remainingTime": {"millis": -60_000}}}}},
            {"key": "SD-5", "fields": {"summary": "paused", "cf_1": {"ongoingCycle": {"paused": true, "remainingTime": {"millis": 1}}}}},
            {"key": "SD-6", "fields": {"cf_1": {"completedCycles": [{"breached": false}]}}},
            {"fields": {}}
        ]});
        let tickets = parse_tickets(&body, &["cf_1".into()], NOW).unwrap();
        assert_eq!(tickets.len(), 6);
        assert_eq!(tickets[1].clocks[0].cycle, "cf_1@5");
        let list = MineList::new(tickets);
        assert!(list.has_sla);
        let order: Vec<&str> = list.tickets.iter().map(|t| t.key.as_str()).collect();
        assert_eq!(
            order,
            ["SD-4", "SD-3", "SD-2", "SD-1", "SD-5", "SD-6"],
            "nearest breach first, the rest in Jira's order"
        );
        assert_eq!(list.tickets[1].remaining(NOW, 30), Some(("10m".into(), SlaTone::Warn)));
        assert_eq!(list.tickets[0].remaining(NOW, 30), Some(("1m over".into(), SlaTone::Alert)));
        assert_eq!(list.tickets[3].remaining(NOW, 30), None);

        // A desk without SLAs: Jira's priority-then-updated order, no column.
        let plain = parse_tickets(&json!({"issues": [{"key": "SD-9"}, {"key": "SD-8"}]}), &[], NOW).unwrap();
        let list = MineList::new(plain);
        assert!(!list.has_sla);
        assert_eq!(list.tickets.iter().map(|t| t.key.as_str()).collect::<Vec<_>>(), ["SD-9", "SD-8"]);
        assert!(parse_tickets(&json!({"issues": 3}), &[], NOW).is_none());
    }

    #[test]
    fn assignment_alerts_skip_the_first_poll_and_dedupe() {
        let mut seen = Seen::default();
        assert!(
            assigned_notices(&[ticket("SD-1", None)], &mut seen, true, true).is_empty(),
            "first poll: remember only"
        );
        let n = assigned_notices(&[ticket("SD-1", None), ticket("SD-2", None)], &mut seen, false, true);
        assert_eq!(n.len(), 1);
        assert_eq!(n[0].text(), "Assigned to you\nSD-2 about SD-2\nHigh · Open");
        assert_eq!(n[0].target, Target::Ticket("SD-2".into()));
        assert!(assigned_notices(&[ticket("SD-2", None)], &mut seen, false, true).is_empty(), "once only");
        let many = assigned_notices(
            &[ticket("SD-3", None), ticket("SD-4", None), ticket("SD-5", None)],
            &mut seen,
            false,
            true,
        );
        assert_eq!(many[0].title, "3 tickets assigned to you");
        assert_eq!(many[0].target, Target::Mine);
        assert!(assigned_notices(&[ticket("SD-6", None)], &mut seen, false, false).is_empty(), "switched off");
        assert!(seen.contains("assigned", "SD-6"), "but remembered, so switching on later doesn't flood");
    }

    #[test]
    fn at_risk_alerts_once_per_cycle() {
        let mut seen = Seen::default();
        let p = all_on();
        let tickets = [ticket("SD-1", Some(20)), ticket("SD-2", Some(90)), ticket("SD-3", None)];
        assert!(at_risk_notices(&tickets, &p, NOW, &mut seen, true).is_empty(), "first poll");
        let tickets = [ticket("SD-1", Some(19)), ticket("SD-2", Some(25))];
        let n = at_risk_notices(&tickets, &p, NOW, &mut seen, false);
        assert_eq!(n.len(), 1);
        assert_eq!(n[0].text(), "Your ticket is near SLA breach\nSD-2 about SD-2\n25m of SLA left");
        assert_eq!(n[0].dedupe, "risk:SD-2", "shares the team card's id");
        assert!(at_risk_notices(&tickets, &p, NOW, &mut seen, false).is_empty());
        let mut next = ticket("SD-2", Some(10));
        next.clocks[0].cycle = "cf_1@99".into();
        assert_eq!(at_risk_notices(&[next], &p, NOW, &mut seen, false).len(), 1, "a new cycle alerts again");
        let off = Prefs { minutes: 0, ..p };
        assert!(at_risk_notices(&[ticket("SD-7", Some(1))], &off, NOW, &mut seen, false).is_empty());
    }

    #[test]
    fn replies_and_mentions() {
        let p = all_on();
        let t = Checked { key: "SD-1", summary: "VPN", mine: true, reporter_id: Some("cust") };
        let since = NOW - 5 * 60_000;
        let mut seen = Seen::default();
        // Newest first: the customer's reply after my comment.
        let comments = [
            comment("3", "cust", 1, Some(true), &[]),
            comment("2", "me", 2, Some(true), &[]),
            comment("1", "cust", 3, Some(true), &[]),
        ];
        let n = comment_notices(&t, &comments, &me(), since, &p, &mut seen);
        assert_eq!(n.len(), 1, "only the reply after mine");
        assert_eq!(n[0].text(), "Customer replied\nSD-1 VPN\ncust name: It is still broken");
        assert!(comment_notices(&t, &comments, &me(), since, &p, &mut seen).is_empty(), "seen comments stay quiet");

        // Internal notes, old comments and my own never count as replies.
        let mut seen = Seen::default();
        let quiet = [
            comment("10", "agent", 1, Some(false), &[]),
            comment("11", "cust", 30, Some(true), &[]),
            comment("12", "me", 1, None, &[]),
        ];
        assert!(comment_notices(&t, &quiet, &me(), since, &p, &mut seen).is_empty());

        // A colleague's public comment (no JSM flag) is a comment, not a customer reply.
        let mut seen = Seen::default();
        let n = comment_notices(&t, &[comment("20", "agent", 1, None, &[])], &me(), since, &p, &mut seen);
        assert_eq!(n[0].title, "New comment on your ticket");

        // A mention wins, on any ticket (even an internal note).
        let mut seen = Seen::default();
        let watched = Checked { key: "SD-9", summary: "Other", mine: false, reporter_id: None };
        let n =
            comment_notices(&watched, &[comment("30", "agent", 1, Some(false), &["me"])], &me(), since, &p, &mut seen);
        assert_eq!((n.len(), n[0].kind, n[0].title.as_str()), (1, Kind::Mention, "agent name mentioned you"));
        let n = comment_notices(&watched, &[comment("31", "cust", 1, Some(true), &[])], &me(), since, &p, &mut seen);
        assert!(n.is_empty(), "replies only count on my own tickets");

        // Switched off: nothing, but remembered.
        let mut seen = Seen::default();
        let off = Prefs { replies: false, mentions: false, ..p };
        assert!(
            comment_notices(&t, &[comment("40", "cust", 1, Some(true), &["me"])], &me(), since, &off, &mut seen)
                .is_empty()
        );
        assert!(seen.contains("comment", "40"));
    }

    #[test]
    fn the_seen_set_survives_restarts_and_stays_bounded() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(SEEN_FILE);
        let mut seen = Seen::load(&path);
        assert!(seen.insert("assigned", "SD-1"));
        assert!(!seen.insert("assigned", "SD-1"));
        for i in 0..SEEN_CAP + 50 {
            seen.insert("comment", &i.to_string());
        }
        seen.save(&path);
        let back = Seen::load(&path);
        assert!(back.contains("assigned", "SD-1"));
        assert!(
            !back.contains("comment", "0") && back.contains("comment", &(SEEN_CAP + 49).to_string()),
            "oldest dropped"
        );
        std::fs::write(&path, b"not json").unwrap();
        assert_eq!(Seen::load(&path), Seen::default(), "a damaged file starts afresh");
    }

    #[test]
    fn prefs_follow_settings_and_sla() {
        let p = Prefs::from_config(&cfg(json!({})));
        assert_eq!(p, all_on());
        let p = Prefs::from_config(&cfg(json!({"slaEnabled": false, "alertAssigned": false})));
        assert!(!p.at_risk && !p.assigned && p.replies && p.any());
        let p = Prefs::from_config(&cfg(
            json!({"alertAssigned": false, "alertReplies": false, "alertMentions": false, "alertMineAtRisk": false}),
        ));
        assert!(!p.any());
    }

    /// A desk: myself, the user's tickets, watched tickets and comments.
    fn desk(assigned: Arc<Mutex<Vec<Value>>>, comments: Arc<Mutex<Value>>) -> FakeJira {
        FakeJira::new(move |req| {
            let path = req.url.trim_start_matches("https://e.atlassian.net").to_owned();
            if path == "/rest/api/3/myself" {
                return ok_json(json!({"accountId": "me", "displayName": "Me"}));
            }
            if path == "/rest/api/3/field" {
                return ok_json(json!([{"id": "cf_1", "name": "Time to resolution"}]));
            }
            if path.ends_with("/search/jql") {
                let jql = req.body.as_ref().unwrap()["jql"].as_str().unwrap().to_owned();
                if jql.contains("watcher") {
                    return ok_json(json!({"issues": []}));
                }
                return ok_json(json!({"issues": assigned.lock().unwrap().clone()}));
            }
            if path.ends_with("/comment") {
                return ok_json(comments.lock().unwrap().clone());
            }
            status(404)
        })
    }

    fn issue(key: &str, updated: &str) -> Value {
        json!({"key": key, "fields": {"summary": format!("about {key}"), "updated": updated, "reporter": {"accountId": "cust"}}})
    }

    #[test]
    fn the_poller_alerts_from_the_second_poll_and_only_reads() {
        let dir = tempfile::tempdir().unwrap();
        let shared = Arc::new(Shared::new(
            dir.path(),
            cfg(json!({"domain": "e.atlassian.net", "projectKey": "SD", "slaEnabled": false})),
        ));
        let assigned = Arc::new(Mutex::new(vec![issue("SD-1", "a")]));
        let comments = Arc::new(Mutex::new(json!({"comments": []})));
        let fake = desk(assigned.clone(), comments.clone());
        let mut poller = MinePoller::new(shared.clone(), &fake.make(), Arc::default());
        let first = poller.poll(NOW).unwrap();
        assert_eq!(first.me, Some(me()));
        assert_eq!(first.list.as_ref().unwrap().tickets.len(), 1);
        assert!(first.notices.is_empty(), "never on the first poll");
        assert!(!fake.requests().iter().any(|r| r.url.ends_with("/comment")), "no comment reads on the first poll");

        // SD-2 is assigned; SD-1 changed and the customer replied.
        assigned.lock().unwrap().push(issue("SD-2", "b"));
        assigned.lock().unwrap()[0] = issue("SD-1", "a2");
        *comments.lock().unwrap() = json!({"comments": [{"id": "77", "author": {"accountId": "cust", "displayName": "Ana"},
            "created": chrono::DateTime::from_timestamp_millis(NOW + 30_000).unwrap().to_rfc3339(), "jsdPublic": true,
            "body": {"type": "doc", "content": [{"type": "paragraph", "content": [{"type": "text", "text": "Any news?"}]}]}}]});
        let second = poller.poll(NOW + 60_000).unwrap();
        let titles: Vec<&str> = second.notices.iter().map(|n| n.title.as_str()).collect();
        assert!(titles.contains(&"Assigned to you") && titles.contains(&"Customer replied"), "{titles:?}");
        let requests = fake.requests();
        let comment_reads: Vec<&str> =
            requests.iter().filter(|r| r.url.ends_with("/comment")).map(|r| r.url.as_str()).collect();
        assert_eq!(comment_reads.len(), 2, "only the two changed tickets: {comment_reads:?}");
        assert!(fake.requests().iter().all(|r| r.method == Method::Get || r.url.ends_with("/search/jql")));

        // A restart: the remembered set keeps everything quiet.
        let mut again = MinePoller::new(shared.clone(), &fake.make(), Arc::default());
        assert!(again.poll(NOW + 120_000).unwrap().notices.is_empty());
        assert!(again.poll(NOW + 180_000).unwrap().notices.is_empty(), "nothing new: nothing said");
        assert!(dir.path().join(SEEN_FILE).is_file());

        // Nothing wanted: no requests at all.
        shared.update(|c| {
            for k in ["alertAssigned", "alertReplies", "alertMentions", "alertMineAtRisk"] {
                c.insert(k.into(), json!(false));
            }
        });
        let before = fake.requests().len();
        assert!(again.poll(NOW + 240_000).is_none());
        assert_eq!(fake.requests().len(), before);
        again.view.store(true, Ordering::SeqCst);
        assert!(again.poll(NOW + 300_000).unwrap().list.is_some(), "the Mine view still gets its list");
    }

    #[test]
    fn hostile_numbers_never_overflow() {
        let body = json!({"issues": [
            {"key": "SD-1", "fields": {"cf_1": {"ongoingCycle": {"remainingTime": {"millis": i64::MAX}}}}},
            {"key": "SD-2", "fields": {"cf_1": {"ongoingCycle": {"breachTime": {"epochMillis": i64::MIN}}}}},
            {"key": "SD-3", "fields": {"cf_1": {"ongoingCycle": {"remainingTime": {"millis": i64::MIN}}}}}
        ]});
        let tickets = parse_tickets(&body, &["cf_1".into()], NOW).unwrap();
        assert_eq!(tickets[0].breach_at(), Some(i64::MAX));
        assert!(tickets[0].remaining(NOW, i64::MAX).is_some());
        assert!(tickets[1].remaining(i64::MAX, 30).unwrap().0.ends_with("over"));
        assert!(tickets[2].remaining(NOW, 30).unwrap().0.ends_with("over"));
        let mut seen = Seen::default();
        let p = Prefs { minutes: i64::MAX, ..all_on() };
        let n = at_risk_notices(&tickets, &p, i64::MIN, &mut seen, false);
        assert_eq!(n.len(), 1, "saturating arithmetic, no overflow: {n:?}");
    }

    #[test]
    fn comment_reads_only_use_real_issue_keys() {
        let dir = tempfile::tempdir().unwrap();
        let shared = Arc::new(Shared::new(
            dir.path(),
            cfg(json!({"domain": "e.atlassian.net", "projectKey": "SD", "slaEnabled": false})),
        ));
        let assigned = Arc::new(Mutex::new(vec![issue("SD-1", "a"), issue("../../myself", "a")]));
        let fake = desk(assigned.clone(), Arc::new(Mutex::new(json!({"comments": []}))));
        let mut poller = MinePoller::new(shared, &fake.make(), Arc::default());
        poller.poll(NOW).unwrap();
        *assigned.lock().unwrap() = vec![issue("SD-1", "b"), issue("../../myself", "b")];
        poller.poll(NOW + 60_000).unwrap();
        let reads: Vec<String> =
            fake.requests().iter().filter(|r| r.url.contains("/issue/")).map(|r| r.url.clone()).collect();
        assert_eq!(reads, ["https://e.atlassian.net/rest/api/3/issue/SD-1/comment"]);
    }

    #[test]
    fn mine_hides_itself_when_it_cannot_work() {
        let dir = tempfile::tempdir().unwrap();
        // No project key.
        let shared = Arc::new(Shared::new(dir.path(), cfg(json!({"domain": "e.atlassian.net"}))));
        let fake = FakeJira::new(|_| ok_json(json!({})));
        let mut p = MinePoller::new(shared, &fake.make(), Arc::default());
        assert_eq!(p.poll(NOW).unwrap().list, None);
        assert!(fake.requests().is_empty());
        // Jira won't say who the user is.
        let shared = Arc::new(Shared::new(dir.path(), cfg(json!({"domain": "e.atlassian.net", "projectKey": "SD"}))));
        let fake = FakeJira::new(|_| status(403));
        let mut p = MinePoller::new(shared.clone(), &fake.make(), Arc::default());
        assert_eq!(p.poll(NOW).unwrap().list, None);
        // Offline: nothing to report (the last list stays).
        let fake = FakeJira::new(|_| Err(jo_jira::TransportError("down".into())));
        let mut p = MinePoller::new(shared, &fake.make(), Arc::default());
        assert!(p.poll(NOW).is_none());
    }
}
