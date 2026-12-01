//! Quick search: what was typed becomes a read-only JQL search. A ticket
//! key jumps straight to that ticket, `jql:` runs the JQL as written, and
//! anything else is a quoted full-text search within the project. Typing is
//! debounced (300 ms) and only the latest search's answer is shown.

use std::sync::LazyLock;
use std::time::{Duration, Instant};

use chrono::{DateTime, Utc};
use jo_core::config::{self, Config};
use jo_core::jql;
use jo_jira::{Jira, Method, Retry};
use regex::Regex;
use serde_json::{Value, json};

use crate::ticket::{self, Status};

/// Results shown at most.
pub const LIMIT: usize = 20;
/// Quiet time after the last keystroke before searching.
pub const DEBOUNCE: Duration = Duration::from_millis(300);

static KEY: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[A-Za-z][A-Za-z0-9_]*-[0-9]+$").expect("valid regex"));

/// What the search box holds.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Query {
    Empty,
    /// A ticket key (upper-cased): an exact jump.
    Key(String),
    /// Words to find.
    Text(String),
    /// JQL typed after `jql:`.
    Jql(String),
}

/// Read the search box. A bare number is a key in the desk's project.
pub fn parse(input: &str, project_key: &str) -> Query {
    let t = input.trim();
    if t.is_empty() {
        return Query::Empty;
    }
    if t.get(..4).is_some_and(|p| p.eq_ignore_ascii_case("jql:")) {
        let rest = t[4..].trim();
        return if rest.is_empty() { Query::Empty } else { Query::Jql(rest.to_owned()) };
    }
    if KEY.is_match(t) {
        return Query::Key(t.to_uppercase());
    }
    if !project_key.is_empty() && t.chars().all(|c| c.is_ascii_digit()) && t.len() <= 9 {
        return Query::Key(format!("{}-{t}", project_key.to_uppercase()));
    }
    Query::Text(t.to_owned())
}

/// Words for `text ~`: Lucene's operator characters become spaces (Jira
/// rejects a search containing them unescaped), the rest is kept.
pub fn text_terms(text: &str) -> String {
    let cleaned: String = text.chars().map(|c| if "+-&|!(){}[]^~*?\\:\"/".contains(c) { ' ' } else { c }).collect();
    cleaned.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// The JQL for a query (`None`: nothing to search).
pub fn query_jql(query: &Query, cfg: &Config) -> Option<String> {
    let pk = config::get_str(cfg, "projectKey", "");
    let scope = if jql::safe_project_key(pk) { format!("project = {pk} AND ") } else { String::new() };
    match query {
        Query::Empty => None,
        Query::Key(key) => Some(format!("key = {}", jql::quote(key))),
        Query::Jql(text) => Some(text.clone()),
        Query::Text(text) => {
            let terms = text_terms(text);
            (!terms.is_empty()).then(|| format!("{scope}text ~ {} ORDER BY updated DESC", jql::quote(&terms)))
        }
    }
}

/// One result row.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Hit {
    pub key: String,
    pub summary: String,
    pub status: Option<Status>,
    pub assignee: Option<String>,
    pub created: Option<DateTime<Utc>>,
}

/// The fields a search asks for.
pub const FIELDS: [&str; 4] = ["summary", "status", "assignee", "created"];

/// A `/search/jql` page as rows.
pub fn parse_hits(body: &Value) -> Option<Vec<Hit>> {
    let issues = body.get("issues")?.as_array()?;
    Some(
        issues
            .iter()
            .filter_map(|i| {
                let f = i.get("fields");
                let field = |name: &str| f.and_then(|f| f.get(name));
                Some(Hit {
                    key: ticket::text(i.get("key"))?,
                    summary: ticket::text(field("summary")).unwrap_or_else(|| "(no summary)".into()),
                    status: Status::from_json(field("status")),
                    assignee: ticket::person(field("assignee")),
                    created: ticket::time(field("created")),
                })
            })
            .take(LIMIT)
            .collect(),
    )
}

/// A search that didn't produce rows.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Failure {
    /// Jira rejected the query (bad JQL, or a key that doesn't exist).
    Rejected(String),
    Offline,
    Failed(u16),
}

impl Failure {
    pub fn message(&self) -> String {
        match self {
            Self::Rejected(why) if !why.is_empty() => why.clone(),
            Self::Rejected(_) => "Jira couldn't run that search".into(),
            Self::Offline => "Couldn't reach Jira".into(),
            Self::Failed(code) => format!("Search failed (HTTP {code})"),
        }
    }
}

/// Run one search (the read-only search endpoint, one page).
pub fn run(jira: &Jira, jql: &str) -> Result<Vec<Hit>, Failure> {
    let body = json!({"jql": jql, "fields": FIELDS, "maxResults": LIMIT});
    let r = jira
        .send(Method::Post, jo_jira::SEARCH_PATHS[0], &[], Some(&body), Duration::from_secs(10), Retry::Once)
        .map_err(|_| Failure::Offline)?;
    match r.status {
        200..=299 => r.json().as_ref().and_then(parse_hits).ok_or(Failure::Failed(r.status)),
        400 => {
            let why = r
                .json()
                .and_then(|v| v.get("errorMessages")?.as_array()?.first()?.as_str().map(str::to_owned))
                .unwrap_or_default();
            Err(Failure::Rejected(crate::util::take_chars(&why, 160)))
        }
        code => Err(Failure::Failed(code)),
    }
}

/// What the result list shows.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Results {
    /// Nothing typed yet.
    Idle,
    Loading,
    Done(Vec<Hit>),
    Failed(Failure),
}

/// The search box's state (UI-free): the text, the debounce, which search
/// is current and the highlighted row.
#[derive(Debug)]
pub struct State {
    pub input: String,
    /// Last edit not yet searched for, and when it was made.
    pending: Option<Instant>,
    /// The latest search started (answers to older ones are dropped).
    pub seq: u64,
    pub results: Results,
    pub selected: usize,
}

impl Default for State {
    fn default() -> Self {
        Self { input: String::new(), pending: None, seq: 0, results: Results::Idle, selected: 0 }
    }
}

impl State {
    /// The text changed.
    pub fn edited(&mut self, now: Instant) {
        self.pending = Some(now);
        self.selected = 0;
    }

    /// When the debounce runs out (to wake the UI then).
    pub fn due_at(&self) -> Option<Instant> {
        self.pending.map(|at| at + DEBOUNCE)
    }

    /// The JQL to search for now, if the debounce has run out: starts a new
    /// search (bumping `seq`). An empty box goes back to idle.
    pub fn take_due(&mut self, now: Instant, cfg: &Config) -> Option<(u64, String)> {
        let at = self.pending?;
        if now < at + DEBOUNCE {
            return None;
        }
        self.pending = None;
        self.seq += 1;
        match query_jql(&parse(&self.input, config::get_str(cfg, "projectKey", "")), cfg) {
            Some(jql) => {
                self.results = Results::Loading;
                Some((self.seq, jql))
            }
            None => {
                self.results = Results::Idle;
                None
            }
        }
    }

    /// A search finished: shown only if it is still the latest.
    pub fn finished(&mut self, seq: u64, result: Result<Vec<Hit>, Failure>) -> bool {
        if seq != self.seq {
            return false;
        }
        self.results = match result {
            Ok(hits) => Results::Done(hits),
            Err(f) => Results::Failed(f),
        };
        self.selected = 0;
        true
    }

    /// Arrow keys move the highlight within the results.
    pub fn move_selection(&mut self, down: bool) {
        let n = match &self.results {
            Results::Done(hits) => hits.len(),
            _ => 0,
        };
        if n == 0 {
            return;
        }
        self.selected = if down { (self.selected + 1).min(n - 1) } else { self.selected.saturating_sub(1) };
    }

    /// Enter: the highlighted row's key, else a typed key (even before its
    /// search returns).
    pub fn chosen(&self, cfg: &Config) -> Option<String> {
        if let Results::Done(hits) = &self.results
            && let Some(hit) = hits.get(self.selected)
            && self.pending.is_none()
        {
            return Some(hit.key.clone());
        }
        match parse(&self.input, config::get_str(cfg, "projectKey", "")) {
            Query::Key(key) => Some(key),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{FakeJira, ok_json};
    use jo_jira::Response;

    fn cfg(v: Value) -> Config {
        v.as_object().unwrap().clone()
    }

    #[test]
    fn queries_are_read_safely() {
        assert_eq!(parse("  ", "SD"), Query::Empty);
        assert_eq!(parse("sd-12", "SD"), Query::Key("SD-12".into()));
        assert_eq!(parse("HR_2-7", ""), Query::Key("HR_2-7".into()));
        assert_eq!(parse("42", "SD"), Query::Key("SD-42".into()), "a bare number in this desk's project");
        assert_eq!(parse("42", ""), Query::Text("42".into()));
        assert_eq!(parse("JQL: assignee = currentUser()", "SD"), Query::Jql("assignee = currentUser()".into()));
        assert_eq!(parse("jql:", "SD"), Query::Empty);
        assert_eq!(parse("printer on fire", "SD"), Query::Text("printer on fire".into()));
        assert_eq!(parse("SD-12 printer", "SD"), Query::Text("SD-12 printer".into()));
        assert_eq!(parse("été", "SD"), Query::Text("été".into()), "multi-byte text never panics");

        let c = cfg(json!({"projectKey": "SD"}));
        assert_eq!(query_jql(&parse("sd-12", "SD"), &c).unwrap(), r#"key = "SD-12""#);
        assert_eq!(
            query_jql(&Query::Text(r#"VPN "drops" \ hourly"#.into()), &c).unwrap(),
            r#"project = SD AND text ~ "VPN drops hourly" ORDER BY updated DESC"#,
            "quotes and backslashes can't break out of the string"
        );
        assert_eq!(
            query_jql(&Query::Text("C++ (urgent) -fix* x:y a/b".into()), &c).unwrap(),
            r#"project = SD AND text ~ "C urgent fix x y a b" ORDER BY updated DESC"#
        );
        assert_eq!(query_jql(&Query::Text("***".into()), &c), None, "nothing left to search for");
        assert_eq!(query_jql(&Query::Jql("status = Open".into()), &c).unwrap(), "status = Open", "as written");
        // No (or an unsafe) project key: the whole site the user can see.
        let bad = cfg(json!({"projectKey": "SD OR 1=1"}));
        assert_eq!(query_jql(&Query::Text("vpn".into()), &bad).unwrap(), r#"text ~ "vpn" ORDER BY updated DESC"#);
    }

    #[test]
    fn hits_parse_and_cap_at_twenty() {
        let issues: Vec<Value> = (0..30)
            .map(|i| {
                json!({"key": format!("SD-{i}"), "fields": {"summary": format!("T{i}"),
                "status": {"name": "Open", "statusCategory": {"key": "new"}},
                "assignee": if i == 0 { json!({"displayName": "Sam"}) } else { Value::Null },
                "created": "2026-11-30T10:00:00.000+0000"}})
            })
            .chain([json!({"fields": {}}), json!("junk")])
            .collect();
        let hits = parse_hits(&json!({"issues": issues})).unwrap();
        assert_eq!(hits.len(), LIMIT);
        assert_eq!((hits[0].assignee.as_deref(), hits[1].assignee.as_deref()), (Some("Sam"), None));
        assert_eq!(hits[0].status.as_ref().unwrap().category, ticket::Category::ToDo);
        assert!(parse_hits(&json!({"issues": null})).is_none());
        let bare = parse_hits(&json!({"issues": [{"key": "SD-1"}]})).unwrap();
        assert_eq!((bare[0].summary.as_str(), bare[0].status.clone()), ("(no summary)", None));
    }

    #[test]
    fn searches_use_the_read_only_endpoint_and_report_rejections() {
        let fake = FakeJira::new(|req| {
            let jql = req.body.as_ref().unwrap()["jql"].as_str().unwrap().to_owned();
            if jql.contains("SD-404") {
                Ok(Response {
                    status: 400,
                    retry_after: None,
                    body: br#"{"errorMessages": ["An issue with key 'SD-404' does not exist for field 'key'."]}"#
                        .to_vec(),
                })
            } else {
                ok_json(json!({"issues": [{"key": "SD-1", "fields": {"summary": "VPN"}}]}))
            }
        });
        let jira = Jira::new("e.atlassian.net", "a", "t", fake.make()());
        assert_eq!(run(&jira, "key = \"SD-1\"").unwrap()[0].key, "SD-1");
        let req = &fake.requests()[0];
        assert!(req.url.ends_with("/rest/api/3/search/jql") && req.method == Method::Post);
        assert_eq!(req.body.as_ref().unwrap()["maxResults"], LIMIT);
        let err = run(&jira, "key = \"SD-404\"").unwrap_err();
        assert!(err.message().contains("does not exist"), "{err:?}");
        let offline = FakeJira::new(|_| Err(jo_jira::TransportError("down".into())));
        let jira = Jira::new("e.atlassian.net", "a", "t", offline.make()());
        assert_eq!(run(&jira, "x"), Err(Failure::Offline));
    }

    #[test]
    fn typing_is_debounced_and_only_the_latest_answer_shows() {
        let c = cfg(json!({"projectKey": "SD"}));
        let t0 = Instant::now();
        let mut s = State { input: "vp".into(), ..State::default() };
        s.edited(t0);
        assert_eq!(s.take_due(t0 + Duration::from_millis(100), &c), None, "still typing");
        s.input = "vpn".into();
        s.edited(t0 + Duration::from_millis(200));
        assert_eq!(s.due_at(), Some(t0 + Duration::from_millis(500)));
        assert_eq!(s.take_due(t0 + Duration::from_millis(499), &c), None);
        let (first, jql) = s.take_due(t0 + Duration::from_millis(500), &c).unwrap();
        assert!(jql.contains(r#"text ~ "vpn""#));
        assert_eq!(s.results, Results::Loading);
        assert_eq!(s.take_due(t0 + Duration::from_secs(5), &c), None, "one search per pause");

        s.input = "vpn drops".into();
        s.edited(t0 + Duration::from_secs(1));
        let (second, _) = s.take_due(t0 + Duration::from_secs(2), &c).unwrap();
        let hit = |k: &str| Hit { key: k.into(), summary: "s".into(), status: None, assignee: None, created: None };
        assert!(!s.finished(first, Ok(vec![hit("OLD-1")])), "a stale answer is dropped");
        assert!(s.finished(second, Ok(vec![hit("SD-1"), hit("SD-2")])));
        s.move_selection(true);
        s.move_selection(true);
        assert_eq!(s.selected, 1, "the highlight stops at the last row");
        assert_eq!(s.chosen(&c).as_deref(), Some("SD-2"));
        s.move_selection(false);
        s.move_selection(false);
        assert_eq!(s.chosen(&c).as_deref(), Some("SD-1"));

        // A typed key opens on Enter even before its search returns.
        s.input = "sd-77".into();
        s.edited(t0 + Duration::from_secs(3));
        assert_eq!(s.chosen(&c).as_deref(), Some("SD-77"));
        // Clearing the box goes back to idle without searching.
        s.input.clear();
        s.edited(t0 + Duration::from_secs(4));
        assert_eq!(s.take_due(t0 + Duration::from_secs(5), &c), None);
        assert_eq!(s.results, Results::Idle);
    }
}
