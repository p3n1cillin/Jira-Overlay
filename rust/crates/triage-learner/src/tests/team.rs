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
    assert!(status["problem"].as_str().unwrap().contains("team folder"), "{status}");
    assert_eq!(read_lines(&dir.path().join("triage_history.jsonl")).len(), 1, "history untouched");
}

#[test]
fn restart_fits_imports_written_before_the_model_was_saved() {
    let dir = tempfile::tempdir().unwrap();
    let shared = tempfile::tempdir().unwrap();
    let cfg = json!({"teamLearningFolder": shared.path(), "triageStatuses": ["With DEV", "With BI"]});
    let fake = FakeJira::new();
    let initial = watcher(dir.path(), cfg.clone(), None, &fake);
    let mut state = Value::Object(initial.state.clone());
    state["teamMember"] = json!("aaaa");
    state[team::FITTED_COUNT_KEY] = json!(0);
    let own = example("HD-1", "With DEV", "2026-08-01 09:00", "printer");
    let mut imported = example("HD-2", "With BI", "2026-08-01 10:00", "dashboard");
    imported[team::TEAM_MARK] = json!(true);
    write_history(dir.path(), &[own, imported]);

    let mut restarted = watcher(dir.path(), cfg, Some(state), &fake);

    assert_eq!(restarted.learner.model.seen["With DEV"], 1.0);
    assert_eq!(restarted.learner.model.seen["With BI"], 1.0);
    assert_eq!(read_json(&restarted.paths.state)[team::FITTED_COUNT_KEY], 1);
    restarted.team_share().unwrap();
    assert_eq!(restarted.state["teamLearning"]["received"], 1);
    let exported = read_lines(&shared.path().join(team::own_file("HD", "aaaa")));
    assert_eq!(exported.len(), 1);
    assert_eq!(exported[0]["key"], "HD-1");
}

#[test]
fn importing_a_batch_preserves_history_with_a_truncated_last_line() {
    let dir = tempfile::tempdir().unwrap();
    let shared = tempfile::tempdir().unwrap();
    let cfg = json!({"teamLearningFolder": shared.path(), "triageStatuses": ["With DEV", "With BI"]});
    let mut w = watcher(dir.path(), cfg, None, &FakeJira::new());
    let own = example("HD-1", "With DEV", "2026-08-01 09:00", "printer");
    let contents = format!("{own}\n{{\"key\":");
    fs::write(&w.paths.history, &contents).unwrap();
    let teammate = example("HD-2", "With BI", "2026-08-01 10:00", "dashboard");
    team::share(shared.path(), "HD", "aaaa", &[teammate]).unwrap();

    w.team_share().unwrap();
    let history = w.load_history().unwrap();
    assert_eq!(history.len(), 2);
    assert_eq!(history[0], own);
    assert_eq!(history[1]["key"], "HD-2");
    assert!(fs::read_to_string(&w.paths.history).unwrap().starts_with(&(contents + "\n")));

    w.team_share().unwrap();
    assert_eq!(w.load_history().unwrap(), history);
    assert_eq!(w.state["teamLearning"]["received"], 1);
}

#[test]
fn an_unreadable_history_is_reported_and_sync_retries_when_it_can_read() {
    let dir = tempfile::tempdir().unwrap();
    let shared = tempfile::tempdir().unwrap();
    let cfg = json!({"teamLearningFolder": shared.path(), "triageStatuses": ["With DEV", "With BI"]});
    let mut w = watcher(dir.path(), cfg, None, &FakeJira::new());
    let teammate = example("HD-2", "With BI", "2026-08-01 10:00", "dashboard");
    team::share(shared.path(), "HD", "aaaa", &[teammate]).unwrap();
    fs::create_dir(&w.paths.history).unwrap();

    w.team_share().unwrap();
    let status = &w.state["teamLearning"];
    assert!(status["problem"].as_str().unwrap().contains("local training history"), "{status}");
    assert_eq!(read_json(&w.paths.status)["team"], *status);

    fs::remove_dir(&w.paths.history).unwrap();
    w.team_share().unwrap();
    assert!(w.state["teamLearning"].get("problem").is_none());
    assert_eq!(w.state["teamLearning"]["received"], 1);
}

#[test]
fn file_failures_do_not_block_other_teammates_and_are_cleared_on_retry() {
    let dir = tempfile::tempdir().unwrap();
    let shared = tempfile::tempdir().unwrap();
    let cfg = json!({"teamLearningFolder": shared.path(), "triageStatuses": ["With DEV", "With BI"]});
    let mut w = watcher(dir.path(), cfg, None, &FakeJira::new());
    w.state.insert("teamMember".into(), json!("aaaa"));
    let own_file = shared.path().join(team::own_file("HD", "aaaa"));
    let skipped_file = shared.path().join(team::own_file("HD", "bbbb"));
    fs::create_dir(&own_file).unwrap();
    fs::create_dir(&skipped_file).unwrap();
    let teammate = example("HD-2", "With BI", "2026-08-01 10:00", "dashboard");
    team::share(shared.path(), "HD", "cccc", &[teammate]).unwrap();
    write_history(dir.path(), &[example("HD-1", "With DEV", "2026-08-01 09:00", "printer")]);

    w.team_share().unwrap();
    let status = &w.state["teamLearning"];
    assert_eq!(status["skippedFiles"], 1);
    assert!(status["uploadProblem"].is_string(), "{status}");
    assert_eq!(status["teammates"], 1);
    assert_eq!(status["sent"], 0);
    assert_eq!(status["received"], 1);
    assert_eq!(w.learner.model.seen["With BI"], 1.0);
    assert_eq!(read_json(&w.paths.status)["team"], *status);

    fs::remove_dir(&own_file).unwrap();
    fs::remove_dir(&skipped_file).unwrap();
    let recovered = example("HD-3", "With BI", "2026-08-01 11:00", "report");
    team::share(shared.path(), "HD", "bbbb", &[recovered]).unwrap();
    w.team_share().unwrap();
    let status = &w.state["teamLearning"];
    assert_eq!(status["skippedFiles"], 0);
    assert!(status["uploadProblem"].is_null(), "{status}");
    assert_eq!(status["teammates"], 2);
    assert_eq!(status["sent"], 1);
    assert_eq!(status["received"], 2);
    assert_eq!(read_lines(&own_file).len(), 1);

    // The share may already contain the upload when a local status save fails.
    w.state["teamLearning"]["sent"] = json!(0);
    w.team_share().unwrap();
    assert_eq!(w.state["teamLearning"]["sent"], 1);
}
