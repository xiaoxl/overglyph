//! What was done recently and why it wasn't accelerated. When the user says "it's still slow", this shows the reason.

use std::collections::VecDeque;
use std::sync::Mutex;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// Keep only this many of the latest notes.
const MOST: usize = 80;

static NOTES: Mutex<VecDeque<String>> = Mutex::new(VecDeque::new());

/// Adds a note.
pub fn note(text: impl AsRef<str>) {
    let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_secs() % 86400;
    let line = format!("{:02}:{:02}:{:02}Z {}", now / 3600, now / 60 % 60, now % 60, text.as_ref());
    let mut notes = NOTES.lock().unwrap();
    // Don't keep repeating identical ones
    if notes.back().is_some_and(|last| last.get(10..) == line.get(10..)) {
        return;
    }
    notes.push_back(line);
    if notes.len() > MOST {
        notes.pop_front();
    }
}

/// The notes so far, oldest first.
pub fn all() -> Vec<String> {
    NOTES.lock().unwrap().iter().cloned().collect()
}

pub(crate) fn seconds(time: Duration) -> String {
    format!("{:.2} s", time.as_secs_f64())
}
