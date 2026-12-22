//! 诊断日志：一个 jsonl 文件，每行一个 JSON，`t` 是种类。程序崩溃时记下位置和调用栈。
//!
//! 日志只留在本机。**不要写进用户文档的内容。**
//!
//! 改自 bg-kit 的 `diag.rs`：去掉了对局状态和问题报告包；文件一直开着，不用每行重新打开（那样在 Windows 上很慢）。

use std::fs::File;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde_json::{Value, json};

use crate::files::open_lines;

/// 一个诊断日志文件。复制出来的几份写的是同一个文件。
#[derive(Debug, Clone)]
pub struct Journal {
    path: PathBuf,
    file: Arc<Mutex<File>>,
}

impl Journal {
    /// 在 `dir` 里开一个新的日志，写好文件头，只留最近 `keep` 个（含这一个）。
    pub fn start(dir: &Path, version: &str, keep: usize) -> io::Result<Journal> {
        let path = dir.join(format!("{}-{}.jsonl", stamp(SystemTime::now()), std::process::id()));
        let journal = Journal { file: Arc::new(Mutex::new(open_lines(&path)?)), path };
        journal
            .event("header", json!({ "version": version, "os": std::env::consts::OS, "arch": std::env::consts::ARCH }));
        prune(dir, keep);
        Ok(journal)
    }

    /// 日志文件的位置。
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// 写一行：`t`、`time`，加上 `data`（一个 JSON 对象）里的字段。写不进去就算了，程序不能因为日志出错。
    pub fn event(&self, t: &str, data: Value) {
        // 崩溃时锁可能正被占着：用 try_lock，宁可丢一行也不能卡死。
        let Ok(mut file) = self.file.try_lock() else { return };
        let _ = file.write_all(line(t, data).as_bytes());
    }

    /// 从现在起，程序崩溃时往这个日志里写一行 `panic`；原来的处理照常进行。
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

/// 只留最近 `keep` 个日志。文件名以时间开头，按名字排就是按时间排。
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

/// UTC 时间，给文件名和每行用：`20261222-153012`。
fn stamp(time: SystemTime) -> String {
    let secs = time.duration_since(UNIX_EPOCH).unwrap_or(Duration::ZERO).as_secs();
    let (days, rem) = (secs / 86_400, secs % 86_400);
    // 公历日期（Howard Hinnant 的 civil_from_days）。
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
