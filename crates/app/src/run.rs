//! 光标在哪一段代码里，运行时该送哪些。

use std::ops::Range;

use overglyph_core::language::Language;
use overglyph_terminal::program::Kind;

/// 要运行的代码。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Code {
    /// 用哪种程序。
    pub kind: Kind,
    /// 送过去的内容。
    pub text: String,
    /// 没有选中时，光标接下来放在哪里。
    pub next: Option<usize>,
}

/// 运行多少。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Extent {
    /// 选中的；没有选中就是光标所在的整条语句。
    Selection,
    /// Quarto 里是整个代码块，别的是整个文件。
    All,
}

/// 这种文件用哪种程序运行；Quarto 要看光标在哪个代码块里。
fn kind(language: Language) -> Option<Kind> {
    match language {
        Language::R => Some(Kind::R),
        Language::Python => Some(Kind::Python),
        _ => None,
    }
}

/// Quarto 里的一个代码块：语言，和里面的代码在哪里。
fn chunks(text: &str) -> Vec<(Kind, Range<usize>)> {
    let mut found = vec![];
    // 围栏、语言、代码从哪里开始
    let mut open: Option<(&str, Option<Kind>, usize)> = None;
    let mut at = 0;
    for line in text.split_inclusive('\n') {
        let start = at;
        at += line.len();
        let line = line.trim();
        let len = ['`', '~'].into_iter().map(|c| line.chars().take_while(|other| *other == c).count()).max();
        let (fence, info) = line.split_at(len.unwrap_or(0));
        match open {
            Some((begin, kind, from)) if fence.starts_with(begin) && info.is_empty() => {
                found.extend(kind.map(|kind| (kind, from..start)));
                open = None;
            }
            None if fence.len() >= 3 => {
                // 只有花括号里的才是要运行的
                let name = info.trim_start().strip_prefix('{').unwrap_or_default().trim_start();
                let name = name.split(|c: char| !c.is_ascii_alphanumeric()).next().unwrap_or_default();
                let kind = match name.to_ascii_lowercase().as_str() {
                    "r" => Some(Kind::R),
                    "python" => Some(Kind::Python),
                    _ => None,
                };
                open = Some((fence, kind, at));
            }
            _ => {}
        }
    }
    if let Some((_, Some(kind), from)) = open {
        found.push((kind, from..text.len()));
    }
    found
}

/// 一打开这个文件，多半要用哪种程序。
pub fn likely(text: &str, language: Language) -> Option<Kind> {
    match language {
        Language::Quarto => chunks(text).first().map(|(kind, _)| *kind),
        _ => kind(language),
    }
}

/// 找出要运行的代码；光标不在代码里时没有。
pub fn code(text: &str, selection: Range<usize>, language: Language, extent: Extent) -> Option<Code> {
    let (kind, part) = match language {
        // 光标在最后的围栏那一行上不算
        Language::Quarto => {
            chunks(text).into_iter().find(|(_, part)| part.contains(&selection.start) && !part.is_empty())?
        }
        _ => (kind(language)?, 0..text.len()),
    };
    let (range, next) = match extent {
        Extent::All => (part, None),
        Extent::Selection if !selection.is_empty() => (selection.start..selection.end.min(part.end), None),
        Extent::Selection => {
            let inside = &text[part.clone()];
            let found = statement(inside, selection.start - part.start, kind)?;
            let (start, end) = (part.start + found.start, part.start + found.end);
            // 下一行有字的
            let after = text[end..part.end].find('\n').map(|n| end + n + 1);
            let next = after.and_then(|after| {
                let rest = &text[after..part.end];
                Some(after + rest.find(|c: char| !c.is_whitespace())?)
            });
            (start..end, next.or(Some(end)))
        }
    };
    let text = dedent(&text[text[..range.start].rfind('\n').map_or(0, |n| n + 1)..range.end], range.start, text);
    (!text.trim().is_empty()).then_some(Code { kind, text, next })
}

/// 从一行中间开始选的，那一行只要选中的部分；几行一起往里缩的，去掉共同的缩进。
fn dedent(lines: &str, start: usize, whole: &str) -> String {
    let line = whole[..start].rfind('\n').map_or(0, |n| n + 1);
    let skipped = &whole[line..start];
    if !skipped.trim().is_empty() {
        return lines[skipped.len()..].to_owned();
    }
    let indent = |line: &str| line.len() - line.trim_start_matches([' ', '\t']).len();
    let common = lines.lines().filter(|line| !line.trim().is_empty()).map(indent).min().unwrap_or(0);
    lines.lines().map(|line| line.get(common..).unwrap_or_default()).collect::<Vec<_>>().join("\n")
}

/// `at` 这一行所在的最外层语句；在空行或注释上时是后面那一条。语法有错、认不出来时就是这一行。
fn statement(code: &str, at: usize, kind: Kind) -> Option<Range<usize>> {
    let start = code[..at].rfind('\n').map_or(0, |n| n + 1);
    let end = code[at..].find('\n').map_or(code.len(), |n| at + n);
    let line = (!code[start..end].trim().is_empty()).then_some(start..end);
    let mut parser = tree_sitter::Parser::new();
    let language = match kind {
        Kind::R => tree_sitter_r::LANGUAGE.into(),
        _ => gpui_kit::component::highlighter::LanguageRegistry::singleton().language("python")?.language?,
    };
    parser.set_language(&language).ok()?;
    let tree = parser.parse(code, None)?;
    let root = tree.root_node();
    let mut cursor = root.walk();
    let nodes = root.children(&mut cursor).filter(|node| !node.is_extra() && node.end_byte() > start);
    let Some(node) = nodes.into_iter().next() else { return line.filter(|_| root.has_error()) };
    if node.has_error() || node.is_error() {
        return line;
    }
    // 一行上有好几条时一起送
    let (from, mut to) = (node.start_byte().min(start.max(node.start_byte())), node.end_byte());
    if from < end {
        to = to.max(end.min(code[to..].find('\n').map_or(code.len(), |n| to + n)));
    }
    Some(from..to)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `|` 是光标，两个 `|` 中间是选中的。
    fn run(text: &str, language: Language, extent: Extent) -> Option<(Kind, String, Option<String>)> {
        crate::syntax::register();
        let start = text.find('|').unwrap();
        let clean = text.replacen('|', "", 1);
        let end = clean.find('|').unwrap_or(start);
        let clean = clean.replacen('|', "", 1);
        let code = code(&clean, start..end, language, extent)?;
        let next = code.next.map(|next| clean[next..].lines().next().unwrap_or_default().to_owned());
        Some((code.kind, code.text, next))
    }

    #[test]
    fn takes_the_whole_statement() {
        let python = "import os\n\ndef f(a):\n    b = a\n\n    ret|urn b\n\n# 注释\nf(1)\n";
        let (_, text, next) = run(python, Language::Python, Extent::Selection).unwrap();
        assert_eq!(text, "def f(a):\n    b = a\n\n    return b");
        assert_eq!(next.unwrap(), "# 注释");
        let after = python.replace('|', "").replace("# 注", "|# 注");
        assert_eq!(run(&after, Language::Python, Extent::Selection).unwrap().1, "f(1)");

        let r = "x <- c(1,\n  |2)\ny <- x |>\n  sum()\n".replacen("|>", "%>%", 1);
        let (kind, text, next) = run(&r, Language::R, Extent::Selection).unwrap();
        assert_eq!((kind, text.as_str(), next.as_deref()), (Kind::R, "x <- c(1,\n  2)", Some("y <- x %>%")));
        // 写到一半，认不出来，就送这一行
        assert_eq!(run("a = 1\nb = (|2\nc = 3\n", Language::Python, Extent::Selection).unwrap().1, "b = (2");
        assert_eq!(run("a = 1; b| = 2\n", Language::Python, Extent::Selection).unwrap().1, "a = 1; b = 2");
        assert_eq!(run("a = 1\n\n|\n", Language::Python, Extent::Selection), None);
        assert_eq!(run("正文|", Language::Markdown, Extent::Selection), None);
    }

    #[test]
    fn takes_what_is_selected() {
        let text = "if x:\n|    a = 1\n    b = 2\n|";
        assert_eq!(run(text, Language::Python, Extent::Selection).unwrap().1, "a = 1\nb = 2");
        let text = "if x:\n    |a = 1\n    b = 2|\n";
        assert_eq!(run(text, Language::Python, Extent::Selection).unwrap().1, "a = 1\nb = 2");
        assert_eq!(run("f(|g(1)|)", Language::Python, Extent::Selection).unwrap().1, "g(1)");
        assert_eq!(run("a|\nb\n", Language::R, Extent::All).unwrap().1, "a\nb");
    }

    #[test]
    fn finds_the_chunk() {
        let text = "正文\n\n```{r}\n1 + 1\n```\n\n```python\nno\n```\n\n````{python echo=false}\na = 1\nb = 2\n````\n";
        let at = |needle: &str| text.replacen(needle, &format!("|{needle}"), 1);
        let all = |needle| run(&at(needle), Language::Quarto, Extent::All).map(|(kind, text, _)| (kind, text));
        assert_eq!(all("1 + 1"), Some((Kind::R, "1 + 1".into())));
        assert_eq!(all("no"), None);
        assert_eq!(all("正文"), None);
        assert_eq!(all("b = 2"), Some((Kind::Python, "a = 1\nb = 2".into())));
        let (_, line, next) = run(&at("a = 1"), Language::Quarto, Extent::Selection).unwrap();
        assert_eq!((line.as_str(), next.as_deref()), ("a = 1", Some("b = 2")));
        assert_eq!(likely(text, Language::Quarto), Some(Kind::R));
        let options = "```{r}\n#| echo: false\n1 + 1\n```\n";
        let found = code(options, 7..7, Language::Quarto, Extent::Selection).unwrap();
        assert_eq!(found.text, "1 + 1");
    }
}
