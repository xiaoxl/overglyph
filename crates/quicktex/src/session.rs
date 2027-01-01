//! Keeps what has to survive between repeated builds of a document.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant, SystemTime};

use runner::process::Cancel;

use crate::claim::{Claim, Owner};
use crate::log::{self, Level, Problem};
use crate::naming::Evidence;
use crate::notes::{note, seconds};
use crate::numbers::{self, Known};
use crate::open::{self, Open};
use crate::outside::{Others, Tool};
use crate::rc::{Odd, Start};
use crate::scan::{self, Scan};
use crate::standby::{self, Finished, Made, Now, Seen, Standby};
use crate::stops::{self, Deep, Walk};
use crate::texts::Texts;
use crate::{Engine, Failure, Job, Output, Why, latexmk, rc, shell};

/// Which engines stand by besides the one stopped at the start of the body, and for how long.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Keep {
    /// One stopped shortly before the place being edited, if that saves enough time.
    pub near: bool,
    /// One more that only [`Session::build`] may use, so that a save doesn't have to wait when typing has just used up
    /// the others. Kept only while the machine is [`busy`](Self::busy), and not for XeLaTeX, which needs the most
    /// memory and gained nothing on Windows.
    pub saving: bool,
    /// The machine is busy. When this turns false, a spare engine that is already there stays until used or retired.
    pub busy: bool,
    /// An engine that hasn't been used for this long ends, which frees its memory. Applies to engines prepared from
    /// now on.
    pub rest: Duration,
}

impl Default for Keep {
    fn default() -> Self {
        Self { near: true, saving: true, busy: false, rest: Duration::from_secs(600) }
    }
}

/// If numbers and page breaks won't settle, run at most this many passes before handing over to `latexmk`.
const PASSES: usize = 4;

/// Stop at least this many lines before the edit.
const MARGIN: usize = 10;

/// Stopping further on is only worth it if it saves this much time: it takes over a hundred MB of extra memory.
const WORTH: Duration = Duration::from_millis(150);

/// How to build.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    /// Use a standby engine if possible, otherwise the same as [`Full`](Mode::Full).
    Quick,
    /// Always do a full build with `latexmk`.
    Full,
}

enum State {
    Preparing,
    Ready(Box<Standby>),
    Gone,
}

/// An engine prepared on another thread, standing by.
pub(crate) struct Slot {
    state: Arc<(Mutex<State>, Condvar)>,
    cancel: Cancel,
    /// The numbers and bibliography it will read.
    given: numbers::State,
    list: Option<Vec<u8>>,
    /// Which text it was prepared for, and what the table of contents and similar files looked like then.
    seen: Arc<Seen>,
    files: HashMap<PathBuf, Vec<u8>>,
    /// The right to have it, given back as soon as it is gone.
    owner: Arc<Mutex<Option<Arc<Owner>>>>,
}

impl Slot {
    pub fn new(
        given: numbers::State,
        list: Option<Vec<u8>>,
        (seen, files): (Arc<Seen>, HashMap<PathBuf, Vec<u8>>),
        rest: Duration,
        owner: Option<Arc<Owner>>,
        prepare: impl FnOnce(&Cancel) -> Option<Standby> + Send + 'static,
    ) -> Self {
        let state = Arc::new((Mutex::new(State::Preparing), Condvar::new()));
        let slot =
            Self { state, cancel: Cancel::default(), given, list, seen, files, owner: Arc::new(Mutex::new(owner)) };
        let (shared, cancel, owner) = (slot.state.clone(), slot.cancel.clone(), slot.owner.clone());
        std::thread::spawn(move || {
            let made = prepare(&cancel);
            let (state, changed) = &*shared;
            let mut now = state.lock().unwrap();
            if !matches!(*now, State::Preparing) {
                // It was no longer wanted while still being prepared
                drop(now);
                return;
            }
            if made.is_none() {
                owner.lock().unwrap().take();
            }
            *now = made.map_or(State::Gone, |made| State::Ready(Box::new(made)));
            changed.notify_all();
            let (mut now, _) = changed.wait_timeout_while(now, rest, |now| matches!(now, State::Ready(_))).unwrap();
            // Ending the program takes a moment; don't hold the lock meanwhile
            let old = std::mem::replace(&mut *now, State::Gone);
            drop(now);
            owner.lock().unwrap().take();
            drop(old);
        });
        slot
    }

    /// Takes a look if it is usable. `wait`: if it is still being prepared, wait for it.
    pub fn look<R>(&self, wait: bool, look: impl FnOnce(&Standby) -> Option<R>) -> Option<R> {
        let (state, changed) = &*self.state;
        let mut now = state.lock().unwrap();
        while wait && matches!(*now, State::Preparing) {
            now = changed.wait(now).unwrap();
        }
        if let State::Ready(standby) = &*now { look(standby) } else { None }
    }

    pub fn take(self) -> Option<Standby> {
        let mut now = self.state.0.lock().unwrap();
        let taken = std::mem::replace(&mut *now, State::Gone);
        self.state.1.notify_all();
        if let State::Ready(standby) = taken { Some(*standby) } else { None }
    }

    /// It is still being prepared, but we already know it will be usable: the text is the same, and nothing but numbers
    /// has changed.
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
        self.owner.lock().unwrap().take();
        if !matches!(old, State::Gone) {
            // Ending the program takes a moment and must not block the UI
            let cancel = self.cancel.clone();
            std::thread::spawn(move || {
                cancel.cancel();
                drop(old);
            });
        }
    }
}

/// Whichever of these is ready first and usable, with its place in `slots`. Waits for those still being prepared.
fn first_ready<R>(mut slots: [Option<&Slot>; 2], look: impl Fn(&Standby) -> Option<R>) -> Option<(usize, R)> {
    loop {
        for (at, place) in slots.iter_mut().enumerate() {
            if let Some(slot) = place.take_if(|slot| !slot.preparing())
                && let Some(found) = slot.look(false, &look)
            {
                return Some((at, found));
            }
        }
        if slots.iter().all(Option::is_none) {
            return None;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// A pass on unsaved text that was discarded.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Held {
    /// Which file it is in.
    pub file: PathBuf,
    /// The line number, counting from 1.
    pub line: usize,
    /// What is unclosed; `None`: everything is closed, but there is an error.
    pub open: Option<String>,
    /// The error message; empty if something is unclosed.
    pub message: String,
}

/// How typesetting the unsaved text went.
#[derive(Debug)]
pub enum Unsaved {
    /// Typeset. The numbers may not all be right yet.
    Made(Output),
    /// Same as last time, no need to typeset.
    Same,
    /// Half-written, or there is a new error; keep using the previous one. `None` if we can't say where.
    Held(Option<Held>),
    /// No usable engine; needs a normal build after saving.
    Unable,
    /// The text runs other programs directly, which is only done after saving.
    Runs,
}

/// Why unsaved text can't be typeset at all.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Refusal {
    /// There is no complete earlier result to start from; a full build has to come first.
    First,
    /// Only `latexmk` can build this, because of these settings, if we can say which.
    Settings(Option<Odd>),
    /// Another window or program has the standby engines for this document.
    Elsewhere,
}

/// What was last seen with unsaved text, and how it turned out.
struct Live {
    /// The typeset result.
    output: Option<Output>,
    /// All numbers are right, so saving needs no new build.
    whole: bool,
    held: Option<Held>,
    /// The text of the main file.
    main: Vec<u8>,
    /// The files walked, and those unsaved at the time.
    texts: HashMap<PathBuf, String>,
    /// Files read directly.
    inputs: HashSet<PathBuf>,
    begun: SystemTime,
    /// How the programs were started.
    start: Start,
}

impl Live {
    fn fits(&self, texts: &Texts, main: &[u8], job: &Job) -> bool {
        let old = |path: &PathBuf| {
            let time = std::fs::metadata(path).and_then(|data| data.modified());
            // Files the engine generates itself and deletes after use don't count
            time.map_or(true, |time| time <= self.begun)
        };
        self.main == main
            && self.start == Start::of(job)
            && self.texts.iter().all(|(name, text)| texts.text(name).as_ref() == Some(text))
            && self.inputs.iter().all(old)
            // Packages and files found through `TEXINPUTS` aren't among the walked files; unsaved changes don't show up
            // on disk
            && !texts.unsaved.keys().any(|name| is_source(name) && !self.texts.contains_key(name))
    }
}

/// A package read in the preamble.
fn is_style(name: &Path) -> bool {
    name.extension().is_some_and(|x| ["sty", "cls", "def", "cfg", "clo"].iter().any(|end| x == *end))
}

/// The document may read it.
fn is_source(name: &Path) -> bool {
    is_style(name) || name.extension().is_some_and(|x| x == "tex")
}

/// How the standby engine's pass went.
enum Passed {
    Made(Made),
    /// None was usable.
    Unfit,
    /// There are errors that weren't there before, or it can't finish.
    Held(Vec<Problem>),
    /// The result is not reliable.
    Failed,
}

/// Another program has just made something new, or the numbers changed since the last pass.
#[derive(Default)]
struct Fresh {
    /// The previous and the current bibliography.
    bibs: Option<(Vec<u8>, Vec<u8>)>,
}

/// What an error is about. The log also quotes the offending line at the end, which changes when nearby text is edited,
/// so that is left out; for an undefined command only which one it is matters.
fn gist(message: &str) -> String {
    if message.starts_with("Undefined control sequence") {
        return message[message.rfind('\\').unwrap_or(0)..].to_owned();
    }
    let end = message.find(". ").map_or(message.len(), |at| at + 1);
    message[..end].chars().filter(|c| !c.is_ascii_digit()).collect()
}

/// Same as some earlier error. Adding text before it changes the line number, so that is ignored.
fn same(one: &Problem, other: &Problem) -> bool {
    one.file == other.file && gist(&one.message) == gist(&other.message)
}

/// All of them existed before, and there are no more than before: one more of the same in the same file is new as well.
fn all_known(known: &[Problem], problems: &[Problem]) -> bool {
    let count = |all: &[Problem], one: &Problem| all.iter().filter(|other| same(other, one)).count();
    problems.iter().all(|problem| count(problems, problem) <= count(known, problem))
}

/// A document. Dropping it ends its standby engines too.
pub struct Session {
    job: Job,
    /// Keeps us out of the way of others with the same document.
    claim: Claim,
    /// The engine stopped at the start of the body.
    start: Option<Slot>,
    /// Another one stopped at the start, which only saving may use: typing keeps using up the others, and on a busy
    /// machine the next one takes long to get ready.
    spare: Option<Slot>,
    /// Which of them are wanted.
    keep: Keep,
    /// The engine stopped before the place being edited, and how many lines come before it.
    deep: Option<(Slot, usize)>,
    /// The other programs, such as for the bibliography, and the files they read.
    others: Option<Others>,
    /// Programs whose input changed and that haven't been run yet.
    owed: Vec<Tool>,
    /// There is something we can't handle; `latexmk` must do the build after saving.
    full: Option<Why>,
    /// The last `latexmk` run had errors.
    failed: bool,
    /// The errors from the last build. Seeing the same ones again is no cause for alarm.
    known: Vec<Problem>,
    /// Errors from programs such as the bibliography's, which aren't in the engine's log.
    outside: Vec<Problem>,
    /// What was unclosed at the last build, most likely macros that split things up.
    opens: HashMap<PathBuf, Vec<Open>>,
    /// What was typeset before saving.
    live: Option<Live>,
    /// The source of this build.
    walk: Option<Walk>,
    /// The text of the last build.
    texts: HashMap<PathBuf, String>,
    /// Which line was edited most recently.
    edited: Option<usize>,
    /// The numbers in the source of the last build.
    scan: Option<Arc<Scan>>,
    /// How long typesetting the body from the start takes.
    took: Option<Duration>,
    /// The fastest time to prepare an engine, in milliseconds.
    ready: Arc<AtomicU64>,
}

impl Session {
    /// Nothing has been built and no program started yet.
    pub fn new(job: Job) -> Self {
        let claim = Claim::new(&job);
        Self::with(job, claim)
    }

    fn with(job: Job, claim: Claim) -> Self {
        Self {
            job,
            claim,
            start: None,
            spare: None,
            keep: Keep::default(),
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

    /// Carries on from the results the last session left in the output folder, without a full build first. Prepares
    /// engines in the background. If the last build wasn't finished or wasn't ours, this is the same as
    /// [`new`](Self::new).
    pub fn resume(job: Job) -> Self {
        let mut session = Self::new(job);
        session.start_over();
        session
    }

    /// Forgets everything and carries on from what is in the output folder now.
    fn start_over(&mut self) {
        // The engines go first, as they hold the right to have them
        (self.start, self.spare, self.deep) = (None, None, None);
        let (keep, ready) = (self.keep, self.ready.clone());
        for recalls in [true, false] {
            let claim = std::mem::replace(&mut self.claim, Claim::new(&self.job));
            *self = Self { keep, ready: ready.clone(), ..Self::with(self.job.clone(), claim) };
            if recalls && self.recall().is_some() {
                return;
            }
        }
    }

    fn recall(&mut self) -> Option<()> {
        Others::adopt(&self.job);
        let others = Others::recall(&self.job).filter(|_| latexmk::is_plain(&self.job))?;
        let _owner = self.claim.own()?;
        self.claim.catch_up();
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

    /// Records that the results in the output folder are complete; if they aren't, removes the earlier record.
    fn remember(&self) {
        let whole = self.full.is_none() && self.owed.is_empty() && self.outside.is_empty();
        match self.others.as_ref().filter(|_| whole && latexmk::is_plain(&self.job)) {
            Some(others) => others.remember(&self.job),
            None => Others::forget(&self.job),
        }
    }

    /// Goes on with this session if it builds the same, otherwise [resumes](Self::resume).
    pub fn go_on(session: Option<Self>, job: Job) -> Self {
        session.filter(|session| session.job == job).unwrap_or_else(|| Self::resume(job))
    }

    /// What is being built.
    pub fn job(&self) -> &Job {
        &self.job
    }

    /// Call right after a successful build: the real numbers, for [`Numbers::read`](crate::Numbers::read).
    pub fn evidence(&self) -> Option<Evidence> {
        let files = standby::carried(&self.job).ok()?;
        Some(Evidence::new(self.scan.as_ref()?, self.job.main.file_stem()?.to_str()?, &files))
    }

    /// There are no results to carry on from yet; a full build is needed first.
    pub fn is_new(&self) -> bool {
        self.others.is_none()
    }

    /// Whether it can be accelerated; not with a `latexmkrc` we don't fully understand.
    pub fn is_plain(&self) -> bool {
        latexmk::is_plain(&self.job)
    }

    /// What stops it from being accelerated; see [`rc::blocks`](crate::rc::blocks).
    pub fn blocks(&self) -> Option<Option<Odd>> {
        rc::blocks(&self.job)
    }

    /// Why unsaved text can't be typeset; `None` if it can.
    pub fn refuses(&self) -> Option<Refusal> {
        if !self.is_plain() {
            return Some(Refusal::Settings(self.blocks().flatten()));
        }
        if self.claim.is_taken() {
            return Some(Refusal::Elsewhere);
        }
        self.is_new().then_some(Refusal::First)
    }

    /// Chooses which engines stand by from now on. Those no longer wanted end at once.
    pub fn keep(&mut self, keep: Keep) {
        if !keep.near {
            self.deep = None;
        }
        if !keep.saving {
            self.spare = None;
        }
        self.keep = keep;
    }

    /// How long preparing an engine takes, going by the fastest time.
    pub fn ready_time(&self) -> Option<Duration> {
        Some(self.ready.load(Relaxed)).filter(|ms| *ms != u64::MAX).map(Duration::from_millis)
    }

    /// Everything to be prepared ahead of time is ready, apart from the [spare](Keep::saving) one.
    pub fn is_ready(&self) -> bool {
        !self.start.iter().chain(self.deep.iter().map(|(slot, _)| slot)).any(Slot::preparing)
    }

    /// Waits until it [is ready](Self::is_ready) or cancelled. Take the unsaved text only after this, so that anything
    /// typed in the meantime is typeset too.
    pub fn wait_ready(&self, cancel: &Cancel) {
        while !self.is_ready() && !cancel.cancelled() {
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    /// Waits until everything to be prepared ahead of time is ready. For tests and benchmarks.
    pub fn settle(&self) {
        for slot in self.start.iter().chain(&self.spare).chain(self.deep.iter().map(|(slot, _)| slot)) {
            slot.look(true, |_| Some(()));
        }
    }

    /// An engine is stopped before the place being edited and can be used right now.
    pub fn is_near(&self) -> bool {
        let others = self.others.as_ref().and_then(|others| others.stale(&self.job));
        let texts = Texts::new(self.job.main.parent().unwrap_or(Path::new("")), HashMap::new());
        let scan = scan::scan_unsaved(&self.job.main, HashMap::new()).map(|(scan, _)| Arc::new(scan));
        let seen = Seen { text: vec![], scan, texts };
        let now = self.now_with(self.scan.clone(), &seen, None);
        let Some(now) = now.filter(|_| others.is_some_and(|stale| stale.is_empty())) else { return false };
        self.deep.as_ref().is_some_and(|(slot, _)| slot.look(false, |standby| standby.fits(&self.job, &now)).is_some())
    }

    /// Builds until finished. Calls `each` for every result; the final one's [`last`](Output::last) is true.
    ///
    /// `keep`: after finishing, have an engine read the packages ahead of time and stand by for the next build.
    pub fn build(
        &mut self,
        mode: Mode,
        keep: bool,
        cancel: &Cancel,
        each: &mut dyn FnMut(Output),
    ) -> Result<(), Failure> {
        let owner = keep.then(|| self.claim.own()).flatten();
        let elsewhere = keep && owner.is_none();
        let keep = owner.is_some();
        let busy = self.claim.busy(cancel)?;
        if busy.other && self.others.is_some() {
            note("another window or program has built this document; starting over from its results");
            self.start_over();
        }
        let seen = self.see(HashMap::new())?;
        // What was just typeset is what has now been saved; no need to do it again
        let stale = |others: &Others| others.stale(&self.job).is_none_or(|tools| !tools.is_empty());
        let live = self.live.take().filter(|live| live.whole && live.fits(&seen.texts, &seen.text, &self.job));
        let live = live.filter(|_| !self.others.as_ref().is_none_or(stale));
        if mode == Mode::Quick
            && let Some(output) = live.as_ref().and_then(|live| live.output.clone())
        {
            each(output);
            self.live = live;
            return Ok(());
        }
        // If stopped midway, what is left is incomplete
        Others::forget(&self.job);
        let mut last = None;
        let each = &mut |output: Output| {
            last = Some(output.clone());
            each(output);
        };
        let why = match (mode, self.full) {
            (Mode::Full, _) => Some(Why::Asked),
            _ if !latexmk::is_plain(&self.job) => Some(Why::Settings),
            _ if elsewhere => Some(Why::Elsewhere),
            (_, Some(why)) => Some(why),
            _ if self.others.is_none() => Some(Why::First),
            _ => self.quick(&seen, keep, cancel, each)?,
        };
        if let Some(why) = why {
            // If cancelled midway, it still has to finish the job next time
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
        // If nothing changes after this, the unsaved text needn't be typeset
        self.live = Some(Live { output: last, ..self.look_at(&seen) });
        self.remember();
        self.wait_if(keep, &seen);
        Ok(())
    }

    /// The current text, without a result yet.
    fn look_at(&self, seen: &Seen) -> Live {
        Live {
            output: None,
            whole: false,
            held: None,
            texts: self.texts.iter().chain(&seen.texts.unsaved).map(|(k, v)| (k.clone(), v.clone())).collect(),
            main: seen.text.clone(),
            inputs: HashSet::new(),
            begun: SystemTime::now(),
            start: Start::of(&self.job),
        }
    }

    /// On errors `latexmk` stops after one pass. If there is a PDF, hand it out first, and finish the bibliography and
    /// numbers ourselves. `false` if that can't be finished.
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
        // Not an engine error, so typesetting again won't help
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

    /// Remembers which errors and unclosed things there were this time.
    fn know(&mut self, problems: &[Problem]) {
        let errors = problems.iter().filter(|problem| problem.level == Level::Error);
        self.known = errors.cloned().collect();
        self.outside = self.known.iter().filter(|problem| problem.file.is_none()).cloned().collect();
        self.know_opens();
    }

    /// Typesets what is in the editor with a standby engine, in one pass. `unsaved` are the files not saved yet; the
    /// rest are taken from disk. Runs no other programs, so the numbers may not all be right yet; a later
    /// [`build`](Self::build) on saving completes them. Half-written text is not typeset, and the previous results are
    /// left alone.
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
            Ok(Unsaved::Runs) => "the text runs programs directly".to_owned(),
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
        // Keeps the right while the only engine is being used
        let Some(_owner) = self.claim.own() else { return Ok(Unsaved::Unable) };
        let busy = self.claim.busy(cancel)?;
        if busy.other {
            self.start_over();
            if self.others.is_none() {
                return Ok(Unsaved::Unable);
            }
        }
        let seen = self.see(unsaved)?;
        if let Some(live) = self.live.as_ref().filter(|live| live.fits(&seen.texts, &seen.text, &self.job)) {
            return Ok(if live.output.is_some() { Unsaved::Same } else { Unsaved::Held(live.held.clone()) });
        }
        self.live = None;
        let mut live = self.look_at(&seen);
        if let Some(held) = self.half_written(&seen.texts) {
            live.held = Some(held.clone());
            self.live = Some(live);
            return Ok(Unsaved::Held(Some(held)));
        }
        let mut texts = self.texts.values().chain(seen.texts.unsaved.values());
        if shell::is_open(&self.job) && texts.any(|text| shell::runs_directly(text)) {
            return Ok(Unsaved::Runs);
        }
        let Some(now) = self.now_with(self.scan.clone(), &seen, None) else { return Ok(Unsaved::Unable) };
        let mut passed = self.pass(&now, &seen, true, false, cancel)?;
        if matches!(passed, Passed::Unfit) {
            // The preamble was edited, or the engine was retired: read the packages again
            self.wait_if(true, &seen);
            passed = self.pass(&now, &seen, true, false, cancel)?;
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

    /// Something unclosed that wasn't there at the last build.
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
        // Packages aren't among the walked files; compare with the saved version
        let styles = || texts.unsaved.iter().filter(|(name, _)| !self.texts.contains_key(*name));
        walked.or_else(|| {
            styles().filter(|(name, _)| is_style(name)).find_map(|(name, text)| {
                let saved = std::fs::read(dir.join(name)).unwrap_or_default();
                held(name, text, &open::find(&String::from_utf8_lossy(&saved)))
            })
        })
    }

    /// The first of the errors that weren't there before.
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

    /// Bibliography errors that haven't been fixed must be reported too; the engine doesn't know about them.
    fn with_outside(&self, mut output: Output) -> Output {
        if !self.outside.is_empty() {
            output.ok = false;
            output.problems.splice(0..0, self.outside.iter().cloned());
        }
        output
    }

    /// The source at the start of the build. By the time the next engine is prepared the files may have changed again,
    /// so take a look now.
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

    /// The current state; `scan` is the source used for the pass in the output folder. `bibs`: the bibliography just
    /// changed from the first to the second.
    fn now_with(&self, scan: Option<Arc<Scan>>, seen: &Seen, bibs: Option<(Vec<u8>, Vec<u8>)>) -> Option<Now> {
        let files = standby::carried(&self.job).ok()?;
        let stem = self.job.main.file_stem()?.to_str()?;
        let mut known = Known::new(scan, stem, &files);
        if let Some((old, new)) = bibs {
            known = known.with_bibs(numbers::State::read(stem, &files).follow_bibs(&old, &new));
        }
        let guess = known.guess(seen.scan.as_deref());
        Some(Now { files, guess, texts: seen.texts.clone() })
    }

    /// Has the standby engine typeset it; returns whether everything is finished.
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
            let mut passed = self.pass(&now, seen, keep, true, cancel)?;
            // The preamble was edited and the standby engine had already read the old one, or it was retired: read the
            // packages again
            if matches!(passed, Passed::Unfit) {
                self.start = self.prepare(seen, None, now.files.clone(), None);
                passed = self.pass(&now, seen, keep, true, cancel)?;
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
                // The index and the like are unchanged, so the last result is the final one
                each(Output { last: true, ..output });
                return Ok(None);
            }
            fresh = Some(ran.unwrap_or_default());
            scan = seen.scan.clone();
        }
        Ok(Some(Why::Unfinished))
    }

    /// Runs one pass with a standby engine. `saved`: the spare one may be used too.
    fn pass(
        &mut self,
        now: &Now,
        seen: &Arc<Seen>,
        keep: bool,
        saved: bool,
        cancel: &Cancel,
    ) -> Result<Passed, Failure> {
        let fits = |standby: &Standby| standby.fits(&self.job, now);
        // If the one stopped further on isn't ready, don't wait; use the one stopped at the start
        let deep = self.deep.as_ref().and_then(|(slot, _)| slot.look(false, fits));
        // What it read is already out of date, so don't wait for it to be ready
        let state = &now.guess.state;
        let stuck = |slot: &Slot| {
            slot.given.is_stuck(state) || state.is_biblatex() && slot.list.as_ref() != self.list(&now.files)
        };
        let [start, spare] = [&self.start, &self.spare].map(|slot| slot.as_ref().is_some_and(stuck));
        if start {
            self.start = None;
        }
        if spare {
            self.spare = None;
        }
        let (slot, plan) = if let Some(plan) = deep {
            (self.deep.take().map(|(slot, _)| slot), plan)
        } else if let Some((at, plan)) = first_ready([self.start.as_ref(), self.spare.as_ref().filter(|_| saved)], fits)
        {
            (if at == 0 { self.start.take() } else { self.spare.take() }, plan)
        } else {
            return Ok(Passed::Unfit);
        };
        let Some((standby, others)) = slot.and_then(Slot::take).zip(self.others.as_ref()) else {
            return Ok(Passed::Unfit);
        };
        let (at_start, begun) = (standby.at_start(), Instant::now());
        if at_start && keep && self.start.is_none() {
            // Prepare the next one now; it comes in handy if another pass is needed
            self.start = self.prepare(seen, None, now.files.clone(), None);
        }
        // Only accept errors that were there before. New ones may be our doing, and only count once `latexmk` has
        // confirmed them
        let allow = |problems: &[Problem]| all_known(&self.known, problems);
        let made = match standby.finish(plan, now, others, &allow, cancel) {
            Ok(Finished::Made(made)) => made,
            Ok(Finished::Held(problems)) => return Ok(Passed::Held(problems)),
            Err(runner::process::Failure::Cancelled) => return Err(Failure::Cancelled),
            // Whatever the reason, a normal build will run into it again and report it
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

    /// Runs the programs that are due. Outer `None`: there was an error, let `latexmk` report it; inner `None`: all
    /// results are the same as before.
    fn run_owed(&mut self, cancel: &Cancel) -> Result<Option<Option<Fresh>>, Failure> {
        let Some(others) = self.others.as_mut() else { return Ok(None) };
        let out = self.job.folder();
        let mut fresh = None;
        while let Some(&tool) = self.owed.first() {
            let made = out.join(self.job.main.with_extension(tool.makes()).file_name().unwrap_or_default());
            let old = std::fs::read(&made).ok();
            match others.run(tool, &self.job, cancel) {
                Ok(true) => {}
                Err(runner::process::Failure::Cancelled) => return Err(Failure::Cancelled),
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

    /// The bibliography.
    fn list<'a>(&self, files: &'a HashMap<PathBuf, Vec<u8>>) -> Option<&'a Vec<u8>> {
        files.get(Path::new(self.job.main.with_extension("bbl").file_name()?))
    }

    /// Prepares an engine in the background, once the one in `after` is no longer being prepared.
    fn prepare(
        &self,
        seen: &Arc<Seen>,
        deep: Option<Deep>,
        given: HashMap<PathBuf, Vec<u8>>,
        after: Option<&Slot>,
    ) -> Option<Slot> {
        let (job, seen) = (self.job.clone(), seen.clone());
        let state = numbers::State::read(job.main.file_stem()?.to_str()?, &given);
        let list = self.list(&given).cloned();
        let ready = self.ready.clone();
        let after = after.map(|slot| slot.state.clone());
        Some(Slot::new(state, list, (seen.clone(), given.clone()), self.keep.rest, self.claim.held(), move |cancel| {
            let place = match (&deep, &after) {
                (Some(_), _) => "in the text",
                (_, Some(_)) => "kept for saving",
                _ => "at the start",
            };
            if let Some((state, changed)) = after.as_deref() {
                drop(changed.wait_while(state.lock().unwrap(), |now| matches!(now, State::Preparing)).unwrap());
                if cancel.cancelled() {
                    return None;
                }
            }
            let begun = Instant::now();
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
            (self.start, self.spare, self.deep) = (None, None, None);
        }
    }

    /// Prepares the engines for next time; keeps those that are still usable.
    fn wait(&mut self, seen: &Arc<Seen>) {
        let walk = self.walk.take();
        let Some(now) = self.now_with(seen.scan.clone(), seen, None).filter(|_| self.others.is_some()) else {
            return (self.start, self.spare, self.deep) = (None, None, None);
        };
        // Waiting for it to be ready takes a second or two when the result has long been there, so avoid waiting if
        // possible
        let usable = |slot: &Slot| {
            slot.will_fit(seen, &now) || slot.look(true, |standby| standby.fits(&self.job, &now)).is_some()
        };
        let kept = self.start.as_ref().is_some_and(usable);
        if !kept {
            self.start = self.prepare(seen, None, now.files.clone(), None);
        }
        let deep = self.edited.filter(|_| self.keep.near).zip(walk).and_then(|(line, walk)| {
            let stop = walk.before(line, MARGIN)?.clone();
            let saves = self.took?.mul_f64(stop.at as f64 / walk.len().max(1) as f64);
            (saves >= WORTH).then(|| walk.read_until(stop))
        });
        if deep.is_some() {
            // Typing uses up that one, and the one at the start is left for saving
            self.spare = None;
        } else if self.keep.saving && self.keep.busy && self.job.engine != Some(Engine::XeLatex) {
            // While it is being prepared we can't tell, but what suits the other one suits it too
            let fits = |standby: &Standby| standby.fits(&self.job, &now);
            let usable = |slot: &Slot| if slot.preparing() { kept } else { slot.look(false, fits).is_some() };
            if !self.spare.as_ref().is_some_and(usable) {
                self.spare = self.prepare(seen, None, now.files.clone(), self.start.as_ref());
            }
        }
        let Some(deep) = deep else { return self.deep = None };
        let near = |at: usize| at <= deep.stop.at && deep.stop.at - at < 200;
        let keep = self.deep.as_ref().is_some_and(|(slot, at)| {
            near(*at) && !slot.preparing() && slot.look(false, |standby| standby.fits(&self.job, &now)).is_some()
        });
        if !keep {
            let at = deep.stop.at;
            self.deep = self.prepare(seen, Some(deep), now.files, None).map(|slot| (slot, at));
        }
    }
}
