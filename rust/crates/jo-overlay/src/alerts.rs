//! New-ticket detection, notification-card text and the alert popup's
//! grouping.

use std::collections::HashSet;

use serde_json::{Map, Value};

use crate::model::Issue;
use crate::notify::{Kind, Line, Notice, Target, Tone};
use crate::util;

/// The seen-set with its two-poll grace (Python `_seen_newly_ids` and
/// `_missing_once`): a key is forgotten only after being absent from two
/// consecutive polls, so one empty reading can't re-notify everything.
#[derive(Clone, Debug, Default)]
pub struct SeenSet {
    pub seen: HashSet<String>,
    pub missing_once: HashSet<String>,
}

impl SeenSet {
    /// Feed the current tickets; returns the keys never notified before.
    pub fn update(&mut self, issues: &[Issue]) -> Vec<String> {
        let mut order = Vec::new();
        let mut current = HashSet::new();
        for issue in issues {
            // Blank keys are dropped: they would notify with no reference.
            if !issue.key.is_empty() && current.insert(issue.key.clone()) {
                order.push(issue.key.clone());
            }
        }
        let truly_new: Vec<String> = order.into_iter().filter(|k| !self.seen.contains(k)).collect();
        let vanished: HashSet<String> = self.seen.difference(&current).cloned().collect();
        let mut next = current;
        next.extend(vanished.difference(&self.missing_once).cloned());
        self.seen = next;
        self.missing_once = vanished;
        truly_new
    }
}

/// A learner suggestion for a ticket: `(label, review)` when it has a label.
pub fn suggestion(suggestions: &Map<String, Value>, key: &str) -> Option<(String, bool)> {
    let entry = suggestions.get(key)?.as_object()?;
    let label = entry.get("label").filter(|v| util::truthy(Some(v)))?;
    Some((util::py_str(label), util::truthy(entry.get("review"))))
}

/// The short inline hint for a learner label: `"→ With DEV · 92%"` (the
/// "because" reasons dropped), or `"⚠ review — likely …"` for a review.
pub fn suggestion_hint(label: &str, review: bool) -> String {
    let core = label.split(" — because:").next().unwrap_or(label).trim();
    let core = if core.chars().count() > 48 { format!("{}…", util::take_chars(core, 48)) } else { core.to_owned() };
    if review { format!("⚠\u{FE0E} {core}") } else { format!("→ {core}") }
}

/// The card for new alert-queue tickets. `truly_new` keeps the order the
/// tickets were seen in. One ticket: its queue in the title, the key and
/// summary, then the learner's hint; clicking opens it in quick view.
/// Several: how many (and the queue when they share one), the first one or
/// two; clicking opens the alert queue's list.
pub fn new_tickets_notice(truly_new: &[String], issues: &[Issue], suggestions: &Map<String, Value>) -> Notice {
    let find = |key: &str| issues.iter().find(|i| i.key == key);
    let queues: HashSet<&str> =
        truly_new.iter().filter_map(|k| find(k)).map(|i| i.queue.as_str()).filter(|q| !q.is_empty()).collect();
    let queue = (queues.len() == 1).then(|| queues.iter().next().copied()).flatten();
    if let [key] = truly_new {
        let title = queue.map_or_else(|| "New ticket".to_owned(), |q| format!("New ticket in {q}"));
        let mut lines = vec![Line::ticket(key, find(key).and_then(|i| i.summary.as_deref()))];
        if let Some((label, review)) = suggestion(suggestions, key) {
            lines.push(Line::text(suggestion_hint(&label, review), if review { Tone::Warn } else { Tone::Ok }));
        }
        return Notice::new(Kind::NewTicket, title, lines, Target::Ticket(key.clone()), format!("new:{key}"));
    }
    let n = truly_new.len();
    let title = match queue {
        Some(q) => format!("{n} new tickets in {q}"),
        None => format!("{n} new tickets"),
    };
    let lines = ticket_lines(truly_new, |k| find(k).and_then(|i| i.summary.clone()));
    Notice::new(Kind::NewTicket, title, lines, Target::AlertQueue, format!("new:{}", truly_new.join(",")))
}

/// Up to two body lines for `keys`: each ticket, or the first and "and n
/// more".
pub fn ticket_lines(keys: &[String], summary: impl Fn(&str) -> Option<String>) -> Vec<Line> {
    match keys {
        [] => Vec::new(),
        [one] => vec![Line::ticket(one, summary(one).as_deref())],
        [a, b] => vec![Line::ticket(a, summary(a).as_deref()), Line::ticket(b, summary(b).as_deref())],
        [first, rest @ ..] => {
            vec![
                Line::ticket(first, summary(first).as_deref()),
                Line::text(format!("and {} more", rest.len()), Tone::Dim),
            ]
        }
    }
}

/// The one card after a snooze: how many arrived, and which.
pub fn catch_up_notice(keys: &[String], issues: &[Issue]) -> Notice {
    let n = keys.len();
    let title = format!("{n} {} arrived while snoozed", if n == 1 { "ticket" } else { "tickets" });
    let lines = ticket_lines(keys, |k| issues.iter().find(|i| i.key == k).and_then(|i| i.summary.clone()));
    let target = match keys {
        [one] => Target::Ticket(one.clone()),
        _ => Target::AlertQueue,
    };
    Notice::new(Kind::CatchUp, title, lines, target, format!("catchup:{}", keys.join(",")))
}

/// The card for tickets whose SLA newly has under `minutes` left. Several
/// open `open_many` (the at-risk list in Jira) when given.
pub fn at_risk_notice(newly: &[(String, Option<String>)], minutes: i64, open_many: Option<String>) -> Notice {
    let left = format!("Under {minutes} min of SLA left");
    let keys: Vec<String> = newly.iter().map(|(k, _)| k.clone()).collect();
    if let [(key, summary)] = newly {
        let lines = vec![Line::ticket(key, summary.as_deref()), Line::text(left, Tone::Warn)];
        return Notice::new(Kind::AtRisk, "SLA at risk", lines, Target::Ticket(key.clone()), format!("risk:{key}"));
    }
    let (first, summary) = &newly[0];
    let lines = vec![
        Line::ticket(first, summary.as_deref()),
        Line::text(format!("and {} more · under {minutes} min left", newly.len() - 1), Tone::Warn),
    ];
    let target = open_many.map_or(Target::Overlay, Target::Url);
    Notice::new(
        Kind::AtRisk,
        format!("{} tickets near SLA breach", newly.len()),
        lines,
        target,
        format!("risk:{}", keys.join(",")),
    )
}

/// Group issues by source queue, one entry per ticket (Python
/// `_group_by_queue`). Returns `(groups, multiple_queues)`.
pub fn group_by_queue(issues: &[Issue]) -> (Vec<(String, Vec<Issue>)>, bool) {
    let mut seen_keys = HashSet::new();
    let mut groups: Vec<(String, Vec<Issue>)> = Vec::new();
    for issue in issues {
        if !issue.key.is_empty() && !seen_keys.insert(issue.key.clone()) {
            continue; // a ticket matching two alert queues is listed once
        }
        match groups.last_mut() {
            Some((name, group)) if *name == issue.queue => group.push(issue.clone()),
            _ => groups.push((issue.queue.clone(), vec![issue.clone()])),
        }
    }
    let multi = groups.iter().filter(|(name, _)| !name.is_empty()).count() > 1;
    (groups, multi)
}

/// Popup row text: summary cut at 55 characters.
pub fn short_summary(issue: &Issue) -> String {
    let summary = issue.summary.as_deref().unwrap_or("(no summary)");
    if summary.chars().count() > 55 { format!("{}…", util::take_chars(summary, 55)) } else { summary.to_owned() }
}

/// What the alert popup lists: queue headers, at most 15 ticket rows and an
/// overflow line. `detail` is `"2h · Sam Carter"` when Jira sent either.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PopupLine {
    Header(String),
    Ticket {
        key: String,
        summary: String,
        detail: Option<String>,
        suggestion: Option<(String, bool)>,
    },
    More(usize),
    /// A dim one-line note ("Loading…").
    Note(String),
}

/// `"2h · Sam Carter"` from a ticket's age and assignee, if any.
pub fn detail_text(age: Option<&str>, assignee: Option<&str>) -> Option<String> {
    let parts: Vec<&str> = [age, assignee].into_iter().flatten().collect();
    (!parts.is_empty()).then(|| parts.join(" · "))
}

pub fn popup_lines(issues: &[Issue], suggestions: &Map<String, Value>) -> Vec<PopupLine> {
    popup_lines_at(issues, suggestions, chrono::Utc::now())
}

pub fn popup_lines_at(
    issues: &[Issue],
    suggestions: &Map<String, Value>,
    now: chrono::DateTime<chrono::Utc>,
) -> Vec<PopupLine> {
    let (groups, multi) = group_by_queue(issues);
    let mut lines = Vec::new();
    let mut shown = 0;
    for (name, group) in &groups {
        if multi && !name.is_empty() {
            lines.push(PopupLine::Header(name.clone()));
        }
        for issue in group {
            if shown >= 15 {
                break;
            }
            let age = issue.created.as_deref().and_then(|c| crate::preview::age_text(c, now));
            lines.push(PopupLine::Ticket {
                key: issue.key.clone(),
                summary: short_summary(issue),
                detail: detail_text(age.as_deref(), issue.assignee.as_deref()),
                suggestion: suggestion(suggestions, &issue.key).map(|(l, r)| (suggestion_hint(&l, r), r)),
            });
            shown += 1;
        }
    }
    let total: usize = groups.iter().map(|(_, g)| g.len()).sum();
    if shown < total {
        lines.push(PopupLine::More(total - shown));
    }
    lines
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn issue(key: &str, queue: &str) -> Issue {
        Issue::new(key, None, queue)
    }

    fn map(v: Value) -> Map<String, Value> {
        v.as_object().unwrap().clone()
    }

    #[test]
    fn one_empty_reading_does_not_renotify() {
        let tickets: Vec<Issue> = (1..=5).map(|i| issue(&format!("SD-{i}"), "Newly Opened")).collect();
        let mut seen = SeenSet::default();
        assert_eq!(seen.update(&tickets).len(), 5, "all five tickets are new on the first poll");
        assert!(seen.update(&[]).is_empty());
        assert!(seen.update(&tickets).is_empty(), "a single stale-zero poll does not re-notify the queue");
        seen.update(&[]);
        seen.update(&[]);
        assert_eq!(seen.update(&tickets).len(), 5, "a ticket absent for two polls notifies again");
        let blank = [issue("", "Q")];
        assert!(seen.update(&blank).is_empty(), "keyless tickets never notify");
    }

    #[test]
    fn grouping_folds_and_dedupes() {
        let (groups, multi) =
            group_by_queue(&[issue("A-1", "Escalations"), issue("A-2", "Escalations"), issue("B-1", "Billing")]);
        let shape: Vec<(String, Vec<String>)> =
            groups.iter().map(|(n, g)| (n.clone(), g.iter().map(|i| i.key.clone()).collect())).collect();
        assert_eq!(
            shape,
            [("Escalations".into(), vec!["A-1".to_owned(), "A-2".into()]), ("Billing".into(), vec!["B-1".into()])]
        );
        assert!(multi);
        let (dupe, dupe_multi) =
            group_by_queue(&[issue("A-1", "Escalations"), issue("A-1", "Billing"), issue("B-1", "Billing")]);
        assert_eq!(dupe.iter().map(|(_, g)| g.len()).sum::<usize>(), 2, "a ticket in two queues is listed once");
        assert!(dupe_multi);
        let (one, one_multi) = group_by_queue(&[issue("A-1", "Only"), issue("A-2", "Only")]);
        assert!(!one_multi && one.len() == 1, "a single-queue popup skips the sub-headers");
        let (keyless, _) = group_by_queue(&[issue("", "Q"), issue("", "Q")]);
        assert_eq!(keyless[0].1.len(), 2, "keyless issues pass through");
    }

    #[test]
    fn popup_caps_at_fifteen_rows() {
        let mut issues: Vec<Issue> = (0..12).map(|i| issue(&format!("A-{i}"), "Alpha")).collect();
        issues.extend((0..8).map(|i| issue(&format!("B-{i}"), "Beta")));
        let lines = popup_lines(&issues, &Map::new());
        let tickets = lines.iter().filter(|l| matches!(l, PopupLine::Ticket { .. })).count();
        assert_eq!(tickets, 15);
        assert_eq!(lines[0], PopupLine::Header("Alpha".into()));
        assert!(lines.contains(&PopupLine::Header("Beta".into())));
        assert_eq!(lines.last(), Some(&PopupLine::More(5)));
        let sugg = map(json!({"A-0": {"label": "With DEV", "review": true}, "A-1": {"label": ""}}));
        let lines = popup_lines(&issues[..2], &sugg);
        assert_eq!(
            lines[0],
            PopupLine::Ticket {
                key: "A-0".into(),
                summary: "(no summary)".into(),
                detail: None,
                suggestion: Some(("⚠\u{FE0E} With DEV".into(), true))
            }
        );
        assert!(matches!(&lines[1], PopupLine::Ticket { suggestion: None, .. }));

        let mut dated = issue("A-9", "Alpha");
        dated.created = Some("2026-11-27T10:00:00.000+0000".into());
        dated.assignee = Some("Sam Carter".into());
        let now = crate::preview::parse_created("2026-11-27T12:30:00Z").unwrap();
        let lines = popup_lines_at(&[dated], &Map::new(), now);
        assert!(matches!(&lines[0], PopupLine::Ticket { detail: Some(d), .. } if d == "2h · Sam Carter"));
    }

    #[test]
    fn suggestion_hints_are_short() {
        assert_eq!(suggestion_hint("With DEV · 92% — because: vpn, laptop", false), "→ With DEV · 92%");
        assert_eq!(
            suggestion_hint("review — likely With DEV (61%), or IT (30%)", true),
            "⚠\u{FE0E} review — likely With DEV (61%), or IT (30%)"
        );
        let long = suggestion_hint(&"x".repeat(80), false);
        assert_eq!(long.chars().count(), 2 + 48 + 1);
        assert_eq!(detail_text(None, None), None);
        assert_eq!(detail_text(Some("5m"), None).as_deref(), Some("5m"));
    }

    #[test]
    fn catch_up_and_at_risk_cards() {
        let issues = [Issue::new("SD-1", Some("Printer on fire"), "Open")];
        let keys: Vec<String> = (1..=5).map(|i| format!("SD-{i}")).collect();
        let n = catch_up_notice(&keys, &issues);
        assert_eq!(n.text(), "5 tickets arrived while snoozed\nSD-1 Printer on fire\nand 4 more");
        assert_eq!(n.target, Target::AlertQueue);
        let one = catch_up_notice(&keys[..1], &issues);
        assert_eq!(one.title, "1 ticket arrived while snoozed");
        assert_eq!(one.target, Target::Ticket("SD-1".into()));

        let n = at_risk_notice(&[("SD-7".into(), Some("VPN down".into()))], 30, Some("https://x/list".into()));
        assert_eq!(n.text(), "SLA at risk\nSD-7 VPN down\nUnder 30 min of SLA left");
        assert_eq!((n.target, n.dedupe.as_str()), (Target::Ticket("SD-7".into()), "risk:SD-7"));
        let many: Vec<(String, Option<String>)> = (1..=4).map(|i| (format!("SD-{i}"), None)).collect();
        let n = at_risk_notice(&many, 15, Some("https://x/list".into()));
        assert_eq!(n.text(), "4 tickets near SLA breach\nSD-1 (no summary)\nand 3 more · under 15 min left");
        assert_eq!(n.target, Target::Url("https://x/list".into()), "several open the at-risk list");
    }

    #[test]
    fn summaries_are_cut_at_55() {
        let mut i = issue("A-1", "Q");
        i.summary = Some("x".repeat(60));
        assert_eq!(short_summary(&i), format!("{}…", "x".repeat(55)));
        i.summary = Some("short".into());
        assert_eq!(short_summary(&i), "short");
    }

    #[test]
    fn new_ticket_cards() {
        let mut issues = vec![Issue::new("SD-9", Some("Printer on fire"), "Escalations")];
        let n = new_tickets_notice(&["SD-9".into()], &issues, &Map::new());
        assert_eq!(n.text(), "New ticket in Escalations\nSD-9 Printer on fire");
        assert_eq!((n.kind, n.target.clone()), (Kind::NewTicket, Target::Ticket("SD-9".into())));

        let hint = map(json!({"SD-9": {"label": "Power cycle — because: printer", "review": true}}));
        let n = new_tickets_notice(&["SD-9".into()], &issues, &hint);
        assert_eq!(n.lines[1], Line::text("⚠\u{FE0E} Power cycle", Tone::Warn), "the learner's hint, short");
        let hint = map(json!({"SD-9": {"label": "With DEV · 92%"}}));
        assert_eq!(new_tickets_notice(&["SD-9".into()], &issues, &hint).lines[1].tone, Tone::Ok);

        let n = new_tickets_notice(&["SD-1".into()], &[], &Map::new());
        assert_eq!(n.text(), "New ticket\nSD-1 (no summary)", "nothing known but the key");

        issues.push(Issue::new("SD-10", None, "Escalations"));
        let n = new_tickets_notice(&["SD-9".into(), "SD-10".into()], &issues, &Map::new());
        assert_eq!(n.text(), "2 new tickets in Escalations\nSD-9 Printer on fire\nSD-10 (no summary)");
        assert_eq!(n.target, Target::AlertQueue);
        issues.push(Issue::new("SD-11", None, "Billing"));
        let keys: Vec<String> = ["SD-9", "SD-10", "SD-11"].map(String::from).to_vec();
        let n = new_tickets_notice(&keys, &issues, &Map::new());
        assert_eq!(n.text(), "3 new tickets\nSD-9 Printer on fire\nand 2 more", "two queues: none named");
        assert_eq!(n.dedupe, "new:SD-9,SD-10,SD-11");
    }
}
