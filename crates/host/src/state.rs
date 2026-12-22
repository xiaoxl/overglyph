//! 程序自己记的状态（窗口大小、最近打开的文件、界面语言），一个 JSON 对象。用户手写的设置不在这里，那是 TOML。
//!
//! 改自 bg-kit 的 `storage.rs` 里的 `setting`、`set_setting`。原版忽略写入错误，文件坏了就当成空的重写；
//! 这里写入错误交给调用方，坏文件先改名留下。

use std::io;
use std::path::{Path, PathBuf};

use serde_json::{Map, Value};

use crate::files::write_atomic;

/// 程序状态。读一次放在内存里，改了马上写回文件。
#[derive(Debug)]
pub struct State {
    path: PathBuf,
    values: Map<String, Value>,
}

/// [`State::load`] 的结果。
#[derive(Debug)]
pub struct Loaded {
    /// 读到的状态；文件不存在或内容坏了时是空的。
    pub state: State,
    /// 文件内容坏了：原文件改名后放在这里，应该告诉用户。
    pub damaged: Option<PathBuf>,
}

impl State {
    /// 读状态文件。文件不存在不算错；读不了（例如没有权限）返回错误，这时不能当成空的，否则下次写会丢掉原来的内容。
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

    /// 一项的值。
    pub fn get(&self, key: &str) -> Option<&Value> {
        self.values.get(key)
    }

    /// 改一项并写回文件。值没有变就不写。写不进去时返回错误，内存里仍然是新的值。
    pub fn set(&mut self, key: &str, value: Value) -> io::Result<()> {
        if self.values.get(key) == Some(&value) {
            return Ok(());
        }
        self.values.insert(key.to_owned(), value);
        write_atomic(&self.path, &serde_json::to_vec_pretty(&self.values)?)
    }
}

/// 坏文件改成什么名字：不覆盖以前留下的。
fn backup_path(path: &Path) -> PathBuf {
    (1u32..).map(|n| path.with_extension(format!("damaged-{n}.json"))).find(|p| !p.exists()).expect("总有没用过的编号")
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
