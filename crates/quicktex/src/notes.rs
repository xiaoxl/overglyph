//! 最近做了什么、为什么没有加速。用户说“还是慢”的时候，看这个就知道原因。

use std::collections::VecDeque;
use std::sync::Mutex;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// 只留最近的这么多条。
const MOST: usize = 80;

static NOTES: Mutex<VecDeque<String>> = Mutex::new(VecDeque::new());

/// 记一条。
pub fn note(text: impl AsRef<str>) {
    let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_secs() % 86400;
    let line = format!("{:02}:{:02}:{:02}Z {}", now / 3600, now / 60 % 60, now % 60, text.as_ref());
    let mut notes = NOTES.lock().unwrap();
    // 一直一样的不重复记
    if notes.back().is_some_and(|last| last.get(10..) == line.get(10..)) {
        return;
    }
    notes.push_back(line);
    if notes.len() > MOST {
        notes.pop_front();
    }
}

/// 记过的，旧的在前。
pub fn all() -> Vec<String> {
    NOTES.lock().unwrap().iter().cloned().collect()
}

pub(crate) fn seconds(time: Duration) -> String {
    format!("{:.2} s", time.as_secs_f64())
}
