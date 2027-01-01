//! Measures how smooth typing is; normally off. It only measures when the environment variable `OVERGLYPH_PACE=file` is
//! set, adding a few lines to the file every second: `key milliseconds` is the time from a key press that changed the
//! text to the start of drawing the next frame; `stall milliseconds` is how long the UI stopped responding.

use std::io::Write as _;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use gpui_kit::*;

const BEAT: Duration = Duration::from_millis(4);

/// Measuring is on.
struct Pace(async_channel::Sender<(&'static str, Duration)>);

impl Global for Pace {}

/// Starts measuring if it was asked for.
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
            // Timers are always off by a few milliseconds, and by more on Windows.
            if late > Duration::from_millis(12) {
                let _ = sender.try_send(("stall", late));
            }
        }
    })
    .detach();
}

/// A character was just changed.
pub(crate) fn typed(window: &mut Window, cx: &mut App) {
    if let Some(pace) = cx.try_global::<Pace>() {
        let (sender, begun) = (pace.0.clone(), Instant::now());
        window.on_next_frame(move |_, _| {
            let _ = sender.try_send(("key", begun.elapsed()));
        });
    }
}
