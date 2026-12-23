//! 量打字顺不顺，平时关着。设了环境变量 `OVERGLYPH_PACE=文件` 才量，每秒往文件里加几行：
//! `key 毫秒` 是按键改了文字以后，到下一帧开始画；`stall 毫秒` 是界面停下来不理人的时间。

use std::io::Write as _;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use gpui_kit::*;

const BEAT: Duration = Duration::from_millis(4);

/// 正在量。
struct Pace(async_channel::Sender<(&'static str, Duration)>);

impl Global for Pace {}

/// 要量就开始。
pub(crate) fn start(cx: &mut App) {
    let Some(path) = std::env::var_os("OVERGLYPH_PACE").map(PathBuf::from) else { return };
    let (sender, found) = async_channel::unbounded::<(&'static str, Duration)>();
    std::thread::spawn(move || {
        while let Ok(first) = found.recv_blocking() {
            std::thread::sleep(Duration::from_secs(1));
            let all = std::iter::once(first).chain(std::iter::from_fn(|| found.try_recv().ok()));
            let text: String = all.map(|(what, time)| format!("{what} {:.1}\n", time.as_secs_f64() * 1000.)).collect();
            let file = std::fs::OpenOptions::new().create(true).append(true).open(&path);
            let _ = file.and_then(|mut file| file.write_all(text.as_bytes()));
        }
    });
    cx.set_global(Pace(sender.clone()));
    cx.spawn(async move |cx| {
        loop {
            let begun = Instant::now();
            cx.background_executor().timer(BEAT).await;
            let late = begun.elapsed().saturating_sub(BEAT);
            // 计时器本来就差几毫秒，Windows 上差得更多
            if late > Duration::from_millis(12) {
                let _ = sender.try_send(("stall", late));
            }
        }
    })
    .detach();
}

/// 刚改了一个字。
pub(crate) fn typed(window: &mut Window, cx: &mut App) {
    if let Some(pace) = cx.try_global::<Pace>() {
        let (sender, begun) = (pace.0.clone(), Instant::now());
        window.on_next_frame(move |_, _| {
            let _ = sender.try_send(("key", begun.elapsed()));
        });
    }
}
