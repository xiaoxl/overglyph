//! Decides when to build: one thing at a time, saving before typing, with pauses while the user types and rests while
//! the machine is busy.
//!
//! [`Queue`] starts nothing and has no thread, so it fits any program. Report what happens to it and do what it says:
//!
//! - The user typed: [`typed`](Queue::typed). After a pause of [`PAUSE`], ask [`may_update`](Queue::may_update) and
//!   [`rest`](Queue::rest), then start [`Work::Live`].
//! - The user saved: [`saved`](Queue::saved). If it returns true, start [`Work::Build`].
//! - The user asked for a build: start [`Work::Build`] right away; this cancels whatever is running.
//! - Starting: [`start`](Queue::start), then wait until the previous work has really stopped, as two programs must not
//!   write to one folder at the same time. Meanwhile, report the load every [`LOOK`] while
//!   [`watches`](Queue::watches).
//! - It ended: [`finish`](Queue::finish) says what to do next.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use runner::process::Cancel;
use runner::urgency::{self, Hurry};

use crate::Keep;
use crate::notes::note;

/// After a pause this long, typeset the unsaved text.
pub const PAUSE: Duration = Duration::from_millis(300);

/// How often to look at how busy the machine is.
pub const LOOK: Duration = Duration::from_millis(400);

/// CPU usage from which the machine counts as busy.
const BUSY: f32 = 90.0;

/// The longest rest between two updates when busy. Resting as long as the work took uses at most half a core on
/// average; any longer and the user would think it is not updating.
const REST: Duration = Duration::from_secs(8);

/// What is being done. Saving and typing in the meantime only say "it changed again".
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Work {
    /// Nothing.
    Idle,
    /// Building what is saved.
    Build,
    /// Typesetting unsaved text. `fresh`: what is being typeset is exactly the current text.
    Live {
        /// See above.
        fresh: bool,
    },
}

/// What to do after the work that has just ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Next {
    /// Something was saved in the meantime: build it.
    Build,
    /// Something was typed in the meantime: typeset it.
    Live,
}

/// Which work it is, for [`Queue::finish`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Turn(usize);

/// What the user is waiting for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum What {
    /// Resting because the machine is busy.
    Rest,
    /// The user saved, and that comes next.
    Saved,
    /// Giving way to the user's typing.
    Typing,
    /// An engine is getting ready.
    Engine,
    /// The update itself.
    Update,
}

/// A wait that is longer than usual.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Waiting {
    /// What for.
    pub what: What,
    /// How long it has taken so far; for [`What::Rest`], how long it will still take.
    pub time: Duration,
    /// The machine is busy.
    pub busy: bool,
}

/// The state of one window or document. Dropping it cancels the running work.
pub struct Queue {
    work: Work,
    turn: usize,
    /// Cancels the most recent work.
    cancel: Cancel,
    /// Saved again while busy.
    build_again: bool,
    /// Typed again while busy.
    update_again: bool,
    /// The user is waiting for the result, so the build gets a slightly higher priority.
    hurry: Option<Hurry>,
    /// When the current work began, or the user saved.
    since: Instant,
    /// CPU usage in percent.
    cpu: f32,
    /// Whether the machine has been busy at some point during this work.
    was_busy: bool,
    /// Waiting for an engine to get ready.
    preparing: bool,
    /// When busy, rest between two updates until this time.
    rest: Option<Instant>,
    /// How long an update usually takes for each document.
    usual: HashMap<PathBuf, Duration>,
    /// Documents that have been built once on the user's behalf.
    begun: HashSet<PathBuf>,
    /// In tests, pretend that the user is or isn't typing.
    typing: Option<bool>,
}

impl Default for Queue {
    fn default() -> Self {
        Self {
            work: Work::Idle,
            turn: 0,
            cancel: Cancel::default(),
            build_again: false,
            update_again: false,
            hurry: None,
            since: Instant::now(),
            cpu: 0.0,
            was_busy: false,
            preparing: false,
            rest: None,
            usual: HashMap::new(),
            begun: HashSet::new(),
            typing: None,
        }
    }
}

impl Drop for Queue {
    fn drop(&mut self) {
        self.cancel.cancel();
    }
}

fn rest(cost: Duration) -> Duration {
    cost.clamp(Duration::from_secs(1), REST)
}

impl Queue {
    /// What is being done.
    pub fn work(&self) -> Work {
        self.work
    }

    /// The user typed; what is being typeset is no longer the current text.
    pub fn typed(&mut self) {
        if let Work::Live { fresh } = &mut self.work {
            *fresh = false;
        }
    }

    /// The current text has just been taken to be typeset.
    pub fn took_text(&mut self) {
        (self.update_again, self.preparing) = (false, false);
        if let Work::Live { fresh } = &mut self.work {
            *fresh = true;
        }
    }

    /// Whether unsaved text may be typeset now. If not, [`finish`](Self::finish) will say when.
    pub fn may_update(&mut self) -> bool {
        self.update_again = self.work != Work::Idle;
        !self.update_again
    }

    /// Typeset the unsaved text again after the current work.
    pub fn update_later(&mut self) {
        self.update_again = true;
    }

    /// How long to wait before asking again, because the machine is busy and there was an update just now.
    pub fn rest(&mut self) -> Option<Duration> {
        let left = self.rest.and_then(|end| end.checked_duration_since(Instant::now()));
        // Once the machine is free again there is no need to rest
        let left = left.filter(|left| !left.is_zero() && self.cpu >= BUSY);
        if left.is_none() {
            self.rest = None;
        }
        left.map(|left| left.min(Duration::from_secs(1)))
    }

    /// Something was saved. Returns whether it may be built now; if not, [`finish`](Self::finish) will say when.
    ///
    /// Another build is not interrupted: with constant saving, a long document would never finish building. Typesetting
    /// unsaved text has to give way, unless it is typesetting exactly the current text.
    pub fn saved(&mut self) -> bool {
        self.build_again = self.work != Work::Idle;
        if self.work == (Work::Live { fresh: false }) {
            self.cancel.cancel();
        }
        !self.build_again
    }

    /// Build what is saved after the current work.
    pub fn build_later(&mut self) {
        self.build_again = true;
    }

    /// From now on the user is waiting for the result.
    pub fn hurry(&mut self) {
        self.hurry = Some(urgency::hurry());
        self.since = Instant::now();
    }

    /// The user has the result; what follows only prepares for later.
    pub fn hurry_ends(&mut self) {
        self.hurry = None;
    }

    /// Starts this work. A build makes whatever is running out of date and cancels it.
    pub fn start(&mut self, work: Work) -> (Cancel, Turn) {
        if work == Work::Build {
            self.cancel.cancel();
            self.build_again = false;
        }
        self.cancel = Cancel::default();
        self.work = work;
        self.turn += 1;
        (self.since, self.was_busy, self.preparing, self.typing) = (Instant::now(), false, false, None);
        (self.cancel.clone(), Turn(self.turn))
    }

    /// An engine still has to get ready before the text can be typeset.
    pub fn prepares(&mut self) {
        self.preparing = true;
    }

    /// This work ended. Returns what to do next.
    pub fn finish(&mut self, turn: Turn) -> Option<Next> {
        // Otherwise newer work has already begun
        if Turn(self.turn) != turn {
            return None;
        }
        self.work = Work::Idle;
        if std::mem::take(&mut self.build_again) {
            return Some(Next::Build);
        }
        self.hurry = None;
        std::mem::take(&mut self.update_again).then_some(Next::Live)
    }

    /// Cancels the current work and forgets what was to follow.
    pub fn stop(&mut self) {
        self.cancel.cancel();
        (self.build_again, self.update_again, self.hurry) = (false, false, None);
    }

    /// There is no earlier result to start from. Returns whether to build once on the user's behalf; if that has been
    /// done already, wait for the user to do it.
    pub fn begins(&mut self, main: &Path) -> bool {
        self.begun.insert(main.to_owned())
    }

    /// Whether the load matters now and [`look`](Self::look) should be called.
    pub fn watches(&self) -> bool {
        self.work != Work::Idle || self.rest.is_some()
    }

    /// Whether it rests between two updates.
    pub fn rests(&self) -> bool {
        self.rest.is_some()
    }

    /// The whole machine uses this much of its CPU, in percent.
    pub fn look(&mut self, cpu: f32) {
        self.cpu = cpu;
        self.was_busy |= cpu >= BUSY;
    }

    /// CPU usage in percent when last looked at.
    pub fn cpu(&self) -> f32 {
        self.cpu
    }

    /// Fills in whether the machine was busy lately.
    pub fn keep(&self, keep: Keep) -> Keep {
        Keep { busy: self.was_busy || self.cpu >= BUSY, ..keep }
    }

    /// An update of unsaved text has just finished. Rests if the machine is busy; `ready` is how long it takes to
    /// prepare an engine.
    pub fn updated(&mut self, main: &Path, ready: Option<Duration>) {
        let cost = self.usual.get(main).copied().unwrap_or_default() + ready.unwrap_or_default();
        self.rest = self.was_busy.then(|| Instant::now() + rest(cost));
    }

    /// Remembers how long it usually takes; if this time was much slower because the machine is busy, returns the
    /// usual time.
    pub fn learn(&mut self, main: &Path, time: Duration) -> Option<Duration> {
        // Already typeset and used directly, so it doesn't count
        if time < Duration::from_millis(100) {
            return None;
        }
        let busy = self.was_busy;
        if busy {
            let (cpu, time) = (self.cpu, time.as_secs_f64());
            note(format!("cpu {cpu:.0}%, took {time:.2} s, priority {:?}", urgency::level()));
        }
        let Some(usual) = self.usual.get_mut(main) else {
            self.usual.insert(main.to_owned(), time);
            return None;
        };
        let slow = (busy && time > *usual * 2).then_some(*usual);
        if time < *usual {
            *usual = time;
        } else if !busy {
            // The document grows slowly, so the usual time changes slowly too
            *usual += (time - *usual) / 10;
        }
        slow
    }

    /// How long an update usually takes for each document.
    pub fn usual(&self) -> &HashMap<PathBuf, Duration> {
        &self.usual
    }

    /// While building what is saved, how long it has taken if that is worth saying, and whether the user is waiting
    /// for it.
    pub fn building(&self) -> Option<(Duration, bool)> {
        let time = self.since.elapsed();
        (self.work == Work::Build && time >= Duration::from_millis(1500)).then_some((time, self.hurry.is_some()))
    }

    /// What an update of unsaved text is waiting for. Only if it takes longer than usual, to avoid constant flicker.
    pub fn waiting(&self) -> Option<Waiting> {
        let busy = self.cpu >= BUSY;
        let time = self.since.elapsed();
        let what = match self.work {
            Work::Build => return None,
            Work::Idle => {
                let time = self.rest?.checked_duration_since(Instant::now()).filter(|_| busy)?;
                return Some(Waiting { what: What::Rest, time, busy });
            }
            Work::Live { .. } if time < Duration::from_millis(if busy { 1500 } else { 3000 }) => return None,
            Work::Live { .. } if self.hurry.is_some() => What::Saved,
            Work::Live { .. } if busy && self.typing.unwrap_or_else(urgency::is_typing) => What::Typing,
            Work::Live { .. } if self.preparing => What::Engine,
            Work::Live { .. } => What::Update,
        };
        Some(Waiting { what, time, busy })
    }

    /// Pretends the machine is this busy and the work has taken this long, for tests.
    #[doc(hidden)]
    pub fn pretend(&mut self, cpu: f32, time: Duration, live: bool, typing: bool) {
        self.typing = Some(typing);
        (self.cpu, self.was_busy) = (cpu, cpu >= BUSY);
        self.since = Instant::now().checked_sub(time).unwrap();
        self.work = if live { Work::Live { fresh: true } } else { Work::Idle };
        self.rest = (!live).then(|| Instant::now() + time);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const LIVE: Work = Work::Live { fresh: false };

    #[test]
    fn rests_no_longer_than_it_worked() {
        let secs = Duration::from_secs_f64;
        assert_eq!(rest(secs(0.3)), secs(1.0));
        assert_eq!(rest(secs(5.2)), secs(5.2));
        assert_eq!(rest(secs(90.0)), secs(8.0));
    }

    #[test]
    fn saving_comes_before_typing() {
        let mut queue = Queue::default();
        assert!(queue.may_update());
        let (cancel, turn) = queue.start(LIVE);
        // Typed and saved while typesetting older text: that one gives way
        assert!(!queue.may_update() && !queue.saved());
        assert!(cancel.cancelled());
        assert_eq!(queue.finish(turn), Some(Next::Build));
        let (_, turn) = queue.start(Work::Build);
        assert_eq!(queue.finish(turn), Some(Next::Live), "typed earlier, and not typeset yet");
        assert_eq!(queue.work(), Work::Idle);
    }

    #[test]
    fn saving_keeps_what_is_still_right() {
        let mut queue = Queue::default();
        let (cancel, turn) = queue.start(LIVE);
        queue.took_text();
        assert!(!queue.saved() && !cancel.cancelled());
        queue.typed();
        assert!(!queue.saved() && cancel.cancelled());
        assert_eq!(queue.finish(turn), Some(Next::Build));
        // A build of saved files is never interrupted by saving again
        let (cancel, turn) = queue.start(Work::Build);
        assert!(!queue.saved() && !cancel.cancelled());
        assert_eq!(queue.finish(turn), Some(Next::Build));
    }

    #[test]
    fn a_build_the_user_asks_for_goes_first() {
        let mut queue = Queue::default();
        let (old, before) = queue.start(Work::Build);
        assert!(!queue.saved());
        let (new, turn) = queue.start(Work::Build);
        assert!(old.cancelled() && !new.cancelled());
        assert_eq!(queue.finish(before), None);
        assert_eq!(queue.work(), Work::Build);
        assert_eq!(queue.finish(turn), None, "what was saved is in this build");
    }

    #[test]
    fn stopping_forgets_what_was_to_follow() {
        let mut queue = Queue::default();
        let (cancel, turn) = queue.start(LIVE);
        queue.saved();
        queue.may_update();
        queue.stop();
        assert!(cancel.cancelled());
        assert_eq!(queue.finish(turn), None);
        let (cancel, _) = queue.start(Work::Build);
        drop(queue);
        assert!(cancel.cancelled());
    }

    #[test]
    fn rests_only_while_the_machine_is_busy() {
        let (mut queue, main) = (Queue::default(), Path::new("main.tex"));
        let (_, turn) = queue.start(LIVE);
        queue.updated(main, None);
        assert_eq!(queue.rest(), None);
        queue.look(99.0);
        queue.updated(main, Some(Duration::from_secs(4)));
        queue.finish(turn);
        assert!(queue.watches() && queue.keep(Keep::default()).busy);
        assert!(queue.rest().is_some_and(|left| left <= Duration::from_secs(1)));
        queue.look(20.0);
        assert_eq!(queue.rest(), None);
        assert!(!queue.watches());
    }

    #[test]
    fn notices_when_it_is_slow() {
        let (mut queue, main) = (Queue::default(), Path::new("main.tex"));
        let secs = Duration::from_secs;
        assert_eq!(queue.learn(main, secs(1)), None);
        assert_eq!(queue.learn(main, secs(3)), None, "not busy: the document has grown");
        queue.look(95.0);
        assert!(queue.learn(main, secs(9)).is_some_and(|usual| usual < secs(2)));
        assert!(queue.begins(main) && !queue.begins(main));
    }
}
