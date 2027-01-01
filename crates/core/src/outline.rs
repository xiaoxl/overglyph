//! The outline, generated from section headings. Searches line by line without full parsing, so it also works for
//! half-written documents.

use crate::language::Language;

/// A heading.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Heading {
    /// The level; a smaller number is higher.
    pub level: u8,
    /// The heading text.
    pub title: String,
    /// The line it is on, counted from 0.
    pub line: usize,
    /// The typeset number, for example `2.1`; empty when unknown.
    pub number: String,
}

/// The document's outline. Empty for formats without headings.
pub fn outline(text: &str, language: Language) -> Vec<Heading> {
    match language {
        Language::Latex => latex(text),
        Language::Markdown | Language::Quarto => markdown(text),
        _ => vec![],
    }
}

const SECTIONS: [(&str, u8); 7] = [
    ("part", 0),
    ("chapter", 1),
    ("section", 2),
    ("subsection", 3),
    ("subsubsection", 4),
    ("paragraph", 5),
    ("subparagraph", 6),
];

/// The content of these environments is output verbatim, so a `\section` inside is not a heading.
const VERBATIM: [&str; 5] = ["verbatim", "verbatim*", "lstlisting", "minted", "comment"];

/// A heading can span lines; look at most this many bytes ahead.
const TITLE_LIMIT: usize = 1000;

fn latex(text: &str) -> Vec<Heading> {
    let mut found = vec![];
    let mut verbatim: Option<&str> = None;
    let mut start = 0;
    for (line, raw) in text.split_inclusive('\n').enumerate() {
        let at = start;
        start += raw.len();
        if let Some(env) = verbatim {
            if raw.contains(&format!("\\end{{{env}}}")) {
                verbatim = None;
            }
            continue;
        }
        let code = uncommented(raw);
        for (i, _) in code.match_indices('\\') {
            // `\\section` is a line break followed by plain text
            if code[..i].bytes().rev().take_while(|b| *b == b'\\').count() % 2 == 1 {
                continue;
            }
            let rest = &code[i + 1..];
            let name_len = rest.bytes().take_while(u8::is_ascii_alphabetic).count();
            let name = &rest[..name_len];
            if name == "begin" {
                let env = VERBATIM.into_iter().find(|e| rest[name_len..].starts_with(&format!("{{{e}}}")));
                if let Some(env) = env {
                    if !code.contains(&format!("\\end{{{env}}}")) {
                        verbatim = Some(env);
                    }
                    break;
                }
            }
            if let Some((_, level)) = SECTIONS.iter().find(|(n, _)| *n == name)
                && let Some(title) = latex_title(&text[at + i + 1 + name_len..])
            {
                found.push(Heading { level: *level, title, line, number: String::new() });
            }
        }
    }
    found
}

/// Removes the comment after `%`; `\%` is not a comment.
fn uncommented(line: &str) -> &str {
    let mut escaped = false;
    for (i, c) in line.char_indices() {
        match c {
            '%' if !escaped => return &line[..i],
            '\\' => escaped = !escaped,
            _ => escaped = false,
        }
    }
    line
}

/// The `*[short title]{title}` after the command name; takes the part in braces.
fn latex_title(rest: &str) -> Option<String> {
    let mut rest = rest.strip_prefix('*').unwrap_or(rest).trim_start();
    if rest.starts_with('[') {
        rest = rest[group(rest, '[', ']')?.len() + 2..].trim_start();
    }
    let title = group(rest, '{', '}')?;
    let title = title.split('\n').map(uncommented).collect::<Vec<_>>().join(" ");
    Some(title.split_whitespace().collect::<Vec<_>>().join(" "))
}

/// The content of the pair of brackets at the start, which may contain nested ones.
fn group(text: &str, open: char, close: char) -> Option<&str> {
    let mut depth = 0usize;
    let mut escaped = false;
    for (i, c) in text.char_indices() {
        if i > TITLE_LIMIT || (i == 0 && c != open) {
            return None;
        }
        if escaped {
            escaped = false;
        } else if c == '\\' {
            escaped = true;
        } else if c == close && depth == 1 {
            return Some(&text[1..i]);
        } else if i == 0 || c == '{' {
            depth += 1;
        } else if c == '}' {
            depth = depth.checked_sub(1)?;
        }
    }
    None
}

fn markdown(text: &str) -> Vec<Heading> {
    let mut found: Vec<Heading> = vec![];
    let mut fence: Option<(char, usize)> = None;
    let mut front_matter = text.starts_with("---") && text.lines().next().is_some_and(|l| l.trim_end() == "---");
    // If the previous line is plain text, a following === or --- turns it into a heading
    let mut paragraph: Option<(usize, &str)> = None;
    for (line, raw) in text.lines().enumerate() {
        if front_matter {
            front_matter = line == 0 || !matches!(raw.trim_end(), "---" | "...");
            continue;
        }
        let indent = raw.len() - raw.trim_start_matches(' ').len();
        let body = raw.trim();
        let mark = body.chars().next().filter(|c| matches!(c, '`' | '~'));
        let run = mark.map_or(0, |m| body.chars().take_while(|c| *c == m).count());
        if let Some((m, n)) = fence {
            if mark == Some(m) && run >= n && body.len() == run {
                fence = None;
            }
            continue;
        }
        if let Some(m) = mark.filter(|m| run >= 3 && !(*m == '`' && body[run..].contains('`'))) {
            fence = Some((m, run));
            paragraph = None;
            continue;
        }
        if indent > 3 {
            continue;
        }
        let hashes = body.bytes().take_while(|b| *b == b'#').count();
        let after = &body[hashes..];
        if (1..=6).contains(&hashes) && (after.is_empty() || after.starts_with([' ', '\t'])) {
            found.push(Heading { level: hashes as u8, title: markdown_title(after), line, number: String::new() });
            paragraph = None;
        } else if let Some((at, title)) = paragraph
            && let Some(level) = underline(body)
        {
            found.push(Heading { level, title: markdown_title(title), line: at, number: String::new() });
            paragraph = None;
        } else {
            // Only single lines are recognized; lists, quotes and tables don't become headings
            let plain = !body.is_empty() && !body.starts_with(['>', '|', '-', '*', '+', ':', '<']);
            paragraph = (plain && paragraph.is_none()).then_some((line, body));
        }
    }
    found
}

fn underline(line: &str) -> Option<u8> {
    let all = |c: char| !line.is_empty() && line.chars().all(|x| x == c);
    if all('=') {
        Some(1)
    } else if all('-') {
        Some(2)
    } else {
        None
    }
}

/// Removes a trailing `###` and Quarto's `{#sec-x .class}`.
fn markdown_title(s: &str) -> String {
    let mut s = s.trim();
    if s.ends_with('}')
        && let Some(i) = s.rfind('{')
        && s[i + 1..].starts_with(['#', '.', '-'])
    {
        s = s[..i].trim_end();
    }
    let without = s.trim_end_matches('#');
    if without.is_empty() || without.ends_with([' ', '\t']) {
        s = without.trim_end();
    }
    s.to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn list(text: &str, language: Language) -> Vec<(u8, String, usize)> {
        outline(text, language).into_iter().map(|h| (h.level, h.title, h.line)).collect()
    }

    #[test]
    fn latex_sections() {
        let text = r"\documentclass{article}
\section{引言} % \section{注释}
\subsection*[短]{带 \textbf{粗体} 的
  标题}
% \section{注释里的}
100\% \section{百分号后面}
\begin{verbatim}
\section{原样输出}
\end{verbatim}
\\section{不是命令}
\sectionmark{也不是}
\section{没写完
";
        assert_eq!(
            list(text, Language::Latex),
            [(2, "引言".into(), 1), (3, r"带 \textbf{粗体} 的 标题".into(), 2), (2, "百分号后面".into(), 5),]
        );
    }

    #[test]
    fn markdown_headings() {
        let text = "---
title: x
# 不是标题
---
# 引言 {#sec-intro}
正文 #标签
#不是

## 方法 ##
```{python}
# 注释
```
~~~~
```
# 还在里面
~~~~
下划线标题
===
- 列表
---
### C#
";
        assert_eq!(
            list(text, Language::Quarto),
            [(1, "引言".into(), 4), (2, "方法".into(), 8), (1, "下划线标题".into(), 16), (3, "C#".into(), 20),]
        );
    }

    #[test]
    fn odd_input_does_not_panic() {
        for text in [
            "",
            "\\",
            "\\section",
            "\\section{",
            "\\section[{",
            "\\section[}]{a}",
            "---",
            "#",
            "```",
            "\\section{中",
            "\r",
        ] {
            for language in Language::ALL {
                outline(text, language);
            }
        }
        assert!(list(&format!("\\section{{{}", "中".repeat(5000)), Language::Latex).is_empty());
    }
}
