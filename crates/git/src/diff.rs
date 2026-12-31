//! 比较一个文件的两个版本，精确到词。
//!
//! LaTeX 里一段常常是一整行，所以改动混在一起显示：删掉的和新加的都留在句子里。

use std::ops::Range;
use std::time::{Duration, Instant};

use similar::{Algorithm, ChangeTag, DiffOp, TextDiff, capture_diff_slices_deadline};

/// 改动前后各显示几行没变的。
const CONTEXT: usize = 3;
/// 相同的部分不到这么多，就不混在一起显示。
const ALIKE: f32 = 0.4;

/// 一小段文字的来历。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tag {
    /// 没变。
    Same,
    /// 删掉的。
    Removed,
    /// 新加的。
    Added,
}

/// 对比里的一行。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Row {
    /// 跳过了几行没变的。
    Gap(usize),
    /// 一行文字。
    Line {
        /// 在新版本里是第几行，从 0 开始；整行删掉的没有。
        number: Option<usize>,
        /// 内容。
        text: String,
        /// 变了的部分。
        marks: Vec<(Range<usize>, Tag)>,
    },
}

/// 拆成词；汉字和标点每个算一个，空白连在一起。
fn words(text: &str) -> Vec<&str> {
    let kind = |c: char| match c {
        '\n' => 0,
        c if c.is_whitespace() => 1,
        c if c.is_alphanumeric() && !matches!(c, '\u{2e80}'..='\u{9fff}' | '\u{20000}'..='\u{3ffff}') => 2,
        _ => 0,
    };
    let (mut found, mut start, mut last) = (vec![], 0, 0);
    for (i, c) in text.char_indices() {
        let now = kind(c);
        if i > start && (now == 0 || now != last) {
            found.push(&text[start..i]);
            start = i;
        }
        last = now;
    }
    if start < text.len() {
        found.push(&text[start..]);
    }
    found
}

#[derive(Default)]
struct Rows {
    rows: Vec<Row>,
    text: String,
    marks: Vec<(Range<usize>, Tag)>,
    /// 新版本里写到第几行。
    at: usize,
}

impl Rows {
    fn push(&mut self, tag: Tag, text: &str) {
        for part in text.split_inclusive('\n') {
            let (words, ends) = part.strip_suffix('\n').map_or((part, false), |words| (words, true));
            let start = self.text.len();
            self.text.push_str(words);
            match self.marks.last_mut() {
                Some((range, last)) if *last == tag && range.end == start => range.end = self.text.len(),
                _ if tag != Tag::Same && !words.is_empty() => self.marks.push((start..self.text.len(), tag)),
                _ => {}
            }
            if ends {
                self.line(tag);
            }
        }
    }

    /// 这一行写完了，`end` 是换行的来历。
    fn line(&mut self, end: Tag) {
        let (text, marks) = (std::mem::take(&mut self.text), std::mem::take(&mut self.marks));
        let number = (end != Tag::Removed).then_some(self.at);
        self.at += usize::from(number.is_some());
        self.rows.push(Row::Line { number, text, marks });
    }

    /// 最后一行可能没有换行。
    fn flush(&mut self) {
        if !self.text.is_empty() {
            let gone = self.marks.iter().all(|(_, tag)| *tag == Tag::Removed) && !self.marks.is_empty();
            self.line(if gone { Tag::Removed } else { Tag::Same });
        }
    }
}

/// 新版本里的几行是怎么来的。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Lines {
    /// 新加的，从 0 开始。
    Added(Range<usize>),
    /// 改过的。
    Changed(Range<usize>),
    /// 这一行前面删掉了几行。
    Removed(usize),
}

/// 新版本里哪些行跟旧的不一样。
pub fn lines(old: &str, new: &str) -> Vec<Lines> {
    let deadline = Instant::now() + Duration::from_secs(1);
    let lines = TextDiff::configure().algorithm(Algorithm::Patience).deadline(deadline).diff_lines(old, new);
    let changed = lines.ops().iter().filter_map(|op| match op {
        DiffOp::Equal { .. } => None,
        DiffOp::Insert { .. } => Some(Lines::Added(op.new_range())),
        DiffOp::Replace { .. } => Some(Lines::Changed(op.new_range())),
        DiffOp::Delete { new_index, .. } => Some(Lines::Removed(*new_index)),
    });
    changed.collect()
}

/// 比较两个版本，只留下改动和它附近的几行。
pub fn diff(old: &str, new: &str) -> Vec<Row> {
    // 太复杂时给一个粗一点的结果，不要一直算
    let deadline = Instant::now() + Duration::from_secs(1);
    let lines = TextDiff::configure().algorithm(Algorithm::Patience).deadline(deadline).diff_lines(old, new);
    let (a, b) = (lines.old_slices(), lines.new_slices());
    let mut out = Rows::default();
    let groups = lines.grouped_ops(CONTEXT);
    let mut seen = 0;
    // 只有一行时，说跳过了一行还不如直接显示
    let skip = |out: &mut Rows, from: usize, to: usize| match to.saturating_sub(from) {
        0 => {}
        1 => {
            out.at = from;
            out.push(Tag::Same, b[from]);
            out.flush();
        }
        n => out.rows.push(Row::Gap(n)),
    };
    for group in &groups {
        let start = group.first().map_or(0, |op| op.new_range().start);
        skip(&mut out, seen, start);
        out.at = start;
        for op in group {
            let (from, to) = (a[op.old_range()].concat(), b[op.new_range()].concat());
            match op {
                DiffOp::Equal { .. } => out.push(Tag::Same, &to),
                DiffOp::Replace { .. } => block(&mut out, &from, &to, deadline),
                _ => {
                    out.push(Tag::Removed, &from);
                    out.push(Tag::Added, &to);
                }
            }
            out.flush();
        }
        seen = group.last().map_or(seen, |op| op.new_range().end);
    }
    if !groups.is_empty() {
        skip(&mut out, seen, b.len());
    }
    out.rows
}

/// 改过的一块。
fn block(out: &mut Rows, from: &str, to: &str, deadline: Instant) {
    let (a, b) = (words(from), words(to));
    let ops = capture_diff_slices_deadline(Algorithm::Myers, &a, &b, Some(deadline));
    let same: usize = ops
        .iter()
        .filter(|op| matches!(op, DiffOp::Equal { .. }))
        .flat_map(|op| &a[op.old_range()])
        .filter(|word| !word.trim().is_empty())
        .map(|word| word.len())
        .sum();
    if (same as f32) < ALIKE * from.len().max(to.len()) as f32 {
        out.push(Tag::Removed, from);
        out.flush();
        return out.push(Tag::Added, to);
    }
    for change in ops.iter().flat_map(|op| op.iter_changes(&a, &b)) {
        let tag = match change.tag() {
            ChangeTag::Equal => Tag::Same,
            ChangeTag::Delete => Tag::Removed,
            ChangeTag::Insert => Tag::Added,
        };
        out.push(tag, change.value());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 删掉的写成 `[-…-]`，新加的写成 `{+…+}`。
    fn show(old: &str, new: &str) -> Vec<String> {
        let line = |row: Row| match row {
            Row::Gap(n) => format!("… {n}"),
            Row::Line { number, text, marks } => {
                let mut out = number.map_or("-".to_owned(), |n| n.to_string()) + " ";
                let mut at = 0;
                for (range, tag) in marks {
                    out += &text[at..range.start];
                    let (a, b) = if tag == Tag::Added { ("{+", "+}") } else { ("[-", "-]") };
                    out += &format!("{a}{}{b}", &text[range.clone()]);
                    at = range.end;
                }
                out + &text[at..]
            }
        };
        diff(old, new).into_iter().map(line).collect()
    }

    #[test]
    fn marks_words() {
        assert_eq!(show("The quick fox runs.\n", "The slow fox runs.\n"), ["0 The [-quick-]{+slow+} fox runs."]);
        assert_eq!(show("估计量满足相合性。\n", "估计量满足渐近相合性。\n"), ["0 估计量满足{+渐近+}相合性。"]);
        assert_eq!(show("alpha\n", "beta gamma\n"), ["- [-alpha-]", "0 {+beta gamma+}"]);
        assert!(show("a\n", "a\n").is_empty());
    }

    #[test]
    fn tells_which_lines_changed() {
        let old = "a\nb\nc\nd\n";
        assert_eq!(lines(old, old), []);
        assert_eq!(lines(old, "a\nB\nc\nd\n"), [Lines::Changed(1..2)]);
        assert_eq!(lines(old, "a\nb\nx\n\nc\n"), [Lines::Added(2..4), Lines::Removed(5)]);
        assert_eq!(lines("", "a\n"), [Lines::Added(0..1)]);
        assert_eq!(lines("a\n", ""), [Lines::Removed(0)]);
    }

    #[test]
    fn shows_only_what_is_near() {
        let old: String = (0..20).map(|n| format!("line {n}\n")).collect();
        let new = old.replace("line 10\n", "line 10\nnew one\n");
        let rows = show(&old, &new);
        assert_eq!(rows.first().unwrap(), "… 8");
        assert_eq!(rows[4], "11 {+new one+}");
        assert_eq!(rows.last().unwrap(), "… 6");
        assert_eq!(show("0\n1\n2\n3\n", "0\n1\n2\nx\n")[0], "0 0", "只隔一行时直接显示");
        assert_eq!(show("a\nb\n", "a\n"), ["0 a", "- [-b-]"]);
        assert_eq!(show("", "a\nb"), ["0 {+a+}", "1 {+b+}"]);
        assert_eq!(show("a\nb", ""), ["- [-a-]", "- [-b-]"]);
    }
}
