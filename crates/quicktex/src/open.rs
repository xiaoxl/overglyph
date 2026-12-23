//! 写到一半、还没有封口的：`$`、`\[`、`{`、`\left`、`\begin` 这些。编译以前看一眼，省下一个等着的引擎。
//!
//! 只是大概地看：宏里拆开写的也会算进来，所以要和上次编译过的比，多出来的才是正在写的。

/// 一个没有封口的。
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Open {
    /// 是什么，例如 `$`、`\begin{align}`。
    pub what: String,
    /// 在第几行，从 1 开始。
    pub line: usize,
    /// 那一行写着什么。
    pub text: String,
}

#[derive(PartialEq, Clone, Copy)]
enum Kind {
    /// `$`、`$$`、`\(`、`\[`，以及 `equation` 这类里面不能有空行的。
    Math,
    /// `{`。
    Brace,
    /// `\text{` 这类，在公式里又回到文字。
    Text,
    Left,
    Environment,
}

struct Item {
    kind: Kind,
    what: String,
    /// 用什么封口。
    end: String,
    line: usize,
}

/// 里面不能有空行的环境。
const MATH: [&str; 9] =
    ["equation", "align", "gather", "multline", "eqnarray", "math", "displaymath", "flalign", "alignat"];

const VERBATIM: [&str; 5] = ["verbatim", "lstlisting", "minted", "Verbatim", "comment"];

/// 从上往下找。
pub(crate) fn find(text: &str) -> Vec<Open> {
    let (mut stack, mut found): (Vec<Item>, Vec<Item>) = Default::default();
    let mut verbatim: Option<String> = None;
    let mut returns_to_text = false;
    let lines: Vec<&str> = text.lines().collect();
    for (at, whole) in lines.iter().enumerate() {
        let line = at + 1;
        let mut rest = *whole;
        if let Some(end) = &verbatim {
            let Some((_, after)) = rest.split_once(end.as_str()) else { continue };
            (rest, verbatim) = (after, None);
        }
        if rest.trim().is_empty() && whole.trim().is_empty() {
            // 公式里不能有空行
            if let Some(from) = stack.iter().position(|item| item.kind == Kind::Math) {
                found.push(stack.drain(from..).next().unwrap());
            }
            continue;
        }
        while let Some(c) = rest.chars().next() {
            let word_before = std::mem::take(&mut returns_to_text);
            let mut take = c.len_utf8();
            let item = |kind, what: &str, end: &str| Item { kind, what: what.to_owned(), end: end.to_owned(), line };
            match c {
                '%' => break,
                '{' => stack.push(item(if word_before { Kind::Text } else { Kind::Brace }, "{", "}")),
                '}' => close(&mut stack, &mut found, "}"),
                '$' => {
                    let double = rest.starts_with("$$");
                    let inside = stack.iter().rev().find(|item| matches!(item.kind, Kind::Math | Kind::Text));
                    match inside.filter(|item| item.kind == Kind::Math).map(|item| item.end.clone()) {
                        Some(end) if end == "$" || end == "$$" => {
                            take = if double && end == "$$" { 2 } else { 1 };
                            close(&mut stack, &mut found, &end);
                        }
                        // 前面的 `\[` 还开着
                        Some(_) => {}
                        None if double => {
                            take = 2;
                            stack.push(item(Kind::Math, "$$", "$$"));
                        }
                        None => stack.push(item(Kind::Math, "$", "$")),
                    }
                }
                '\\' => {
                    let letters = rest[1..].find(|c: char| !c.is_ascii_alphabetic()).unwrap_or(rest.len() - 1);
                    if letters == 0 {
                        take = 1 + rest[1..].chars().next().map_or(0, char::len_utf8);
                        match &rest[..take] {
                            "\\(" => stack.push(item(Kind::Math, "\\(", "\\)")),
                            "\\[" => stack.push(item(Kind::Math, "\\[", "\\]")),
                            end @ ("\\)" | "\\]") => close(&mut stack, &mut found, end),
                            _ => {}
                        }
                    } else {
                        take = 1 + letters;
                        let (word, after) = (&rest[1..take], &rest[take..]);
                        let name = || after.strip_prefix('{')?.split_once('}').map(|(name, _)| name);
                        match word {
                            "left" => stack.push(item(Kind::Left, "\\left", "\\right")),
                            "right" => close(&mut stack, &mut found, "\\right"),
                            "verb" => {
                                let after = after.strip_prefix('*').unwrap_or(after);
                                let mark = after.chars().next();
                                let inside = mark.and_then(|mark| after[mark.len_utf8()..].split_once(mark));
                                take = inside.map_or(take, |(_, after)| rest.len() - after.len());
                            }
                            "begin" | "end" => {
                                if let Some(name) = name() {
                                    let end = format!("\\end{{{name}}}");
                                    take += name.len() + 2;
                                    if word == "end" {
                                        close(&mut stack, &mut found, &end);
                                    } else if VERBATIM.contains(&name.trim_end_matches('*')) {
                                        match rest[take..].split_once(end.as_str()) {
                                            Some((_, after)) => take = rest.len() - after.len(),
                                            None => {
                                                verbatim = Some(end);
                                                break;
                                            }
                                        }
                                    } else {
                                        let math = MATH.contains(&name.trim_end_matches('*'));
                                        let kind = if math { Kind::Math } else { Kind::Environment };
                                        stack.push(item(kind, &format!("\\begin{{{name}}}"), &end));
                                    }
                                }
                            }
                            _ => {
                                let boxes = ["mbox", "hbox", "fbox", "intertext", "shortintertext", "tag", "label"];
                                returns_to_text = word.starts_with("text") || boxes.contains(&word);
                            }
                        }
                    }
                }
                _ => {}
            }
            rest = &rest[take..];
        }
    }
    found.extend(stack);
    found.sort_by_key(|item| item.line);
    let text = |line: usize| lines.get(line - 1).map_or("", |line| line.trim()).to_owned();
    found.into_iter().map(|item| Open { text: text(item.line), what: item.what, line: item.line }).collect()
}

/// 封口。中间还开着的，都是没有封口的；根本没有开过的不管。
fn close(stack: &mut Vec<Item>, found: &mut Vec<Item>, end: &str) {
    // 花括号管不到公式外面去：`{$x}` 里没有封口的是 `$`
    if let Some(at) = stack.iter().rposition(|item| item.end == end) {
        found.extend(stack.drain(at..).skip(1));
    }
}

/// `now` 里比 `before` 多出来的第一个。
pub(crate) fn newer(now: &[Open], before: &[Open]) -> Option<Open> {
    let mut before: Vec<_> = before.iter().map(|open| (&open.what, &open.text)).collect();
    let mut old = |open: &Open| {
        let at = before.iter().position(|one| *one == (&open.what, &open.text));
        at.map(|at| before.swap_remove(at)).is_some()
    };
    now.iter().find(|open| !old(open)).cloned()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn open(text: &str) -> Vec<(String, usize)> {
        find(text).into_iter().map(|open| (open.what, open.line)).collect()
    }

    #[test]
    fn finds_what_is_not_closed() {
        for good in [
            "A $x$, $$y$$, \\(z\\), \\[w\\] and \\$5, 50\\% $",
            "$a \\text{ if $b$ and } \\left( \\frac{a}{b} \\right.$",
            "\\begin{align*}\nx\\\\[2pt]\ny\n\\end{align*}\n\n\\begin{itemize}\n\n\\item a\n\n\\end{itemize}",
            "% $ {\n\\verb|$ {| \\begin{verbatim}\n$ {\n\n\\end{verbatim} $x$",
            "{\\small\n\ntext}",
        ] {
            let good = good.trim_end_matches(" $");
            assert_eq!(open(good), [], "{good}");
        }
        let one = |what: &str, line| vec![(what.to_owned(), line)];
        assert_eq!(open("One $a$.\n\nA $x+y word.\n\nNext $b$."), one("$", 3));
        assert_eq!(open("A \\[ x\n\nB"), one("\\[", 1));
        assert_eq!(open("A\n\\begin{equation}\nx\n\nB\n"), one("\\begin{equation}", 2));
        assert_eq!(open("A $\\left( x$ B"), one("\\left", 1));
        assert_eq!(open("A $\\frac{a$ B"), one("{", 1));
        assert_eq!(open("A \\emph{b\n\nC"), one("{", 1));
        assert_eq!(open("A $x$ $ B\n\nC $y$"), one("$", 1));
        assert_eq!(open("\\begin{thm}\nA\n\nB"), one("\\begin{thm}", 1));
    }

    #[test]
    fn compares_with_what_was_built() {
        let old = find("\\newcommand{\\be}{\\begin{equation}}\nA");
        assert!(!old.is_empty());
        let same = find("% 新的一行\n\\newcommand{\\be}{\\begin{equation}}\nA $x$");
        assert_eq!(newer(&same, &old), None);
        let more = find("\\newcommand{\\be}{\\begin{equation}}\nA $x");
        assert_eq!(newer(&more, &old).unwrap().line, 2);
    }
}
