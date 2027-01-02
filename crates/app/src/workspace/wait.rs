//! What a build is waiting for: why it is slow when the machine is busy and how much longer it will take, shown in the
//! status bar. What happens when is decided by [`Desk`](overglyph_tex::warmtex::desk::Desk).

use host::urgency::Load;
use overglyph_tex::warmtex::desk::When;
use overglyph_tex::warmtex::queue::{LOOK, What};

use super::*;

fn seconds(time: Duration) -> String {
    // Saying "0 seconds" makes no sense
    time.as_secs_f64().ceil().max(1.0).to_string()
}

impl Workspace {
    /// The user saved a LaTeX file, or a Quarto document shown as a PDF, and is waiting for the result.
    pub(super) fn hurry_saved(&mut self, path: &Path, cx: &App) {
        if is_tex_source(path) || self.wants_pdf(path, cx) {
            self.desk.queue.hurry();
        }
    }

    /// Watches whether the machine is busy during the work that has just started.
    pub(super) fn watch_load(&mut self, cx: &mut Context<Self>) {
        self.watching_load = cx.spawn(async move |this, cx| {
            let mut load = Load::default();
            load.look();
            loop {
                cx.background_executor().timer(LOOK).await;
                let looked = cx.background_spawn(async move {
                    let cpu = load.look();
                    (load, cpu)
                });
                let cpu;
                (load, cpu) = looked.await;
                let going = this.update(cx, |this, cx| {
                    let before = (this.wait_label(), this.building_label());
                    this.desk.queue.look(cpu);
                    if before != (this.wait_label(), this.building_label()) || this.desk.queue.rests() {
                        cx.notify();
                    }
                    this.desk.queue.watches()
                });
                if !going.unwrap_or(false) {
                    return;
                }
            }
        });
    }

    /// Whether to typeset unsaved text now. If it has to rest because the machine is busy and there was an update just
    /// now, it continues by itself after the rest.
    pub(super) fn updates_now(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let left = match self.desk.when() {
            When::Now => return true,
            When::Later | When::Never => return false,
            When::After(left) => left,
        };
        self.pause = cx.spawn_in(window, async move |this, cx| {
            cx.background_executor().timer(left).await;
            let _ = this.update_in(cx, |this, window, cx| this.build_unsaved(window, cx));
        });
        false
    }

    /// Pretends the machine is this busy and the work has taken this long, for tests.
    pub fn pretend_wait(&mut self, cpu: f32, time: Duration, live: bool, typing: bool) {
        self.desk.queue.pretend(cpu, time, live, typing);
    }

    /// What to say while building a saved file.
    pub(super) fn building_label(&self) -> String {
        let Some((time, hurry)) = self.desk.queue.building() else { return t(Msg::StatusBuilding).to_owned() };
        let what = if hurry { Msg::StatusWaitHurry } else { Msg::StatusWaitBuild };
        fill(t(what), &[("time", &seconds(time))])
    }

    /// What the build while typing is waiting for; `None` when there is nothing to say.
    pub fn wait_label(&self) -> Option<String> {
        let waiting = self.desk.queue.waiting()?;
        let what = match waiting.what {
            What::Rest => Msg::StatusWaitRest,
            What::Saved => Msg::StatusWaitHurry,
            What::Typing => Msg::StatusWaitTyping,
            What::Engine => Msg::StatusWaitEngine,
            What::Update => Msg::StatusWaitUpdate,
        };
        let label = fill(t(what), &[("time", &seconds(waiting.time))]);
        let says = waiting.busy && matches!(waiting.what, What::Engine | What::Update);
        Some(if says { fill(t(Msg::StatusWaitBusy), &[("what", &label)]) } else { label })
    }
}

#[cfg(test)]
mod tests {
    use super::{Duration, seconds};

    #[test]
    fn times_are_never_zero() {
        assert_eq!(seconds(Duration::from_millis(10)), "1");
        assert_eq!(seconds(Duration::from_millis(4100)), "5");
    }
}
