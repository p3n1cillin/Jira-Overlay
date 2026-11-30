//! The ticket quick view's data: one issue's fields, its latest comments,
//! its SLA clocks and request type, fetched read-only (GETs only) on a
//! dedicated client and cached for a minute. Every part but the issue
//! itself is optional: a desk without JSM, SLAs or comments simply shows
//! less.

use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

use chrono::{DateTime, Utc};
use jo_core::jql::path_segment;
use jo_jira::{Jira, Method, Retry};
use serde_json::Value;

use crate::adf::{self, Block};
use crate::preview::parse_created;

/// How long a fetched ticket is reused.
pub const CACHE_FOR: Duration = Duration::from_secs(60);
/// Comments shown (newest first).
pub const COMMENTS: usize = 10;

/// The issue fields the quick view reads.
pub const FIELDS: &str =
    "summary,status,priority,issuetype,reporter,assignee,created,updated,description,issuelinks,attachment";

/// A status's category, which colours it (names differ on every desk).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Category {
    ToDo,
    InProgress,
    Done,
    Unknown,
}

impl Category {
    /// From `statusCategory.key` ("new", "indeterminate", "done").
    pub fn from_status(status: Option<&Value>) -> Self {
        match status.and_then(|s| s.get("statusCategory")).and_then(|c| c.get("key")).and_then(Value::as_str) {
            Some("new") => Self::ToDo,
            Some("indeterminate") => Self::InProgress,
            Some("done") => Self::Done,
            _ => Self::Unknown,
        }
    }
}

/// A status as shown: its name and category.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Status {
    pub name: String,
    pub category: Category,
}

impl Status {
    pub fn from_json(status: Option<&Value>) -> Option<Self> {
        let name = text(status?.get("name"))?;
        Some(Self { name, category: Category::from_status(status) })
    }
}

/// A non-empty string value, as one line safe to draw (see
/// [`crate::util::display_text`]).
pub fn text(v: Option<&Value>) -> Option<String> {
    v.and_then(Value::as_str).map(crate::util::display_text).filter(|s| !s.is_empty())
}

/// A user's display name.
pub fn person(v: Option<&Value>) -> Option<String> {
    text(v?.get("displayName"))
}

/// A Jira timestamp.
pub fn time(v: Option<&Value>) -> Option<DateTime<Utc>> {
    v.and_then(Value::as_str).and_then(parse_created)
}

/// One linked issue: `"blocks SD-12 · Printer down · Open"`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Link {
    pub relation: String,
    pub key: String,
    pub summary: Option<String>,
    pub status: Option<Status>,
}

/// An attachment (listed, never downloaded).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Attachment {
    pub name: String,
    pub size: Option<u64>,
}

/// One comment.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Comment {
    pub id: String,
    pub author: Option<String>,
    pub author_id: Option<String>,
    /// `"customer"` for a JSM customer, `"atlassian"` for an agent.
    pub author_type: Option<String>,
    pub created: Option<DateTime<Utc>>,
    /// JSM's public flag (`None`: not a service-desk project).
    pub public: Option<bool>,
    pub body: Vec<Block>,
    /// Account ids mentioned in it.
    pub mentions: Vec<String>,
    /// Its first line (card previews).
    pub preview: String,
}

impl Comment {
    pub fn from_json(v: &Value) -> Option<Self> {
        let id = crate::util::id_text(v.get("id"));
        if id.is_empty() {
            return None;
        }
        let author = v.get("author");
        let body = v.get("body").unwrap_or(&Value::Null);
        Some(Self {
            id,
            author: person(author),
            author_id: text(author.and_then(|a| a.get("accountId"))),
            author_type: text(author.and_then(|a| a.get("accountType"))),
            created: time(v.get("created")),
            public: v.get("jsdPublic").and_then(Value::as_bool),
            body: adf::render(body),
            mentions: adf::mentions(body),
            preview: adf::first_line(body, 90),
        })
    }
}

/// `comments` of a `/comment` page, newest first, at most [`COMMENTS`].
pub fn parse_comments(body: &Value) -> Option<Vec<Comment>> {
    let list = body.get("comments")?.as_array()?;
    let mut comments: Vec<Comment> = list.iter().filter_map(Comment::from_json).collect();
    // Newest first whatever order Jira used.
    comments.sort_by_key(|c| std::cmp::Reverse(c.created));
    comments.truncate(COMMENTS);
    Some(comments)
}

/// One SLA as it stands.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SlaState {
    /// Running: breaches at this time (Unix ms); may already be past.
    Running { breach_at_ms: i64 },
    /// Running but already breached (Jira says so).
    Overdue { breach_at_ms: Option<i64> },
    /// The clock is stopped (paused, or outside its calendar's hours).
    Paused { left_ms: Option<i64> },
    /// Finished within its goal.
    Met,
    /// Finished late.
    Missed,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Sla {
    pub name: String,
    pub state: SlaState,
}

/// The `/request/{key}/sla` page. Cycles without a goal (no SLA applies)
/// are left out.
pub fn parse_slas(body: &Value, now_ms: i64) -> Option<Vec<Sla>> {
    let values = body.get("values")?.as_array()?;
    let flag = |c: &Value, k: &str| c.get(k).and_then(Value::as_bool);
    let millis = |c: &Value, k: &str| c.get(k)?.get("millis")?.as_i64();
    let slas = values
        .iter()
        .filter_map(|v| {
            let name = text(v.get("name"))?;
            let state = match v.get("ongoingCycle").filter(|c| c.is_object()) {
                Some(c) => {
                    let breach_at = c.get("breachTime").and_then(|b| b.get("epochMillis")).and_then(Value::as_i64);
                    let left = millis(c, "remainingTime");
                    let at = breach_at.or(left.map(|l| now_ms.saturating_add(l)));
                    if flag(c, "breached") == Some(true) {
                        SlaState::Overdue { breach_at_ms: at }
                    } else if flag(c, "paused") == Some(true) || flag(c, "withinCalendarHours") == Some(false) {
                        SlaState::Paused { left_ms: left }
                    } else {
                        SlaState::Running { breach_at_ms: at? }
                    }
                }
                None => {
                    let last = v.get("completedCycles")?.as_array()?.last()?;
                    if flag(last, "breached") == Some(true) { SlaState::Missed } else { SlaState::Met }
                }
            };
            Some(Sla { name, state })
        })
        .collect();
    Some(slas)
}

/// How an SLA's state reads.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SlaTone {
    Plain,
    Dim,
    Ok,
    Warn,
    Alert,
}

/// An SLA's line now, ticking: `("1h 05m left", Plain)`, `("Breached 12m
/// ago", Alert)`, `("Paused · 40m left", Dim)`, `("Met", Ok)`. Under
/// `warn_minutes` left it turns to a warning.
pub fn sla_text(state: &SlaState, now_ms: i64, warn_minutes: i64) -> (String, SlaTone) {
    let left = |ms: i64| crate::clock::left_text(Duration::from_millis(u64::try_from(ms).unwrap_or(0)));
    match state {
        SlaState::Running { breach_at_ms } if *breach_at_ms > now_ms => {
            let ms = breach_at_ms.saturating_sub(now_ms);
            let tone = if warn_minutes > 0 && ms < warn_minutes.saturating_mul(60_000) {
                SlaTone::Warn
            } else {
                SlaTone::Plain
            };
            (format!("{} left", left(ms)), tone)
        }
        SlaState::Running { breach_at_ms } | SlaState::Overdue { breach_at_ms: Some(breach_at_ms) } => {
            let over = now_ms.saturating_sub(*breach_at_ms);
            if over < 60_000 {
                ("Breached".into(), SlaTone::Alert)
            } else {
                (format!("Breached {} ago", left(over)), SlaTone::Alert)
            }
        }
        SlaState::Overdue { breach_at_ms: None } => ("Breached".into(), SlaTone::Alert),
        SlaState::Paused { left_ms: Some(ms) } if *ms > 0 => (format!("Paused · {} left", left(*ms)), SlaTone::Dim),
        SlaState::Paused { .. } => ("Paused".into(), SlaTone::Dim),
        SlaState::Met => ("Met".into(), SlaTone::Ok),
        SlaState::Missed => ("Missed".into(), SlaTone::Alert),
    }
}

/// Everything the quick view shows.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Detail {
    pub key: String,
    pub summary: String,
    pub status: Option<Status>,
    pub priority: Option<String>,
    pub issue_type: Option<String>,
    pub request_type: Option<String>,
    pub reporter: Option<String>,
    pub assignee: Option<String>,
    pub created: Option<DateTime<Utc>>,
    pub updated: Option<DateTime<Utc>>,
    pub description: Vec<Block>,
    pub links: Vec<Link>,
    pub attachments: Vec<Attachment>,
    /// `None`: they could not be read (the section is left out).
    pub comments: Option<Vec<Comment>>,
    /// `None`: not a service-desk request, or no SLA applies.
    pub slas: Option<Vec<Sla>>,
}

impl Detail {
    /// The issue resource (`GET /rest/api/3/issue/{key}`); `None` when it
    /// isn't one.
    pub fn from_issue(v: &Value) -> Option<Self> {
        let key = text(v.get("key"))?;
        let f = v.get("fields").filter(|f| f.is_object()).unwrap_or(&Value::Null);
        let links = f
            .get("issuelinks")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|l| {
                let (other, relation) = match (l.get("outwardIssue"), l.get("inwardIssue")) {
                    (Some(o), _) => (o, l.get("type").and_then(|t| t.get("outward"))),
                    (None, Some(i)) => (i, l.get("type").and_then(|t| t.get("inward"))),
                    _ => return None,
                };
                let of = other.get("fields");
                Some(Link {
                    relation: text(relation).unwrap_or_else(|| "relates to".into()),
                    key: text(other.get("key"))?,
                    summary: text(of.and_then(|f| f.get("summary"))),
                    status: Status::from_json(of.and_then(|f| f.get("status"))),
                })
            })
            .collect();
        let attachments = f
            .get("attachment")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|a| {
                Some(Attachment { name: text(a.get("filename"))?, size: a.get("size").and_then(Value::as_u64) })
            })
            .collect();
        Some(Self {
            key,
            summary: text(f.get("summary")).unwrap_or_else(|| "(no summary)".into()),
            status: Status::from_json(f.get("status")),
            priority: text(f.get("priority").and_then(|p| p.get("name"))),
            issue_type: text(f.get("issuetype").and_then(|t| t.get("name"))),
            request_type: None,
            reporter: person(f.get("reporter")),
            assignee: person(f.get("assignee")),
            created: time(f.get("created")),
            updated: time(f.get("updated")),
            description: adf::render(f.get("description").unwrap_or(&Value::Null)),
            links,
            attachments,
            comments: None,
            slas: None,
        })
    }
}

/// `"12 KB"`, `"3.4 MB"`.
pub fn size_text(bytes: u64) -> String {
    match bytes {
        0..1024 => format!("{bytes} B"),
        1024..1_048_576 => format!("{} KB", bytes.div_ceil(1024)),
        _ => format!("{:.1} MB", bytes as f64 / 1_048_576.0),
    }
}

/// Why a ticket could not be shown.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Problem {
    NotFound,
    NoAccess,
    Offline,
    Failed(u16),
    Unreadable,
    /// Not an issue key (`ABC-123`); nothing was sent to Jira.
    BadKey,
}

impl Problem {
    pub fn message(&self) -> String {
        match self {
            Self::NotFound => "This ticket doesn't exist, or you can't see it".into(),
            Self::NoAccess => "Jira refused access — check your credentials".into(),
            Self::Offline => "Couldn't reach Jira — try again in a moment".into(),
            Self::Failed(code) => format!("Jira answered HTTP {code}"),
            Self::Unreadable => "Jira's answer couldn't be read".into(),
            Self::BadKey => "That isn't a ticket key".into(),
        }
    }
}

fn get(jira: &Jira, path: &str, query: &[(&str, String)]) -> Result<Value, Problem> {
    let r = jira
        .send(Method::Get, path, query, None, Duration::from_secs(10), Retry::Once)
        .map_err(|_| Problem::Offline)?;
    match r.status {
        200..=299 => r.json().ok_or(Problem::Unreadable),
        401 | 403 => Err(Problem::NoAccess),
        404 => Err(Problem::NotFound),
        code => Err(Problem::Failed(code)),
    }
}

/// Fetch one ticket: the issue (required), then its comments, SLAs and
/// request type (each optional). GETs only.
/// A key that isn't `ABC-123` is refused before any request.
pub fn fetch(jira: &Jira, key: &str, now_ms: i64) -> Result<Detail, Problem> {
    let key = crate::util::issue_key(key).ok_or(Problem::BadKey)?;
    let k = path_segment(&key);
    let issue = get(jira, &format!("/rest/api/3/issue/{k}"), &[("fields", FIELDS.to_owned())])?;
    let mut detail = Detail::from_issue(&issue).ok_or(Problem::Unreadable)?;
    let query = [("orderBy", "-created".to_owned()), ("maxResults", COMMENTS.to_string())];
    detail.comments =
        get(jira, &format!("/rest/api/3/issue/{k}/comment"), &query).ok().as_ref().and_then(parse_comments);
    // Service-desk extras: a 404 just means "not a JSM request".
    detail.slas = get(jira, &format!("/rest/servicedeskapi/request/{k}/sla"), &[])
        .ok()
        .as_ref()
        .and_then(|b| parse_slas(b, now_ms))
        .filter(|s| !s.is_empty());
    detail.request_type = get(jira, &format!("/rest/servicedeskapi/request/{k}"), &[("expand", "requestType".into())])
        .ok()
        .and_then(|r| text(r.get("requestType").and_then(|t| t.get("name"))));
    Ok(detail)
}

/// Fetched tickets by key, reused for [`CACHE_FOR`].
#[derive(Default)]
pub struct Cache {
    entries: HashMap<String, (Instant, Result<Detail, Problem>)>,
    in_flight: HashSet<String>,
}

impl Cache {
    /// True (and marks it in flight) when `key` needs a fetch now.
    pub fn begin(&mut self, key: &str, now: Instant) -> bool {
        let fresh =
            self.entries.get(key).is_some_and(|(at, r)| r.is_ok() && now.saturating_duration_since(*at) < CACHE_FOR);
        if fresh || self.in_flight.contains(key) {
            return false;
        }
        self.in_flight.insert(key.to_owned());
        true
    }

    pub fn finish(&mut self, key: &str, result: Result<Detail, Problem>, now: Instant) {
        self.in_flight.remove(key);
        self.entries.insert(key.to_owned(), (now, result));
        // A handful at most: old entries go.
        if self.entries.len() > 32 {
            let oldest = self.entries.iter().min_by_key(|(_, (at, _))| *at).map(|(k, _)| k.clone());
            if let Some(k) = oldest {
                self.entries.remove(&k);
            }
        }
    }

    /// `None` while the first fetch runs.
    pub fn get(&self, key: &str) -> Option<&Result<Detail, Problem>> {
        self.entries.get(key).map(|(_, r)| r)
    }

    pub fn loading(&self, key: &str) -> bool {
        self.in_flight.contains(key)
    }

    /// Forget one ticket (the quick view's refresh).
    pub fn forget(&mut self, key: &str) {
        self.entries.remove(key);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{FakeJira, ok_json, status};
    use serde_json::json;

    fn issue() -> Value {
        json!({"key": "SD-7", "fields": {
            "summary": "VPN drops every hour",
            "status": {"name": "Waiting for support", "statusCategory": {"key": "indeterminate"}},
            "priority": {"name": "High"},
            "issuetype": {"name": "Service Request"},
            "reporter": {"displayName": "Ana Lima", "accountId": "c1"},
            "assignee": null,
            "created": "2026-11-29T09:00:00.000+0000",
            "updated": "2026-11-30T08:30:00.000+0000",
            "description": {"type": "doc", "content": [{"type": "paragraph", "content": [{"type": "text", "text": "It drops."}]}]},
            "issuelinks": [
                {"type": {"inward": "is blocked by", "outward": "blocks"}, "outwardIssue": {"key": "SD-9", "fields": {"summary": "Firewall", "status": {"name": "Done", "statusCategory": {"key": "done"}}}}},
                {"type": {"inward": "is cloned by"}, "inwardIssue": {"key": "SD-3"}},
                {"type": {}, "outwardIssue": {}},
                "junk"
            ],
            "attachment": [{"filename": "log.txt", "size": 2048}, {"filename": "x.png"}, {"size": 4}]
        }})
    }

    #[test]
    fn issues_parse_with_missing_and_odd_fields() {
        let d = Detail::from_issue(&issue()).unwrap();
        assert_eq!(d.key, "SD-7");
        assert_eq!(d.status, Some(Status { name: "Waiting for support".into(), category: Category::InProgress }));
        assert_eq!(
            (d.priority.as_deref(), d.reporter.as_deref(), d.assignee.as_deref()),
            (Some("High"), Some("Ana Lima"), None)
        );
        assert_eq!(adf::to_text(&d.description), "It drops.");
        assert_eq!(d.links.len(), 2, "links without an issue key are skipped");
        assert_eq!((d.links[0].relation.as_str(), d.links[0].key.as_str()), ("blocks", "SD-9"));
        assert_eq!(d.links[0].status.as_ref().unwrap().category, Category::Done);
        assert_eq!((d.links[1].relation.as_str(), d.links[1].summary.as_deref()), ("is cloned by", None));
        assert_eq!(
            d.attachments,
            [Attachment { name: "log.txt".into(), size: Some(2048) }, Attachment { name: "x.png".into(), size: None }]
        );
        // The barest issue still shows.
        let bare = Detail::from_issue(&json!({"key": "SD-1"})).unwrap();
        assert_eq!((bare.summary.as_str(), bare.status.clone(), bare.description.len()), ("(no summary)", None, 0));
        let odd = Detail::from_issue(
            &json!({"key": "SD-2", "fields": {"summary": 5, "status": "Open", "priority": [], "attachment": {}}}),
        )
        .unwrap();
        assert_eq!((odd.summary.as_str(), odd.status, odd.priority), ("(no summary)", None, None));
        assert!(Detail::from_issue(&json!({"fields": {}})).is_none(), "no key, no ticket");
        assert_eq!([size_text(900), size_text(2048), size_text(3_565_158)], ["900 B", "2 KB", "3.4 MB"]);
    }

    #[test]
    fn comments_sort_newest_first_with_public_flags() {
        let body = json!({"comments": [
            {"id": "1", "author": {"displayName": "Ana Lima", "accountId": "c1", "accountType": "customer"}, "created": "2026-11-30T08:00:00.000+0000", "jsdPublic": true,
             "body": {"type": "doc", "content": [{"type": "paragraph", "content": [{"type": "text", "text": "Still broken"}]}]}},
            {"id": "2", "author": {"displayName": "Sam Carter", "accountId": "a1"}, "created": "2026-11-30T09:00:00.000+0000", "jsdPublic": false,
             "body": {"type": "doc", "content": [{"type": "paragraph", "content": [{"type": "mention", "attrs": {"id": "me", "text": "@Me"}}]}]}},
            {"id": "3", "created": "bad", "body": null},
            {"author": {}}
        ]});
        let c = parse_comments(&body).unwrap();
        assert_eq!(c.iter().map(|c| c.id.as_str()).collect::<Vec<_>>(), ["2", "1", "3"]);
        assert_eq!((c[0].public, c[1].public, c[2].public), (Some(false), Some(true), None));
        assert_eq!(c[0].mentions, ["me"]);
        assert_eq!((c[1].author_type.as_deref(), c[1].preview.as_str()), (Some("customer"), "Still broken"));
        assert_eq!((c[2].author.clone(), c[2].created), (None, None));
        assert!(parse_comments(&json!({"comments": "x"})).is_none());
    }

    #[test]
    fn slas_parse_and_count_down_live() {
        let now = 1_000_000_000_000_i64;
        let body = json!({"values": [
            {"name": "Time to first response", "ongoingCycle": {"breached": false, "paused": false, "withinCalendarHours": true,
                "breachTime": {"epochMillis": now + 65 * 60_000}, "remainingTime": {"millis": 65 * 60_000}}},
            {"name": "Time to resolution", "ongoingCycle": {"breached": true, "remainingTime": {"millis": -720_000}}},
            {"name": "Paused one", "ongoingCycle": {"paused": true, "remainingTime": {"millis": 2_400_000}}},
            {"name": "Done one", "completedCycles": [{"breached": true}, {"breached": false}]},
            {"name": "Missed one", "completedCycles": [{"breached": true}]},
            {"name": "No goal", "completedCycles": []},
            {"ongoingCycle": {}}
        ]});
        let slas = parse_slas(&body, now).unwrap();
        assert_eq!(slas.len(), 5);
        let texts: Vec<(String, SlaTone)> = slas.iter().map(|s| sla_text(&s.state, now, 30)).collect();
        assert_eq!(texts[0], ("1h 05m left".into(), SlaTone::Plain));
        assert_eq!(texts[1], ("Breached 12m ago".into(), SlaTone::Alert));
        assert_eq!(texts[2], ("Paused · 40m left".into(), SlaTone::Dim));
        assert_eq!((texts[3].0.as_str(), texts[4].0.as_str()), ("Met", "Missed"));
        // The running clock ticks on: under the threshold, then past it.
        let running = &slas[0].state;
        assert_eq!(sla_text(running, now + 40 * 60_000, 30), ("25m left".into(), SlaTone::Warn));
        assert_eq!(sla_text(running, now + 65 * 60_000 + 10, 30), ("Breached".into(), SlaTone::Alert));
        assert_eq!(sla_text(running, now + 70 * 60_000, 0).0, "Breached 5m ago");
        assert_eq!(parse_slas(&json!({"values": []}), now), Some(vec![]));
        assert!(parse_slas(&json!({"errorMessage": "not a request"}), now).is_none());
    }

    #[test]
    fn fetching_is_read_only_and_degrades() {
        let fake = FakeJira::new(|req| {
            let path = req.url.trim_start_matches("https://e.atlassian.net");
            match path {
                "/rest/api/3/issue/SD-7" => ok_json(issue()),
                "/rest/api/3/issue/SD-7/comment" => ok_json(json!({"comments": []})),
                p if p.starts_with("/rest/servicedeskapi/") => status(404), // not a JSM project
                "/rest/api/3/issue/SD-404" => status(404),
                "/rest/api/3/issue/SD-403" => status(403),
                _ => Err(jo_jira::TransportError("offline".into())),
            }
        });
        let jira = Jira::new("e.atlassian.net", "a", "t", fake.make()());
        let d = fetch(&jira, "SD-7", 0).unwrap();
        assert_eq!((d.slas.clone(), d.request_type.clone(), d.comments.clone()), (None, None, Some(vec![])));
        assert!(fake.requests().iter().all(|r| r.method == jo_jira::Method::Get), "GETs only");
        let issue_req = &fake.requests()[0];
        assert!(issue_req.query.iter().any(|(k, v)| k == "fields" && v.contains("description")));
        let comment_req = &fake.requests()[1];
        assert!(comment_req.query.contains(&("orderBy".into(), "-created".into())));
        assert_eq!(fetch(&jira, "SD-404", 0), Err(Problem::NotFound));
        assert_eq!(fetch(&jira, "SD-403", 0), Err(Problem::NoAccess));
        assert_eq!(fetch(&jira, "SD-1", 0), Err(Problem::Offline));
        let before = fake.requests().len();
        for bad in ["../x", "SD-1/comment", "SD-1?x=1", "", "SD-1 OR 1=1"] {
            assert_eq!(fetch(&jira, bad, 0), Err(Problem::BadKey), "{bad:?}");
        }
        assert_eq!(fake.requests().len(), before, "a bad key is never sent");
        assert!(fetch(&jira, "sd-7", 0).is_ok(), "a typed key is upper-cased");
        assert!(Problem::NotFound.message().contains("can't see it"));

        // With JSM: request type and SLAs.
        let fake = FakeJira::new(|req| {
            let path = req.url.trim_start_matches("https://e.atlassian.net");
            match path {
                "/rest/api/3/issue/SD-7" => ok_json(issue()),
                "/rest/servicedeskapi/request/SD-7/sla" => {
                    ok_json(json!({"values": [{"name": "TTR", "completedCycles": [{"breached": false}]}]}))
                }
                "/rest/servicedeskapi/request/SD-7" => ok_json(json!({"requestType": {"name": "Get IT help"}})),
                _ => status(500),
            }
        });
        let jira = Jira::new("e.atlassian.net", "a", "t", fake.make()());
        let d = fetch(&jira, "SD-7", 0).unwrap();
        assert_eq!(d.request_type.as_deref(), Some("Get IT help"));
        assert_eq!(d.slas.unwrap()[0].state, SlaState::Met);
        assert_eq!(d.comments, None, "comments that failed to load are left out");
    }

    #[test]
    fn hostile_numbers_never_overflow() {
        let body = json!({"values": [
            {"name": "A", "ongoingCycle": {"remainingTime": {"millis": i64::MAX}}},
            {"name": "B", "ongoingCycle": {"breached": true, "breachTime": {"epochMillis": i64::MIN}}},
            {"name": "C", "ongoingCycle": {"remainingTime": {"millis": i64::MIN}}}
        ]});
        let slas = parse_slas(&body, 1_000).unwrap();
        assert_eq!(slas[0].state, SlaState::Running { breach_at_ms: i64::MAX });
        assert!(sla_text(&slas[0].state, 1_000, i64::MAX).0.ends_with("left"));
        assert!(sla_text(&slas[1].state, i64::MAX, 30).0.starts_with("Breached"));
        assert!(sla_text(&slas[2].state, i64::MAX, i64::MIN).0.starts_with("Breached"));
        assert!(sla_text(&SlaState::Running { breach_at_ms: i64::MAX }, i64::MIN, i64::MAX).0.ends_with("left"));
        let d = Detail::from_issue(
            &json!({"key": "SD-1", "fields": {"attachment": [{"filename": "a", "size": u64::MAX}]}}),
        )
        .unwrap();
        assert!(size_text(d.attachments[0].size.unwrap()).ends_with("MB"));
    }

    #[test]
    fn display_fields_are_single_safe_lines() {
        let d = Detail::from_issue(&json!({"key": "SD-1", "fields": {
            "summary": "Pay\u{202E}exe.pdf\ninvoice", "reporter": {"displayName": "Ana\u{200B}\tLima"},
            "status": {"name": "\u{2066}Open\u{2069}"}, "description": "line one\u{202E}\nline two"}}))
        .unwrap();
        assert_eq!(d.summary, "Payexe.pdf invoice");
        assert_eq!(d.reporter.as_deref(), Some("Ana Lima"));
        assert_eq!(d.status.unwrap().name, "Open");
        assert_eq!(adf::to_text(&d.description), "line one\nline two");
        assert_eq!(text(Some(&json!("\u{200B} \u{202E}"))), None, "nothing visible is nothing");
    }

    #[test]
    fn the_cache_reuses_for_a_minute_but_retries_failures() {
        let mut cache = Cache::default();
        let t0 = Instant::now();
        assert!(cache.begin("SD-1", t0));
        assert!(!cache.begin("SD-1", t0) && cache.loading("SD-1"));
        assert!(cache.get("SD-1").is_none());
        cache.finish("SD-1", Detail::from_issue(&json!({"key": "SD-1"})).ok_or(Problem::Unreadable), t0);
        assert!(!cache.begin("SD-1", t0 + Duration::from_secs(59)));
        assert!(cache.begin("SD-1", t0 + CACHE_FOR));
        cache.finish("SD-2", Err(Problem::Offline), t0);
        assert!(cache.begin("SD-2", t0), "a failure is retried on the next open");
        for i in 0..40 {
            cache.finish(&format!("SD-{}", 100 + i), Err(Problem::NotFound), t0 + Duration::from_millis(i));
        }
        assert!(cache.entries.len() <= 33, "bounded");
    }
}
