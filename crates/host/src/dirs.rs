//! The app's folders, following the conventions of each system. Adapted from `folders.rs` in bg-kit, without game
//! assets, the portable version and relocation.

use std::path::{Path, PathBuf};

const APP: &str = "overglyph";
/// Names used in the past, newest first.
const OLD: [&str; 2] = ["yantai", "triscript"];
/// The name of the app state file, in [`AppDirs::data`].
pub const STATE: &str = "state.json";

/// The app's folders. They are not guaranteed to exist.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppDirs {
    /// The user's settings, which they may edit by hand or sync to other computers.
    pub config: PathBuf,
    /// Data that only makes sense on this computer: app state, recovery files and logs.
    pub data: PathBuf,
    /// Things that can be rebuilt if deleted.
    pub cache: PathBuf,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Os {
    Windows,
    Mac,
    Unix,
}

/// Returns the folders on the current system; `None` if the home directory cannot be found.
pub fn app_dirs() -> Option<AppDirs> {
    dirs_named(APP)
}

/// The app has been renamed: moves the folders with the old name over, unless new ones already exist. Call this before
/// using any of these folders.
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
    // The folder cannot be moved while the old app is still open, so copy only the state; the old app takes care of its
    // unsaved files itself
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
            // XDG specification: values that are not absolute paths must be ignored.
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
