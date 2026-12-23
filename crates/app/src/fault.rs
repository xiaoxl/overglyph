//! 编译的错误标在正文的哪里。编译以后正文还会改，标记要跟着走；那一行自己改了，就当作在修，不再标。

use std::ops::Range;

use gpui_kit::component::RopeExt as _;
use gpui_kit::component::highlighter::{Diagnostic, DiagnosticSeverity};
use gpui_kit::component::input::Rope;

/// 正文里的一个错误。
#[derive(Clone, Debug, PartialEq)]
pub struct Fault {
    /// 第几行，从 0 开始。
    line: usize,
    /// 那一行当时写着什么。
    text: String,
    message: String,
}

fn line_text(text: &Rope, line: usize) -> Option<String> {
    (line < text.lines_len()).then(|| text.slice_line(line).to_string().trim_end().to_owned())
}

impl Fault {
    /// 日志说错误在第 `line` 行（从 1 开始）。公式没有封口时说的常常是后面的空行，那就往上找。
    pub fn new(text: &Rope, line: usize, message: String) -> Option<Fault> {
        let last = line.checked_sub(1)?.min(text.lines_len().checked_sub(1)?);
        let found = (0..=last).rev().filter_map(|line| Some((line, line_text(text, line)?)));
        let (line, text) = found.take(20).find(|(_, text)| !text.trim().is_empty())?;
        Some(Fault { line, text, message })
    }

    /// 正文改了，多了 `more` 行。还找得到就跟过去。
    pub fn follow(&mut self, text: &Rope, more: isize) -> bool {
        let moved = self.line.saturating_add_signed(more);
        let found = [self.line, moved].into_iter().find(|line| line_text(text, *line).as_ref() == Some(&self.text));
        self.line = found.unwrap_or_default();
        found.is_some()
    }

    /// 标这一行里的哪些字节。日志在最后抄了出错的那几个字，找得到就只标它。
    fn part(&self) -> Range<usize> {
        let quoted = match self.message.starts_with("Undefined control sequence") {
            true => self.message.rfind('\\').map(|at| self.message[at..].trim()),
            false => self.message.split_whitespace().next_back(),
        };
        let quoted = quoted.filter(|quoted| quoted.len() > 1);
        match quoted.and_then(|quoted| Some((self.text.find(quoted)?, quoted.len()))) {
            Some((at, length)) => at..at + length,
            None => self.text.len() - self.text.trim_start().len()..self.text.len(),
        }
    }
}

/// 说明会当成 Markdown 显示，里面的符号要照原样。
fn plain(message: &str) -> String {
    let escape = |c: char| c.is_ascii_punctuation().then_some('\\').into_iter().chain([c]);
    message.chars().flat_map(escape).collect()
}

/// 画在编辑器里的样子，一行一处。
pub fn marks<'a>(faults: impl Iterator<Item = &'a Fault>, text: &Rope) -> Vec<Diagnostic> {
    let mut faults: Vec<_> = faults.collect();
    faults.sort_by_key(|fault| fault.line);
    let lines = faults.chunk_by(|a, b| a.line == b.line).map(|same| {
        let start = text.line_start_offset(same[0].line);
        let part = same[0].part();
        let at = |offset: usize| text.offset_to_position(start + offset);
        let mut messages: Vec<_> = same.iter().map(|fault| plain(&fault.message)).collect();
        messages.dedup();
        messages.truncate(5);
        Diagnostic::new(at(part.start)..at(part.end), messages.join("\n\n")).with_severity(DiagnosticSeverity::Error)
    });
    lines.collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn marks_the_place_and_follows_it() {
        let text = Rope::from("One.\n  A 中 \\oops b.\n\nC $x\n\nD\n");
        let part = |fault: &Fault| fault.text[fault.part()].to_owned();
        let mut oops = Fault::new(&text, 2, "Undefined control sequence. A 中 \\oops".into()).unwrap();
        assert_eq!(part(&oops), "\\oops");
        let open = Fault::new(&text, 5, "Missing $ inserted.".into()).unwrap();
        assert_eq!((open.line, part(&open).as_str()), (3, "C $x"));
        let marks = marks([&open, &oops, &oops].into_iter(), &text);
        assert_eq!(marks.iter().map(|mark| mark.range.start.line).collect::<Vec<_>>(), [1, 3]);
        assert_eq!(marks[1].message.as_str(), "Missing \\$ inserted\\.");

        assert!(oops.follow(&Rope::from("New.\nOne.\n  A 中 \\oops b.\n"), 1) && oops.line == 2);
        assert!(oops.follow(&Rope::from("New.\nOne.\n  A 中 \\oops b.\nAfter\n"), 1) && oops.line == 2);
        assert!(!oops.follow(&Rope::from("New.\nOne.\n  A 中 b.\n"), 0));
        assert_eq!(Fault::new(&Rope::from("\n\n"), 9, String::new()), None);
    }
}
