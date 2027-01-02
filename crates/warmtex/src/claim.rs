//! Keeps programs out of each other's way when several have the same document open, such as two editors.
//!
//! Two files in our folder are locked; the system releases them when a program ends, however that happens:
//!
//! - `.owner`: whoever holds it has the standby engines. The others let `latexmk` build, so the memory isn't used
//!   twice. It is held as long as there are engines, so it passes on when they end.
//! - `.busy`: held while something is written to the output folder. It also says who did that last, so that the others
//!   notice when what they remember is out of date.
//!
//! Some network drives can't lock files; there everyone goes ahead, as if they were alone.

use std::fs::{self, File, TryLockError};
use std::io::{Read as _, Seek as _, Write as _};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Weak};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use runner::process::Cancel;

use crate::notes::note;
use crate::{Failure, Job};

/// The right to have standby engines; given back when the last one is dropped.
pub(crate) struct Owner(#[allow(dead_code)] Option<File>);

/// Nobody else writes to the output folder until this is dropped.
pub(crate) struct Busy {
    _file: Option<File>,
    /// Someone else wrote there since this session last did.
    pub other: bool,
}

pub(crate) struct Claim {
    folder: PathBuf,
    stem: String,
    /// Who we are.
    id: String,
    owner: Weak<Owner>,
    /// Who wrote last, as far as we know.
    last: Option<String>,
}

fn open(path: PathBuf) -> Option<File> {
    File::options().read(true).write(true).create(true).truncate(false).open(path).ok()
}

impl Claim {
    pub fn new(job: &Job) -> Self {
        static COUNT: AtomicU32 = AtomicU32::new(0);
        let time = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_nanos();
        let id = format!("{}-{}-{time}", std::process::id(), COUNT.fetch_add(1, Ordering::Relaxed));
        let stem = job.main.file_stem().unwrap_or_default().to_string_lossy().into_owned();
        Self { folder: job.private(), stem, id, owner: Weak::new(), last: None }
    }

    fn path(&self, end: &str) -> PathBuf {
        self.folder.join(format!("{}.{end}", self.stem))
    }

    /// The right to have standby engines. `None`: someone else has it.
    pub fn own(&mut self) -> Option<Arc<Owner>> {
        if let Some(owner) = self.held() {
            return Some(owner);
        }
        make(&self.folder);
        let file = open(self.path("owner"));
        let file = match file.as_ref().map(File::try_lock) {
            Some(Ok(())) => file,
            Some(Err(TryLockError::WouldBlock)) => return None,
            _ => None,
        };
        let owner = Arc::new(Owner(file));
        self.owner = Arc::downgrade(&owner);
        Some(owner)
    }

    /// The same if we have it already.
    pub fn held(&self) -> Option<Arc<Owner>> {
        self.owner.upgrade()
    }

    /// Whether someone else has the standby engines now. Creates nothing.
    pub fn is_taken(&self) -> bool {
        let other = || File::options().read(true).write(true).open(self.path("owner")).ok();
        self.held().is_none() && other().is_some_and(|file| matches!(file.try_lock(), Err(TryLockError::WouldBlock)))
    }

    /// What we are about to remember is what the last one left.
    pub fn catch_up(&mut self) {
        if self.last.is_none() {
            self.last = fs::read_to_string(self.path("busy")).ok();
        }
    }

    /// Waits until nobody else writes to the output folder.
    pub fn busy(&mut self, cancel: &Cancel) -> Result<Busy, Failure> {
        make(&self.folder);
        let Some(mut file) = open(self.path("busy")) else { return Ok(Busy { _file: None, other: false }) };
        let mut waits = false;
        loop {
            match file.try_lock() {
                Ok(()) => break,
                Err(TryLockError::WouldBlock) => {}
                Err(TryLockError::Error(_)) => return Ok(Busy { _file: None, other: false }),
            }
            if cancel.cancelled() {
                return Err(Failure::Cancelled);
            }
            if !std::mem::replace(&mut waits, true) {
                note("another window or program is building this document; waiting");
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        let mut last = String::new();
        let _ = file.read_to_string(&mut last);
        let other = self.last.as_ref().is_some_and(|known| *known != last);
        if last != self.id {
            let _ = file.set_len(0).and_then(|()| file.rewind()).and_then(|()| file.write_all(self.id.as_bytes()));
        }
        self.last = Some(self.id.clone());
        Ok(Busy { _file: Some(file), other })
    }
}

/// Creates our folder, and keeps Git from seeing it.
pub(crate) fn make(folder: &std::path::Path) {
    let ignore = folder.join(".gitignore");
    if !ignore.exists() && fs::create_dir_all(folder).is_ok() {
        let _ = fs::write(ignore, "*\n");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_one_has_the_engines() {
        let dir = tempfile::tempdir().unwrap();
        let job = Job::new(dir.path().join("a.tex"), None);
        let (mut one, mut two) = (Claim::new(&job), Claim::new(&job));
        assert!(!one.is_taken() && !job.folder().exists(), "only looking creates nothing");
        let owner = one.own().unwrap();
        assert!(two.own().is_none() && two.is_taken() && !one.is_taken());
        let again = one.own().unwrap();
        drop(owner);
        assert!(two.is_taken(), "an engine is still there");
        drop(again);
        assert!(!two.is_taken() && two.own().is_some());
        // Another document in the same folder
        let mut other = Claim::new(&Job::new(dir.path().join("b.tex"), None));
        let _owner = one.own().unwrap();
        assert!(other.own().is_some());
    }

    #[test]
    fn notices_that_someone_else_was_there() {
        let dir = tempfile::tempdir().unwrap();
        let job = Job::new(dir.path().join("a.tex"), None);
        let (mut one, mut two) = (Claim::new(&job), Claim::new(&job));
        let cancel = Cancel::default();
        assert!(!one.busy(&cancel).unwrap().other);
        assert!(!one.busy(&cancel).unwrap().other);
        two.catch_up();
        let busy = two.busy(&cancel).unwrap();
        assert!(!busy.other);
        cancel.cancel();
        assert!(matches!(one.busy(&cancel), Err(Failure::Cancelled)), "it has to wait");
        drop(busy);
        let cancel = Cancel::default();
        assert!(one.busy(&cancel).unwrap().other);
        assert!(!one.busy(&cancel).unwrap().other);
        assert!(two.busy(&cancel).unwrap().other);
    }
}
