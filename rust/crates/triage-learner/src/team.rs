//! Shared learning: teammates who work the same desk pool the labelled
//! examples their learners collect, through a folder they can all open.
//!
//! Every learner already learns from the desk's whole Jira history, so what
//! pooling adds is what one learner has and another can't get from Jira: the
//! history it kept from before the other started (a fresh learner reads only
//! the last 90 days) and snapshots of tickets as they arrived, taken only
//! while its PC was on.
//!
//! Each learner appends its own examples to its own file
//! (`<project>-<member>.jsonl`, the member a random id, never a name) and
//! reads everyone else's. Nobody writes anyone else's file. Examples are
//! matched by ticket, destination and time, so an example both learners saw
//! is counted once, and only the same Jira project's are taken. Nothing is
//! sent anywhere but that folder, and Jira is never written to.
//!
//! The folder holds ticket summaries, descriptions and reporter names, so
//! it must be one only the team can open. Leaving the setting empty turns
//! all of this off.

use std::collections::HashSet;
use std::fs;
use std::io::{self, Read};
use std::path::Path;

use jo_core::atomic::{WriteOptions, to_json_line, write_atomic};
use serde_json::{Map, Value, json};

/// The setting (in `jira_config.json`) naming the team folder.
pub const CONFIG_KEY: &str = "teamLearningFolder";
/// How often the learner shares, in seconds.
pub const SYNC_SECONDS: f64 = 900.0;
/// The marker on an example that came from a teammate.
pub const TEAM_MARK: &str = "team";
/// Number of distinct imported decisions included in the saved model.
pub(crate) const FITTED_COUNT_KEY: &str = "teamHistoryFitted";
/// A shared file larger than this is rejected.
const MAX_FILE: usize = 64 * 1024 * 1024;

/// What one share did.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Shared {
    /// Teammates' examples we did not have, marked [`TEAM_MARK`].
    pub imported: Vec<Value>,
    pub stats: SyncStats,
}

#[derive(Debug, Default, PartialEq, Eq)]
pub struct SyncStats {
    /// Examples in our file after the sync, when uploading succeeded.
    pub sent: Option<usize>,
    /// Teammates whose files were read successfully.
    pub teammates: usize,
    /// Teammate files skipped because they could not be read.
    pub skipped_files: usize,
    /// Why we could not write our own examples, if uploading failed.
    pub upload_problem: Option<String>,
}

/// Ticket, destination and time identify the same decision across learners.
pub type Decision = (String, String, String);

pub fn decision(rec: &Map<String, Value>) -> Option<Decision> {
    let field = |k: &str| rec.get(k).and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty());
    Some((field("key")?.into(), field("dest")?.into(), field("when")?.into()))
}

pub fn is_team(rec: &Map<String, Value>) -> bool {
    rec.get(TEAM_MARK).is_some_and(|v| v.as_bool() == Some(true))
}

pub(crate) fn imported_decisions(history: &[Value]) -> HashSet<Decision> {
    history.iter().filter_map(Value::as_object).filter(|r| is_team(r)).filter_map(decision).collect()
}

/// A teammate's example worth learning from: the fields learning reads, of
/// the right types. Anything else in the line is left out.
fn usable(rec: &Map<String, Value>) -> Option<Map<String, Value>> {
    let mut clean = Map::new();
    for key in ["key", "when", "dest", "summary", "desc", "reporter", "requestType", "reqType", "featureOrigin"] {
        match rec.get(key) {
            Some(Value::String(s)) => {
                clean.insert(key.into(), json!(s));
            }
            None | Some(Value::Null) => {}
            Some(_) => return None,
        }
    }
    for key in ["labels", "components", "structured", "cloneProjects"] {
        match rec.get(key) {
            Some(Value::Array(items)) if items.iter().all(Value::is_string) => {
                clean.insert(key.into(), Value::Array(items.clone()));
            }
            None | Some(Value::Null) => {}
            Some(_) => return None,
        }
    }
    clean.get("summary")?;
    Some(clean)
}

fn for_project(id: &Decision, project: &str) -> bool {
    id.0.rsplit_once('-').is_some_and(|(prefix, n)| {
        prefix.eq_ignore_ascii_case(project) && !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit())
    })
}

/// Letters, digits, `-` and `_` only: safe in a file name.
fn plain(text: &str) -> bool {
    !text.is_empty() && text.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

/// This learner's file in the folder.
pub fn own_file(project: &str, member: &str) -> String {
    format!("{project}-{member}.jsonl")
}

/// A new random member id: 16 hex digits, no name or machine in it.
pub fn new_member() -> String {
    use std::collections::hash_map::RandomState;
    use std::hash::{BuildHasher, Hasher};
    let mut hasher = RandomState::new().build_hasher();
    hasher
        .write_u128(std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_nanos());
    hasher.write_u32(std::process::id());
    format!("{:016x}", hasher.finish())
}

fn read_file(path: &Path) -> io::Result<Vec<u8>> {
    let file = fs::File::open(path)?;
    let mut data = Vec::new();
    file.take(MAX_FILE as u64 + 1).read_to_end(&mut data)?;
    if data.len() > MAX_FILE {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "shared learning file exceeds the size limit"));
    }
    Ok(data)
}

fn records(data: &[u8]) -> impl Iterator<Item = Map<String, Value>> + '_ {
    data.split(|b| *b == b'\n').filter_map(|line| match serde_json::from_slice(line).ok()? {
        Value::Object(record) => Some(record),
        _ => None,
    })
}

fn publish(own: &Path, project: &str, local: &[Value]) -> io::Result<usize> {
    let mut data = match read_file(own) {
        Ok(data) => data,
        Err(e) if e.kind() == io::ErrorKind::NotFound => Vec::new(),
        Err(e) => return Err(e),
    };
    let mut written: HashSet<_> =
        records(&data).filter_map(|r| decision(&r)).filter(|id| for_project(id, project)).collect();
    let mut changed = false;
    for rec in local.iter().filter_map(Value::as_object).filter(|rec| !is_team(rec)) {
        let Some(id) = decision(rec).filter(|id| for_project(id, project)) else { continue };
        if written.contains(&id) {
            continue;
        }
        let Some(clean) = usable(rec) else { continue };
        let line = to_json_line(&clean).map_err(io::Error::other)?;
        if data.len() + line.len() + 2 > MAX_FILE {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "shared learning file exceeds the size limit"));
        }
        if data.last().is_some_and(|b| *b != b'\n') {
            data.push(b'\n');
        }
        data.extend_from_slice(line.as_bytes());
        data.push(b'\n');
        written.insert(id);
        changed = true;
    }
    if changed {
        write_atomic(own, &data, WriteOptions { retry_replace: true, ..Default::default() })?;
    }
    Ok(written.len())
}

/// Publish our own examples and receive unseen teammate examples. A problem
/// with an individual file still allows the other files to sync.
pub fn share(folder: &Path, project: &str, member: &str, local: &[Value]) -> io::Result<Shared> {
    if !plain(project) || !plain(member) {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "no usable project key or member id"));
    }
    if !folder.is_absolute() || !folder.is_dir() {
        return Err(io::Error::new(io::ErrorKind::NotFound, "the team folder cannot be opened"));
    }
    let prefix = format!("{project}-");
    let mut names: Vec<String> = fs::read_dir(folder)?
        .filter_map(|entry| entry.ok()?.file_name().into_string().ok())
        .filter(|name| {
            name.strip_prefix(&prefix)
                .and_then(|rest| rest.strip_suffix(".jsonl"))
                .is_some_and(|id| plain(id) && id != member)
        })
        .collect();
    names.sort();
    let mut result = Shared::default();
    match publish(&folder.join(own_file(project, member)), project, local) {
        Ok(sent) => result.stats.sent = Some(sent),
        Err(e) => result.stats.upload_problem = Some(e.to_string()),
    }
    let mut known: HashSet<_> = local.iter().filter_map(Value::as_object).filter_map(decision).collect();
    for name in names {
        let Ok(data) = read_file(&folder.join(&name)) else {
            result.stats.skipped_files += 1;
            continue;
        };
        result.stats.teammates += 1;
        for rec in records(&data) {
            let Some(id) = decision(&rec).filter(|id| for_project(id, project)) else { continue };
            if !known.contains(&id)
                && let Some(mut clean) = usable(&rec)
            {
                clean.insert(TEAM_MARK.into(), json!(true));
                known.insert(id);
                result.imported.push(Value::Object(clean));
            }
        }
    }
    Ok(result)
}

/// History as learning should see it: a teammate's example that this
/// learner later saw for itself from Jira, or that arrived twice, counts
/// once. History with no teammates' examples is returned unchanged.
pub fn without_echoes(recs: Vec<Value>) -> Vec<Value> {
    if !recs.iter().filter_map(Value::as_object).any(is_team) {
        return recs;
    }
    let own: HashSet<Decision> =
        recs.iter().filter_map(Value::as_object).filter(|r| !is_team(r)).filter_map(decision).collect();
    let mut seen = HashSet::new();
    recs.into_iter()
        .filter(|rec| match rec.as_object() {
            Some(r) if is_team(r) => decision(r).is_some_and(|id| !own.contains(&id) && seen.insert(id)),
            _ => true,
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn example(key: &str, dest: &str, when: &str) -> Value {
        json!({"key": key, "dest": dest, "when": when, "summary": format!("Made-up {key}"), "desc": "",
               "labels": [], "components": [], "reporter": "Person A", "requestType": "Get help",
               "structured": [], "cloneProjects": [], "featureOrigin": "intake"})
    }

    fn folder() -> tempfile::TempDir {
        tempfile::tempdir().unwrap()
    }

    #[test]
    fn two_learners_end_up_with_each_others_examples_once() {
        let dir = folder();
        let mine =
            vec![example("SD-1", "With DEV", "2026-12-01 09:00"), example("SD-2", "With BI", "2026-12-01 10:00")];
        let theirs =
            vec![example("SD-2", "With BI", "2026-12-01 10:00"), example("SD-3", "With DEV", "2026-12-01 11:00")];

        let first = share(dir.path(), "SD", "aaaa", &mine).unwrap();
        assert_eq!(
            (first.stats.sent, first.imported.len(), first.stats.teammates),
            (Some(2), 0, 0),
            "alone, it only shares"
        );
        let second = share(dir.path(), "SD", "bbbb", &theirs).unwrap();
        assert_eq!((second.stats.sent, second.stats.teammates), (Some(2), 1));
        let got: Vec<_> = second.imported.iter().map(|r| r["key"].as_str().unwrap()).collect();
        assert_eq!(got, ["SD-1"], "SD-2 both saw is not taken twice");
        assert_eq!(second.imported[0][TEAM_MARK], json!(true));

        let mut mine = mine;
        let again = share(dir.path(), "SD", "aaaa", &mine).unwrap();
        assert_eq!(again.stats.sent, Some(2), "nothing is written twice");
        let got: Vec<_> = again.imported.iter().map(|r| r["key"].as_str().unwrap()).collect();
        assert_eq!(got, ["SD-3"]);
        mine.extend(again.imported);
        let settled = share(dir.path(), "SD", "aaaa", &mine).unwrap();
        assert_eq!(
            (settled.stats.sent, settled.imported.len()),
            (Some(2), 0),
            "a teammate's example is never written back"
        );
    }

    #[test]
    fn other_projects_odd_files_and_bad_lines_are_ignored() {
        let dir = folder();
        fs::write(dir.path().join("OTHER-cccc.jsonl"), example("OT-1", "X", "2026-12-01 09:00").to_string() + "\n")
            .unwrap();
        fs::write(dir.path().join("notes.txt"), "not ours").unwrap();
        fs::write(dir.path().join("SD-../escape.jsonl"), "").unwrap_or(());
        let mut bad = String::new();
        bad.push_str("not json\n[1,2]\n");
        bad.push_str(&json!({"key": "SD-9", "dest": "With DEV", "when": "x", "summary": 5}).to_string());
        bad.push('\n');
        bad.push_str(&json!({"key": "SD-8", "dest": "With DEV"}).to_string());
        bad.push('\n');
        bad.push_str(
            &json!({"key": "SD-7", "dest": "With DEV", "when": "2026-12-01 12:00", "summary": "ok",
                             "labels": ["a"], "token": "never kept"})
            .to_string(),
        );
        bad.push('\n');
        bad.push_str(&example("OT-2", "With DEV", "2026-12-01 12:00").to_string());
        bad.push('\n');
        fs::write(dir.path().join("SD-dddd.jsonl"), bad).unwrap();
        let mut own = example("SD-10", "With DEV", "2026-12-01 12:00");
        own["token"] = json!("never shared");
        let got = share(dir.path(), "SD", "aaaa", &[example("OT-3", "X", "2026-12-01 12:00"), own]).unwrap();
        assert_eq!(got.stats.teammates, 1);
        assert_eq!(got.imported.len(), 1, "{:?}", got.imported);
        let rec = got.imported[0].as_object().unwrap();
        assert_eq!(rec["key"], json!("SD-7"));
        assert!(!rec.contains_key("token"), "only the fields learning reads are kept");
        let data = fs::read(dir.path().join("SD-aaaa.jsonl")).unwrap();
        let sent: Vec<_> = records(&data).collect();
        assert_eq!(sent.len(), 1, "only the same project's data is exported");
        assert_eq!(sent[0]["key"], "SD-10");
        assert!(!sent[0].contains_key("token"), "only the fields learning reads are sent");
    }

    #[test]
    fn a_missing_folder_or_unsafe_names_are_errors_not_panics() {
        let dir = folder();
        assert!(share(&dir.path().join("missing"), "SD", "aaaa", &[]).is_err());
        assert!(share(dir.path(), "S D", "aaaa", &[]).is_err());
        assert!(share(dir.path(), "SD", "../x", &[]).is_err());
        assert!(new_member().len() == 16 && plain(&new_member()));
        assert_ne!(new_member(), new_member());
    }

    #[test]
    fn echoes_of_examples_are_counted_once() {
        let own = example("SD-1", "With DEV", "2026-12-01 09:00");
        let mut echo = example("SD-1", "With DEV", "2026-12-01 09:00");
        echo[TEAM_MARK] = json!(true);
        let mut other = example("SD-2", "With BI", "2026-12-01 10:00");
        other[TEAM_MARK] = json!(true);
        let recs = vec![echo.clone(), own.clone(), other.clone(), other.clone()];
        let kept = without_echoes(recs);
        assert_eq!(kept, vec![own.clone(), other], "the echo and the duplicate go; our own example stays");
        let plain_history = vec![own.clone(), own.clone()];
        assert_eq!(without_echoes(plain_history.clone()), plain_history, "history without teammates is untouched");
    }
}
