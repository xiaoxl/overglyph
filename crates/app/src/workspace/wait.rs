//! What a build is waiting for: why it is slow when the machine is busy and how much longer it will take, shown in the
//! status bar.
//!
//! Only says so when the wait is longer than usual, to avoid constant flicker.

use host::urgency::{self, Load};
use overglyph_tex::quicktex::{Keep, notes::note};

use super::*;

/// CPU usage from which the machine counts as busy.
const BUSY: f32 = 90.0;

/// How often to look.
const EACH: Duration = Duration::from_millis(400);

/// The longest rest between two updates when busy. Resting as long as the work took uses at most half a core on
/// average; any longer and the user would think it is not updating.
const REST: Duration = Duration::from_secs(8);

/// The state of the current piece of work.
pub(super) struct Wait {
    begun: Instant,
    /// CPU usage in percent.
    pub(super) cpu: f32,
    /// Whether the CPU has been busy at some point during this work.
    was_busy: bool,
    /// Waiting for an engine to get ready.
    pub(super) preparing: bool,
    /// When busy, rest between two updates until this time.
    rest: Option<Instant>,
    /// In tests, pretend that the user is or isn't typing.
    typing: Option<bool>,
    _task: Task<()>,
}

impl Default for Wait {
    fn default() -> Self {
        let begun = Instant::now();
        Self { begun, cpu: 0.0, was_busy: false, preparing: false, rest: None, typing: None, _task: Task::ready(()) }
    }
}

/// Slower than usual, and how long it usually takes.
pub(super) struct Slow {
    pub(super) usual: Duration,
}

fn rest(cost: Duration) -> Duration {
    cost.clamp(Duration::from_secs(1), REST)
}

fn seconds(time: Duration) -> String {
    // Saying "0 seconds" makes no sense
    time.as_secs_f64().ceil().max(1.0).to_string()
}

impl Workspace {
    /// The user saved a LaTeX file, or a Quarto document shown as a PDF, and is waiting for the result.
    pub(super) fn hurry_saved(&mut self, path: &Path, cx: &App) {
        if is_tex_source(path) || self.wants_pdf(path, cx) {
            self.hurry = Some(urgency::hurry());
            self.wait.begun = Instant::now();
        }
    }

    /// Which LaTeX engines may stand by, according to the settings and to how busy the machine was lately.
    pub(super) fn keeps(&self, cx: &App) -> Keep {
        let settings = cx.global::<Session>().settings();
        Keep {
            near: settings.latex_standby_edit,
            saving: settings.latex_standby_save,
            busy: self.wait.was_busy || self.wait.cpu >= BUSY,
            rest: Duration::from_secs(settings.latex_standby_minutes as u64 * 60),
        }
    }

    /// Starts a piece of work and watches whether the machine is busy.
    pub(super) fn watch_wait(&mut self, cx: &mut Context<Self>) {
        let (rest, cpu) = (self.wait.rest, self.wait.cpu);
        self.wait = Wait { rest, cpu, _task: self.watch(cx), ..Wait::default() };
    }

    fn watch(&self, cx: &mut Context<Self>) -> Task<()> {
        cx.spawn(async move |this, cx| {
            let mut load = Load::default();
            load.look();
            loop {
                cx.background_executor().timer(EACH).await;
                let looked = cx.background_spawn(async move {
                    let cpu = load.look();
                    (load, cpu)
                });
                let cpu;
                (load, cpu) = looked.await;
                let going = this.update(cx, |this, cx| {
                    let before = (this.wait_label(), this.building_label());
                    this.wait.cpu = cpu;
                    this.wait.was_busy |= cpu >= BUSY;
                    if before != (this.wait_label(), this.building_label()) || this.wait.rest.is_some() {
                        cx.notify();
                    }
                    this.work != Work::Idle || this.wait.rest.is_some()
                });
                if !going.unwrap_or(false) {
                    return;
                }
            }
        })
    }

    /// Whether to rest because the machine is busy and there was an update just now; it continues by itself after the
    /// rest.
    pub(super) fn must_rest(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let left = self.wait.rest.and_then(|end| end.checked_duration_since(Instant::now()));
        // The machine is free again, so no need to rest
        let Some(left) = left.filter(|left| !left.is_zero() && self.wait.cpu >= BUSY) else {
            self.wait.rest = None;
            return false;
        };
        self.pause = cx.spawn_in(window, async move |this, cx| {
            cx.background_executor().timer(left.min(Duration::from_secs(1))).await;
            let _ = this.update_in(cx, |this, window, cx| this.build_unsaved(window, cx));
        });
        true
    }

    /// An update while typing has just finished. Rests if the machine is busy; `ready` is how long it takes to prepare
    /// an engine.
    pub(super) fn rest_after(&mut self, main: &Path, ready: Option<Duration>) {
        let cost = self.usual.get(main).copied().unwrap_or_default() + ready.unwrap_or_default();
        self.wait.rest = self.wait.was_busy.then(|| Instant::now() + rest(cost));
    }

    /// Remembers how long it usually takes; if this time was much slower, returns the usual time.
    pub(super) fn learn_time(&mut self, main: &Path, time: Duration) -> Option<Slow> {
        // Already typeset and used directly, so it doesn't count
        if time < Duration::from_millis(100) {
            return None;
        }
        let busy = self.wait.was_busy;
        if busy {
            note(format!(
                "cpu {:.0}%, took {:.2} s, priority {:?}",
                self.wait.cpu,
                time.as_secs_f64(),
                urgency::level()
            ));
        }
        let Some(usual) = self.usual.get_mut(main) else {
            self.usual.insert(main.to_owned(), time);
            return None;
        };
        let slow = (busy && time > *usual * 2).then_some(Slow { usual: *usual });
        if time < *usual {
            *usual = time;
        } else if !busy {
            // The document grows slowly, so the usual time changes slowly too
            *usual += (time - *usual) / 10;
        }
        slow
    }

    /// Pretends the machine is this busy and the work has taken this long, for tests.
    pub fn pretend_wait(&mut self, cpu: f32, time: Duration, live: bool, typing: bool) {
        self.wait.typing = Some(typing);
        self.wait.cpu = cpu;
        self.wait.was_busy = cpu >= BUSY;
        self.wait.begun = Instant::now().checked_sub(time).unwrap();
        self.work = if live { Work::Live { fresh: true } } else { Work::Idle };
        self.wait.rest = (!live).then(|| Instant::now() + time);
    }

    /// What to say while building a saved file.
    pub(super) fn building_label(&self) -> String {
        let time = self.wait.begun.elapsed();
        if self.work != Work::Build || time < Duration::from_millis(1500) {
            return t(Msg::StatusBuilding).to_owned();
        }
        let what = if self.hurry.is_some() { Msg::StatusWaitHurry } else { Msg::StatusWaitBuild };
        fill(t(what), &[("time", &seconds(time))])
    }

    /// What the build while typing is waiting for; `None` when there is nothing to say.
    pub fn wait_label(&self) -> Option<String> {
        let busy = self.wait.cpu >= BUSY;
        let time = self.wait.begun.elapsed();
        let what = match self.work {
            Work::Build => return None,
            Work::Idle => {
                let left = self.wait.rest?.checked_duration_since(Instant::now()).filter(|_| busy)?;
                return Some(fill(t(Msg::StatusWaitRest), &[("time", &seconds(left))]));
            }
            Work::Live { .. } if time < Duration::from_millis(if busy { 1500 } else { 3000 }) => return None,
            Work::Live { .. } if self.hurry.is_some() => Msg::StatusWaitHurry,
            Work::Live { .. } if busy && self.wait.typing.unwrap_or_else(urgency::is_typing) => Msg::StatusWaitTyping,
            Work::Live { .. } if self.wait.preparing => Msg::StatusWaitEngine,
            Work::Live { .. } => Msg::StatusWaitUpdate,
        };
        let label = fill(t(what), &[("time", &seconds(time))]);
        let says = busy && matches!(what, Msg::StatusWaitEngine | Msg::StatusWaitUpdate);
        Some(if says { fill(t(Msg::StatusWaitBusy), &[("what", &label)]) } else { label })
    }
}

#[cfg(test)]
mod tests {
    use super::{Duration, rest, seconds};

    #[test]
    fn rests_no_longer_than_it_worked() {
        let secs = Duration::from_secs_f64;
        assert_eq!(rest(secs(0.3)), secs(1.0));
        assert_eq!(rest(secs(5.2)), secs(5.2));
        assert_eq!(rest(secs(90.0)), secs(8.0));
    }

    #[test]
    fn times_are_never_zero() {
        assert_eq!(seconds(Duration::from_millis(10)), "1");
        assert_eq!(seconds(Duration::from_millis(4100)), "5");
    }
}
