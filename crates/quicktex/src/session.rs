//! 一份文档反复编译时，记着两次之间要留下的东西。

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant, SystemTime};

use host::process::Cancel;

use crate::naming::Evidence;
use crate::numbers::{self, Known};
use crate::outside::{Others, Tool};
use crate::scan::{self, Scan};
use crate::standby::{self, Made, Now, Seen, Standby};
use crate::stops::{self, Deep, Walk};
use crate::texts::Texts;
use crate::{Failure, Job, OUT, Output, latexmk};

/// 等着的引擎这么久没用上，就结束它，把内存让出来。
const REST: Duration = Duration::from_secs(600);

/// 编号和分页一直定不下来时，最多排几遍，再交给 `latexmk`。
const PASSES: usize = 4;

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
    /// 它会读到的编号和参考文献。
    given: numbers::State,
    list: Option<Vec<u8>>,
}

impl Slot {
    fn new(
        given: numbers::State,
        list: Option<Vec<u8>>,
        prepare: impl FnOnce(&Cancel) -> Option<Standby> + Send + 'static,
    ) -> Self {
        let state = Arc::new((Mutex::new(State::Preparing), Condvar::new()));
        let slot = Self { state, cancel: Cancel::default(), given, list };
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

/// 没存盘就排好了的一份，存盘时看还能不能用。
struct Live {
    output: Output,
    /// 主文件的文字。
    main: Vec<u8>,
    /// 走过的和当时没存盘的。
    texts: HashMap<PathBuf, String>,
    /// 直接读的文件。
    inputs: HashSet<PathBuf>,
    begun: SystemTime,
}

impl Live {
    fn fits(&self, texts: &Texts, main: &[u8]) -> bool {
        let old = |path: &PathBuf| {
            let time = std::fs::metadata(path).and_then(|data| data.modified());
            // 引擎自己生成、用完删掉的不算
            time.map_or(true, |time| time <= self.begun)
        };
        self.main == main
            && self.texts.iter().all(|(name, text)| texts.text(name).as_ref() == Some(text))
            && self.inputs.iter().all(old)
    }
}

/// 等着的引擎排得怎么样。
enum Passed {
    Made(Made),
    /// 没有能用的。
    Unfit,
    /// 出错了，或者结果不可靠。
    Failed,
}

/// 别的程序刚做出了新的东西，或者上一遍以后编号变了。
#[derive(Default)]
struct Fresh {
    /// 以前的和现在的参考文献。
    bibs: Option<(Vec<u8>, Vec<u8>)>,
}

/// 一份文档。不要了，等着的引擎也就结束了。
pub struct Session {
    job: Job,
    /// 停在正文开头的引擎。
    start: Option<Slot>,
    /// 停在正在写的地方前面的引擎，和它前面有几行。
    deep: Option<(Slot, usize)>,
    /// 参考文献这类别的程序，和它们读的文件。
    others: Option<Others>,
    /// 这些程序的输入变了，还没有运行。
    owed: Vec<Tool>,
    /// 上次出了错，或者有我们处理不了的，存盘后要由 `latexmk` 来编译。
    full: bool,
    /// 上次 `latexmk` 出了错。
    failed: bool,
    /// 没存盘就排好了的。
    live: Option<Live>,
    /// 这次编译的源码。
    walk: Option<Walk>,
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
        Self {
            job,
            start: None,
            deep: None,
            others: None,
            owed: vec![],
            full: false,
            failed: false,
            live: None,
            walk: None,
            texts: HashMap::new(),
            edited: None,
            scan: None,
            took: None,
        }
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

    /// 提前要准备的都准备好了。
    pub fn is_ready(&self) -> bool {
        !self.start.iter().chain(self.deep.iter().map(|(slot, _)| slot)).any(Slot::preparing)
    }

    /// 等到提前要准备的都准备好，给测试和测速度用。
    pub fn settle(&self) {
        for slot in self.start.iter().chain(self.deep.iter().map(|(slot, _)| slot)) {
            slot.look(true, |_| Some(()));
        }
    }

    /// 有引擎停在正在写的地方前面，现在就能用。
    pub fn is_near(&self) -> bool {
        let others = self.others.as_ref().and_then(|others| others.stale(&self.job));
        let texts = Texts::new(self.job.main.parent().unwrap_or(Path::new("")), HashMap::new());
        let scan = scan::scan_unsaved(&self.job.main, HashMap::new()).map(|(scan, _)| Arc::new(scan));
        let seen = Seen { text: vec![], scan, texts };
        let now = self.now_with(self.scan.clone(), &seen, None);
        let Some(now) = now.filter(|_| others.is_some_and(|stale| stale.is_empty())) else { return false };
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
        let seen = self.see(HashMap::new())?;
        // 刚才排的就是现在存下来的，不用再来
        if mode == Mode::Quick
            && let Some(output) =
                self.live.as_ref().filter(|live| live.fits(&seen.texts, &seen.text)).map(|live| live.output.clone())
        {
            each(output);
            return Ok(());
        }
        self.live = None;
        let done = mode == Mode::Quick && !self.full && self.quick(&seen, keep, cancel, each)?;
        if !done {
            // 中途取消的话，下次还是要由它来完成
            self.full = true;
            let output = latexmk::run(&self.job, self.failed, cancel)?;
            self.failed = !output.ok;
            standby::sweep(&self.job);
            if output.ok {
                self.others = Others::after_latexmk(&self.job);
                self.owed.clear();
                self.full = false;
            }
            each(output);
        }
        self.scan = seen.scan.clone();
        self.wait_if(keep, &seen);
        Ok(())
    }

    /// 只用等着的引擎，把编辑器里的样子排一遍，`unsaved` 是还没存盘的文件。不调用别的程序，编号可能还不全对，
    /// 由以后存盘时的 [`build`](Self::build) 补完。写到一半排不出来，或者没有引擎可用，就没有结果。
    pub fn build_unsaved(
        &mut self,
        unsaved: HashMap<PathBuf, String>,
        cancel: &Cancel,
    ) -> Result<Option<Output>, Failure> {
        if self.others.is_none() || !latexmk::is_plain(&self.job) {
            return Ok(None);
        }
        let seen = self.see(unsaved)?;
        let Some(now) = self.now_with(self.scan.clone(), &seen, None) else { return Ok(None) };
        let made = match self.pass(&now, &seen, true, cancel)? {
            Passed::Made(made) => made,
            Passed::Unfit => return Ok(None),
            Passed::Failed => {
                self.wait_if(true, &seen);
                return Ok(None);
            }
        };
        self.scan = seen.scan.clone();
        match made.tools {
            Some(tools) => self.owe(tools),
            None => self.full = true,
        }
        self.live = (made.output.last && !self.full && self.owed.is_empty()).then(|| Live {
            output: made.output.clone(),
            texts: self.texts.iter().chain(&seen.texts.unsaved).map(|(k, v)| (k.clone(), v.clone())).collect(),
            main: seen.text.clone(),
            inputs: made.inputs,
            begun: made.begun,
        });
        self.wait_if(true, &seen);
        Ok(Some(made.output))
    }

    /// 编译开始时的源码。准备下一个引擎时，文件可能又改了，所以现在就看好。
    fn see(&mut self, unsaved: HashMap<PathBuf, String>) -> Result<Arc<Seen>, Failure> {
        let main = &self.job.main;
        let texts = Texts::new(main.parent().unwrap_or(Path::new("")), unsaved);
        let gone = || Failure::Io(std::io::ErrorKind::NotFound.into());
        let text = main.file_name().and_then(|name| texts.bytes(Path::new(name))).ok_or_else(gone)?;
        let scan = scan::scan_unsaved(main, texts.full()).map(|(scan, _)| Arc::new(scan));
        let walk = stops::walk(main, &texts);
        if let Some(walk) = &walk {
            self.edited = walk.edited(&self.texts).or(self.edited.filter(|line| *line < walk.len()));
            self.texts = walk.files.iter().cloned().collect();
        }
        self.walk = walk;
        Ok(Arc::new(Seen { text, scan, texts }))
    }

    /// 现在的情况；`scan` 是输出文件夹里的那一遍用的源码。
    /// `bibs`：参考文献刚从前一个变成后一个。
    fn now_with(&self, scan: Option<Arc<Scan>>, seen: &Seen, bibs: Option<(Vec<u8>, Vec<u8>)>) -> Option<Now> {
        let files = standby::carried(&self.job.main.with_file_name(OUT)).ok()?;
        let stem = self.job.main.file_stem()?.to_str()?;
        let mut known = Known::new(scan, stem, &files);
        if let Some((old, new)) = bibs {
            known = known.with_bibs(numbers::State::read(stem, &files).follow_bibs(&old, &new));
        }
        let guess = known.guess(seen.scan.as_deref());
        Some(Now { files, guess, texts: seen.texts.clone() })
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
        let Some(stale) = self.others.as_ref().and_then(|others| others.stale(&self.job)) else { return Ok(false) };
        self.owe(stale);
        let Some(mut fresh) = self.run_owed(cancel)? else { return Ok(false) };
        let mut scan = self.scan.clone();
        for _ in 0..PASSES {
            let bibs = fresh.as_mut().and_then(|fresh| fresh.bibs.take());
            let Some(now) = self.now_with(scan, seen, bibs) else { return Ok(false) };
            let mut passed = self.pass(&now, seen, keep, cancel)?;
            if matches!(passed, Passed::Unfit) && fresh.is_some() {
                // 等着的已经读过旧的了，重新读一遍宏包
                self.start = self.prepare(seen, None, now.files.clone());
                passed = self.pass(&now, seen, keep, cancel)?;
            }
            let Passed::Made(made) = passed else { return Ok(false) };
            let output = made.output.clone();
            each(made.output);
            if output.last {
                return Ok(true);
            }
            let Some(tools) = made.tools else { return Ok(false) };
            self.owe(tools);
            let Some(ran) = self.run_owed(cancel)? else { return Ok(false) };
            if made.settled && ran.is_none() {
                // 索引这类跟原来一样，刚才的就是最后的
                each(Output { last: true, ..output });
                return Ok(true);
            }
            fresh = Some(ran.unwrap_or_default());
            scan = seen.scan.clone();
        }
        Ok(false)
    }

    /// 让等着的引擎排一遍。
    fn pass(&mut self, now: &Now, seen: &Arc<Seen>, keep: bool, cancel: &Cancel) -> Result<Passed, Failure> {
        let fits = |standby: &Standby| standby.fits(&self.job, now);
        // 停在后面的还没准备好就不等了，用停在开头的
        let deep = self.deep.as_ref().and_then(|(slot, _)| slot.look(false, fits));
        // 它读的已经旧了，不用等它准备好
        let state = &now.guess.state;
        let stuck = |slot: &Slot| {
            slot.given.is_stuck(state) || state.is_biblatex() && slot.list.as_ref() != self.list(&now.files)
        };
        if self.start.as_ref().is_some_and(stuck) {
            self.start = None;
        }
        let (slot, plan) = if let Some(plan) = deep {
            (self.deep.take().map(|(slot, _)| slot), plan)
        } else if let Some(plan) = self.start.as_ref().and_then(|slot| slot.look(true, fits)) {
            (self.start.take(), plan)
        } else {
            return Ok(Passed::Unfit);
        };
        let Some((standby, others)) = slot.and_then(Slot::take).zip(self.others.as_ref()) else {
            return Ok(Passed::Unfit);
        };
        let (at_start, begun) = (standby.at_start(), Instant::now());
        if at_start && keep {
            // 现在就准备下一个，要补一遍时正好用上
            self.start = self.prepare(seen, None, now.files.clone());
        }
        let made = match standby.finish(plan, now, others, cancel) {
            Ok(Some(made)) => made,
            Err(host::process::Failure::Cancelled) => return Err(Failure::Cancelled),
            // 不管什么原因，正常编译时会再遇到，由它来说
            Ok(None) | Err(_) => return Ok(Passed::Failed),
        };
        if at_start {
            self.took = Some(begun.elapsed());
        }
        Ok(Passed::Made(made))
    }

    fn owe(&mut self, tools: Vec<Tool>) {
        for tool in tools {
            if !self.owed.contains(&tool) {
                self.owed.push(tool);
            }
        }
    }

    /// 运行该运行的程序。外面的 `None`：出错了，由 `latexmk` 来说；里面的 `None`：结果都跟原来一样。
    fn run_owed(&mut self, cancel: &Cancel) -> Result<Option<Option<Fresh>>, Failure> {
        let Some(others) = self.others.as_mut() else { return Ok(None) };
        let out = self.job.main.with_file_name(OUT);
        let mut fresh = None;
        while let Some(&tool) = self.owed.first() {
            let made = out.join(self.job.main.with_extension(tool.makes()).file_name().unwrap_or_default());
            let old = std::fs::read(&made).ok();
            match others.run(tool, &self.job, cancel) {
                Ok(true) => {}
                Err(host::process::Failure::Cancelled) => return Err(Failure::Cancelled),
                Ok(false) | Err(_) => return Ok(None),
            }
            self.owed.remove(0);
            let new = std::fs::read(&made).ok();
            if new != old {
                let fresh = fresh.get_or_insert_with(Fresh::default);
                if tool.makes() == "bbl"
                    && let (Some(old), Some(new)) = (old, new)
                {
                    fresh.bibs = Some((old, new));
                }
            }
        }
        Ok(Some(fresh))
    }

    /// 参考文献。
    fn list<'a>(&self, files: &'a HashMap<PathBuf, Vec<u8>>) -> Option<&'a Vec<u8>> {
        files.get(Path::new(self.job.main.with_extension("bbl").file_name()?))
    }

    /// 在后台准备一个引擎。
    fn prepare(&self, seen: &Arc<Seen>, deep: Option<Deep>, given: HashMap<PathBuf, Vec<u8>>) -> Option<Slot> {
        let (job, seen) = (self.job.clone(), seen.clone());
        let state = numbers::State::read(job.main.file_stem()?.to_str()?, &given);
        let list = self.list(&given).cloned();
        Some(Slot::new(state, list, move |cancel| Standby::prepare(&job, &seen, deep, given, cancel).ok().flatten()))
    }

    fn wait_if(&mut self, keep: bool, seen: &Arc<Seen>) {
        if keep && latexmk::is_plain(&self.job) {
            self.wait(seen);
        } else {
            (self.start, self.deep) = (None, None);
        }
    }

    /// 准备下一次要用的引擎；还能用的就留着。
    fn wait(&mut self, seen: &Arc<Seen>) {
        let walk = self.walk.take();
        let Some(now) = self.now_with(seen.scan.clone(), seen, None).filter(|_| self.others.is_some()) else {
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
