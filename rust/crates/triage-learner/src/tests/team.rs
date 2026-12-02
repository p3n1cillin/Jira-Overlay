//! Shared learning end to end: two learners on the same desk, one team folder.

use serde_json::json;

use super::*;
use crate::team;

fn example(key: &str, dest: &str, when: &str, summary: &str) -> Value {
    json!({"key": key, "when": when, "dest": dest, "summary": summary, "desc": "", "labels": [],
           "components": [], "reporter": "Person A", "requestType": "Get help", "structured": [],
           "cloneProjects": [], "featureOrigin": "intake"})
}

fn write_history(dir: &Path, rows: &[Value]) {
    let text: String = rows.iter().map(|r| r.to_string() + "\n").collect();
    fs::write(dir.join("triage_history.jsonl"), text).unwrap();
}

#[test]
fn a_teammates_history_reaches_a_new_learner_and_trains_it() {
    let (team_dir, a_dir, b_dir) =
        (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let folder = json!({"teamLearningFolder": team_dir.path(), "triageStatuses": ["With DEV", "With BI"]});
    let old: Vec<Value> = (0..30)
        .map(|i| {
            example(&format!("HD-{i}"), "With DEV", &format!("2026-08-01 {:02}:00", i % 24), "printer jammed again")
        })
        .collect();
    write_history(a_dir.path(), &old);
    let fake = FakeJira::new();
    let mut a = watcher(a_dir.path(), folder.clone(), None, &fake);
    let mut b = watcher(b_dir.path(), folder, None, &fake);

    a.team_share().unwrap();
    let a_status = a.state["teamLearning"].clone();
    assert_eq!((a_status["sent"].as_u64(), a_status["teammates"].as_u64()), (Some(30), Some(0)), "{a_status}");
    assert!(!b.learner.model.seen.contains_key("With DEV"), "the new learner has never seen the route");

    b.team_share().unwrap();
    let b_history = read_lines(&b_dir.path().join("triage_history.jsonl"));
    assert_eq!(b_history.len(), 30);
    assert!(b_history.iter().all(|r| r["team"] == json!(true)), "marked as a teammate's");
    assert!(b.learner.model.seen.contains_key("With DEV"), "and learned from at once");
    let b_status = b.state["teamLearning"].clone();
    assert_eq!((b_status["received"].as_u64(), b_status["teammates"].as_u64()), (Some(30), Some(1)), "{b_status}");
    let member = b.state["teamMember"].as_str().unwrap().to_owned();
    assert!(!member.contains("Person") && member.len() == 16, "a random id, never a name");

    // B later sees one of the same decisions in Jira itself: counted once.
    let mut echo = old[0].clone();
    echo["featureOrigin"] = json!("outcome");
    let mut rows = b_history.clone();
    rows.push(echo);
    write_history(b_dir.path(), &rows);
    assert_eq!(b.load_history().unwrap().len(), 30);

    // Sharing again sends B's own example only, and never A's back to A.
    b.team_share().unwrap();
    a.team_share().unwrap();
    assert_eq!(a.state["teamLearning"]["received"].as_u64(), Some(0), "A's own examples never come back to it");
    let b_file = team_dir.path().join(team::own_file("HD", &member));
    assert_eq!(read_lines(&b_file).len(), 1, "B wrote only the decision it saw itself");
}

#[test]
fn without_a_folder_nothing_is_shared_and_a_bad_folder_is_reported() {
    let dir = tempfile::tempdir().unwrap();
    write_history(dir.path(), &[example("HD-1", "With DEV", "2026-08-01 09:00", "printer")]);
    let mut w = watcher(dir.path(), json!({"triageStatuses": ["With DEV"]}), None, &FakeJira::new());
    w.team_share().unwrap();
    assert!(!w.state.contains_key("teamLearning") && !w.state.contains_key("teamMember"), "off by default");

    let missing = dir.path().join("no such folder");
    let mut cfg = read_json(&dir.path().join("jira_config.json"));
    cfg["teamLearningFolder"] = json!(missing);
    fs::write(dir.path().join("jira_config.json"), cfg.to_string()).unwrap();
    w.team_share().unwrap();
    let status = &w.state["teamLearning"];
    assert!(status["problem"].as_str().unwrap().contains("could not be used"), "{status}");
    assert_eq!(read_lines(&dir.path().join("triage_history.jsonl")).len(), 1, "history untouched");
}
