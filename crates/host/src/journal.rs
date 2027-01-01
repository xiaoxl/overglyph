//! The diagnostic log: a jsonl file with one JSON object per line, where `t` is the kind. When the program crashes, the
//! location and backtrace are recorded.
//!
//! The log stays on this computer. **Never write the contents of user documents to it.**
//!
//! Adapted from `diag.rs` in bg-kit: game state and problem report bundles are gone, and the file stays open instead of
//! being reopened for every line (which is slow on Windows).

use std::fs::File;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde_json::{Value, json};

use crate::files::open_lines;

/// A diagnostic log file. Clones write to the same file.
#[derive(Debug, Clone)]
pub struct Journal {
    path: PathBuf,
    file: Arc<Mutex<File>>,
}

impl Journal {
    /// Starts a new log in `dir`, writes its header, and keeps only the latest `keep` logs (including this one).
    pub fn start(dir: &Path, version: &str, keep: usize) -> io::Result<Journal> {
        let path = dir.join(format!("{}-{}.jsonl", stamp(SystemTime::now()), std::process::id()));
        let journal = Journal { file: Arc::new(Mutex::new(open_lines(&path)?)), path };
        journal
            .event("header", json!({ "version": version, "os": std::env::consts::OS, "arch": std::env::consts::ARCH }));
        prune(dir, keep);
        Ok(journal)
    }

    /// The location of the log file.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Writes a line: `t`, `time`, and the fields in `data` (a JSON object). Write failures are ignored, since the log
    /// must never make the program fail.
    pub fn event(&self, t: &str, data: Value) {
        // The lock may be held during a crash: use try_lock, because losing a line is better than hanging.
        let Ok(mut file) = self.file.try_lock() else { return };
        let _ = file.write_all(line(t, data).as_bytes());
    }

    /// From now on, writes a `panic` line to this log when the program crashes; the previous handler still runs.
    pub fn record_panics(&self) {
        let journal = self.clone();
        let previous = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            journal.event(
                "panic",
                json!({
                    "location": info.location().map(ToString::to_string),
                    "message": info.payload_as_str(),
                    "backtrace": std::backtrace::Backtrace::force_capture().to_string(),
                }),
            );
            previous(info);
        }));
    }
}

fn line(t: &str, data: Value) -> String {
    let mut v = json!({ "t": t, "time": stamp(SystemTime::now()) });
    if let (Some(m), Value::Object(d)) = (v.as_object_mut(), data) {
        m.extend(d);
    }
    format!("{v}\n")
}

/// Keeps only the latest `keep` logs. File names start with the time, so sorting by name sorts by time.
fn prune(dir: &Path, keep: usize) {
    let mut logs: Vec<PathBuf> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|x| x == "jsonl"))
        .collect();
    logs.sort();
    for old in logs.iter().rev().skip(keep) {
        let _ = std::fs::remove_file(old);
    }
}

/// UTC time for file names and log lines: `20261222-153012`.
fn stamp(time: SystemTime) -> String {
    let secs = time.duration_since(UNIX_EPOCH).unwrap_or(Duration::ZERO).as_secs();
    let (days, rem) = (secs / 86_400, secs % 86_400);
    // Gregorian date (Howard Hinnant's civil_from_days).
    let z = days + 719_468;
    let era = z / 146_097;
    let doe = z % 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + u64::from(month <= 2);
    format!("{year:04}{month:02}{day:02}-{:02}{:02}{:02}", rem / 3600, rem % 3600 / 60, rem % 60)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(j: &Journal) -> Vec<Value> {
        std::fs::read_to_string(j.path()).unwrap().lines().map(|l| serde_json::from_str(l).unwrap()).collect()
    }

    #[test]
    fn dates() {
        for (secs, want) in [
            (0, "19700101-000000"),
            (951_782_400, "20000229-000000"),
            (1_798_761_599, "20261231-235959"),
            (1_798_761_600, "20270101-000000"),
        ] {
            assert_eq!(stamp(UNIX_EPOCH + Duration::from_secs(secs)), want);
        }
    }

    #[test]
    fn writes_a_header_then_events() {
        let dir = tempfile::tempdir().unwrap();
        let j = Journal::start(dir.path(), "0.0.1", 5).unwrap();
        j.clone().event("build", json!({ "ms": 12 }));
        let lines = read(&j);
        assert_eq!(lines.len(), 2);
        assert_eq!((&lines[0]["t"], &lines[0]["version"]), (&json!("header"), &json!("0.0.1")));
        assert_eq!((&lines[1]["t"], &lines[1]["ms"]), (&json!("build"), &json!(12)));
    }

    #[test]
    fn keeps_only_the_newest_logs() {
        let dir = tempfile::tempdir().unwrap();
        for name in ["20200101-000000-1.jsonl", "20210101-000000-1.jsonl", "notes.txt"] {
            std::fs::write(dir.path().join(name), "").unwrap();
        }
        let j = Journal::start(dir.path(), "0.0.1", 2).unwrap();
        assert!(j.path().exists());
        assert!(!dir.path().join("20200101-000000-1.jsonl").exists());
        assert!(dir.path().join("20210101-000000-1.jsonl").exists());
        assert!(dir.path().join("notes.txt").exists(), "不是日志的不动");
    }

    #[test]
    fn records_panics() {
        let dir = tempfile::tempdir().unwrap();
        let j = Journal::start(dir.path(), "0.0.1", 5).unwrap();
        j.record_panics();
        let _ = std::thread::spawn(|| panic!("测试崩溃")).join();
        let _ = std::panic::take_hook();
        let line = read(&j).into_iter().find(|l| l["message"] == "测试崩溃").expect("应该记下崩溃");
        assert_eq!(line["t"], "panic");
        assert!(line["location"].as_str().unwrap().contains("journal.rs"));
    }
}
