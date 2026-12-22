//! 数学公式：收集文档里的宏，补上 RaTeX 不认识的写法，再排版。

use std::borrow::Cow;
use std::collections::BTreeMap;
use std::panic::catch_unwind;

use ratex_layout::{LayoutOptions, layout, to_display_list};
pub use ratex_types::color::Color;
pub use ratex_types::display_item::{DisplayItem, DisplayList};
use ratex_types::math_style::MathStyle;

/// 常用宏包里的命令，RaTeX 没有，换成等价的写法。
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

/// 文档里定义的宏。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Macros(BTreeMap<String, String>);

impl Macros {
    /// 从整篇文档里找宏定义，后面的覆盖前面的。只看写法，不管在不在公式里。
    pub fn collect(text: &str) -> Macros {
        let mut found = BTreeMap::new();
        for (i, _) in text.match_indices('\\') {
            if let Some((name, definition, _)) = definition(&text[i..]) {
                found.insert(name, definition);
            }
        }
        Macros(found)
    }

    /// 没有定义任何宏。
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    fn get(&self, name: &str) -> Option<&str> {
        let builtin = || BUILTIN.iter().find(|(n, _)| *n == name).map(|(_, d)| *d);
        self.0.get(name).map(String::as_str).or_else(builtin)
    }

    /// `formula` 用到的定义，包括定义里再用到的。
    fn prelude(&self, formula: &str) -> String {
        let mut names: Vec<&str> = commands(formula).collect();
        let (mut seen, mut out) = (vec![], String::new());
        while let Some(name) = names.pop() {
            if let Some(definition) = self.get(name).filter(|_| !seen.contains(&name)) {
                seen.push(name);
                // 第一个是正在定义的名字自己
                names.extend(commands(definition).skip(2));
                out.push_str(definition);
            }
        }
        out
    }
}

/// 文字里用到的命令名。
fn commands(text: &str) -> impl Iterator<Item = &str> {
    text.match_indices('\\').filter_map(|(i, _)| {
        let rest = &text[i + 1..];
        let len = rest.bytes().take_while(u8::is_ascii_alphabetic).count();
        (len > 0).then(|| &rest[..len])
    })
}

/// 开头的一对花括号里的内容，和后面剩下的。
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

/// `\名字` 或者 `{\名字}`，和后面剩下的。
fn command_name(text: &str) -> Option<(&str, &str)> {
    let (inside, rest) = braced(text).map_or((text.trim_start(), None), |(name, rest)| (name.trim(), Some(rest)));
    let name = inside.strip_prefix('\\')?;
    let len = name.bytes().take_while(u8::is_ascii_alphabetic).count();
    (len > 0).then(|| (&name[..len], rest.unwrap_or(&name[len..])))
}

/// 开头如果是宏定义，给出名字、统一成 `\def` 的定义，和后面剩下的。
///
/// 用 `\def` 是因为 `\newcommand` 不能覆盖 RaTeX 自带的命令，例如 `\R`。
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
            // 带默认值的参数没有等价的 \def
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

/// 去掉公式里的宏定义和 `\label`，编号由文档统一给；换掉 RaTeX 没有的环境。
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
                // 不加星号会从 1 开始自己编号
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
                // 反斜杠和后面的一个字符一起走，`\\` 后面的不会被当成命令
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

/// 排版一个公式。单位是字号，原点在左上角。`Err` 是给用户看的原因；只有宏定义的公式排出来是空的。
pub fn typeset(source: &str, macros: &Macros, display: bool) -> Result<DisplayList, String> {
    let formula = prepare(source);
    let input = macros.prelude(&formula) + &formula;
    let style = if display { MathStyle::Display } else { MathStyle::Text };
    // 预览不能因为一个公式让整个程序退出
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
