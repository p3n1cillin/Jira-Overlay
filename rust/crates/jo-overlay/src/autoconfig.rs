//! Set the overlay up for the desk it watches: look at the desk, then choose
//! the settings that suit it.
//!
//! What it looks at, all read-only: each queue's JQL, name and size (one
//! call, the one every poll makes), the SLAs Jira reports on one recent
//! request, and the days of the week recent tickets were resolved on. What
//! it chooses:
//!
//! * **Alert queues and the tray badge**: the queue(s) new, unassigned
//!   tickets land in.
//! * **Hidden queues**: queues of resolved or closed tickets.
//! * **SLA**: the desk's own SLA names (resolution ones first), or off when
//!   the desk has none.
//! * **Weekends off**: when the desk resolves almost nothing at weekends.
//!
//! Nothing here is about one company: it reads the desk's own JQL and
//! names. On first run it fills only settings nobody has chosen yet (see
//! [`apply_first_run`]); from Settings it fills the form for review.

use jo_jira::{Jira, Method, Retry};
use regex::Regex;
use serde_json::{Map, Value, json};
use std::sync::LazyLock;
use std::time::Duration;

use crate::settings::SettingsForm;
use crate::util;

/// The setting recording that first-run setup has been done.
pub const DONE_KEY: &str = "deskAutoConfigured";

/// A new install has neither answered the picker nor saved its alert settings.
pub fn wants_first_run(cfg: &Map<String, Value>) -> bool {
    !util::truthy(cfg.get(DONE_KEY))
        && !util::truthy(cfg.get("alertQueuesAsked"))
        && !cfg.contains_key("alertQueues")
        && util::alert_queues(cfg).is_empty()
}
/// Resolved tickets sampled for the weekend check.
const WEEKEND_SAMPLE: usize = 200;
/// Fewer resolved tickets than this say nothing about weekends.
const WEEKEND_MIN: usize = 30;

/// One queue as Jira describes it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct QueueFacts {
    pub name: String,
    pub jql: String,
    pub count: u64,
}

/// What the inspection found. `None` means "could not tell".
#[derive(Clone, Debug, Default, PartialEq)]
pub struct DeskFacts {
    pub queues: Vec<QueueFacts>,
    /// The SLA names on a recent request; empty when it had none.
    pub sla_names: Option<Vec<String>>,
    /// Share of recent resolutions on a Saturday or Sunday.
    pub weekend_share: Option<f64>,
}

/// The SLA setting to use.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Sla {
    Off,
    /// Comma-separated field names, as the Settings field takes them.
    Fields(String),
}

/// Settings that suit the desk. `None` and empty mean "no opinion".
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Proposal {
    pub alert_queues: Vec<String>,
    pub tray_badge: Option<String>,
    pub hidden: Vec<String>,
    pub sla: Option<Sla>,
    pub weekends_off: Option<bool>,
}

fn squash(text: &str) -> String {
    text.to_lowercase().split_whitespace().collect::<Vec<_>>().join(" ")
}

fn has_any(text: &str, needles: &[&str]) -> bool {
    needles.iter().any(|n| text.contains(n))
}

/// What a queue's JQL and name say it holds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Holds {
    /// New tickets nobody has picked up.
    Intake,
    /// Resolved or closed tickets.
    Closed,
    /// Anything else (someone's own work, a team's open work, ...).
    Other,
}

/// How strongly a queue looks like the desk's intake (higher is surer).
fn intake_score(q: &QueueFacts) -> i32 {
    let (jql, name) = (squash(&q.jql), squash(&q.name));
    let mut score = 0;
    if has_any(&jql, &["assignee is empty", "assignee = empty", "assignee is null", "assignee = null"]) {
        score += 3;
    }
    if has_any(
        &jql,
        &["statuscategory = new", "statuscategory = \"to do\"", "statuscategory in (new", "statuscategory = 2"],
    ) {
        score += 2;
    }
    if has_any(&jql, &["resolution = unresolved", "resolution is empty", "resolution = empty"]) {
        score += 1;
    }
    if has_any(&name, &["unassigned", "new", "triage", "intake", "incoming", "inbox", "to do", "untriaged"]) {
        score += 1;
    }
    if has_any(&jql, &["currentuser()"]) {
        score -= 6; // someone's own queue
    }
    score
}

/// Only hide a queue when its filters require a closed or resolved issue.
/// Keep quoted strings together so their contents cannot be mistaken for JQL.
fn closed_only(jql: &str) -> bool {
    static TOKENS: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r#""(?:\\.|[^"\\])*"|'(?:\\.|[^'\\])*'|[a-z0-9_-]+|[!<>]=|[^\s]"#).expect("valid JQL token pattern")
    });
    fn unquote(token: &str) -> &str {
        token.trim_matches(['"', '\''])
    }
    let lower = jql.to_ascii_lowercase();
    let mut tokens: Vec<_> = TOKENS.find_iter(&lower).map(|token| token.as_str()).collect();
    if let Some(order) = tokens.windows(2).position(|pair| pair == ["order", "by"]) {
        tokens.truncate(order);
    }
    if tokens
        .iter()
        .enumerate()
        .any(|(i, &token)| matches!(token, "or" | "\"" | "'") || (token == "not" && (i == 0 || tokens[i - 1] != "is")))
    {
        return false;
    }
    let mut closed = false;
    for clause in tokens.split(|&token| token == "and") {
        let start = clause.iter().take_while(|&&token| token == "(").count();
        let Some((&field, predicate)) = clause[start..].split_first() else { continue };
        let end = predicate.iter().rposition(|&token| token != ")").map_or(0, |i| i + 1);
        match (unquote(field), &predicate[..end]) {
            ("resolution", ["is", "empty" | "null"]) => return false,
            ("resolution", ["=", value]) if matches!(unquote(value), "unresolved" | "empty" | "null") => return false,
            ("statuscategory", ["=", value]) => {
                if !matches!(unquote(value), "done" | "3") {
                    return false;
                }
                closed = true;
            }
            ("resolution", ["is", "not", "empty" | "null"]) | ("resolved" | "resolutiondate", [">" | ">=", _, ..]) => {
                closed = true;
            }
            ("resolution", ["!=", value]) if unquote(value) == "unresolved" => closed = true,
            _ => {}
        }
    }
    closed
}

fn holds(q: &QueueFacts) -> Holds {
    if closed_only(&q.jql) {
        return Holds::Closed;
    }
    if intake_score(q) >= 4 { Holds::Intake } else { Holds::Other }
}

/// Choose settings from what the inspection found.
pub fn propose(facts: &DeskFacts) -> Proposal {
    let mut intake: Vec<&QueueFacts> = facts.queues.iter().filter(|q| holds(q) == Holds::Intake).collect();
    intake.sort_by_key(|q| std::cmp::Reverse(intake_score(q)));
    // Usually one queue is the way in; two at most, both as sure as the best.
    let best = intake.first().map(|q| intake_score(q));
    let alert_queues: Vec<String> =
        intake.iter().filter(|q| Some(intake_score(q)) == best).take(2).map(|q| q.name.clone()).collect();
    let hidden = facts.queues.iter().filter(|q| holds(q) == Holds::Closed).map(|q| q.name.clone()).collect();
    let sla = facts.sla_names.as_ref().map(|names| {
        let names: Vec<&String> = names.iter().filter(|n| !n.trim().is_empty()).collect();
        if names.is_empty() {
            return Sla::Off;
        }
        let resolution: Vec<&String> = names.iter().copied().filter(|n| squash(n).contains("resolution")).collect();
        let chosen = if resolution.is_empty() { names } else { resolution };
        Sla::Fields(chosen.iter().map(|n| n.trim()).collect::<Vec<_>>().join(", "))
    });
    let weekends_off = facts.weekend_share.and_then(|share| {
        if share < 0.02 {
            Some(true)
        } else if share > 0.05 {
            Some(false)
        } else {
            None
        }
    });
    Proposal { tray_badge: alert_queues.first().cloned(), alert_queues, hidden, sla, weekends_off }
}

/// First run: write what `p` proposes into settings nobody has chosen yet,
/// and mark setup done. Returns a line per setting it filled in.
pub fn apply_first_run(p: &Proposal, cfg: &mut Map<String, Value>) -> Vec<String> {
    let mut done = Vec::new();
    let unset = |cfg: &Map<String, Value>, key: &str| !cfg.contains_key(key);
    let has_alerts = !util::alert_queues(cfg).is_empty() || util::truthy(cfg.get("alertQueuesAsked"));
    if !has_alerts && !p.alert_queues.is_empty() {
        cfg.insert("alertQueue".into(), json!(p.alert_queues[0]));
        cfg.insert("alertQueues".into(), json!(p.alert_queues));
        cfg.insert("alertQueuesAsked".into(), json!(true));
        done.push(format!("Alerts for new tickets in {}", p.alert_queues.join(" and ")));
    }
    if let Some(badge) = &p.tray_badge
        && unset(cfg, "trayBadgeQueue")
    {
        cfg.insert("trayBadgeQueue".into(), json!(badge));
        done.push(format!("Tray badge counts {badge}"));
    }
    if unset(cfg, "hiddenQueues") && !p.hidden.is_empty() {
        cfg.insert("hiddenQueues".into(), json!(p.hidden));
        done.push(format!("Hid {} queue(s) of closed tickets", p.hidden.len()));
    }
    if unset(cfg, "slaEnabled") && unset(cfg, "slaField") {
        match &p.sla {
            Some(Sla::Off) => {
                cfg.insert("slaEnabled".into(), json!(false));
                done.push("SLA tracking off: this desk has no SLAs".into());
            }
            Some(Sla::Fields(fields)) => {
                cfg.insert("slaEnabled".into(), json!(true));
                cfg.insert("slaField".into(), json!(fields));
                done.push(format!("SLA tracked on {fields}"));
            }
            None => {}
        }
    }
    if unset(cfg, "weekendsOff") && p.weekends_off == Some(true) {
        cfg.insert("weekendsOff".into(), json!(true));
        done.push("Weekends off: the desk resolves almost nothing then".into());
    }
    cfg.insert(DONE_KEY.into(), json!(true));
    done
}

/// Settings' "Set up for my desk": fill the form with `p` for review (the
/// user still presses Save). Returns how many controls changed.
pub fn apply_to_form(p: &Proposal, form: &mut SettingsForm) -> usize {
    fn set(slot: &mut bool, value: bool, changed: &mut usize) {
        if *slot != value {
            *slot = value;
            *changed += 1;
        }
    }
    let mut changed = 0;
    for name in p.alert_queues.iter().chain(&p.hidden) {
        if !form.queue_names.contains(name) {
            form.queue_names.push(name.clone());
            form.alerts.push(false);
            form.show.push(true);
        }
    }
    for (i, name) in form.queue_names.iter().enumerate() {
        if !p.alert_queues.is_empty() {
            set(&mut form.alerts[i], p.alert_queues.contains(name), &mut changed);
        }
        if p.hidden.contains(name) {
            set(&mut form.show[i], false, &mut changed);
        }
    }
    match &p.sla {
        Some(Sla::Off) => set(&mut form.sla_enabled, false, &mut changed),
        Some(Sla::Fields(fields)) => {
            set(&mut form.sla_enabled, true, &mut changed);
            if form.sla_field.trim() != fields {
                form.sla_field = fields.clone();
                changed += 1;
            }
        }
        None => {}
    }
    if let Some(off) = p.weekends_off {
        set(&mut form.weekends_off, off, &mut changed);
    }
    if let Some(badge) = &p.tray_badge
        && &form.tray_badge != badge
    {
        form.tray_badge = badge.clone();
        changed += 1;
    }
    changed
}

/// Look at the desk (read-only). `queues` is the queue list body a poll
/// already fetched, so the queue call is not made twice.
pub fn inspect(jira: &Jira, project: &str, queues: &Value) -> DeskFacts {
    let queues: Vec<QueueFacts> = queues
        .get("values")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|q| {
            Some(QueueFacts {
                name: util::py_str(q.get("name")?),
                jql: q.get("jql").and_then(Value::as_str).unwrap_or("").to_owned(),
                count: util::count_value(q.get("issueCount")),
            })
        })
        .collect();
    let safe = jo_core::jql::safe_project_key(project);
    let recent = if safe {
        jira.search(
            &format!("project = {project} AND resolved >= -60d ORDER BY resolved DESC"),
            &["resolutiondate"],
            Some(WEEKEND_SAMPLE),
        )
    } else {
        Vec::new()
    };
    let days: Vec<chrono::Weekday> = recent
        .iter()
        .filter_map(|i| i.get("fields")?.get("resolutiondate")?.as_str())
        .filter_map(|d| chrono::DateTime::parse_from_str(d, "%Y-%m-%dT%H:%M:%S%.3f%z").ok())
        .map(|d| chrono::Datelike::weekday(&d))
        .collect();
    let weekend_share = (days.len() >= WEEKEND_MIN).then(|| {
        let weekend = days.iter().filter(|d| matches!(d, chrono::Weekday::Sat | chrono::Weekday::Sun)).count();
        weekend as f64 / days.len() as f64
    });
    let issue_key = |issue: &Map<String, Value>| issue.get("key")?.as_str().map(str::to_owned);
    let sample = recent.iter().find_map(issue_key).or_else(|| {
        if !safe {
            return None;
        }
        jira.search(&format!("project = {project} ORDER BY created DESC"), &["key"], Some(1))
            .first()
            .and_then(issue_key)
    });
    let sla_names = sample.and_then(|key| {
        let path = format!("/rest/servicedeskapi/request/{}/sla", jo_core::jql::path_segment(&key));
        let r = jira.send(Method::Get, &path, &[], None, Duration::from_secs(10), Retry::Once).ok()?;
        if !r.ok() {
            return None;
        }
        let body = r.json()?;
        Some(
            body.get("values")?
                .as_array()?
                .iter()
                .filter_map(|s| s.get("name")?.as_str().map(str::to_owned))
                .collect::<Vec<_>>(),
        )
    });
    DeskFacts { queues, sla_names, weekend_share }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn q(name: &str, jql: &str) -> QueueFacts {
        QueueFacts { name: name.into(), jql: jql.into(), count: 3 }
    }

    fn typical() -> DeskFacts {
        DeskFacts {
            queues: vec![
                q("Assigned to me", "project = SD AND assignee = currentUser() AND resolution = Unresolved"),
                q(
                    "Unassigned issues",
                    "project = SD AND assignee is EMPTY AND resolution = Unresolved ORDER BY created",
                ),
                q("All open", "project = SD AND resolution = Unresolved"),
                q("Waiting for customer", "project = SD AND status = \"Waiting for customer\""),
                q("Resolved last week", "project = SD AND resolved >= -7d"),
                q("Closed", "project = SD AND statusCategory = Done"),
            ],
            sla_names: Some(vec!["Time to first response".into(), "Time to resolution".into()]),
            weekend_share: Some(0.004),
        }
    }

    #[test]
    fn a_typical_desk_is_set_up_from_its_own_queues() {
        let p = propose(&typical());
        assert_eq!(p.alert_queues, ["Unassigned issues"]);
        assert_eq!(p.tray_badge.as_deref(), Some("Unassigned issues"));
        assert_eq!(p.hidden, ["Resolved last week", "Closed"]);
        assert_eq!(p.sla, Some(Sla::Fields("Time to resolution".into())));
        assert_eq!(p.weekends_off, Some(true));
    }

    #[test]
    fn only_closed_filters_hide_queues() {
        let facts = DeskFacts {
            queues: vec![
                q("Recently closed", "project = SD"),
                q("Open and closed", "statusCategory = Done OR statusCategory = New"),
                q("Open", "NOT (statusCategory = Done)"),
                q("Summary search", r#"summary ~ "statusCategory = Done OR archived""#),
                q("Another category", "statusCategory = 30"),
                q("Reopened", "resolved >= -7d AND statusCategory = New"),
                q("Done", "project = SD AND (statusCategory='Done') ORDER BY created"),
                q("Resolved", r#"resolution IS NOT EMPTY AND summary ~ "IT or AV""#),
            ],
            ..Default::default()
        };
        assert_eq!(propose(&facts).hidden, ["Done", "Resolved"]);
    }

    #[test]
    fn other_desks_get_their_own_answers() {
        // Another language, another layout, no SLAs, open at weekends.
        let facts = DeskFacts {
            queues: vec![
                q("Nouveaux tickets", "project = HD AND statusCategory = New AND assignee is EMPTY"),
                q("Mes tickets", "project = HD AND assignee = currentUser()"),
                q("Escalated", "project = HD AND priority = Highest AND resolution = Unresolved"),
            ],
            sla_names: Some(vec![]),
            weekend_share: Some(0.2),
        };
        let p = propose(&facts);
        assert_eq!(p.alert_queues, ["Nouveaux tickets"]);
        assert!(p.hidden.is_empty());
        assert_eq!(p.sla, Some(Sla::Off));
        assert_eq!(p.weekends_off, Some(false));
        // Only other SLAs: all of them are tracked.
        let facts = DeskFacts { sla_names: Some(vec!["Time to first response".into()]), ..facts };
        assert_eq!(propose(&facts).sla, Some(Sla::Fields("Time to first response".into())));
    }

    #[test]
    fn no_opinion_when_the_desk_does_not_say() {
        let facts = DeskFacts {
            queues: vec![q("Everything", "project = SD"), q("Mine", "assignee = currentUser()")],
            sla_names: None,
            weekend_share: Some(0.03),
        };
        let p = propose(&facts);
        assert_eq!(p, Proposal::default(), "no intake queue, unknown SLAs and an unclear weekend: nothing proposed");
    }

    #[test]
    fn first_run_fills_only_what_nobody_chose() {
        let p = propose(&typical());
        let mut fresh = Map::new();
        let lines = apply_first_run(&p, &mut fresh);
        assert_eq!(fresh["alertQueues"], json!(["Unassigned issues"]));
        assert_eq!(fresh["alertQueuesAsked"], json!(true));
        assert_eq!(fresh["trayBadgeQueue"], json!("Unassigned issues"));
        assert_eq!(fresh["hiddenQueues"], json!(["Resolved last week", "Closed"]));
        assert_eq!(
            (fresh["slaEnabled"].clone(), fresh["slaField"].clone()),
            (json!(true), json!("Time to resolution"))
        );
        assert_eq!(fresh["weekendsOff"], json!(true));
        assert_eq!(fresh[DONE_KEY], json!(true));
        assert_eq!(lines.len(), 5, "{lines:?}");

        // Someone who already set things up keeps every choice.
        let mut chosen = json!({"alertQueues": ["Mine only"], "alertQueuesAsked": true, "trayBadgeQueue": "Mine only",
                                "hiddenQueues": [], "slaEnabled": false, "weekendsOff": false})
        .as_object()
        .cloned()
        .unwrap();
        let before = chosen.clone();
        assert!(apply_first_run(&p, &mut chosen).is_empty());
        chosen.remove(DONE_KEY);
        assert_eq!(chosen, before);
        // Closing the alert picker without choosing is a choice too.
        let mut declined = json!({"alertQueuesAsked": true}).as_object().cloned().unwrap();
        apply_first_run(&p, &mut declined);
        assert!(!declined.contains_key("alertQueues"));
    }

    #[test]
    fn the_settings_button_fills_the_form_for_review() {
        let cfg = json!({"slaEnabled": false, "slaField": ""}).as_object().cloned().unwrap();
        let names: Vec<String> = typical().queues.iter().map(|q| q.name.clone()).collect();
        let mut form = SettingsForm::from_config(&cfg, names, false);
        let changed = apply_to_form(&propose(&typical()), &mut form);
        assert!(changed >= 5, "{changed}");
        assert_eq!(form.alert_queues(), ["Unassigned issues"]);
        assert_eq!(form.hidden_queues(), ["Resolved last week", "Closed"]);
        assert!(form.sla_enabled && form.sla_field == "Time to resolution" && form.weekends_off);
        assert_eq!(form.tray_badge, "Unassigned issues");
        assert_eq!(apply_to_form(&propose(&typical()), &mut form), 0, "applying again changes nothing");
    }
}
