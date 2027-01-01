//! Comments or uncomments the selected lines.

use std::ops::Range;

use crate::language::Language;

/// Replace `range` with `text`, then select `selection`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Edit {
    /// The part of the original text, always whole lines.
    pub range: Range<usize>,
    /// The replacement.
    pub text: String,
    /// The selection after replacing, counted from the start of the whole text.
    pub selection: Range<usize>,
}

/// The start and end of a comment.
type Marks = (&'static str, &'static str);

/// Uncomments the selected lines if all of them are comments, otherwise comments them all. `None` when the format has
/// no comments.
pub fn toggle(text: &str, selection: Range<usize>, language: Language) -> Option<Edit> {
    let from = text[..selection.start].rfind('\n').map_or(0, |i| i + 1);
    // A selection ending at the start of the next line does not include that line
    let last = if selection.is_empty() { selection.end } else { selection.end - 1 };
    let last = text.floor_char_boundary(last);
    let to = text[last..].find('\n').map_or(text.len(), |i| last + i);
    let (open, close) = marks(text, from, language)?;

    let mut lines = vec![];
    let mut at = from;
    for line in text[from..to].split('\n') {
        lines.push((at, line));
        at += line.len() + 1;
    }
    if lines.iter().any(|(_, line)| !line.trim().is_empty()) {
        lines.retain(|(_, line)| !line.trim().is_empty());
    }
    let (bare_open, bare_close) = (open.trim_end(), close.trim_start());
    let is_comment = |line: &str| {
        let line = line.trim();
        line.len() >= bare_open.len() + bare_close.len() && line.starts_with(bare_open) && line.ends_with(bare_close)
    };
    // Where, how much to remove, what to add
    let mut edits: Vec<(usize, usize, &str)> = vec![];
    if lines.iter().all(|(_, line)| is_comment(line)) {
        for (at, line) in lines {
            let (start, end) = (line.len() - line.trim_start().len(), line.trim_end().len());
            let inside = &line[start + bare_open.len()..end - bare_close.len()];
            if inside.trim().is_empty() {
                edits.push((at + start, line.len() - start, ""));
                continue;
            }
            let head = usize::from(inside.starts_with(' '));
            let tail = usize::from(!close.is_empty() && inside.len() > head && inside.ends_with(' '));
            edits.push((at + start, bare_open.len() + head, ""));
            edits.push((at + end - bare_close.len() - tail, bare_close.len() + tail, ""));
        }
    } else {
        let indent = |line: &str| line.bytes().take_while(|b| matches!(b, b' ' | b'\t')).count();
        let column = lines.iter().map(|(_, line)| indent(line)).min().unwrap_or(0);
        for (at, line) in lines {
            edits.push((at + column, 0, open));
            edits.push((at + line.trim_end().len().max(column), 0, close));
        }
    }

    let (mut out, mut done) = (String::new(), from);
    for &(at, len, add) in &edits {
        out += &text[done..at];
        out += add;
        done = at + len;
    }
    out += &text[done..to];
    // `after`: whether a place exactly where something is added ends up after it
    let moved = |place: usize, after: bool| {
        edits.iter().fold(place, |new, &(at, len, add)| {
            let pushed = at < place || (at == place && after && add == open);
            new - len.min(place.saturating_sub(at)) + if pushed { add.len() } else { 0 }
        })
    };
    let selection = moved(selection.start, selection.is_empty())..moved(selection.end, selection.is_empty());
    Some(Edit { range: from..to, text: out, selection })
}

/// Which comment the line at `at` uses. In Markdown and Quarto, code blocks and the YAML at the start each use their
/// own.
fn marks(text: &str, at: usize, language: Language) -> Option<Marks> {
    const HASH: Marks = ("# ", "");
    Some(match language {
        Language::Latex => ("% ", ""),
        Language::Yaml | Language::Toml | Language::Python | Language::R => HASH,
        Language::Css => ("/* ", " */"),
        Language::Html => ("<!-- ", " -->"),
        Language::JavaScript => ("// ", ""),
        Language::Json | Language::Plain => return None,
        Language::Markdown | Language::Quarto => {
            let mut lines = text[..at].lines().peekable();
            if lines.next_if(|line| line.trim_end() == "---").is_some()
                && !lines.any(|line| matches!(line.trim_end(), "---" | "..."))
            {
                return Some(HASH);
            }
            // The fence and language of the code block
            let mut code: Option<(&str, &str)> = None;
            for line in lines.map(str::trim) {
                let len = line
                    .bytes()
                    .take_while(|b| *b == b'`')
                    .count()
                    .max(line.bytes().take_while(|b| *b == b'~').count());
                let (fence, info) = line.split_at(len);
                match code {
                    Some((open, _)) if fence.starts_with(open) && info.is_empty() => code = None,
                    None if len >= 3 => code = Some((fence, info)),
                    _ => {}
                }
            }
            let Some((_, info)) = code else { return Some(("<!-- ", " -->")) };
            let name = info.trim_start_matches(['{', '.', '=', ' ']);
            match name.split(|c: char| !c.is_ascii_alphanumeric()).next().unwrap_or_default() {
                "tex" | "latex" => ("% ", ""),
                "mermaid" => ("%% ", ""),
                "js" | "javascript" | "ojs" | "dot" | "c" | "cpp" | "rust" | "java" | "typst" => ("// ", ""),
                "html" => ("<!-- ", " -->"),
                "css" => ("/* ", " */"),
                "sql" | "lua" => ("-- ", ""),
                "json" => return None,
                _ => HASH,
            }
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `|` marks the selection; a single one is the cursor.
    fn run(text: &str, language: Language) -> Option<String> {
        let start = text.find('|').unwrap();
        let end = text.rfind('|').unwrap();
        let end = if end == start { start } else { end - 1 };
        let plain = text.replace('|', "");
        let edit = toggle(&plain, start..end, language)?;
        let mut new = plain;
        new.replace_range(edit.range, &edit.text);
        new.insert(edit.selection.end, '|');
        if !edit.selection.is_empty() {
            new.insert(edit.selection.start, '|');
        }
        Some(new)
    }

    #[test]
    fn toggles_both_ways() {
        use Language::*;
        for (language, plain, commented) in [
            (Latex, "a\nb|c\nd", "a\n% b|c\nd"),
            (Latex, "|abc", "% |abc"),
            (Latex, "|a\n\n  b\n|c", "|% a\n\n%   b\n|c"),
            (Latex, "  x\n  |中\n    文|\n", "  x\n  |% 中\n  %   文|\n"),
            (Latex, "a\n|\nb", "a\n% |\nb"),
            (Markdown, "a 中|文\n", "<!-- a 中|文 -->\n"),
            (Markdown, "|a\nb|", "|<!-- a -->\n<!-- b| -->"),
            (Css, "a|", "/* a| */"),
            (Quarto, "---\nti|tle: x\n---\n", "---\n# ti|tle: x\n---\n"),
            (Quarto, "---\nt: x\n---\na|", "---\nt: x\n---\n<!-- a| -->"),
            (Quarto, "```{python}\nx|\n```\ny", "```{python}\n# x|\n```\ny"),
            (Quarto, "```{python}\nx\n```\ny|", "```{python}\nx\n```\n<!-- y| -->"),
        ] {
            assert_eq!(run(plain, language).as_deref(), Some(commented));
            assert_eq!(run(commented, language).as_deref(), Some(plain), "{commented}");
        }
        assert_eq!(run("%a|", Latex).as_deref(), Some("a|"), "没有空格的也认得");
        assert_eq!(run("|% a\nb|", Latex).as_deref(), Some("|% % a\n% b|"), "有一行不是注释就都加上");
        assert_eq!(run("a|", Json), None);
    }
}
