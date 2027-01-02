//! Half-written things that haven't been closed yet: `$`, `\[`, `{`, `\left`, `\begin` and so on. A quick look before
//! the build saves a standby engine.
//!
//! This is only a rough check: constructs split up inside macros are counted too, so compare with the last build; only
//! the extra ones are being typed right now.

/// Something unclosed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Open {
    /// What it is, e.g. `$` or `\begin{align}`.
    pub what: String,
    /// The line number, counting from 1.
    pub line: usize,
    /// What that line says.
    pub text: String,
}

#[derive(PartialEq, Clone, Copy)]
enum Kind {
    /// `$`, `$$`, `\(`, `\[`, and things like `equation` that can't contain blank lines.
    Math,
    /// `{`.
    Brace,
    /// Things like `\text{`, which go back to text inside math.
    Text,
    Left,
    Environment,
}

struct Item {
    kind: Kind,
    what: String,
    /// What closes it.
    end: String,
    line: usize,
}

/// Environments that can't contain blank lines.
const MATH: [&str; 9] =
    ["equation", "align", "gather", "multline", "eqnarray", "math", "displaymath", "flalign", "alignat"];

const VERBATIM: [&str; 5] = ["verbatim", "lstlisting", "minted", "Verbatim", "comment"];

/// Searches from top to bottom.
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
            // Math can't contain blank lines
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
                        // An earlier `\[` is still open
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

/// Closes one. Anything still open in between is unclosed; one that was never opened is ignored.
fn close(stack: &mut Vec<Item>, found: &mut Vec<Item>, end: &str) {
    // A brace doesn't reach outside math: in `{$x}` the unclosed one is `$`
    if let Some(at) = stack.iter().rposition(|item| item.end == end) {
        found.extend(stack.drain(at..).skip(1));
    }
}

/// The first one in `now` that isn't in `before`.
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
