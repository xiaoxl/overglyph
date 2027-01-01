//! Crash recovery: unsaved content is written periodically to the app's own folder and found again on the next start.
//!
//! Each run uses its own folder and locks the `lock` file in it. If an old folder can be locked at startup, that run is
//! gone, and whatever is left in the folder was never saved. A folder that cannot be locked belongs to another running
//! instance and must not be touched.

use std::fs::{File, OpenOptions, TryLockError};
use std::io;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use crate::file::{Format, Stamp};

/// One piece of unsaved content.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Draft {
    /// The original file; `None` for a new file that was never saved.
    pub path: Option<PathBuf>,
    /// The content.
    pub text: String,
    /// The encoding and line endings to save with.
    pub format: Format,
    /// What the file looked like before the edits, used after recovery to notice that someone else has changed it.
    pub stamp: Option<Stamp>,
}

/// The recovery folder of this run.
#[derive(Debug)]
pub struct Recovery {
    dir: PathBuf,
    /// Locked for as long as it is open; the system releases it however the program exits.
    _lock: File,
}

/// Content left behind by an earlier run.
#[derive(Debug)]
pub struct Orphan {
    /// The content that could be read.
    pub drafts: Vec<Draft>,
    /// The number of files that could not be read. They are left where they are.
    pub damaged: usize,
    dir: PathBuf,
    lock: File,
}

impl Recovery {
    /// Creates the folder for this run under `root` and finds content left by earlier runs.
    pub fn open(root: &Path) -> io::Result<(Recovery, Vec<Orphan>)> {
        std::fs::create_dir_all(root)?;
        let mut orphans = vec![];
        for entry in std::fs::read_dir(root)?.filter_map(Result::ok) {
            // No lock file: another instance has just created the folder and not locked it yet; skip it this time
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
        // Lock first, then rename to the final name, so other instances never see an unlocked lock file
        let pending = dir.join("lock.new");
        let lock = File::create_new(&pending)?;
        lock.lock()?;
        std::fs::rename(&pending, dir.join("lock"))?;
        Ok((Recovery { dir, _lock: lock }, orphans))
    }

    /// Writes one piece of content, replacing the previous one with the same id.
    pub fn write(&self, id: u64, draft: &Draft) -> io::Result<()> {
        host::files::write_atomic(&self.file(id), &serde_json::to_vec(draft)?)
    }

    /// Saved or discarded, so there is nothing left to recover.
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

    /// Deletes the old folder once its content is stored in the new recovery folder. Keeps it if some files could not
    /// be read.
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

        // Another instance must not take it while this one is running
        let (other, orphans) = Recovery::open(root.path()).unwrap();
        assert!(orphans.is_empty());
        drop(other);

        drop(run);
        let (_run, orphans) = Recovery::open(root.path()).unwrap();
        let found: Vec<_> = orphans.iter().flat_map(|o| o.drafts.clone()).collect();
        assert_eq!(found, [draft("新")]);

        // Until it has been dealt with, other instances must not recover it a second time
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
