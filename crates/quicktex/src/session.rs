//! 一份文档反复编译时，记着两次之间要留下的东西。

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use host::process::Cancel;

use crate::naming::Evidence;
use crate::numbers::Known;
use crate::scan::{self, Scan};
use crate::standby::{self, Now, Seen, Source, Standby};
use crate::stops::{self, Deep, Walk};
use crate::{Failure, Job, OUT, Output, latexmk};

/// 等着的引擎这么久没用上，就结束它，把内存让出来。
const REST: Duration = Duration::from_secs(600);

/// 编号和分页一直定不下来时，最多排几遍，再交给 `latexmk`。
const PASSES: usize = 3;

/// 停在改动的地方前面至少这么多行。
const MARGIN: usize = 10;

/// 停在后面能省下这么多时间才值得：它要多占一百多 MB 内存。
const WORTH: Duration = Duration::from_millis(150);

/// 怎么编译。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    /// 能用等着的引擎就用，不能用时和 [`Full`](Mode::Full) 一样。
    Quick,
    /// 总是用 `latexmk` 完整地编译。
    Full,
}

enum State {
    Preparing,
    Ready(Box<Standby>),
    Gone,
}

/// 在另一个线程里准备好、等着用的引擎。
struct Slot {
    state: Arc<(Mutex<State>, Condvar)>,
    cancel: Cancel,
}

impl Slot {
    fn new(prepare: impl FnOnce(&Cancel) -> Option<Standby> + Send + 'static) -> Self {
        let slot = Self { state: Arc::new((Mutex::new(State::Preparing), Condvar::new())), cancel: Cancel::default() };
        let (shared, cancel) = (slot.state.clone(), slot.cancel.clone());
        std::thread::spawn(move || {
            let made = prepare(&cancel);
            let (state, changed) = &*shared;
            let mut now = state.lock().unwrap();
            if !matches!(*now, State::Preparing) {
                // 准备的时候就不要了
                drop(now);
                return;
            }
            *now = made.map_or(State::Gone, |made| State::Ready(Box::new(made)));
            changed.notify_all();
            let (mut now, _) = changed.wait_timeout_while(now, REST, |now| matches!(now, State::Ready(_))).unwrap();
            // 结束程序要等一下，不能占着锁
            let old = std::mem::replace(&mut *now, State::Gone);
            drop(now);
            drop(old);
        });
        slot
    }

    /// 能用就看一看，`wait`：还在准备就等它。
    fn look<R>(&self, wait: bool, look: impl FnOnce(&Standby) -> Option<R>) -> Option<R> {
        let (state, changed) = &*self.state;
        let mut now = state.lock().unwrap();
        while wait && matches!(*now, State::Preparing) {
            now = changed.wait(now).unwrap();
        }
        if let State::Ready(standby) = &*now { look(standby) } else { None }
    }

    fn take(self) -> Option<Standby> {
        let mut now = self.state.0.lock().unwrap();
        let taken = std::mem::replace(&mut *now, State::Gone);
        self.state.1.notify_all();
        if let State::Ready(standby) = taken { Some(*standby) } else { None }
    }

    fn preparing(&self) -> bool {
        matches!(*self.state.0.lock().unwrap(), State::Preparing)
    }
}

impl Drop for Slot {
    fn drop(&mut self) {
        let old = std::mem::replace(&mut *self.state.0.lock().unwrap(), State::Gone);
        self.state.1.notify_all();
        if !matches!(old, State::Gone) {
            // 结束程序要等一下，不能卡住界面
            let cancel = self.cancel.clone();
            std::thread::spawn(move || {
                cancel.cancel();
                drop(old);
            });
        }
    }
}

/// 一份文档。不要了，等着的引擎也就结束了。
pub struct Session {
    job: Job,
    /// 停在正文开头的引擎。
    start: Option<Slot>,
    /// 停在正在写的地方前面的引擎，和它前面有几行。
    deep: Option<(Slot, usize)>,
    /// 参考文献这类由别的程序处理的文件。
    others: Option<Vec<Source>>,
    /// 上次编译的文字。
    texts: HashMap<PathBuf, String>,
    /// 最近改的是第几行。
    edited: Option<usize>,
    /// 上次编译的源码里的编号。
    scan: Option<Arc<Scan>>,
    /// 从头排正文要多久。
    took: Option<Duration>,
}

impl Session {
    /// 还没有编译，也还没有启动任何程序。
    pub fn new(job: Job) -> Self {
        let texts = HashMap::new();
        Self { job, start: None, deep: None, others: None, texts, edited: None, scan: None, took: None }
    }

    /// 编译的是什么。
    pub fn job(&self) -> &Job {
        &self.job
    }

    /// 刚编译成功时调用：真的编号是什么，给 [`Numbers::read`](crate::Numbers::read) 用。
    pub fn evidence(&self) -> Option<Evidence> {
        let files = standby::carried(&self.job.main.with_file_name(OUT)).ok()?;
        Some(Evidence::new(self.scan.as_ref()?, self.job.main.file_stem()?.to_str()?, &files))
    }

    /// 等到提前要准备的都准备好，给测试和测速度用。
    pub fn settle(&self) {
        for slot in self.start.iter().chain(self.deep.iter().map(|(slot, _)| slot)) {
            slot.look(true, |_| Some(()));
        }
    }

    /// 有引擎停在正在写的地方前面，现在就能用。
    pub fn is_near(&self) -> bool {
        let Some(now) = self.now(self.scan.clone()) else { return false };
        self.deep.as_ref().is_some_and(|(slot, _)| slot.look(false, |standby| standby.fits(&self.job, &now)).is_some())
    }

    /// 编译，直到完成。每有一个结果就调用 `each`，最后一个的 [`last`](Output::last) 是真的。
    ///
    /// `keep`：完成以后让引擎提前读好宏包，等着下一次。
    pub fn build(
        &mut self,
        mode: Mode,
        keep: bool,
        cancel: &Cancel,
        each: &mut dyn FnMut(Output),
    ) -> Result<(), Failure> {
        // 准备下一个引擎时，源文件可能又改了，所以现在就看好
        let walk = stops::walk(&self.job.main);
        let text = std::fs::read(&self.job.main).map_err(Failure::Io)?;
        let seen = Arc::new(Seen { text, scan: scan::scan(&self.job.main).map(Arc::new) });
        if let Some(walk) = &walk {
            self.edited = walk.edited(&self.texts).or(self.edited.filter(|line| *line < walk.len()));
            self.texts = walk.files.iter().cloned().collect();
        }
        let done = mode == Mode::Quick && self.quick(&seen, keep, cancel, each)?;
        if !done {
            let output = latexmk::run(&self.job, cancel)?;
            self.others = if output.ok { standby::others(&self.job) } else { None };
            each(output);
        }
        self.scan = seen.scan.clone();
        if keep && latexmk::is_plain(&self.job) {
            self.wait(walk, &seen);
        } else {
            (self.start, self.deep) = (None, None);
        }
        Ok(())
    }

    /// 现在的情况；`scan` 是输出文件夹里的那一遍用的源码。
    fn now(&self, scan: Option<Arc<Scan>>) -> Option<Now> {
        let files = standby::carried(&self.job.main.with_file_name(OUT)).ok()?;
        let stem = self.job.main.file_stem()?.to_str()?;
        let guess = Known::new(scan, stem, &files).guess(&self.job.main);
        Some(Now { files, guess })
    }

    /// 让等着的引擎来排，返回是不是全部完成了。
    fn quick(
        &mut self,
        seen: &Arc<Seen>,
        keep: bool,
        cancel: &Cancel,
        each: &mut dyn FnMut(Output),
    ) -> Result<bool, Failure> {
        if !latexmk::is_plain(&self.job) {
            return Ok(false);
        }
        let mut scan = self.scan.clone();
        for _ in 0..PASSES {
            let Some(now) = self.now(scan) else { return Ok(false) };
            let fits = |standby: &Standby| standby.fits(&self.job, &now);
            // 停在后面的还没准备好就不等了，用停在开头的
            let deep = self.deep.as_ref().and_then(|(slot, _)| slot.look(false, fits));
            let start = || self.start.as_ref().and_then(|slot| slot.look(true, fits));
            let (slot, plan) = if let Some(plan) = deep {
                (self.deep.take().map(|(slot, _)| slot), plan)
            } else if let Some(plan) = start() {
                (self.start.take(), plan)
            } else {
                return Ok(false);
            };
            let Some(standby) = slot.and_then(Slot::take) else { return Ok(false) };
            let (at_start, begun) = (standby.at_start(), Instant::now());
            if at_start && keep {
                // 现在就准备下一个，要补一遍时正好用上
                self.start = self.prepare(seen, None, now.files.clone());
            }
            let made = match standby.finish(plan, &now, cancel) {
                Ok(Some(made)) => made,
                Err(host::process::Failure::Cancelled) => return Err(Failure::Cancelled),
                // 不管什么原因，正常编译时会再遇到，由它来说
                Ok(None) | Err(_) => return Ok(false),
            };
            if at_start {
                self.took = Some(begun.elapsed());
            }
            let last = made.output.last;
            each(made.output);
            if last || !made.again {
                return Ok(last);
            }
            scan = seen.scan.clone();
        }
        Ok(false)
    }

    /// 在后台准备一个引擎。
    fn prepare(&self, seen: &Arc<Seen>, deep: Option<Deep>, given: HashMap<PathBuf, Vec<u8>>) -> Option<Slot> {
        let (job, others, seen) = (self.job.clone(), self.others.clone()?, seen.clone());
        Some(Slot::new(move |cancel| Standby::prepare(&job, &seen, deep, given, others, cancel).ok().flatten()))
    }

    /// 准备下一次要用的引擎；还能用的就留着。
    fn wait(&mut self, walk: Option<Walk>, seen: &Arc<Seen>) {
        let Some(now) = self.now(seen.scan.clone()).filter(|_| self.others.is_some()) else {
            return (self.start, self.deep) = (None, None);
        };
        let usable = |slot: &Slot| slot.look(true, |standby| standby.fits(&self.job, &now)).is_some();
        if !self.start.as_ref().is_some_and(usable) {
            self.start = self.prepare(seen, None, now.files.clone());
        }
        let deep = self.edited.zip(walk).and_then(|(line, walk)| {
            let stop = walk.before(line, MARGIN)?.clone();
            let saves = self.took?.mul_f64(stop.at as f64 / walk.len().max(1) as f64);
            (saves >= WORTH).then(|| walk.read_until(stop))
        });
        let Some(deep) = deep else { return self.deep = None };
        let near = |at: usize| at <= deep.stop.at && deep.stop.at - at < 200;
        let keep = self.deep.as_ref().is_some_and(|(slot, at)| {
            near(*at) && !slot.preparing() && slot.look(false, |standby| standby.fits(&self.job, &now)).is_some()
        });
        if !keep {
            let at = deep.stop.at;
            self.deep = self.prepare(seen, Some(deep), now.files).map(|slot| (slot, at));
        }
    }
}
