//! Math: collects the macros in a document, fills in syntax RaTeX does not know, then typesets.

use std::borrow::Cow;
use std::collections::BTreeMap;
use std::panic::catch_unwind;

use ratex_layout::{LayoutOptions, layout, to_display_list};
pub use ratex_types::color::Color;
pub use ratex_types::display_item::{DisplayItem, DisplayList};
use ratex_types::math_style::MathStyle;

/// Commands from common packages that RaTeX lacks, replaced by equivalents.
const BUILTIN: &[(&str, &str)] = &[
    ("abs", r"\def\abs#1{\left\lvert #1\right\rvert}"),
    ("norm", r"\def\norm#1{\left\lVert #1\right\rVert}"),
    ("mbox", r"\def\mbox#1{\text{#1}}"),
    ("mathbbm", r"\def\mathbbm#1{\mathbb{#1}}"),
    ("mathds", r"\def\mathds#1{\mathbb{#1}}"),
    ("qty", r"\def\qty(#1){\left(#1\right)}"),
    ("dd", r"\def\dd{\mathrm{d}}"),
    ("dv", r"\def\dv#1#2{\frac{\mathrm{d}#1}{\mathrm{d}#2}}"),
    ("pdv", r"\def\pdv#1#2{\frac{\partial #1}{\partial #2}}"),
    ("ev", r"\def\ev#1{\left\langle #1\right\rangle}"),
    ("SI", r"\def\SI#1#2{#1\,\mathrm{#2}}"),
    ("num", r"\def\num#1{#1}"),
    ("si", r"\def\si#1{\mathrm{#1}}"),
    ("ensuremath", r"\def\ensuremath#1{#1}"),
    ("operatornamewithlimits", r"\def\operatornamewithlimits#1{\operatorname*{#1}}"),
];

/// The macros defined in a document.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Macros(BTreeMap<String, String>);

impl Macros {
    /// Finds macro definitions in the whole document; later ones override earlier ones. Goes by syntax only, whether or
    /// not they are inside math.
    pub fn collect(text: &str) -> Macros {
        let mut found = BTreeMap::new();
        for (i, _) in text.match_indices('\\') {
            if let Some((name, definition, _)) = definition(&text[i..]) {
                found.insert(name, definition);
            }
        }
        Macros(found)
    }

    /// Returns whether no macros are defined.
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    fn get(&self, name: &str) -> Option<&str> {
        let builtin = || BUILTIN.iter().find(|(n, _)| *n == name).map(|(_, d)| *d);
        self.0.get(name).map(String::as_str).or_else(builtin)
    }

    /// The definitions `formula` uses, including those used by other definitions.
    fn prelude(&self, formula: &str) -> String {
        let mut names: Vec<&str> = commands(formula).collect();
        let (mut seen, mut out) = (vec![], String::new());
        while let Some(name) = names.pop() {
            if let Some(definition) = self.get(name).filter(|_| !seen.contains(&name)) {
                seen.push(name);
                // The first is the name being defined
                names.extend(commands(definition).skip(2));
                out.push_str(definition);
            }
        }
        out
    }
}

/// The names of the commands used in the text.
fn commands(text: &str) -> impl Iterator<Item = &str> {
    text.match_indices('\\').filter_map(|(i, _)| {
        let rest = &text[i + 1..];
        let len = rest.bytes().take_while(u8::is_ascii_alphabetic).count();
        (len > 0).then(|| &rest[..len])
    })
}

/// Returns the contents of the pair of braces at the start, and the rest.
fn braced(text: &str) -> Option<(&str, &str)> {
    let text = text.trim_start();
    let mut depth = 0usize;
    let mut escaped = false;
    for (i, c) in text.char_indices() {
        if i == 0 && c != '{' {
            return None;
        }
        match c {
            _ if escaped => escaped = false,
            '\\' => escaped = true,
            '{' => depth += 1,
            '}' => {
                depth -= 1;
                if depth == 0 {
                    return Some((&text[1..i], &text[i + 1..]));
                }
            }
            _ => {}
        }
    }
    None
}

/// Returns the name from `\name` or `{\name}`, and the rest.
fn command_name(text: &str) -> Option<(&str, &str)> {
    let (inside, rest) = braced(text).map_or((text.trim_start(), None), |(name, rest)| (name.trim(), Some(rest)));
    let name = inside.strip_prefix('\\')?;
    let len = name.bytes().take_while(u8::is_ascii_alphabetic).count();
    (len > 0).then(|| (&name[..len], rest.unwrap_or(&name[len..])))
}

/// If the text starts with a macro definition, returns its name, the definition rewritten as `\def`, and the rest.
///
/// It uses `\def` because `\newcommand` cannot override commands built into RaTeX, such as `\R`.
fn definition(text: &str) -> Option<(String, String, &str)> {
    let first = commands(text).next()?;
    let rest = &text[1 + first.len()..];
    match first {
        "newcommand" | "renewcommand" | "providecommand" => {
            let (name, mut rest) = command_name(rest.strip_prefix('*').unwrap_or(rest))?;
            let mut params = 0;
            if let Some(after) = rest.trim_start().strip_prefix('[') {
                let (n, after) = after.split_once(']')?;
                params = n.trim().parse::<u8>().ok().filter(|n| *n <= 9)?;
                rest = after;
            }
            // Arguments with a default value have no \def equivalent
            if rest.trim_start().starts_with('[') {
                return None;
            }
            let (body, rest) = braced(rest)?;
            let params: String = (1..=params).map(|n| format!("#{n}")).collect();
            Some((name.to_owned(), format!("\\def\\{name}{params}{{{body}}}"), rest))
        }
        "def" => {
            let (name, rest) = command_name(rest)?;
            let open = rest.find('{')?;
            let (body, after) = braced(&rest[open..])?;
            Some((name.to_owned(), format!("\\def\\{name}{}{{{body}}}", &rest[..open]), after))
        }
        "DeclareMathOperator" => {
            let star = if rest.starts_with('*') { "*" } else { "" };
            let (name, rest) = command_name(&rest[star.len()..])?;
            let (body, rest) = braced(rest)?;
            Some((name.to_owned(), format!("\\def\\{name}{{\\operatorname{star}{{{body}}}}}"), rest))
        }
        _ => None,
    }
}

/// Removes macro definitions and `\label` from the math, since the document assigns all numbers, and replaces
/// environments RaTeX lacks.
fn prepare(source: &str) -> String {
    let mut out = String::with_capacity(source.len());
    let mut rest = source;
    while let Some(i) = rest.find('\\') {
        out.push_str(&rest[..i]);
        rest = &rest[i..];
        if let Some((_, _, after)) = definition(rest) {
            rest = after;
            continue;
        }
        let name = commands(rest).next().filter(|name| rest[1..].starts_with(name)).unwrap_or_default();
        let after = &rest[1 + name.len()..];
        match (name, braced(after)) {
            ("label", Some((_, after))) => rest = after,
            ("begin" | "end", Some((env, after))) => {
                // Without the star it would number the equations itself from 1
                let env = match env {
                    "align" | "gather" | "alignat" | "equation" => Cow::Owned(format!("{env}*")),
                    "multline" | "multline*" => "gather*".into(),
                    "eqnarray" | "eqnarray*" | "flalign" | "flalign*" => "align*".into(),
                    "dcases*" => "dcases".into(),
                    _ => env.into(),
                };
                out.push_str(&format!("\\{name}{{{env}}}"));
                rest = after;
            }
            _ => {
                // A backslash is taken together with the next character, so what follows `\\` is not mistaken for a
                // command
                let len =
                    1 + if name.is_empty() { rest[1..].chars().next().map_or(0, char::len_utf8) } else { name.len() };
                out.push_str(&rest[..len]);
                rest = &rest[len..];
            }
        }
    }
    out.push_str(rest);
    out
}

/// Typesets a formula. The unit is the font size and the origin is the top left corner. `Err` is a reason to show the
/// user; a formula with only macro definitions gives an empty result.
pub fn typeset(source: &str, macros: &Macros, display: bool) -> Result<DisplayList, String> {
    let formula = prepare(source);
    let input = macros.prelude(&formula) + &formula;
    let style = if display { MathStyle::Display } else { MathStyle::Text };
    // One formula in the preview must not bring down the whole app
    catch_unwind(|| {
        ratex_parser::parse(&input)
            .map(|ast| to_display_list(&layout(&ast, &LayoutOptions { style, ..Default::default() })))
            .map_err(|e| e.message)
    })
    .unwrap_or_else(|_| Err("RaTeX".to_owned()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn collects_macros() {
        let m = Macros::collect(
            r"\newcommand{\R}{\mathbb{R}} \newcommand\E[1]{\mathbb{E}\left[#1\right]}
            \DeclareMathOperator*{\argmin}{arg\,min} \def\x{{\bf x}} \renewcommand{\R}{\mathbf{R}}
            \newcommand{\opt}[2][a]{#1#2} \newcommand{\broken",
        );
        let names: Vec<_> = m.0.keys().map(String::as_str).collect();
        assert_eq!(names, ["E", "R", "argmin", "x"]);
        assert_eq!(m.0["R"], r"\def\R{\mathbf{R}}");
        assert_eq!(m.0["E"], r"\def\E#1{\mathbb{E}\left[#1\right]}");
        assert_eq!(m.0["argmin"], r"\def\argmin{\operatorname*{arg\,min}}");
        assert_eq!(m.prelude(r"\E x"), m.0["E"], "只带用到的");
    }

    #[test]
    fn prepares_formulas() {
        assert_eq!(prepare(r"\newcommand{\a}{b}\a \label{eq:1} c"), r"\a  c");
        assert_eq!(prepare(r"\begin{align}a\\label b\end{align}"), r"\begin{align*}a\\label b\end{align*}");
        assert_eq!(prepare("a\\"), "a\\");
        assert_eq!(prepare("\\中 \\"), "\\中 \\");
    }

    #[test]
    fn typesets_common_mathematics() {
        let macros = Macros::collect(r"\newcommand{\R}{\mathbb{R}}\newcommand{\RR}{\R^n}\DeclareMathOperator{\tr}{tr}");
        for source in [
            r"\RR \ni x, \tr A",
            r"\norm{x}_2 + \abs{\dv{f}{x}} + \mathbbm{1}\qty(x)",
            r"\begin{multline}a\\b\end{multline}",
            r"\begin{align}a&=b\label{x}\\&=c\end{align}",
            r"\begin{cases}1&x>0\\0&\text{其他}\end{cases} \tag{3}",
        ] {
            let list = typeset(source, &macros, true).unwrap_or_else(|e| panic!("{source}: {e}"));
            assert!(list.width > 0. && !list.items.is_empty(), "{source}");
        }
        assert!(typeset(r"\newcommand{\R}{\mathbb{R}}", &macros, true).unwrap().items.is_empty());
        assert!(typeset(r"\不存在", &macros, false).is_err());
        assert!(typeset(r"\frac{a", &macros, false).is_err());
        assert!(typeset(r"\def\a{\a}\a", &Macros::collect(r"\def\a{\a}"), false).is_err(), "无限展开");
    }
}
