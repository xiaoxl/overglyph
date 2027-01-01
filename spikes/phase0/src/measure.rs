//! Measures in a real window. Each item runs in its own process, so their memory doesn't affect each other.

use std::cell::Cell;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui_kit::*;
use sysinfo::{ProcessRefreshKind, ProcessesToUpdate, System};

use crate::report::{note, row};
use crate::{App0, Scene, pdf, samples};

const KEYS: usize = 200;
const KEY_LIMIT: f64 = 8.;

pub type FirstFrame = Rc<Cell<Option<Duration>>>;

pub fn first_frame() -> FirstFrame {
    Rc::default()
}

async fn sleep(cx: &AsyncApp, ms: u64) {
    cx.background_executor().timer(Duration::from_millis(ms)).await;
}

pub async fn run(name: &str, window: AnyWindowHandle, view: Entity<App0>, first: FirstFrame, cx: &mut AsyncApp) {
    while first.get().is_none() {
        sleep(cx, 5).await;
    }
    let start = first.get().unwrap_or_default().as_secs_f64() * 1000.;
    row("启动到第一帧", start, "毫秒", (name == "empty").then_some(500.));
    sleep(cx, 3000).await;

    match name {
        "empty" => {
            memory("内存", None);
            idle_cpu(cx).await;
        }
        "edit" => {
            idle_cpu(cx).await;
            memory("内存", Some(80.));
            typing(window, &view, None, cx).await;
            memory("打字以后的内存", None);
        }
        "big" => {
            memory("内存", None);
            typing(window, &view, Some(25_000), cx).await;
            scrolling(window, &view, cx).await;
            memory("打字和滚动以后的内存", None);
        }
        "long" => typing(window, &view, Some(1), cx).await,
        "md" => markdown(window, &view, cx).await,
        "pdf" => release_pdf(window, &view, cx).await,
        #[cfg(windows)]
        "web" => release_web(&view, cx).await,
        _ => {}
    }
}

/// Counts only this process. The working set is roughly the number shown in Task Manager; committed memory is not
/// affected by the system reclaiming memory.
fn memory(name: &str, limit: Option<f64>) {
    let Some(m) = memory_stats::memory_stats() else { return note(name, "取不到") };
    row(name, m.physical_mem as f64 / 1e6, "MB", limit);
    if cfg!(windows) {
        row(&format!("{name}（提交）"), m.virtual_mem as f64 / 1e6, "MB", None);
    }
}

fn physical_mb() -> f64 {
    memory_stats::memory_stats().map_or(0., |m| m.physical_mem as f64 / 1e6)
}

/// First waits for the background work after opening a file (wrapping, highlighting) to finish, then measures idle
/// usage.
async fn idle_cpu(cx: &AsyncApp) {
    let me = sysinfo::get_current_pid().expect("支持的平台都有进程号");
    let mut sys = System::new();
    let mut cpu_ms = || {
        let what = ProcessRefreshKind::nothing().with_cpu();
        sys.refresh_processes_specifics(ProcessesToUpdate::Some(&[me]), false, what);
        sys.process(me).map_or(0, |p| p.accumulated_cpu_time()) as f64
    };
    let start = Instant::now();
    let mut quiet = 0;
    while quiet < 2 && start.elapsed() < Duration::from_secs(60) {
        let before = cpu_ms();
        sleep(cx, 1000).await;
        quiet = if cpu_ms() - before < 100. { quiet + 1 } else { 0 };
    }
    if quiet < 2 {
        note("后台工作", "60 秒还没有停下");
    } else {
        // We already waited 3 seconds before this, and the last 2 seconds were quiet.
        row("打开后后台工作持续", start.elapsed().as_secs_f64() + 1., "秒", None);
    }
    let before = cpu_ms();
    sleep(cx, 10_000).await;
    row("空闲 CPU（单核）", (cpu_ms() - before) / 100., "%", Some(0.5));
}

/// The time from an action until the frame is computed, not counting the GPU and waiting for the refresh.
fn timed(window: AnyWindowHandle, cx: &mut AsyncApp, f: impl FnOnce(&mut Window, &mut App)) -> f64 {
    let t = Instant::now();
    window.update(cx, |_, window, cx| f(window, cx)).expect("窗口还开着");
    // Split in two: notifications only reach the views when the first one ends.
    window.update(cx, |_, window, cx| window.draw(cx).clear(cx)).expect("窗口还开着");
    t.elapsed().as_secs_f64() * 1000.
}

fn spread(name: &str, mut ms: Vec<f64>, limit: f64) {
    ms.sort_by(f64::total_cmp);
    let at = |p: usize| ms[(ms.len() * p / 100).min(ms.len() - 1)];
    row(&format!("{name}，中位数"), at(50), "毫秒", None);
    row(&format!("{name}，95%"), at(95), "毫秒", Some(limit));
    row(&format!("{name}，最慢"), at(100), "毫秒", None);
}

/// Simulates key presses, taking the same path as a real keyboard. `line` is the line in whose middle the cursor is
/// placed first.
async fn typing(window: AnyWindowHandle, view: &Entity<App0>, line: Option<u32>, cx: &mut AsyncApp) {
    let editor = view.read_with(cx, |v, _| match &v.scene {
        Scene::Editor(e) => e.clone(),
        _ => unreachable!("只在编辑器里打字"),
    });
    let len = |cx: &mut AsyncApp| editor.read_with(cx, |e, _| e.text().len());
    if let Some(line) = line {
        window
            .update(cx, |_, window, cx| {
                editor.update(cx, |e, cx| {
                    let text = e.value();
                    let start: usize = text.split_inclusive('\n').take(line as usize).map(str::len).sum();
                    let row = text[start..].lines().next().unwrap_or_default();
                    let middle = row.char_indices().nth(row.chars().count() / 2).map_or(0, |(i, _)| i);
                    e.set_selected_range(start + middle..start + middle, cx);
                    e.focus(window, cx);
                });
            })
            .expect("窗口还开着");
        sleep(cx, 1000).await;
    }
    let before = len(cx);
    let mut ms = Vec::new();
    for i in 0..KEYS {
        let key = Keystroke::parse(["a", "b", "c", "d"][i % 4]).expect("合法的按键");
        ms.push(timed(window, cx, |window, cx| {
            window.dispatch_keystroke(key, cx);
        }));
        sleep(cx, 30).await;
    }
    if len(cx) != before + KEYS {
        return note("按键", &format!("无效：按了 {KEYS} 次，文字只多了 {} 字节", len(cx) - before));
    }
    spread("按键", ms, KEY_LIMIT);

    let mut ms = Vec::new();
    for i in 0..40 {
        let text = ["中", "文"][i % 2];
        ms.push(timed(window, cx, |window, cx| editor.update(cx, |e, cx| e.insert(text, window, cx))));
        sleep(cx, 30).await;
    }
    spread("输入汉字", ms, KEY_LIMIT);
}

async fn scrolling(window: AnyWindowHandle, view: &Entity<App0>, cx: &mut AsyncApp) {
    let editor = view.read_with(cx, |v, _| match &v.scene {
        Scene::Editor(e) => e.clone(),
        _ => unreachable!("只在编辑器里滚动"),
    });
    editor.update(cx, |e, cx| e.set_scroll_y_f64(0., cx));
    sleep(cx, 500).await;
    let mut ms = Vec::new();
    for i in 0..200 {
        // The first half scrolls slowly; the second half skips many lines each time.
        let step = if i < 100 { -90. } else { -5000. };
        ms.push(timed(window, cx, |_, cx| editor.update(cx, |e, cx| e.scroll_by_y_f64(step, cx))));
        sleep(cx, 16).await;
    }
    let fast = ms.split_off(100);
    spread("慢速滚动", ms, KEY_LIMIT);
    spread("快速滚动", fast, KEY_LIMIT);
}

async fn markdown(window: AnyWindowHandle, view: &Entity<App0>, cx: &mut AsyncApp) {
    memory("内存（300 多个公式）", None);
    let state = view.read_with(cx, |v, _| match &v.scene {
        Scene::Markdown(s) => s.clone(),
        _ => unreachable!("只测 Markdown"),
    });
    let mut text = samples::markdown(150);
    let mut ms = Vec::new();
    for _ in 0..30 {
        text.insert(text.len() / 2 - (0..4).find(|i| text.is_char_boundary(text.len() / 2 - i)).unwrap_or(0), '字');
        let t = Instant::now();
        state.update(cx, |s, cx| s.set_text(&text, cx));
        while state.read_with(cx, |s, _| s.is_parsing()) {
            sleep(cx, 1).await;
        }
        let parsed = t.elapsed().as_secs_f64() * 1000.;
        ms.push(parsed + timed(window, cx, |_, _| {}));
        sleep(cx, 50).await;
    }
    spread("改一个字到预览更新", ms, 50.);

    let list = state.read_with(cx, |s, _| s.list_state().clone());
    let mut ms = Vec::new();
    for _ in 0..200 {
        ms.push(timed(window, cx, |window, _| {
            list.scroll_by(px(90.));
            window.refresh();
        }));
        sleep(cx, 16).await;
    }
    spread("滚动预览", ms, KEY_LIMIT);
    memory("滚动以后的内存", None);
}

/// Renders everything once, reports the time, text and links, and returns the images of the first 3 pages.
pub fn load_pdf(path: &str) -> Vec<Arc<RenderImage>> {
    let bytes = std::fs::read(path).unwrap_or_else(|e| panic!("读不了 {path}：{e}"));
    let r = pdf::run(bytes, 1600., 3).unwrap_or_else(|e| panic!("{path} {e}"));
    row("打开", r.open_ms, "毫秒", None);
    note("页数", &r.page_ms.len().to_string());
    if !r.page_ms.is_empty() {
        spread("渲染一页", r.page_ms, 30.);
    }
    row("认不出文字的字形", 100. * r.unknown_glyphs as f64 / r.glyphs.max(1) as f64, "%", Some(0.));
    note("链接", &r.links.to_string());
    let start: String = r.text.chars().filter(|c| !c.is_whitespace()).take(40).collect();
    note("取出的文字（开头）", &start);
    r.first_pages.into_iter().map(pdf::to_gpui).collect()
}

async fn release_pdf(window: AnyWindowHandle, view: &Entity<App0>, cx: &mut AsyncApp) {
    memory("打开时的内存", Some(160.));
    let path = std::env::args().nth(3).expect("pdf 项目有文件参数");
    let mut after = Vec::new();
    for round in 0..10 {
        let old = view.update(cx, |v, cx| {
            cx.notify();
            std::mem::replace(&mut v.scene, Scene::Empty)
        });
        window
            .update(cx, |_, window, _| {
                if let Scene::Pdf(pages) = old {
                    for p in pages {
                        window.drop_image(p).expect("能释放图片");
                    }
                }
            })
            .expect("窗口还开着");
        sleep(cx, 1500).await;
        after.push(physical_mb());
        if round < 9 {
            let bytes = std::fs::read(&path).expect("刚读过");
            let report = pdf::run(bytes, 1600., 3).expect("刚打开过");
            let pages = report.first_pages.into_iter().map(pdf::to_gpui).collect();
            view.update(cx, |v, cx| {
                v.scene = Scene::Pdf(pages);
                cx.notify();
            });
            sleep(cx, 500).await;
        }
    }
    row("关闭后的内存（第 1 次）", after[0], "MB", None);
    row("关闭后的内存（第 10 次）", after[9], "MB", None);
    row("第 2 到第 10 次的增长", (after[9] - after[1]).max(0.), "MB", Some(10.));
}

/// All child processes started by this process: count and memory.
#[cfg(windows)]
fn children() -> (usize, f64) {
    use sysinfo::Pid;
    let mut sys = System::new();
    sys.refresh_processes_specifics(ProcessesToUpdate::All, true, ProcessRefreshKind::nothing().with_memory());
    let mut family: Vec<Pid> = vec![sysinfo::get_current_pid().expect("支持的平台都有进程号")];
    let mut i = 0;
    let mut bytes = 0;
    while let Some(&parent) = family.get(i) {
        for (pid, p) in sys.processes() {
            if p.parent() == Some(parent) && !family.contains(pid) {
                family.push(*pid);
                bytes += p.memory();
            }
        }
        i += 1;
    }
    (family.len() - 1, bytes as f64 / 1e6)
}

#[cfg(windows)]
async fn release_web(view: &Entity<App0>, cx: &mut AsyncApp) {
    sleep(cx, 3000).await;
    memory("本进程的内存", None);
    let (n, mb) = children();
    row("WebView2 子进程", n as f64, "个", None);
    row("WebView2 子进程的内存", mb, "MB", None);
    let pane = view.read_with(cx, |v, _| match &v.scene {
        Scene::Web(p) => p.clone(),
        _ => unreachable!("只测网页"),
    });
    pane.update(cx, |p, cx| p.close(cx));
    sleep(cx, 5000).await;
    row("关闭网页后剩下的子进程", children().0 as f64, "个", Some(0.));
}
