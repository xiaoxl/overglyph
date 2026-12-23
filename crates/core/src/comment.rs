//! 给选中的行加上或去掉注释。

use std::ops::Range;

use crate::language::Language;

/// 要把 `range` 换成 `text`，然后选中 `selection`。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Edit {
    /// 原文里的这一段，总是整行。
    pub range: Range<usize>,
    /// 换成这个。
    pub text: String,
    /// 换过以后选中的地方，从整篇的开头算。
    pub selection: Range<usize>,
}

/// 注释的开头和结尾。
type Marks = (&'static str, &'static str);

/// 选中的行都已经是注释时去掉，否则都加上。这种格式没有注释时是 `None`。
pub fn toggle(text: &str, selection: Range<usize>, language: Language) -> Option<Edit> {
    let from = text[..selection.start].rfind('\n').map_or(0, |i| i + 1);
    // 选到下一行的开头，不算选中下一行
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
    // 在哪里、去掉多长、加上什么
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
    // `after`：正好在加东西的地方时，是不是排到它后面
    let moved = |place: usize, after: bool| {
        edits.iter().fold(place, |new, &(at, len, add)| {
            let pushed = at < place || (at == place && after && add == open);
            new - len.min(place.saturating_sub(at)) + if pushed { add.len() } else { 0 }
        })
    };
    let selection = moved(selection.start, selection.is_empty())..moved(selection.end, selection.is_empty());
    Some(Edit { range: from..to, text: out, selection })
}

/// `at` 这一行用什么注释。Markdown 和 Quarto 里的代码块、开头的 YAML 各用各的。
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
            // 代码块的围栏和语言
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

    /// `|` 标出选中的地方；一个是光标。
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
