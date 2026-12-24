//! 编译用的程序该有多急，按用户正在做什么来定：
//!
//! - 正在打字：低，打字优先；
//! - 停下来 1 秒：普通，和别的程序平分处理器；
//! - 等着编译的结果（[`hurry`]）：高一点，尽快做完，最多 15 秒。
//!
//! 只在 Windows 上改优先级，正在运行的也跟着变。别的系统上普通用户降下来就升不回去，所以不改。
//! 固定用低优先级不行：处理器被别的程序占满时，Windows 几乎不让它运行。
//!
//! 整个程序共用一份：用户同时只在一个窗口里打字。

use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU64, Ordering::Relaxed};
use std::sync::{Mutex, OnceLock};
use std::thread::{self, Thread};
use std::time::{Duration, Instant};

/// 停下这么久，就不算在打字。
pub const TYPING: Duration = Duration::from_secs(1);

/// 着急最多这么久，不能一直压着别的程序。
const HURRY: Duration = Duration::from_secs(15);

/// 有多急。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum Level {
    /// 让着别的程序。
    Low,
    /// 和别的程序一样。
    Normal,
    /// 比别的程序先运行。
    High,
}

static LEVEL: AtomicU8 = AtomicU8::new(Level::Normal as u8);
/// 最近一次打字，从 [`since`] 算起的毫秒数加一；0 是没有打过。
static TYPED: AtomicU64 = AtomicU64::new(0);
static HURRIES: Mutex<Vec<(u64, Instant)>> = Mutex::new(vec![]);
static WORKER: OnceLock<Thread> = OnceLock::new();
static REFUSED: AtomicBool = AtomicBool::new(false);

fn since() -> Instant {
    static START: OnceLock<Instant> = OnceLock::new();
    *START.get_or_init(Instant::now)
}

/// 现在有多急。
pub fn level() -> Level {
    match LEVEL.load(Relaxed) {
        0 => Level::Low,
        1 => Level::Normal,
        _ => Level::High,
    }
}

/// 系统不让改优先级。
pub fn refused() -> bool {
    REFUSED.load(Relaxed)
}

/// 用户按了一个键。每次按键都会来，所以不等任何锁。
pub fn typed() {
    let now = u64::try_from(since().elapsed().as_millis()).unwrap_or(u64::MAX - 1);
    TYPED.store(now + 1, Relaxed);
    if level() == Level::Normal {
        wake();
    }
}

/// 还有多久才算停下来；`None`：没有在打字。
fn typing_left() -> Option<Duration> {
    let typed = TYPED.load(Relaxed).checked_sub(1)?;
    (Duration::from_millis(typed) + TYPING).checked_sub(since().elapsed()).filter(|left| !left.is_zero())
}

/// 正在打字。
pub fn is_typing() -> bool {
    typing_left().is_some()
}

/// 用户在等结果。丢掉就不急了。
pub struct Hurry(u64);

/// 从现在起用户在等结果。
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

/// 该有多急，过多久再看。
fn judge() -> (Level, Option<Duration>) {
    let now = Instant::now();
    let hurry = HURRIES.lock().unwrap().iter().filter_map(|(_, end)| end.checked_duration_since(now)).max();
    match (hurry.filter(|left| !left.is_zero()), typing_left()) {
        (Some(left), _) => (Level::High, Some(left)),
        (_, Some(left)) => (Level::Low, Some(left)),
        _ => (Level::Normal, None),
    }
}

/// 改优先级的事都在另一个线程里做。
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

/// 归这里管的程序。丢掉，它和它启动的程序就一起结束；我们崩溃时由系统来收。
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

    /// 都改成现在该有的。
    pub(super) fn apply() {
        ALL.lock().unwrap().retain(|job| job.upgrade().inspect(|job| set(job)).is_some());
    }

    /// 从现在起管着这个程序。
    pub(crate) fn tie(child: &Child) -> Option<Paced> {
        let mut limits = ExtendedLimitInfo::new();
        limits.limit_kill_on_job_close();
        let job = Arc::new(Job::create_with_limit_info(&limits).ok()?);
        job.assign_process(child.as_raw_handle() as isize).ok()?;
        // 占着锁再看有多急，正好这时变了也不会漏掉
        let mut all = ALL.lock().unwrap();
        set(&job);
        all.push(Arc::downgrade(&job));
        Some(Paced(job))
    }
}

/// 整台机器的处理器用了百分之几。两次之间至少隔 0.2 秒才准，第一次总是 0。
#[derive(Default)]
pub struct Load(sysinfo::System);

impl Load {
    /// 从上一次看到现在。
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

    /// 共用一份状态，所以放在一个测试里。
    #[test]
    fn follows_what_the_user_does() {
        assert_eq!(level(), Level::Normal);
        typed();
        assert!(wait(Level::Low, Duration::from_millis(500)) && is_typing());
        // 保存以后接着写，也先把它做完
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
