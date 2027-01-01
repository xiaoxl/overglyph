//! Watches folders and notifies when something in them changes.

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use async_channel::Receiver;
use notify::{EventKind, RecommendedWatcher, RecursiveMode, Watcher as _};

/// Watches some folders, not including their subfolders.
pub struct Watch {
    watcher: RecommendedWatcher,
    dirs: HashSet<PathBuf>,
}

impl Watch {
    /// Starts without watching any folder. An empty message arrives when something changes. `None` if the system does
    /// not support it.
    pub fn start() -> Option<(Watch, Receiver<()>)> {
        // We don't need to know which one, so keep only one unhandled message
        let (send, changes) = async_channel::bounded(1);
        let watcher = notify::recommended_watcher(move |event: notify::Result<notify::Event>| {
            // Our own reads generate events too
            if !event.is_ok_and(|event| matches!(event.kind, EventKind::Access(_))) {
                let _ = send.try_send(());
            }
        });
        Some((Watch { watcher: watcher.ok()?, dirs: HashSet::new() }, changes))
    }

    /// Switches to watching these. Folders that can't be watched (such as network locations) are skipped; we look again
    /// when the user switches back to the window.
    pub fn set(&mut self, dirs: HashSet<PathBuf>) {
        for old in self.dirs.difference(&dirs) {
            let _ = self.watcher.unwatch(old);
        }
        for new in dirs.difference(&self.dirs) {
            let _ = self.watcher.watch(new, RecursiveMode::NonRecursive);
        }
        self.dirs = dirs;
    }

    /// Stops watching `root` and everything inside it. On Windows it can't be renamed until it is released.
    pub fn release(&mut self, root: &Path) {
        let kept = self.dirs.iter().filter(|dir| !dir.starts_with(root)).cloned().collect();
        self.set(kept);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tells_about_changes() {
        let dir = tempfile::tempdir().unwrap();
        let (mut watch, changes) = Watch::start().unwrap();
        watch.set([dir.path().to_owned()].into());
        std::fs::write(dir.path().join("a"), "").unwrap();
        changes.recv_blocking().unwrap();
        std::thread::sleep(std::time::Duration::from_millis(200));
        while changes.try_recv().is_ok() {}
        watch.release(dir.path());
        std::fs::write(dir.path().join("b"), "").unwrap();
        std::thread::sleep(std::time::Duration::from_millis(200));
        assert!(changes.try_recv().is_err());
    }
}
