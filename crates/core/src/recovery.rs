//! 崩溃恢复：没保存的内容定期写到程序自己的文件夹，下次启动时找回来。
//!
//! 每次运行用一个单独的文件夹并锁住其中的 `lock`。启动时锁得住的旧文件夹，说明那次运行已经不在了，
//! 里面剩下的就是没来得及保存的内容；锁不住的属于另一个正在运行的程序，不能动。

use std::fs::{File, OpenOptions, TryLockError};
use std::io;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use crate::file::{Format, Stamp};

/// 一份没保存的内容。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Draft {
    /// 原来的文件；没存过盘的新文件是 `None`。
    pub path: Option<PathBuf>,
    /// 内容。
    pub text: String,
    /// 保存时用的编码和换行。
    pub format: Format,
    /// 改之前文件的样子，恢复后据此发现文件又被别人改过。
    pub stamp: Option<Stamp>,
}

/// 这次运行的恢复文件夹。
#[derive(Debug)]
pub struct Recovery {
    dir: PathBuf,
    /// 开着就锁着；程序不管怎么退出，系统都会放开。
    _lock: File,
}

/// 以前某次运行留下的内容。
#[derive(Debug)]
pub struct Orphan {
    /// 能读出来的内容。
    pub drafts: Vec<Draft>,
    /// 读不出来的文件数。这些文件会留在原处。
    pub damaged: usize,
    dir: PathBuf,
    lock: File,
}

impl Recovery {
    /// 在 `root` 下建这次运行的文件夹，并找出以前留下的内容。
    pub fn open(root: &Path) -> io::Result<(Recovery, Vec<Orphan>)> {
        std::fs::create_dir_all(root)?;
        let mut orphans = vec![];
        for entry in std::fs::read_dir(root)?.filter_map(Result::ok) {
            // 没有 lock 的是别的程序刚建好、还没来得及锁的，这次不管
            let Ok(lock) = OpenOptions::new().write(true).open(entry.path().join("lock")) else { continue };
            match lock.try_lock() {
                Ok(()) => orphans.push(Orphan::read(entry.path(), lock)?),
                Err(TryLockError::WouldBlock) => {}
                Err(TryLockError::Error(e)) => return Err(e),
            }
        }

        let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_nanos();
        let dir = root.join(format!("{now}-{}", std::process::id()));
        std::fs::create_dir(&dir)?;
        // 先锁好再改成正式的名字，别的程序就不会看到没锁的 lock
        let pending = dir.join("lock.new");
        let lock = File::create_new(&pending)?;
        lock.lock()?;
        std::fs::rename(&pending, dir.join("lock"))?;
        Ok((Recovery { dir, _lock: lock }, orphans))
    }

    /// 写一份内容，覆盖同一个编号以前的。
    pub fn write(&self, id: u64, draft: &Draft) -> io::Result<()> {
        host::files::write_atomic(&self.file(id), &serde_json::to_vec(draft)?)
    }

    /// 已经保存或放弃，不用再恢复。
    pub fn remove(&self, id: u64) -> io::Result<()> {
        match std::fs::remove_file(self.file(id)) {
            Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e),
            _ => Ok(()),
        }
    }

    fn file(&self, id: u64) -> PathBuf {
        self.dir.join(format!("{id}.json"))
    }
}

impl Orphan {
    fn read(dir: PathBuf, lock: File) -> io::Result<Orphan> {
        let (mut drafts, mut damaged) = (vec![], 0);
        let mut files: Vec<_> = std::fs::read_dir(&dir)?.filter_map(Result::ok).map(|e| e.path()).collect();
        files.sort();
        for path in files.iter().filter(|p| p.extension().is_some_and(|e| e == "json")) {
            match std::fs::read(path).ok().and_then(|b| serde_json::from_slice(&b).ok()) {
                Some(draft) => drafts.push(draft),
                None => damaged += 1,
            }
        }
        Ok(Orphan { drafts, damaged, dir, lock })
    }

    /// 内容已经在新的恢复文件夹里存好了，删掉旧的。有读不出来的文件时不删。
    pub fn remove(self) -> io::Result<()> {
        if self.damaged > 0 {
            return Ok(());
        }
        drop(self.lock);
        std::fs::remove_dir_all(&self.dir)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn draft(text: &str) -> Draft {
        Draft { path: Some("论文.tex".into()), text: text.into(), format: Format::default(), stamp: None }
    }

    #[test]
    fn unsaved_text_survives_a_crash() {
        let root = tempfile::tempdir().unwrap();
        let (run, orphans) = Recovery::open(root.path()).unwrap();
        assert!(orphans.is_empty());
        run.write(1, &draft("旧")).unwrap();
        run.write(1, &draft("新")).unwrap();
        run.write(2, &draft("已保存")).unwrap();
        run.remove(2).unwrap();
        run.remove(2).unwrap();

        // 还在运行时，另一个程序不能拿走
        let (other, orphans) = Recovery::open(root.path()).unwrap();
        assert!(orphans.is_empty());
        drop(other);

        drop(run);
        let (_run, orphans) = Recovery::open(root.path()).unwrap();
        let found: Vec<_> = orphans.iter().flat_map(|o| o.drafts.clone()).collect();
        assert_eq!(found, [draft("新")]);

        // 没处理完之前，别的程序也不能重复恢复
        assert!(Recovery::open(root.path()).unwrap().1.is_empty());
        for o in orphans {
            o.remove().unwrap();
        }
        assert!(Recovery::open(root.path()).unwrap().1.iter().all(|o| o.drafts.is_empty()));
    }

    #[test]
    fn damaged_files_are_kept() {
        let root = tempfile::tempdir().unwrap();
        let (run, _) = Recovery::open(root.path()).unwrap();
        run.write(1, &draft("好的")).unwrap();
        let bad = run.dir.join("2.json");
        std::fs::write(&bad, "{").unwrap();
        drop(run);
        let (_run, mut orphans) = Recovery::open(root.path()).unwrap();
        let o = orphans.pop().unwrap();
        assert_eq!((o.drafts.len(), o.damaged), (1, 1));
        o.remove().unwrap();
        assert!(bad.exists());
    }
}
