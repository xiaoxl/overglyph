//! How urgent the programs used for building are, depending on what the user is doing:
//!
//! - typing: low, typing comes first;
//! - paused for 1 second: normal, sharing the processor equally with other programs;
//! - waiting for the result of a build ([`hurry`]): a bit higher, to finish as soon as possible, for at most 15
//!   seconds.
//!
//! Priorities are changed only on Windows, including those of programs already running. On other systems a normal user
//! cannot raise a priority again after lowering it, so it is left alone. A fixed low priority does not work: when other
//! programs fill the processor, Windows hardly lets it run.
//!
//! The whole app shares one state, since the user types in only one window at a time.

use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU64, Ordering::Relaxed};
use std::sync::{Mutex, OnceLock};
use std::thread::{self, Thread};
use std::time::{Duration, Instant};

/// After a pause this long, the user no longer counts as typing.
pub const TYPING: Duration = Duration::from_secs(1);

/// The longest a hurry lasts, so that other programs are not held back forever.
const HURRY: Duration = Duration::from_secs(15);

/// How urgent it is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum Level {
    /// Gives way to other programs.
    Low,
    /// Same as other programs.
    Normal,
    /// Runs ahead of other programs.
    High,
}

static LEVEL: AtomicU8 = AtomicU8::new(Level::Normal as u8);
/// The last keystroke, in milliseconds as counted by [`since`], plus one; 0 means none yet.
static TYPED: AtomicU64 = AtomicU64::new(0);
static HURRIES: Mutex<Vec<(u64, Instant)>> = Mutex::new(vec![]);
static WORKER: OnceLock<Thread> = OnceLock::new();
static REFUSED: AtomicBool = AtomicBool::new(false);

fn since() -> Instant {
    static START: OnceLock<Instant> = OnceLock::new();
    *START.get_or_init(Instant::now)
}

/// Returns how urgent it is now.
pub fn level() -> Level {
    match LEVEL.load(Relaxed) {
        0 => Level::Low,
        1 => Level::Normal,
        _ => Level::High,
    }
}

/// Returns whether the system refused to change a priority.
pub fn refused() -> bool {
    REFUSED.load(Relaxed)
}

/// The user pressed a key. Called on every keystroke, so it never waits for a lock.
pub fn typed() {
    let now = u64::try_from(since().elapsed().as_millis()).unwrap_or(u64::MAX - 1);
    TYPED.store(now + 1, Relaxed);
    if level() == Level::Normal {
        wake();
    }
}

/// Returns how long until typing counts as paused; `None` if the user is not typing.
fn typing_left() -> Option<Duration> {
    let typed = TYPED.load(Relaxed).checked_sub(1)?;
    (Duration::from_millis(typed) + TYPING).checked_sub(since().elapsed()).filter(|left| !left.is_zero())
}

/// Returns whether the user is typing.
pub fn is_typing() -> bool {
    typing_left().is_some()
}

/// The user is waiting for a result. Dropping this ends the hurry.
pub struct Hurry(u64);

/// From now on the user is waiting for a result.
pub fn hurry() -> Hurry {
    static COUNT: AtomicU64 = AtomicU64::new(0);
    let id = COUNT.fetch_add(1, Relaxed);
    HURRIES.lock().unwrap().push((id, Instant::now() + HURRY));
    wake();
    Hurry(id)
}

impl Drop for Hurry {
    fn drop(&mut self) {
        HURRIES.lock().unwrap().retain(|(id, _)| *id != self.0);
        wake();
    }
}

/// Returns how urgent it should be, and when to look again.
fn judge() -> (Level, Option<Duration>) {
    let now = Instant::now();
    let hurry = HURRIES.lock().unwrap().iter().filter_map(|(_, end)| end.checked_duration_since(now)).max();
    match (hurry.filter(|left| !left.is_zero()), typing_left()) {
        (Some(left), _) => (Level::High, Some(left)),
        (_, Some(left)) => (Level::Low, Some(left)),
        _ => (Level::Normal, None),
    }
}

/// All priority changes are made on another thread.
fn wake() {
    let worker = WORKER.get_or_init(|| {
        let run = || {
            loop {
                let (level, left) = judge();
                if LEVEL.swap(level as u8, Relaxed) != level as u8 {
                    #[cfg(windows)]
                    jobs::apply();
                }
                match left {
                    Some(left) => thread::park_timeout(left + Duration::from_millis(5)),
                    None => thread::park(),
                }
            }
        };
        thread::Builder::new().name("urgency".into()).spawn(run).unwrap().thread().clone()
    });
    worker.unpark();
}

/// A program managed here. Dropping this ends it together with the programs it started; if we crash, the system cleans
/// up.
#[cfg(windows)]
pub(crate) use jobs::{Paced, tie};

#[cfg(windows)]
mod jobs {
    use std::os::windows::io::AsRawHandle as _;
    use std::process::Child;
    use std::sync::{Arc, Mutex, Weak};

    use win32job::{ExtendedLimitInfo, Job, PriorityClass};

    use super::{Level, REFUSED, Relaxed, level};

    static ALL: Mutex<Vec<Weak<Job>>> = Mutex::new(vec![]);

    pub(crate) struct Paced(#[allow(dead_code)] Arc<Job>);

    fn limits(level: Level) -> ExtendedLimitInfo {
        let mut limits = ExtendedLimitInfo::new();
        limits.limit_kill_on_job_close().limit_priority_class(match level {
            Level::Low => PriorityClass::BelowNormal,
            Level::Normal => PriorityClass::Normal,
            Level::High => PriorityClass::AboveNormal,
        });
        limits
    }

    fn set(job: &Job) {
        REFUSED.store(job.set_extended_limit_info(&limits(level())).is_err(), Relaxed);
    }

    /// Sets all of them to the level they should have now.
    pub(super) fn apply() {
        ALL.lock().unwrap().retain(|job| job.upgrade().inspect(|job| set(job)).is_some());
    }

    /// Manages this program from now on.
    pub(crate) fn tie(child: &Child) -> Option<Paced> {
        let mut limits = ExtendedLimitInfo::new();
        limits.limit_kill_on_job_close();
        let job = Arc::new(Job::create_with_limit_info(&limits).ok()?);
        job.assign_process(child.as_raw_handle() as isize).ok()?;
        // Look at the level while holding the lock, so that a change at this very moment is not missed
        let mut all = ALL.lock().unwrap();
        set(&job);
        all.push(Arc::downgrade(&job));
        Some(Paced(job))
    }
}

/// The processor usage of the whole machine in percent. Only accurate when two looks are at least 0.2 seconds apart;
/// the first is always 0.
#[derive(Default)]
pub struct Load(sysinfo::System);

impl Load {
    /// Returns the usage since the last look.
    pub fn look(&mut self) -> f32 {
        self.0.refresh_cpu_usage();
        self.0.global_cpu_usage()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn wait(want: Level, most: Duration) -> bool {
        let begun = Instant::now();
        while begun.elapsed() < most {
            if level() == want {
                return true;
            }
            thread::sleep(Duration::from_millis(10));
        }
        false
    }

    /// They share one state, so they are in one test.
    #[test]
    fn follows_what_the_user_does() {
        assert_eq!(level(), Level::Normal);
        typed();
        assert!(wait(Level::Low, Duration::from_millis(500)) && is_typing());
        // Typing on after a save still finishes that build first
        let hurry = hurry();
        assert!(wait(Level::High, Duration::from_millis(500)));
        typed();
        thread::sleep(Duration::from_millis(100));
        assert_eq!(level(), Level::High);
        drop(hurry);
        assert!(wait(Level::Low, Duration::from_millis(500)));
        assert!(wait(Level::Normal, Duration::from_secs(3)) && !is_typing());
        assert!(!refused());
    }
}
