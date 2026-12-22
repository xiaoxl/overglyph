//! 盯着文件夹，里面有变化时通知。

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use async_channel::Receiver;
use notify::{EventKind, RecommendedWatcher, RecursiveMode, Watcher as _};

/// 盯着一些文件夹，不含它们的子文件夹。
pub struct Watch {
    watcher: RecommendedWatcher,
    dirs: HashSet<PathBuf>,
}

impl Watch {
    /// 还没有盯任何文件夹。有变化时，收到一个空的消息。系统不支持时是 `None`。
    pub fn start() -> Option<(Watch, Receiver<()>)> {
        // 不用知道是哪个，所以只留一个没处理的消息
        let (send, changes) = async_channel::bounded(1);
        let watcher = notify::recommended_watcher(move |event: notify::Result<notify::Event>| {
            // 我们自己读文件也会产生事件
            if !event.is_ok_and(|event| matches!(event.kind, EventKind::Access(_))) {
                let _ = send.try_send(());
            }
        });
        Some((Watch { watcher: watcher.ok()?, dirs: HashSet::new() }, changes))
    }

    /// 换成盯着这些。盯不了的（例如网络位置）就算了，切回窗口时还会再看。
    pub fn set(&mut self, dirs: HashSet<PathBuf>) {
        for old in self.dirs.difference(&dirs) {
            let _ = self.watcher.unwatch(old);
        }
        for new in dirs.difference(&self.dirs) {
            let _ = self.watcher.watch(new, RecursiveMode::NonRecursive);
        }
        self.dirs = dirs;
    }

    /// 不再盯 `root` 和里面的。Windows 上不放开就不能给它改名。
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
