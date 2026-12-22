//! 把 Markdown 和 Quarto 源码改写成预览控件认识的 Markdown，并记住每一处来自源码的哪里。
//!
//! 逐行处理，不完整解析，写到一半的文档也能用。只求接近：最终效果以 Quarto 的输出为准。

use std::collections::HashMap;
use std::ops::Range;

/// 按界面语言给的词。
#[derive(Clone, Debug, Default)]
pub struct Words {
    /// 编号的种类和名字，例如 `fig` 和“图”。
    pub kinds: Vec<(&'static str, String)>,
    /// 提示框的种类和标题，例如 `note` 和“注意”。
    pub callouts: Vec<(&'static str, String)>,
}

impl Words {
    fn kind(&self, label: &str) -> Option<&str> {
        let kind = label.split_once('-')?.0;
        self.kinds.iter().find(|(k, _)| *k == kind).map(|(_, name)| name.as_str())
    }
}

/// 改写的结果。
#[derive(Clone, Debug, Default)]
pub struct Prepared {
    /// 给预览控件的文本。
    pub text: String,
    /// 标签和它在源码里的位置。
    pub labels: HashMap<String, usize>,
    /// 新文本从哪里开始、对应源码哪里、是不是原样复制的；按两边都递增。
    map: Vec<(usize, usize, bool)>,
}

impl Prepared {
    /// 预览文本里的位置来自源码哪里。
    pub fn to_source(&self, at: usize) -> usize {
        let i = self.map.partition_point(|m| m.0 <= at);
        let Some(&(out, src, copied)) = i.checked_sub(1).and_then(|i| self.map.get(i)) else { return 0 };
        if copied { src + at - out } else { src }
    }

    /// 源码里的位置在预览文本哪里。
    pub fn from_source(&self, at: usize) -> usize {
        let i = self.map.partition_point(|m| m.1 <= at);
        let Some(&(out, src, copied)) = i.checked_sub(1).and_then(|i| self.map.get(i)) else { return 0 };
        let end = self.map.get(i).map_or(self.text.len(), |m| m.0);
        // 源码里被删掉的部分，算在它后面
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
        // 图的说明写在图后面，但来自前面；位置只能往后走
        let at = at.max(self.map.last().map_or(0, |m| m.1));
        self.map.push((self.text.len(), at, false));
        self.text.push_str(text);
    }
}

/// 一行在源码里的位置，不含换行符。
type Line = Range<usize>;

struct Writer<'a> {
    source: &'a str,
    lines: Vec<Line>,
    quarto: bool,
    words: &'a Words,
    /// 标签显示成什么。
    names: HashMap<&'a str, String>,
    out: Prepared,
    /// 没有关上的 `:::`；是提示框时为真。
    divs: Vec<bool>,
}

/// 直接写在正文里也会当成公式的环境。
const MATH_ENVIRONMENTS: [&str; 7] = ["equation", "align", "gather", "multline", "alignat", "eqnarray", "flalign"];

/// 这些命令开头的一行只是定义公式用的宏，不显示。
const DEFINITIONS: [&str; 5] =
    ["\\newcommand", "\\renewcommand", "\\providecommand", "\\DeclareMathOperator", "\\def\\"];

/// 改写一篇文档。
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

/// 给标签编号：出现在 `{#…}` 里，或者代码块的 `#| label:` 后面，同一种按顺序数。章节显示标题。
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

/// 开头连续有几个 `c`。
fn run(text: &str, c: u8) -> usize {
    text.bytes().take_while(|b| *b == c).count()
}

/// 行尾的 `{…}`：前面的内容有多长，和括号里的。
fn attributes(line: &str) -> Option<(usize, &str)> {
    let line = line.trim_end();
    let inside = line.strip_suffix('}')?;
    let open = inside.rfind('{')?;
    Some((line[..open].trim_end().len(), &inside[open + 1..]))
}

/// `{#标签 …}` 里的标签。
fn label_of(attributes: &str) -> Option<&str> {
    attributes.split_whitespace().find_map(|a| a.strip_prefix('#'))
}

impl<'a> Writer<'a> {
    fn line(&self, i: usize) -> &'a str {
        &self.source[self.lines[i].clone()]
    }

    fn quoted(&self) -> usize {
        self.divs.iter().filter(|callout| **callout).count()
    }

    /// 写一行的开头：在提示框里就是引用。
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

    /// 写一行我们自己的内容。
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

    /// 文件头：显示标题、作者和日期。返回正文从第几行开始。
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

    /// 处理从第 `i` 行开始的一块，返回下一块从第几行开始。
    fn block(&mut self, i: usize) -> usize {
        let line = self.line(i);
        let text = line.trim_start();
        for fence in [b'`', b'~'] {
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
            // 标题后面的属性
            if text.starts_with('#') {
                self.begin(start);
                self.inline(start..start + len);
                self.end(i);
                return i + 1;
            }
            let label = label_of(inside).and_then(|label| self.names.get(label).cloned());
            // 单独一行的图：图后面加上编号和说明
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
            // 表的说明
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

    /// 代码块：Quarto 的 `{python}` 写成普通的语言名，去掉 `#|` 选项。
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

    /// `$$` 开头的公式，结尾可以带 `{#eq-…}`。
    fn display_math(&mut self, i: usize) -> usize {
        let line = self.line(i);
        let from = self.lines[i].end - line.trim_start().len() + 2;
        // 空行会结束公式，没有写完的公式不能吃掉后面的全文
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

    /// 一个独立的公式，写成统一的样子。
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

    /// `:::` 开始或结束一块。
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
                // 提示框里第一个标题就是它的标题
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

    /// 一行普通文字：换掉 `@fig-…` 引用，去掉图片和片段后面的属性。代码和公式不动。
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
                    // [@fig-a] 和 @fig-a 一样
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
        let source = "---\ntitle: 中\n---\n@fig-a [@eq-b] ![c](a){#fig-a}\n::: {.callout-note}\n$$\nx\n$$ {#eq-b}\n```{r}\n`a\n\\";
        for cut in (0..=source.len()).filter(|&i| source.is_char_boundary(i)) {
            prepare(&source[..cut], true, &words());
        }
    }
}
