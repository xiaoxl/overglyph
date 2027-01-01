//! Where build errors are marked in the text. The text keeps changing after the build, and the marks have to follow;
//! once the line itself changes, it counts as being fixed and is no longer marked.

use std::ops::Range;

use gpui_kit::component::RopeExt as _;
use gpui_kit::component::highlighter::{Diagnostic, DiagnosticSeverity};
use gpui_kit::component::input::Rope;

/// An error in the text.
#[derive(Clone, Debug, PartialEq)]
pub struct Fault {
    /// The line number, from 0.
    line: usize,
    /// What the line said at the time.
    text: String,
    message: String,
}

fn line_text(text: &Rope, line: usize) -> Option<String> {
    (line < text.lines_len()).then(|| text.slice_line(line).to_string().trim_end().to_owned())
}

impl Fault {
    /// The log says the error is on line `line` (from 1). For an unclosed formula that is often the blank line after
    /// it, so search upwards.
    pub fn new(text: &Rope, line: usize, message: String) -> Option<Fault> {
        let last = line.checked_sub(1)?.min(text.lines_len().checked_sub(1)?);
        let found = (0..=last).rev().filter_map(|line| Some((line, line_text(text, line)?)));
        let (line, text) = found.take(20).find(|(_, text)| !text.trim().is_empty())?;
        Some(Fault { line, text, message })
    }

    /// The text changed and has `more` more lines. Follows the line if it can still be found.
    pub fn follow(&mut self, text: &Rope, more: isize) -> bool {
        let moved = self.line.saturating_add_signed(more);
        let found = [self.line, moved].into_iter().find(|line| line_text(text, *line).as_ref() == Some(&self.text));
        self.line = found.unwrap_or_default();
        found.is_some()
    }

    /// Which bytes of the line to mark. The log ends with a copy of the text that caused the error; if it can be found,
    /// only that is marked.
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

/// The message is displayed as Markdown, but symbols in it have to appear as they are.
fn plain(message: &str) -> String {
    let escape = |c: char| c.is_ascii_punctuation().then_some('\\').into_iter().chain([c]);
    message.chars().flat_map(escape).collect()
}

/// How they look in the editor, one mark per line.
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
