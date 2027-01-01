//! 一份文档反复编译时，记着两次之间要留下的东西。

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant, SystemTime};

use host::process::Cancel;

use crate::log::{self, Level, Problem};
use crate::naming::Evidence;
use crate::notes::{note, seconds};
use crate::numbers::{self, Known};
use crate::open::{self, Open};
use crate::outside::{Others, Tool};
use crate::scan::{self, Scan};
use crate::standby::{self, Finished, Made, Now, Seen, Standby};
use crate::stops::{self, Deep, Walk};
use crate::texts::Texts;
use crate::{Failure, Job, Output, Why, latexmk};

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
    /// 为哪一份文字准备的，和目录这类文件当时的样子。
    seen: Arc<Seen>,
    files: HashMap<PathBuf, Vec<u8>>,
}

impl Slot {
    fn new(
        given: numbers::State,
        list: Option<Vec<u8>>,
        (seen, files): (Arc<Seen>, HashMap<PathBuf, Vec<u8>>),
        prepare: impl FnOnce(&Cancel) -> Option<Standby> + Send + 'static,
    ) -> Self {
        let state = Arc::new((Mutex::new(State::Preparing), Condvar::new()));
        let slot = Self { state, cancel: Cancel::default(), given, list, seen, files };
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

    /// 还在准备，但是已经知道会用得上：文字就是这一份，编号以外的都没有变。
    fn will_fit(&self, seen: &Arc<Seen>, now: &Now) -> bool {
        let others = |files: &HashMap<PathBuf, Vec<u8>>| -> BTreeMap<PathBuf, Vec<u8>> {
            let others = files.iter().filter(|(name, _)| name.extension().is_none_or(|x| x != "aux"));
            others.map(|(name, bytes)| (name.clone(), bytes.clone())).collect()
        };
        self.preparing()
            && Arc::ptr_eq(&self.seen, seen)
            && self.given.changes(&mut now.guess.state.clone()).is_some()
            && others(&self.files) == others(&now.files)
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

/// 没存盘时没有要的一遍。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Held {
    /// 在哪个文件。
    pub file: PathBuf,
    /// 第几行，从 1 开始。
    pub line: usize,
    /// 没有封口的是什么；`None`：封了口，但是有错误。
    pub open: Option<String>,
    /// 错误的说明，没有封口时是空的。
    pub message: String,
}

/// 没存盘的排得怎么样。
#[derive(Debug)]
pub enum Unsaved {
    /// 排好了。编号可能还不全对。
    Made(Output),
    /// 跟上次一样，不用排。
    Same,
    /// 写到一半，或者有新的错误，接着用上一份。说不清在哪里时是 `None`。
    Held(Option<Held>),
    /// 没有能用的引擎，要存盘以后正常编译。
    Unable,
}

/// 没存盘时上一次看到的是什么，结果怎么样。
struct Live {
    /// 排好了的。
    output: Option<Output>,
    /// 编号都对，存盘时不用再来。
    whole: bool,
    held: Option<Held>,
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
            // 宏包不在走过的里面；没存盘的改动不会出现在磁盘上
            && !texts.unsaved.keys().any(|name| is_style(name) && !self.texts.contains_key(name))
    }
}

/// 导言区里读的宏包。
fn is_style(name: &Path) -> bool {
    name.extension().is_some_and(|x| ["sty", "cls", "def", "cfg", "clo"].iter().any(|end| x == *end))
}

/// 等着的引擎排得怎么样。
enum Passed {
    Made(Made),
    /// 没有能用的。
    Unfit,
    /// 有以前没有的错误，或者排不完。
    Held(Vec<Problem>),
    /// 结果不可靠。
    Failed,
}

/// 别的程序刚做出了新的东西，或者上一遍以后编号变了。
#[derive(Default)]
struct Fresh {
    /// 以前的和现在的参考文献。
    bibs: Option<(Vec<u8>, Vec<u8>)>,
}

/// 错误说的是什么。日志在后面还抄了出错的那一行，改了旁边的字也会变，所以不算；不认识的命令只看是哪个。
fn gist(message: &str) -> String {
    if message.starts_with("Undefined control sequence") {
        return message[message.rfind('\\').unwrap_or(0)..].to_owned();
    }
    let end = message.find(". ").map_or(message.len(), |at| at + 1);
    message[..end].chars().filter(|c| !c.is_ascii_digit()).collect()
}

/// 跟以前的某个错误一样。前面加了字，行号会变，所以不看。
fn same(one: &Problem, other: &Problem) -> bool {
    one.file == other.file && gist(&one.message) == gist(&other.message)
}

/// 全是以前就有的，也没有变多：同一个文件里又多了一个同样的，也是新的。
fn all_known(known: &[Problem], problems: &[Problem]) -> bool {
    let count = |all: &[Problem], one: &Problem| all.iter().filter(|other| same(other, one)).count();
    problems.iter().all(|problem| count(problems, problem) <= count(known, problem))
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
    /// 有我们处理不了的，存盘后要由 `latexmk` 来编译。
    full: Option<Why>,
    /// 上次 `latexmk` 出了错。
    failed: bool,
    /// 上次编译有的错误。再有同样的不用大惊小怪。
    known: Vec<Problem>,
    /// 参考文献这类程序的错误，引擎的日志里没有。
    outside: Vec<Problem>,
    /// 上次编译时没有封口的，多半是拆开写的宏。
    opens: HashMap<PathBuf, Vec<Open>>,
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
    /// 准备一个引擎最快用了多少毫秒。
    ready: Arc<AtomicU64>,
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
            full: None,
            failed: false,
            known: vec![],
            outside: vec![],
            opens: HashMap::new(),
            live: None,
            walk: None,
            texts: HashMap::new(),
            edited: None,
            scan: None,
            took: None,
            ready: Arc::new(AtomicU64::new(u64::MAX)),
        }
    }

    /// 接着输出文件夹里上次留下的结果，不用先完整地编译一次。会在后台准备引擎。
    /// 上次没有完成，或者不是我们编译的，就和 [`new`](Self::new) 一样。
    pub fn resume(job: Job) -> Self {
        let mut session = Self::new(job);
        if session.recall().is_none() {
            return Self::new(session.job);
        }
        session
    }

    fn recall(&mut self) -> Option<()> {
        let others = Others::recall(&self.job).filter(|_| latexmk::is_plain(&self.job))?;
        let made = self.job.folder().join(self.job.main.file_name()?);
        let log = std::fs::read(made.with_extension("log")).ok().filter(|_| made.with_extension("pdf").is_file())?;
        let seen = self.see(HashMap::new()).ok()?;
        self.know(&log::parse(&String::from_utf8_lossy(&log), &self.job.main));
        self.failed = !self.known.is_empty();
        self.others = self.outside.is_empty().then_some(others);
        self.others.as_ref()?;
        self.wait(&seen);
        Some(())
    }

    /// 输出文件夹里的结果完整就记下来，不完整就去掉以前的记录。
    fn remember(&self) {
        let whole = self.full.is_none() && self.owed.is_empty() && self.outside.is_empty();
        match self.others.as_ref().filter(|_| whole && latexmk::is_plain(&self.job)) {
            Some(others) => others.remember(&self.job),
            None => Others::forget(&self.job),
        }
    }

    /// 编译的是什么。
    pub fn job(&self) -> &Job {
        &self.job
    }

    /// 刚编译成功时调用：真的编号是什么，给 [`Numbers::read`](crate::Numbers::read) 用。
    pub fn evidence(&self) -> Option<Evidence> {
        let files = standby::carried(&self.job.folder()).ok()?;
        Some(Evidence::new(self.scan.as_ref()?, self.job.main.file_stem()?.to_str()?, &files))
    }

    /// 还没有可以接着用的结果，要先完整地编译一次。
    pub fn is_new(&self) -> bool {
        self.others.is_none()
    }

    /// 能不能加速；有 `latexmkrc` 就不行。
    pub fn is_plain(&self) -> bool {
        latexmk::is_plain(&self.job)
    }

    /// 准备一个引擎要多久，按最快的一次算。
    pub fn ready_time(&self) -> Option<Duration> {
        Some(self.ready.load(Relaxed)).filter(|ms| *ms != u64::MAX).map(Duration::from_millis)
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
        let stale = |others: &Others| others.stale(&self.job).is_none_or(|tools| !tools.is_empty());
        let live = self.live.take().filter(|live| live.whole && live.fits(&seen.texts, &seen.text));
        let live = live.filter(|_| !self.others.as_ref().is_none_or(stale));
        if mode == Mode::Quick
            && let Some(output) = live.as_ref().and_then(|live| live.output.clone())
        {
            each(output);
            self.live = live;
            return Ok(());
        }
        // 中途停下的话，留下的就不完整
        Others::forget(&self.job);
        let mut last = None;
        let each = &mut |output: Output| {
            last = Some(output.clone());
            each(output);
        };
        let why = match (mode, self.full) {
            (Mode::Full, _) => Some(Why::Asked),
            _ if !latexmk::is_plain(&self.job) => Some(Why::Settings),
            (_, Some(why)) => Some(why),
            _ if self.others.is_none() => Some(Why::First),
            _ => self.quick(&seen, keep, cancel, each)?,
        };
        if let Some(why) = why {
            // 中途取消的话，下次还是要由它来完成
            self.full = Some(Why::Unfinished);
            let begun = Instant::now();
            let output = latexmk::run(&self.job, self.failed, cancel);
            let ok = output.as_ref().map(|output| output.ok);
            let took = seconds(begun.elapsed());
            note(format!("latexmk ({why:?}): {ok:?}, {took}, {}", self.job.main.display()));
            let output = output?;
            standby::sweep(&self.job);
            self.failed = !output.ok;
            self.others = Others::after_latexmk(&self.job);
            if self.others.is_none() {
                note("could not read what latexmk did (.fdb_latexmk)");
            }
            self.owed.clear();
            self.full = None;
            self.know(&output.problems);
            let output = Output { why: Some(why), ..output };
            if output.ok || !self.complete(&output, &seen, keep, cancel, each)? {
                each(output);
            }
        }
        self.scan = seen.scan.clone();
        // 再没有改的话，不用排没存盘的
        self.live = Some(Live { output: last, ..self.look_at(&seen) });
        self.remember();
        self.wait_if(keep, &seen);
        Ok(())
    }

    /// 现在的文字，还没有结果。
    fn look_at(&self, seen: &Seen) -> Live {
        Live {
            output: None,
            whole: false,
            held: None,
            texts: self.texts.iter().chain(&seen.texts.unsaved).map(|(k, v)| (k.clone(), v.clone())).collect(),
            main: seen.text.clone(),
            inputs: HashSet::new(),
            begun: SystemTime::now(),
        }
    }

    /// 有错误时 `latexmk` 排一遍就停。有 PDF 的话先给出去，参考文献和编号由我们接着做完。做不完就是 `false`。
    fn complete(
        &mut self,
        first: &Output,
        seen: &Arc<Seen>,
        keep: bool,
        cancel: &Cancel,
        each: &mut dyn FnMut(Output),
    ) -> Result<bool, Failure> {
        let Some(others) = self.others.as_ref().filter(|_| keep && latexmk::is_plain(&self.job)) else {
            return Ok(false);
        };
        let out = self.job.folder();
        let made = |tool: Tool| {
            let name = self.job.main.with_extension(tool.makes());
            out.join(name.file_name().unwrap_or_default()).is_file()
        };
        let missing: Vec<_> = others.tools().filter(|tool| !made(*tool)).collect();
        // 不是引擎的错误，再排也没有用
        if first.pdf.is_none() || !self.outside.is_empty() || missing.is_empty() {
            return Ok(false);
        }
        self.owe(missing);
        each(Output { last: false, ..first.clone() });
        self.scan = seen.scan.clone();
        let mut last = None;
        let done = self.quick(seen, keep, cancel, &mut |output| last = Some(output))?;
        self.owed.clear();
        match last.filter(|_| done.is_none()) {
            Some(output) => {
                each(Output { why: first.why, ..output });
                Ok(true)
            }
            None => Ok(false),
        }
    }

    /// 记住这次有哪些错误、哪些没有封口。
    fn know(&mut self, problems: &[Problem]) {
        let errors = problems.iter().filter(|problem| problem.level == Level::Error);
        self.known = errors.cloned().collect();
        self.outside = self.known.iter().filter(|problem| problem.file.is_none()).cloned().collect();
        self.know_opens();
    }

    /// 用等着的引擎，把编辑器里的样子排一遍，`unsaved` 是还没存盘的文件，别的照磁盘上的。不调用别的程序，编号可能
    /// 还不全对，由以后存盘时的 [`build`](Self::build) 补完。写到一半时不排，也不动以前的结果。
    pub fn build_unsaved(&mut self, unsaved: HashMap<PathBuf, String>, cancel: &Cancel) -> Result<Unsaved, Failure> {
        let begun = Instant::now();
        let result = self.pass_unsaved(unsaved, cancel);
        let said = match &result {
            Ok(Unsaved::Made(output)) => format!("made, ok {}", output.ok),
            Ok(Unsaved::Same) => "nothing changed in what this document reads".to_owned(),
            Ok(Unsaved::Held(Some(held))) => {
                let what = if held.open.is_some() { "something is not closed" } else { "a new error" };
                format!("held back, {what}, line {} of {}", held.line, held.file.display())
            }
            Ok(Unsaved::Held(None)) => "held back, a new error".to_owned(),
            Ok(Unsaved::Unable) => "no engine to use".to_owned(),
            Err(e) => format!("{e:?}"),
        };
        note(format!("while typing: {said}, {}, {}", seconds(begun.elapsed()), self.job.main.display()));
        result
    }

    fn pass_unsaved(&mut self, unsaved: HashMap<PathBuf, String>, cancel: &Cancel) -> Result<Unsaved, Failure> {
        if self.others.is_none() || !latexmk::is_plain(&self.job) {
            return Ok(Unsaved::Unable);
        }
        let seen = self.see(unsaved)?;
        if let Some(live) = self.live.as_ref().filter(|live| live.fits(&seen.texts, &seen.text)) {
            return Ok(if live.output.is_some() { Unsaved::Same } else { Unsaved::Held(live.held.clone()) });
        }
        self.live = None;
        let mut live = self.look_at(&seen);
        if let Some(held) = self.half_written(&seen.texts) {
            live.held = Some(held.clone());
            self.live = Some(live);
            return Ok(Unsaved::Held(Some(held)));
        }
        let Some(now) = self.now_with(self.scan.clone(), &seen, None) else { return Ok(Unsaved::Unable) };
        let mut passed = self.pass(&now, &seen, true, cancel)?;
        if matches!(passed, Passed::Unfit) {
            // 改了导言区，或者歇着了：重新读一遍宏包
            self.wait_if(true, &seen);
            passed = self.pass(&now, &seen, true, cancel)?;
        }
        let made = match passed {
            Passed::Made(made) => made,
            Passed::Unfit => return Ok(Unsaved::Unable),
            Passed::Held(problems) => {
                self.wait_if(true, &seen);
                live.held = self.new_error(&problems);
                self.live = Some(live);
                let held = self.live.as_ref().and_then(|live| live.held.clone());
                return Ok(Unsaved::Held(held));
            }
            Passed::Failed => {
                self.wait_if(true, &seen);
                return Ok(Unsaved::Unable);
            }
        };
        self.scan = seen.scan.clone();
        match made.tools {
            Some(tools) => self.owe(tools),
            None => self.full = Some(Why::Tools),
        }
        self.remember();
        let output = self.with_outside(made.output);
        live.output = Some(output.clone());
        live.whole = output.last && self.full.is_none() && self.owed.is_empty();
        (live.inputs, live.begun) = (made.inputs, made.begun);
        self.live = Some(live);
        self.wait_if(true, &seen);
        Ok(Unsaved::Made(output))
    }

    /// 比上次编译时多出来的、没有封口的。
    fn half_written(&self, texts: &Texts) -> Option<Held> {
        let dir = self.job.main.parent().unwrap_or(Path::new(""));
        let held = |name: &Path, text: &str, before: &[Open]| {
            let open = open::newer(&open::find(text), before)?;
            Some(Held { file: dir.join(name), line: open.line, open: Some(open.what), message: String::new() })
        };
        let walked = self
            .texts
            .iter()
            .find_map(|(name, text)| held(name, text, self.opens.get(name).map_or(&[][..], |opens| opens)));
        // 宏包不在走过的里面，跟存了盘的比
        let styles = || texts.unsaved.iter().filter(|(name, _)| !self.texts.contains_key(*name));
        walked.or_else(|| {
            styles().filter(|(name, _)| is_style(name)).find_map(|(name, text)| {
                let saved = std::fs::read(dir.join(name)).unwrap_or_default();
                held(name, text, &open::find(&String::from_utf8_lossy(&saved)))
            })
        })
    }

    /// 以前没有的错误里的第一个。
    fn new_error(&self, problems: &[Problem]) -> Option<Held> {
        let mut known = self.known.clone();
        let mut problems = problems.iter().filter(|problem| {
            let old = known.iter().position(|old| same(old, problem));
            old.map(|at| known.swap_remove(at)).is_none()
        });
        problems.find_map(|problem| {
            let message = problem.message.clone();
            Some(Held { file: problem.file.clone()?, line: problem.line?, open: None, message })
        })
    }

    /// 参考文献的错误还没有改，引擎不知道，也要说。
    fn with_outside(&self, mut output: Output) -> Output {
        if !self.outside.is_empty() {
            output.ok = false;
            output.problems.splice(0..0, self.outside.iter().cloned());
        }
        output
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
        let files = standby::carried(&self.job.folder()).ok()?;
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
    ) -> Result<Option<Why>, Failure> {
        let stale = self.others.as_ref().and_then(|others| others.stale(&self.job));
        let Some(stale) = stale else { return Ok(Some(Why::Tools)) };
        self.owe(stale);
        let Some(mut fresh) = self.run_owed(cancel)? else { return Ok(Some(Why::Tools)) };
        let mut scan = self.scan.clone();
        for _ in 0..PASSES {
            let bibs = fresh.as_mut().and_then(|fresh| fresh.bibs.take());
            let Some(now) = self.now_with(scan, seen, bibs) else { return Ok(Some(Why::Changed)) };
            let mut passed = self.pass(&now, seen, keep, cancel)?;
            // 导言区改了，等着的已经读过旧的了，或者歇着了：重新读一遍宏包
            if matches!(passed, Passed::Unfit) {
                self.start = self.prepare(seen, None, now.files.clone());
                passed = self.pass(&now, seen, keep, cancel)?;
            }
            let made = match passed {
                Passed::Made(made) => made,
                Passed::Unfit | Passed::Failed => return Ok(Some(Why::Changed)),
                Passed::Held(_) => return Ok(Some(Why::Error)),
            };
            let output = self.with_outside(made.output);
            self.know(&output.problems);
            each(output.clone());
            if output.last {
                return Ok(None);
            }
            let Some(tools) = made.tools else { return Ok(Some(Why::Tools)) };
            self.owe(tools);
            let Some(ran) = self.run_owed(cancel)? else { return Ok(Some(Why::Tools)) };
            if made.settled && ran.is_none() {
                // 索引这类跟原来一样，刚才的就是最后的
                each(Output { last: true, ..output });
                return Ok(None);
            }
            fresh = Some(ran.unwrap_or_default());
            scan = seen.scan.clone();
        }
        Ok(Some(Why::Unfinished))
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
        // 只接受以前就有的错误。新的可能是我们造成的，由 `latexmk` 确认过才算
        let allow = |problems: &[Problem]| all_known(&self.known, problems);
        let made = match standby.finish(plan, now, others, &allow, cancel) {
            Ok(Finished::Made(made)) => made,
            Ok(Finished::Held(problems)) => return Ok(Passed::Held(problems)),
            Err(host::process::Failure::Cancelled) => return Err(Failure::Cancelled),
            // 不管什么原因，正常编译时会再遇到，由它来说
            Ok(Finished::Doubtful) => return Ok(Passed::Failed),
            Err(e) => {
                note(format!("the pass failed: {e:?}"));
                return Ok(Passed::Failed);
            }
        };
        if at_start {
            self.took = Some(begun.elapsed());
        }
        Ok(Passed::Made(made))
    }

    fn know_opens(&mut self) {
        self.opens = self.texts.iter().map(|(name, text)| (name.clone(), open::find(text))).collect();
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
        let out = self.job.folder();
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
        let ready = self.ready.clone();
        Some(Slot::new(state, list, (seen.clone(), given.clone()), move |cancel| {
            let (begun, place) = (Instant::now(), if deep.is_some() { "in the text" } else { "at the start" });
            let made = Standby::prepare(&job, &seen, deep, given, cancel);
            let result = match &made {
                Ok(Some(_)) => "ready".to_owned(),
                Ok(None) => "not possible".to_owned(),
                Err(e) => format!("{e:?}"),
            };
            if matches!(made, Ok(Some(_))) {
                ready.fetch_min(u64::try_from(begun.elapsed().as_millis()).unwrap_or(u64::MAX), Relaxed);
            }
            note(format!("engine {place}: {result}, {}", seconds(begun.elapsed())));
            made.ok().flatten()
        }))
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
        // 等它准备好要一两秒，结果却早就有了，所以能不等就不等
        let usable = |slot: &Slot| {
            slot.will_fit(seen, &now) || slot.look(true, |standby| standby.fits(&self.job, &now)).is_some()
        };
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
