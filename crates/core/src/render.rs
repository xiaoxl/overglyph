//! Rewrites Markdown and Quarto source into Markdown the preview widget understands, and remembers where in the source
//! each part came from.
//!
//! Works line by line without a full parse, so half-written documents work too. The aim is only to be close: Quarto's
//! output is what counts.

use std::collections::HashMap;
use std::ops::Range;

/// The preview widget has no superscripts and subscripts. They are written as pictures with these addresses, which the
/// app draws as text; unlike links, pictures may also be inside links.
pub const SUPERSCRIPT: &str = "overglyph:superscript";
/// See [`SUPERSCRIPT`].
pub const SUBSCRIPT: &str = "overglyph:subscript";

/// Words that depend on the UI language.
#[derive(Clone, Debug, Default)]
pub struct Words {
    /// Kinds of numbered items and their names, such as `fig` and "Figure".
    pub kinds: Vec<(&'static str, String)>,
    /// Kinds of callouts and their titles, such as `note` and "Note".
    pub callouts: Vec<(&'static str, String)>,
}

impl Words {
    fn kind(&self, label: &str) -> Option<&str> {
        let kind = label.split_once('-')?.0;
        self.kinds.iter().find(|(k, _)| *k == kind).map(|(_, name)| name.as_str())
    }
}

/// The result of the rewrite.
#[derive(Clone, Debug, Default)]
pub struct Prepared {
    /// The text for the preview widget.
    pub text: String,
    /// Labels and their positions in the source.
    pub labels: HashMap<String, usize>,
    /// Where a piece starts in the new text, where that is in the source, and whether it was copied verbatim; both
    /// positions increase.
    map: Vec<(usize, usize, bool)>,
}

impl Prepared {
    /// Returns where in the source a position in the preview text came from.
    pub fn to_source(&self, at: usize) -> usize {
        let i = self.map.partition_point(|m| m.0 <= at);
        let Some(&(out, src, copied)) = i.checked_sub(1).and_then(|i| self.map.get(i)) else { return 0 };
        if copied { src + at - out } else { src }
    }

    /// Returns where in the preview text a source position ended up.
    pub fn from_source(&self, at: usize) -> usize {
        let i = self.map.partition_point(|m| m.1 <= at);
        let Some(&(out, src, copied)) = i.checked_sub(1).and_then(|i| self.map.get(i)) else { return 0 };
        let end = self.map.get(i).map_or(self.text.len(), |m| m.0);
        // Source that was dropped counts as belonging to what follows it
        let mut to = if copied { (out + at - src).min(end) } else { out };
        while !self.text.is_char_boundary(to) {
            to -= 1;
        }
        to
    }

    fn push(&mut self, source: &str, range: Range<usize>) {
        if range.is_empty() {
            return;
        }
        self.map.push((self.text.len(), range.start, true));
        self.text.push_str(&source[range]);
    }

    fn insert(&mut self, text: &str, at: usize) {
        // A figure's caption is written after the figure but comes from before it; positions can only move forward
        let at = at.max(self.map.last().map_or(0, |m| m.1));
        self.map.push((self.text.len(), at, false));
        self.text.push_str(text);
    }
}

/// The position of a line in the source, without the newline.
type Line = Range<usize>;

struct Writer<'a> {
    source: &'a str,
    lines: Vec<Line>,
    quarto: bool,
    words: &'a Words,
    /// What each label is displayed as.
    names: HashMap<&'a str, String>,
    out: Prepared,
    /// The `:::` blocks still open; true for a callout.
    divs: Vec<bool>,
}

/// Environments that count as math even when written directly in the text.
const MATH_ENVIRONMENTS: [&str; 7] = ["equation", "align", "gather", "multline", "alignat", "eqnarray", "flalign"];

/// A line starting with one of these commands only defines macros for the math and is not shown.
const DEFINITIONS: [&str; 5] =
    ["\\newcommand", "\\renewcommand", "\\providecommand", "\\DeclareMathOperator", "\\def\\"];

/// Rewrites a document.
pub fn prepare(source: &str, quarto: bool, words: &Words) -> Prepared {
    let mut lines = vec![];
    let mut start = 0;
    for raw in source.split_inclusive('\n') {
        lines.push(start..start + raw.trim_end_matches(['\n', '\r']).len());
        start += raw.len();
    }
    let mut out = Prepared::default();
    let names = labels(source, &lines, words, &mut out.labels);
    let mut writer = Writer { source, lines, quarto, words, names, out, divs: vec![] };
    let mut i = writer.front_matter();
    while i < writer.lines.len() {
        i = writer.block(i);
    }
    writer.out
}

/// Numbers the labels: those in `{#…}` or after `#| label:` in a code block, counted in order within each kind.
/// Sections show their title.
fn labels<'a>(
    source: &'a str,
    lines: &[Line],
    words: &Words,
    places: &mut HashMap<String, usize>,
) -> HashMap<&'a str, String> {
    let mut counts: HashMap<&str, usize> = HashMap::new();
    let mut names = HashMap::new();
    for range in lines {
        let line = &source[range.clone()];
        let label = match line.trim_start().strip_prefix("#| label:") {
            Some(label) => label.trim(),
            None => {
                let Some(i) = line.find("{#") else { continue };
                let rest = &line[i + 2..];
                &rest[..rest.find(|c: char| c.is_whitespace() || c == '}').unwrap_or(rest.len())]
            }
        };
        let Some((kind, _)) = label.split_once('-') else { continue };
        let name = if kind == "sec" {
            let title = line.trim_start_matches('#').trim();
            title[..title.find("{#").unwrap_or(title.len())].trim().to_owned()
        } else {
            let Some(name) = words.kind(label) else { continue };
            let n = counts.entry(kind).or_default();
            *n += 1;
            format!("{name} {n}")
        };
        if !names.contains_key(label) {
            names.insert(label, name);
            places.insert(label.to_owned(), range.start);
        }
    }
    names
}

/// Returns how many `c` in a row the text starts with.
fn run(text: &str, c: u8) -> usize {
    text.bytes().take_while(|b| *b == c).count()
}

/// The `{…}` at the end of a line: the length of what comes before it, and what is inside the braces.
fn attributes(line: &str) -> Option<(usize, &str)> {
    let line = line.trim_end();
    let inside = line.strip_suffix('}')?;
    let open = inside.rfind('{')?;
    Some((line[..open].trim_end().len(), &inside[open + 1..]))
}

/// The label in `{#label …}`.
fn label_of(attributes: &str) -> Option<&str> {
    attributes.split_whitespace().find_map(|a| a.strip_prefix('#'))
}

/// The length of the `^superscript^` or `~subscript~` that `text` starts with. As in Quarto, spaces inside must be
/// escaped. Those with links or code in them are left alone.
fn raised(text: &str) -> Option<usize> {
    let mark = text.as_bytes()[0];
    let mut escaped = false;
    for (i, c) in text.char_indices().skip(1) {
        match c {
            _ if escaped => escaped = false,
            '\\' => escaped = true,
            _ if c == char::from(mark) => return (i > 1).then_some(i + 1),
            '[' | ']' | '`' | '$' | '<' => return None,
            _ if c.is_whitespace() => return None,
            _ => {}
        }
    }
    None
}

impl<'a> Writer<'a> {
    fn line(&self, i: usize) -> &'a str {
        &self.source[self.lines[i].clone()]
    }

    fn quoted(&self) -> usize {
        self.divs.iter().filter(|callout| **callout).count()
    }

    /// Writes the start of a line: a block quote when inside a callout.
    fn begin(&mut self, at: usize) {
        for _ in 0..self.quoted() {
            self.out.insert("> ", at);
        }
    }

    fn end(&mut self, i: usize) {
        let line = &self.lines[i];
        let next = self.lines.get(i + 1).map_or(self.source.len(), |l| l.start);
        if next > line.end {
            self.out.insert("\n", line.end);
        }
    }

    /// Writes a line of our own.
    fn add(&mut self, text: &str, at: usize) {
        self.begin(at);
        self.out.insert(text, at);
        self.out.insert("\n", at);
    }

    fn copy(&mut self, i: usize) {
        let line = self.lines[i].clone();
        self.begin(line.start);
        self.out.push(self.source, line);
        self.end(i);
    }

    /// Front matter: shows the title, author and date. Returns the line where the body starts.
    fn front_matter(&mut self) -> usize {
        if self.lines.is_empty() || self.line(0) != "---" {
            return 0;
        }
        let Some(end) = (1..self.lines.len()).find(|&i| matches!(self.line(i), "---" | "...")) else { return 0 };
        let field = |name: &str| {
            (1..end).find_map(|i| {
                let value = self.line(i).strip_prefix(name)?.strip_prefix(':')?.trim();
                let value = value.trim_matches(['"', '\'']);
                (!value.is_empty() && !value.starts_with(['|', '>', '[', '{'])).then(|| (value, self.lines[i].start))
            })
        };
        let title = field("title");
        let about: Vec<_> = ["author", "date"].into_iter().filter_map(field).collect();
        if let Some((title, at)) = title {
            self.add(&format!("# {title}\n"), at);
        }
        if let Some(&(_, at)) = about.first() {
            let about: Vec<_> = about.iter().map(|(value, _)| *value).collect();
            self.add(&format!("*{}*\n", about.join(" · ")), at);
        }
        end + 1
    }

    /// Handles the block starting at line `i` and returns the line where the next one starts.
    fn block(&mut self, i: usize) -> usize {
        let line = self.line(i);
        let text = line.trim_start();
        for fence in *b"`~" {
            if run(text, fence) >= 3 {
                return self.code(i, fence, run(text, fence));
            }
        }
        if text.starts_with("$$") {
            return self.display_math(i);
        }
        if let Some(rest) = text.strip_prefix("\\begin{") {
            let env = rest.split('}').next().unwrap_or_default();
            if MATH_ENVIRONMENTS.contains(&env.trim_end_matches('*')) {
                let end = format!("\\end{{{env}}}");
                if let Some(last) = (i..self.lines.len()).find(|&j| self.line(j).contains(&end)) {
                    let to = self.lines[last].start + self.line(last).find(&end).unwrap() + end.len();
                    let from = self.lines[i].end - text.len();
                    self.math(from..to, None);
                    return last + 1;
                }
            }
        }
        if DEFINITIONS.iter().any(|name| text.starts_with(name)) {
            return i + 1;
        }
        if self.quarto && text.starts_with(":::") {
            return self.div(i, text);
        }
        let start = self.lines[i].start;
        if let Some((len, inside)) = attributes(line).filter(|_| self.quarto || line.contains("{#")) {
            // Attributes after a heading
            if text.starts_with('#') {
                self.begin(start);
                self.inline(start..start + len);
                self.end(i);
                return i + 1;
            }
            let label = label_of(inside).and_then(|label| self.names.get(label).cloned());
            // A figure on its own line: add the number and caption after it
            if text.starts_with("![") && line[..len].ends_with(')') {
                self.begin(start);
                self.out.push(self.source, start..start + len);
                self.end(i);
                let caption = text[2..].split("](").next().unwrap_or_default();
                if let Some(name) = label {
                    self.add("", start);
                    self.add(&format!("*{name}：{caption}*"), start);
                }
                return i + 1;
            }
            // A table caption
            if let (Some(name), Some(caption)) = (label, text.strip_prefix(':')) {
                let caption = caption[..caption.rfind('{').unwrap_or(caption.len())].trim();
                self.add(&format!("*{name}：{caption}*"), start);
                return i + 1;
            }
        }
        self.begin(start);
        self.inline(self.lines[i].clone());
        self.end(i);
        i + 1
    }

    /// Code block: turns Quarto's `{python}` into a plain language name and removes the `#|` options.
    fn code(&mut self, i: usize, fence: u8, len: usize) -> usize {
        let line = self.line(i);
        let open = self.lines[i].start + line.len() - line.trim_start().len() + len;
        let info = self.source[open..self.lines[i].end].trim();
        self.begin(self.lines[i].start);
        match info.strip_prefix('{').filter(|_| self.quarto) {
            Some(cell) => {
                let name = cell.trim_start_matches(['.', '=']);
                let name = &name[..name.find(|c: char| !c.is_alphanumeric()).unwrap_or(name.len())];
                self.out.push(self.source, self.lines[i].start..open);
                self.out.insert(name, open);
                self.end(i);
            }
            None => {
                self.out.push(self.source, self.lines[i].clone());
                self.end(i);
            }
        }
        for j in i + 1..self.lines.len() {
            let text = self.line(j).trim();
            if self.quarto && text.starts_with("#|") {
                continue;
            }
            self.copy(j);
            if run(text, fence) >= len && text.bytes().all(|b| b == fence) {
                return j + 1;
            }
        }
        self.lines.len()
    }

    /// Math starting with `$$`; the end may carry `{#eq-…}`.
    fn display_math(&mut self, i: usize) -> usize {
        let line = self.line(i);
        let from = self.lines[i].end - line.trim_start().len() + 2;
        // A blank line ends the math, so unfinished math cannot swallow the rest of the document
        for j in i..self.lines.len() {
            let start = if j == i { from } else { self.lines[j].start };
            let text = &self.source[start..self.lines[j].end];
            if j > i && text.trim().is_empty() {
                break;
            }
            if let Some(at) = text.find("$$") {
                let after = text[at + 2..].trim();
                let label = attributes(after).filter(|(len, _)| *len == 0).and_then(|(_, a)| label_of(a));
                if !after.is_empty() && label.is_none() && !after.starts_with('{') {
                    break;
                }
                self.math(from..start + at, label);
                return j + 1;
            }
        }
        self.begin(self.lines[i].start);
        self.inline(self.lines[i].clone());
        self.end(i);
        i + 1
    }

    /// Writes display math in one uniform form.
    fn math(&mut self, range: Range<usize>, label: Option<&str>) {
        self.add("", range.start);
        self.add("$$", range.start);
        let mut at = range.start;
        for raw in self.source[range.clone()].split_inclusive('\n') {
            let line = raw.trim_end_matches(['\n', '\r']);
            if !line.trim().is_empty() {
                self.begin(at);
                self.out.push(self.source, at..at + line.len());
                self.out.insert("\n", at + line.len());
            }
            at += raw.len();
        }
        let number = label.and_then(|l| self.names.get(l)).and_then(|name| name.rsplit(' ').next());
        if let Some(number) = number.map(str::to_owned) {
            self.add(&format!("\\tag{{{number}}}"), range.end);
        }
        self.add("$$\n", range.end);
    }

    /// `:::` opens or closes a block.
    fn div(&mut self, i: usize, text: &str) -> usize {
        let at = self.lines[i].start;
        let about = text.trim_start_matches(':').trim();
        if about.is_empty() {
            self.divs.pop();
            self.out.insert("\n", at);
            return i + 1;
        }
        let kind = about
            .split_once(".callout-")
            .map(|(_, rest)| &rest[..rest.find(|c: char| !c.is_ascii_alphabetic()).unwrap_or(rest.len())]);
        let callout = kind.and_then(|kind| self.words.callouts.iter().find(|(k, _)| *k == kind));
        let theorem =
            label_of(about.trim_matches(['{', '}'])).filter(|l| !l.starts_with("fig-") && !l.starts_with("tbl-"));
        let theorem = theorem.and_then(|label| self.names.get(label)).cloned();
        self.divs.push(callout.is_some());
        let mut next = i + 1;
        if let Some((kind, title)) = callout {
            let mut title = title.clone();
            if let Some((_, rest)) = about.split_once("title=\"") {
                title = rest.split('"').next().unwrap_or_default().to_owned();
            } else if let Some(j) = (i + 1..self.lines.len()).find(|&j| !self.line(j).trim().is_empty())
                && self.line(j).starts_with('#')
            {
                // The first heading in a callout is its title
                title = self.line(j).trim_start_matches('#').trim().to_owned();
                next = j + 1;
            }
            self.out.insert("\n", at);
            self.add(&format!("[!{kind}]"), at);
            self.add(&format!("**{title}**"), at);
            self.add("", at);
        } else if let Some(name) = theorem {
            self.add(&format!("\n**{name}**\n"), at);
        } else {
            self.add("", at);
        }
        next
    }

    /// A line of ordinary text: replaces `@fig-…` references, superscripts and subscripts, and removes attributes after
    /// images and spans. Code, math and addresses are left alone.
    fn inline(&mut self, range: Range<usize>) {
        let text = &self.source[range.clone()];
        if !self.quarto {
            return self.out.push(self.source, range);
        }
        let bytes = text.as_bytes();
        let (mut i, mut done) = (0, 0);
        while i < bytes.len() {
            match bytes[i] {
                b'\\' => i += 2,
                mark @ (b'`' | b'$') => {
                    let len = run(&text[i..], mark);
                    let close = text[i + len..].match_indices(&text[i..i + len]).map(|(at, _)| i + len + at);
                    i = close.map(|at| at + len).next().unwrap_or(i + len);
                }
                b'{' if i > 0 && matches!(bytes[i - 1], b')' | b']') => {
                    let Some(len) = text[i..].find('}') else { break };
                    if !text[i + 1..i + len].starts_with(['#', '.']) && !text[i..i + len].contains('=') {
                        i += 1;
                        continue;
                    }
                    self.out.push(self.source, range.start + done..range.start + i);
                    i += len + 1;
                    done = i;
                }
                b'@' => {
                    let label = &text[i + 1..];
                    let len = label.find(|c: char| !(c.is_alphanumeric() || "-_".contains(c))).unwrap_or(label.len());
                    let label = &label[..len];
                    // [@fig-a] is the same as @fig-a
                    let bracket = i > 0 && bytes[i - 1] == b'[' && bytes.get(i + 1 + len) == Some(&b']');
                    let (from, to) = if bracket { (i - 1, i + len + 2) } else { (i, i + 1 + len) };
                    i = to.max(i + 1);
                    let known = self.names.get(label).map(|name| format!("[{name}](#{label})"));
                    let missing = || (self.words.kind(label).is_some()).then(|| format!("**?@{label}**"));
                    if let Some(shown) = known.or_else(missing) {
                        self.out.push(self.source, range.start + done..range.start + from);
                        self.out.insert(&shown, range.start + from);
                        done = to;
                    }
                }
                // The address of a link or picture
                b']' if bytes.get(i + 1) == Some(&b'(') => i = text[i..].find(')').map_or(i + 1, |len| i + len + 1),
                b'<' if text[i + 1..].starts_with(|c: char| c.is_ascii_alphabetic() || c == '/') => {
                    let tag = text[i..].find('>').map(|len| &text[i..i + len + 1]);
                    i += tag.filter(|tag| !tag.contains(' ') || tag.contains('=')).map_or(1, str::len);
                }
                mark @ (b'^' | b'~') => {
                    let len = run(&text[i..], mark);
                    let at = range.start + i;
                    if len > 1 {
                        // ~~Deleted~~
                        i += len;
                    } else if let Some(len) = raised(&text[i..]) {
                        let kind = if mark == b'^' { SUPERSCRIPT } else { SUBSCRIPT };
                        self.out.push(self.source, range.start + done..at);
                        self.out.insert("![", at);
                        self.out.push(self.source, at + 1..at + len - 1);
                        self.out.insert(&format!("]({kind})"), at + len - 1);
                        i += len;
                        done = i;
                    } else {
                        if mark == b'~' {
                            // The widget would take a pair of these for deleted text
                            self.out.push(self.source, range.start + done..at);
                            self.out.insert("\\", at);
                            done = i;
                        }
                        i += 1;
                    }
                }
                _ => i += 1,
            }
        }
        self.out.push(self.source, range.start + done..range.end);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn words() -> Words {
        let own = |list: &[(&'static str, &str)]| list.iter().map(|(k, n)| (*k, (*n).to_owned())).collect();
        Words {
            kinds: own(&[("fig", "图"), ("tbl", "表"), ("eq", "式"), ("thm", "定理"), ("sec", "节")]),
            callouts: own(&[("note", "注意"), ("tip", "提示")]),
        }
    }

    fn text(source: &str) -> String {
        prepare(source, true, &words()).text
    }

    #[test]
    fn plain_markdown_is_unchanged() {
        let source = "# 标题\r\n\n- a `@fig-x` $x$\n\n```rust\n$$\n:::\n```\n| a | b |\n|---|---|\n末尾";
        let same = source.replace('\r', "");
        assert_eq!(prepare(source, false, &words()).text, same);
        assert_eq!(text(source), same);
        assert_eq!(text(""), "");
    }

    #[test]
    fn numbers_and_references() {
        let source = "见 @eq-b、[@fig-a]、@fig-none、@sec-x 和 @smith。\n\n## 方法 {#sec-x .unnumbered}\n\n$$\na\n$$ {#eq-a}\n\n\
            $$b$$ {#eq-b}\n\n![说明](a.png){#fig-a width=50%}\n\n: 数据 {#tbl-d}\n";
        let out = prepare(source, true, &words());
        assert!(
            out.text.starts_with(
                "见 [式 2](#eq-b)、[图 1](#fig-a)、**?@fig-none**、[方法](#sec-x) 和 @smith。\n\n## 方法\n"
            )
        );
        assert!(
            out.text.contains("$$\na\n\\tag{1}\n$$\n") && out.text.contains("$$\nb\n\\tag{2}\n$$\n"),
            "{}",
            out.text
        );
        assert!(out.text.contains("![说明](a.png)\n\n*图 1：说明*\n") && out.text.contains("*表 1：数据*"));
        assert_eq!(out.labels["sec-x"], source.find("## 方法").unwrap());
    }

    #[test]
    fn math_that_is_not_finished_stays_local() {
        assert_eq!(text("$$\na\n\n后面 $$ 的字\n"), "$$\na\n\n后面 $$ 的字\n");
        assert_eq!(text("$$a$$ 和字\n"), "$$a$$ 和字\n");
        assert!(
            text("\\begin{align}\na\\\\\nb\\end{align}\n").contains("$$\n\\begin{align}\na\\\\\nb\\end{align}\n$$\n")
        );
    }

    #[test]
    fn quarto_blocks() {
        let out = text("::: {.callout-note}\n## 小心\n正文\n\n$$x$$\n:::\n后面\n");
        assert!(out.contains("> [!note]\n> **小心**\n> \n> 正文\n"), "{out}");
        assert!(out.contains("> $$\n> x\n> $$\n") && out.ends_with("\n后面\n"), "{out}");
        assert!(text("::: {.columns}\n左\n:::\n").trim() == "左");
        assert_eq!(text("\\newcommand{\\a}[1]{b}\n[红]{.red} [x]{y}\n"), "[红] [x]{y}\n");
        assert_eq!(text("```{python}\n#| echo: false\nx = 1\n```\n"), "```python\nx = 1\n```\n");
        assert_eq!(text("---\ntitle: \"论文\"\nauthor: 某人\n---\n正文"), "# 论文\n\n*某人*\n\n正文");
    }

    #[test]
    fn superscripts_and_subscripts() {
        let up = |text: &str| format!("![{text}]({SUPERSCRIPT})");
        let down = |text: &str| format!("![{text}]({SUBSCRIPT})");
        assert_eq!(text("x^2^ 和 H~2~O"), format!("x{} 和 H{}O", up("2"), down("2")));
        assert_eq!(text("## a^*i*^"), format!("## a{}", up("*i*")));
        assert_eq!(text("a~b\\ c~ [x^2^](u)"), format!("a{} [x{}](u)", down("b\\ c"), up("2")));
        for same in [
            "a^b c^d",
            "~~x~~",
            "a^[note]^",
            "b[^1][^2]",
            "`a^b^` $a^b^$",
            "\\^a^",
            "[x](a~b~c)",
            "<http://a/~b~c>",
            "^^",
        ] {
            assert_eq!(text(same), same);
        }
        assert_eq!(text("~x y~"), "\\~x y\\~");
        assert_eq!(prepare("x^2^ H~2~O", false, &words()).text, "x^2^ H~2~O", "只有 Quarto 有");
        let out = prepare("x^ab^ end", true, &words());
        assert_eq!((out.to_source(out.text.find("ab").unwrap()), out.to_source(out.text.find("end").unwrap())), (2, 6));
    }

    #[test]
    fn positions_map_both_ways() {
        let source = "---\ntitle: T\n---\n见 @fig-a，中文\n\n$$x$$ {#eq-a}\n\n:::{.callout-tip}\n里面\n:::\n\n![c](a.png){#fig-a}\n结尾";
        let out = prepare(source, true, &words());
        for word in ["中文", "x$$", "里面", "结尾"] {
            let (src, to) = (source.find(word).unwrap(), out.text.find(word.trim_end_matches('$')).unwrap());
            assert_eq!((out.to_source(to), out.from_source(src)), (src, to), "{word}");
        }
        let sorted = |f: fn(&(usize, usize, bool)) -> usize| out.map.is_sorted_by_key(f);
        assert!(sorted(|m| m.0) && sorted(|m| m.1), "{:?}", out.map);
        for i in 0..=source.len() {
            assert!(out.text.is_char_boundary(out.from_source(i)));
        }
        assert!(out.to_source(usize::MAX / 2) >= source.len() - 6);
    }

    #[test]
    fn anything_cut_short_is_fine() {
        let source = "---\ntitle: 中\n---\n^中^ ~a~~ <b> [x](y) @fig-a [@eq-b] ![c](a){#fig-a}\n::: {.callout-note}\n$$\nx\n$$ {#eq-b}\n```{r}\n`a\n\\";
        for cut in (0..=source.len()).filter(|&i| source.is_char_boundary(i)) {
            prepare(&source[..cut], true, &words());
        }
    }
}
