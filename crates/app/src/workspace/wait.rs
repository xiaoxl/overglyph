//! 编译在等什么：机器忙的时候为什么慢、还要多久，写在状态栏里。
//!
//! 只有等得比平时久才说，免得一直闪。

use host::urgency::{self, Load};
use overglyph_tex::quicktex::notes::note;

use super::*;

/// 处理器用了这么多就算忙。
const BUSY: f32 = 90.0;

/// 多久看一次。
const EACH: Duration = Duration::from_millis(400);

/// 忙的时候两次更新之间最多歇多久。歇得跟做的一样长，平均最多用半个核；再长用户就觉得没在更新。
const REST: Duration = Duration::from_secs(8);

/// 现在这件事的情况。
pub(super) struct Wait {
    begun: Instant,
    /// 处理器用了百分之几。
    pub(super) cpu: f32,
    /// 这件事做到现在，见过处理器忙。
    was_busy: bool,
    /// 在等引擎准备好。
    pub(super) preparing: bool,
    /// 忙的时候两次更新之间歇一歇，到这时为止。
    rest: Option<Instant>,
    /// 测试里装作在不在打字。
    typing: Option<bool>,
    _task: Task<()>,
}

impl Default for Wait {
    fn default() -> Self {
        let begun = Instant::now();
        Self { begun, cpu: 0.0, was_busy: false, preparing: false, rest: None, typing: None, _task: Task::ready(()) }
    }
}

/// 比平时慢了，平时要多久。
pub(super) struct Slow {
    pub(super) usual: Duration,
}

fn rest(cost: Duration) -> Duration {
    cost.clamp(Duration::from_secs(1), REST)
}

fn seconds(time: Duration) -> String {
    // 说“0 秒”没有意思
    time.as_secs_f64().ceil().max(1.0).to_string()
}

impl Workspace {
    /// 用户保存了 LaTeX，在等结果。
    pub(super) fn hurry_latex(&mut self, path: &Path) {
        if is_tex_source(path) {
            self.hurry = Some(urgency::hurry());
            self.wait.begun = Instant::now();
        }
    }

    /// 开始做一件事，看着机器忙不忙。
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

    /// 忙的时候刚更新过，要歇一歇；歇完会自己来。
    pub(super) fn must_rest(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let left = self.wait.rest.and_then(|end| end.checked_duration_since(Instant::now()));
        // 机器已经空下来，就不用歇了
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

    /// 刚边写边更新过一次。机器忙就歇一歇，`ready` 是准备一个引擎要多久。
    pub(super) fn rest_after(&mut self, main: &Path, ready: Option<Duration>) {
        let cost = self.usual.get(main).copied().unwrap_or_default() + ready.unwrap_or_default();
        self.wait.rest = self.wait.was_busy.then(|| Instant::now() + rest(cost));
    }

    /// 记住平时要多久；这次慢得多，就返回平时的。
    pub(super) fn learn_time(&mut self, main: &Path, time: Duration) -> Option<Slow> {
        // 已经排好了，直接拿来用的不算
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
            // 文档慢慢变长，平时的也慢慢变
            *usual += (time - *usual) / 10;
        }
        slow
    }

    /// 装作机器这么忙、这件事已经做了这么久，给测试用。
    pub fn pretend_wait(&mut self, cpu: f32, time: Duration, live: bool, typing: bool) {
        self.wait.typing = Some(typing);
        self.wait.cpu = cpu;
        self.wait.was_busy = cpu >= BUSY;
        self.wait.begun = Instant::now().checked_sub(time).unwrap();
        self.work = if live { Work::Live { fresh: true } } else { Work::Idle };
        self.wait.rest = (!live).then(|| Instant::now() + time);
    }

    /// 编译存了盘的时候怎么说。
    pub(super) fn building_label(&self) -> String {
        let time = self.wait.begun.elapsed();
        if self.work != Work::Build || time < Duration::from_millis(1500) {
            return t(Msg::StatusBuilding).to_owned();
        }
        let what = if self.hurry.is_some() { Msg::StatusWaitHurry } else { Msg::StatusWaitBuild };
        fill(t(what), &[("time", &seconds(time))])
    }

    /// 边写边编译在等什么；不用说就是 `None`。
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
