//! State the app records itself (window size, recently opened files, UI language), as one JSON object. Settings written
//! by the user are not here; those are in TOML.
//!
//! Adapted from `setting` and `set_setting` in bg-kit's `storage.rs`. The original ignored write errors and rewrote a
//! damaged file as if it were empty; here write errors go to the caller, and a damaged file is first renamed and kept.

use std::io;
use std::path::{Path, PathBuf};

use serde_json::{Map, Value};

use crate::files::write_atomic;

/// The app state. Read once and kept in memory; changes are written back to the file at once.
#[derive(Debug)]
pub struct State {
    path: PathBuf,
    values: Map<String, Value>,
}

/// The result of [`State::load`].
#[derive(Debug)]
pub struct Loaded {
    /// The state that was read; empty if the file does not exist or is damaged.
    pub state: State,
    /// The file was damaged: the original has been renamed to this, and the user should be told.
    pub damaged: Option<PathBuf>,
}

impl State {
    /// Reads the state file. A missing file is not an error. A file that cannot be read (for example, no permission)
    /// returns an error and must not be treated as empty, or the next write would lose its contents.
    pub fn load(path: impl Into<PathBuf>) -> io::Result<Loaded> {
        let path = path.into();
        let bytes = match std::fs::read(&path) {
            Ok(b) => b,
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                return Ok(Loaded { state: State { path, values: Map::new() }, damaged: None });
            }
            Err(e) => return Err(e),
        };
        match serde_json::from_slice(&bytes) {
            Ok(Value::Object(values)) => Ok(Loaded { state: State { path, values }, damaged: None }),
            _ => {
                let backup = backup_path(&path);
                std::fs::rename(&path, &backup)?;
                Ok(Loaded { state: State { path, values: Map::new() }, damaged: Some(backup) })
            }
        }
    }

    /// The value of an entry.
    pub fn get(&self, key: &str) -> Option<&Value> {
        self.values.get(key)
    }

    /// Changes an entry and writes the file. Nothing is written if the value is the same. If writing fails, returns the
    /// error, and memory still holds the new value.
    pub fn set(&mut self, key: &str, value: Value) -> io::Result<()> {
        if self.values.get(key) == Some(&value) {
            return Ok(());
        }
        self.values.insert(key.to_owned(), value);
        write_atomic(&self.path, &serde_json::to_vec_pretty(&self.values)?)
    }
}

/// Picks the new name for a damaged file, without overwriting ones kept earlier.
fn backup_path(path: &Path) -> PathBuf {
    (1u32..)
        .map(|n| path.with_extension(format!("damaged-{n}.json")))
        .find(|p| !p.exists())
        .expect("there is always an unused number")
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn values_survive_a_restart() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("state.json");
        let mut s = State::load(&path).unwrap().state;
        assert_eq!(s.get("lang"), None);
        s.set("lang", json!("zh")).unwrap();
        s.set("window", json!({"width": 1200})).unwrap();
        s.set("lang", json!("en")).unwrap();
        let s = State::load(&path).unwrap();
        assert!(s.damaged.is_none());
        assert_eq!(s.state.get("lang"), Some(&json!("en")));
        assert_eq!(s.state.get("window"), Some(&json!({"width": 1200})));
    }

    #[test]
    fn a_damaged_file_is_kept_aside() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("state.json");
        let mut kept = Vec::new();
        for bad in ["{\"lang\": ", "[1, 2]"] {
            std::fs::write(&path, bad).unwrap();
            let mut l = State::load(&path).unwrap();
            let backup = l.damaged.expect("应该报告文件坏了");
            l.state.set("lang", json!("zh")).unwrap();
            assert_eq!(std::fs::read_to_string(&backup).unwrap(), bad);
            kept.push(backup);
        }
        assert_ne!(kept[0], kept[1], "第二次不覆盖第一次留下的");
        assert!(kept[0].exists());
    }

    #[test]
    fn an_unreadable_file_is_an_error() {
        let dir = tempfile::tempdir().unwrap();
        assert!(State::load(dir.path()).is_err(), "是文件夹，读不了");
    }

    #[test]
    fn write_errors_are_reported() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("file"), b"").unwrap();
        let mut s = State { path: dir.path().join("file/state.json"), values: Map::new() };
        assert!(s.set("lang", json!("zh")).is_err());
    }
}
