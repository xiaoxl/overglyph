//! 程序的文件夹，按各系统自己的惯例。改自 bg-kit 的 `folders.rs`，去掉了游戏素材、携带版和搬家。

use std::path::{Path, PathBuf};

const APP: &str = "overglyph";
/// 以前用过的名字，新的在前。
const OLD: [&str; 2] = ["yantai", "triscript"];
/// 程序状态的文件名，在 [`AppDirs::data`] 里。
pub const STATE: &str = "state.json";

/// 程序的文件夹。不保证已经存在。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppDirs {
    /// 用户的设置，用户会手动编辑、也可能同步到别的电脑。
    pub config: PathBuf,
    /// 只对这台电脑有意义的数据：程序状态、恢复文件、日志。
    pub data: PathBuf,
    /// 删了能重建的东西。
    pub cache: PathBuf,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Os {
    Windows,
    Mac,
    Unix,
}

/// 现在这个系统上的文件夹；找不到用户目录时是 `None`。
pub fn app_dirs() -> Option<AppDirs> {
    dirs_named(APP)
}

/// 程序改过名：把旧名字的文件夹搬过来，已经有新的就不动。要在用到这些文件夹以前调用。
pub fn adopt_old() {
    let Some(new) = dirs_named(APP) else { return };
    for old in OLD.into_iter().filter_map(dirs_named) {
        adopt(&old.config, &new.config);
        adopt(&old.data, &new.data);
    }
}

fn adopt(old: &Path, new: &Path) {
    if new.exists() || !old.is_dir() {
        return;
    }
    if let Some(parent) = new.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    // 旧的程序还开着时搬不动，就只抄一份状态；没保存的文件由它自己处理
    if std::fs::rename(old, new).is_err() && old.join(STATE).is_file() && std::fs::create_dir_all(new).is_ok() {
        let _ = std::fs::copy(old.join(STATE), new.join(STATE));
    }
}

fn dirs_named(name: &str) -> Option<AppDirs> {
    let os = if cfg!(windows) {
        Os::Windows
    } else if cfg!(target_os = "macos") {
        Os::Mac
    } else {
        Os::Unix
    };
    app_dirs_in(os, name, |k| std::env::var_os(k).map(PathBuf::from))
}

fn app_dirs_in(os: Os, name: &str, env: impl Fn(&str) -> Option<PathBuf>) -> Option<AppDirs> {
    let var = |k: &str| env(k).filter(|v| !v.as_os_str().is_empty());
    match os {
        Os::Windows => {
            let roaming = var("APPDATA")?;
            let local = var("LOCALAPPDATA").unwrap_or_else(|| roaming.clone()).join(name);
            Some(AppDirs { config: roaming.join(name), data: local.join("data"), cache: local.join("cache") })
        }
        Os::Mac => {
            let lib = var("HOME")?.join("Library");
            let support = lib.join("Application Support").join(name);
            Some(AppDirs { config: support.clone(), data: support.join("data"), cache: lib.join("Caches").join(name) })
        }
        Os::Unix => {
            // XDG 规范：不是绝对路径的值要忽略。
            let xdg = |k: &str, default: &str| {
                var(k).filter(|p| p.is_absolute()).or_else(|| var("HOME").map(|h| h.join(default)))
            };
            Some(AppDirs {
                config: xdg("XDG_CONFIG_HOME", ".config")?.join(name),
                data: xdg("XDG_STATE_HOME", ".local/state")?.join(name),
                cache: xdg("XDG_CACHE_HOME", ".cache")?.join(name),
            })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn windows_keeps_local_data_out_of_the_roaming_profile() {
        let env = |k: &str| match k {
            "APPDATA" => Some(PathBuf::from("/roaming")),
            "LOCALAPPDATA" => Some(PathBuf::from("/local")),
            _ => None,
        };
        let d = app_dirs_in(Os::Windows, APP, env).unwrap();
        assert!(d.config.starts_with("/roaming"));
        assert!(d.data.starts_with("/local") && d.cache.starts_with("/local"));
        assert_ne!(d.data, d.cache);
    }

    #[cfg(unix)]
    #[test]
    fn unix_ignores_empty_and_relative_variables() {
        let env = |k: &str| match k {
            "HOME" => Some(PathBuf::from("/home/me")),
            "XDG_CONFIG_HOME" => Some(PathBuf::new()),
            "XDG_CACHE_HOME" => Some(PathBuf::from("relative")),
            "XDG_STATE_HOME" => Some(PathBuf::from("/state")),
            _ => None,
        };
        let d = app_dirs_in(Os::Unix, APP, env).unwrap();
        assert_eq!(d.config, PathBuf::from("/home/me/.config/overglyph"));
        assert_eq!(d.cache, PathBuf::from("/home/me/.cache/overglyph"));
        assert_eq!(d.data, PathBuf::from("/state/overglyph"));
    }

    #[test]
    fn takes_over_the_old_folder_once() {
        let dir = tempfile::tempdir().unwrap();
        let (old, new) = (dir.path().join("old/data"), dir.path().join("new/data"));
        adopt(&old, &new);
        assert!(!new.exists(), "没有旧的就什么也不做");
        std::fs::create_dir_all(old.join("recovery")).unwrap();
        std::fs::write(old.join(STATE), "1").unwrap();
        adopt(&old, &new);
        assert_eq!(std::fs::read_to_string(new.join(STATE)).unwrap(), "1");
        assert!(new.join("recovery").is_dir() && !old.exists());
        std::fs::create_dir_all(&old).unwrap();
        std::fs::write(old.join(STATE), "2").unwrap();
        adopt(&old, &new);
        assert_eq!(std::fs::read_to_string(new.join(STATE)).unwrap(), "1", "不覆盖新的");
    }

    #[test]
    fn no_home_means_no_folders() {
        for os in [Os::Windows, Os::Mac, Os::Unix] {
            assert_eq!(app_dirs_in(os, APP, |_| None), None);
        }
    }
}
