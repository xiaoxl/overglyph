//! 大纲：从章节标题生成。逐行找，不完整解析，写到一半的文档也能用。

use crate::language::Language;

/// 一个标题。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Heading {
    /// 层级，数字越小越高。
    pub level: u8,
    /// 标题文字。
    pub title: String,
    /// 在第几行，从 0 开始。
    pub line: usize,
    /// 排出来的编号，例如 `2.1`；不知道就是空的。
    pub number: String,
}

/// 文档的大纲。没有标题的格式返回空的。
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

/// 这些环境里的内容原样输出，里面的 `\section` 不是标题。
const VERBATIM: [&str; 5] = ["verbatim", "verbatim*", "lstlisting", "minted", "comment"];

/// 标题可以跨行，最多往后看这么多字节。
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
            // `\\section` 是换行加普通文字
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

/// 去掉 `%` 之后的注释；`\%` 不是注释。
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

/// 命令名后面的 `*[短标题]{标题}`，取花括号里的。
fn latex_title(rest: &str) -> Option<String> {
    let mut rest = rest.strip_prefix('*').unwrap_or(rest).trim_start();
    if rest.starts_with('[') {
        rest = rest[group(rest, '[', ']')?.len() + 2..].trim_start();
    }
    let title = group(rest, '{', '}')?;
    let title = title.split('\n').map(uncommented).collect::<Vec<_>>().join(" ");
    Some(title.split_whitespace().collect::<Vec<_>>().join(" "))
}

/// 开头那一对括号里的内容，里面可以再套花括号。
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
    // 上一行如果是普通文字，下一行的 === 或 --- 会把它变成标题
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
            // 只认单行的；列表、引用、表格不会变成标题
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

/// 去掉结尾的 `###` 和 Quarto 的 `{#sec-x .class}`。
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
