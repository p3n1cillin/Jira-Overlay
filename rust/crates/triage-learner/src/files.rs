//! The learner's files and how each one is written.

use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use jo_core::atomic::{WriteOptions, to_json_line, write_atomic, write_json_atomic};
use serde::Serialize;
use serde_json::Value;

/// Every file the learner reads or writes, next to the app.
#[derive(Clone, Debug)]
pub struct Paths {
    pub root: PathBuf,
    pub config: PathBuf,
    pub state: PathBuf,
    pub log: PathBuf,
    pub report: PathBuf,
    pub status: PathBuf,
    pub error_log: PathBuf,
    pub suggest: PathBuf,
    pub history: PathBuf,
    pub dataset: PathBuf,
    pub reviews: PathBuf,
}

impl Paths {
    pub fn new(root: &Path) -> Self {
        let at = |name: &str| root.join(name);
        Self {
            root: root.to_path_buf(),
            config: at(jo_core::config::FILE_NAME),
            state: at("triage_state.json"),
            log: at("triage_log.jsonl"),
            report: at("TRIAGE_REPORT.md"),
            status: at("triage_status.json"),
            error_log: at("triage_learner.log"),
            suggest: at("triage_suggestions.json"),
            history: at("triage_history.jsonl"),
            dataset: at("triage_dataset.jsonl"),
            reviews: at("triage_reviews.json"),
        }
    }
}

/// The learner's error log rotates past this size, keeping one `.old` copy.
pub const ERROR_LOG_MAX: u64 = 1024 * 1024;

/// `_log_error`: one timestamped line; never fails. The log is rotated to
/// `<name>.old` once it passes [`ERROR_LOG_MAX`].
pub fn log_error(path: &Path, message: &str) {
    jo_core::errlog::rotate(path, ERROR_LOG_MAX, "old");
    jo_core::errlog::append_line(path, message);
}

/// `_atomic_json_write`: `indent=1`, non-ASCII verbatim, replace retried
/// while a reader holds the file; optionally overwrite in place at the end.
pub fn write_json<T: Serialize + ?Sized>(path: &Path, value: &T, fallback_in_place: bool) -> io::Result<()> {
    write_json_atomic(
        path,
        value,
        1,
        WriteOptions { retry_replace: true, fallback_in_place, ..WriteOptions::default() },
    )
}

/// Append one JSONL row (`json.dumps(row, ensure_ascii=False) + "\n"`).
pub fn append_jsonl(path: &Path, row: &Value) -> io::Result<()> {
    let mut line = to_json_line(row).map_err(io::Error::other)?;
    line.push('\n');
    OpenOptions::new().create(true).append(true).open(path)?.write_all(line.as_bytes())
}

/// Commit a batch of imported examples together, preserving the existing history.
pub(crate) fn append_history_batch(path: &Path, rows: &[Value]) -> io::Result<()> {
    let mut data = match fs::read(path) {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == io::ErrorKind::NotFound => Vec::new(),
        Err(e) => return Err(e),
    };
    if data.last().is_some_and(|&byte| byte != b'\n') {
        data.push(b'\n');
    }
    for row in rows {
        let line = to_json_line(row).map_err(io::Error::other)?;
        data.extend_from_slice(line.as_bytes());
        data.push(b'\n');
    }
    write_atomic(path, &data, WriteOptions { sync: true, retry_replace: true, ..Default::default() })
}

/// Labelled decisions sorted by `when`, or `None` without a history file.
/// Unparseable lines (a truncated final append) are counted, not fatal.
pub fn load_history(path: &Path, error_log: &Path) -> Option<Vec<Value>> {
    read_history(path, error_log).unwrap_or_else(|e| {
        log_error(error_log, &format!("history: could not be read: {e}"));
        Some(Vec::new())
    })
}

/// A sync must distinguish an unreadable history from an empty one to deduplicate safely.
pub(crate) fn read_history(path: &Path, error_log: &Path) -> io::Result<Option<Vec<Value>>> {
    let bytes = match fs::read(path) {
        Ok(b) => b,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e),
    };
    let text = String::from_utf8_lossy(&bytes);
    let mut recs = Vec::new();
    let mut bad = 0;
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        match serde_json::from_str::<Value>(line) {
            Ok(row @ Value::Object(_)) => recs.push(row),
            _ => bad += 1,
        }
    }
    if bad > 0 {
        log_error(error_log, &format!("history: skipped {bad} unparseable line(s)"));
    }
    sort_history(&mut recs);
    Ok(Some(recs))
}

pub(crate) fn sort_history(rows: &mut [Value]) {
    rows.sort_by(|a, b| when_of(a).cmp(when_of(b)));
}

pub fn when_of(v: &Value) -> &str {
    v.get("when").and_then(Value::as_str).unwrap_or("")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_error_log_rotates_one_generation() {
        let dir = tempfile::tempdir().unwrap();
        let log = dir.path().join("triage_learner.log");
        fs::write(&log, vec![b'x'; ERROR_LOG_MAX as usize + 1]).unwrap();
        log_error(&log, "fresh line");
        let old = dir.path().join("triage_learner.log.old");
        assert_eq!(fs::metadata(&old).unwrap().len(), ERROR_LOG_MAX + 1, "the full log moved aside");
        let now = fs::read_to_string(&log).unwrap();
        assert!(now.ends_with("  fresh line\n") && now.len() < 100, "{now}");
        log_error(&log, "second");
        assert_eq!(fs::read_to_string(&log).unwrap().lines().count(), 2, "under the cap: appended");
        assert_eq!(fs::metadata(&old).unwrap().len(), ERROR_LOG_MAX + 1, "one old copy only");
    }
}
