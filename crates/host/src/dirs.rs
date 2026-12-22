//! 程序的文件夹，按各系统自己的惯例。改自 bg-kit 的 `folders.rs`，去掉了游戏素材、携带版和搬家。

use std::path::PathBuf;

const APP: &str = "triscript";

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
    let os = if cfg!(windows) {
        Os::Windows
    } else if cfg!(target_os = "macos") {
        Os::Mac
    } else {
        Os::Unix
    };
    app_dirs_in(os, |k| std::env::var_os(k).map(PathBuf::from))
}

fn app_dirs_in(os: Os, env: impl Fn(&str) -> Option<PathBuf>) -> Option<AppDirs> {
    let var = |k: &str| env(k).filter(|v| !v.as_os_str().is_empty());
    match os {
        Os::Windows => {
            let roaming = var("APPDATA")?;
            let local = var("LOCALAPPDATA").unwrap_or_else(|| roaming.clone()).join(APP);
            Some(AppDirs { config: roaming.join(APP), data: local.join("data"), cache: local.join("cache") })
        }
        Os::Mac => {
            let lib = var("HOME")?.join("Library");
            let support = lib.join("Application Support").join(APP);
            Some(AppDirs { config: support.clone(), data: support.join("data"), cache: lib.join("Caches").join(APP) })
        }
        Os::Unix => {
            // XDG 规范：不是绝对路径的值要忽略。
            let xdg = |k: &str, default: &str| {
                var(k).filter(|p| p.is_absolute()).or_else(|| var("HOME").map(|h| h.join(default)))
            };
            Some(AppDirs {
                config: xdg("XDG_CONFIG_HOME", ".config")?.join(APP),
                data: xdg("XDG_STATE_HOME", ".local/state")?.join(APP),
                cache: xdg("XDG_CACHE_HOME", ".cache")?.join(APP),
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
        let d = app_dirs_in(Os::Windows, env).unwrap();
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
        let d = app_dirs_in(Os::Unix, env).unwrap();
        assert_eq!(d.config, PathBuf::from("/home/me/.config/triscript"));
        assert_eq!(d.cache, PathBuf::from("/home/me/.cache/triscript"));
        assert_eq!(d.data, PathBuf::from("/state/triscript"));
    }

    #[test]
    fn no_home_means_no_folders() {
        for os in [Os::Windows, Os::Mac, Os::Unix] {
            assert_eq!(app_dirs_in(os, |_| None), None);
        }
    }
}
