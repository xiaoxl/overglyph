//! Scans the source and counts the number of each label. Only common constructs are recognized; for the rest, the
//! caller compares with the real `.aux` and doesn't use what doesn't match.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

/// The segments of a number, e.g. `2.1a` is `["2", "1a"]`.
pub(crate) type Number = Vec<String>;

/// A `\label`.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Label {
    pub key: String,
    /// What is being numbered, and which environment it is directly in.
    pub kind: (String, String),
    pub number: Option<Number>,
    /// The enclosing section, which `hyperref` uses to name equation destinations.
    pub place: Number,
    /// How many headings come before it.
    pub under: usize,
}

/// A numbered heading.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Heading {
    pub level: usize,
    pub title: String,
    pub number: Number,
}

/// What the scan found, all in document order.
#[derive(Debug, Default, PartialEq)]
pub(crate) struct Scan {
    pub labels: Vec<Label>,
    pub headings: Vec<Heading>,
}

/// Where the scanned items are, matching those in [`Scan`] one to one.
#[derive(Debug, Default)]
pub(crate) struct Places {
    /// The files read; the first is the main file.
    pub files: Vec<PathBuf>,
    /// The file index and line of each heading, counting from 0.
    pub headings: Vec<(usize, usize)>,
    /// The name of the theorem environment each label is in.
    pub theorems: Vec<Option<String>>,
}

/// Where the command being looked at is.
#[derive(Clone, Default)]
struct Here {
    file: usize,
    /// Where each line starts after removing comments.
    lines: Vec<usize>,
    at: usize,
}

pub(crate) const LEVELS: [&str; 7] =
    ["part", "chapter", "section", "subsection", "subsubsection", "paragraph", "subparagraph"];
const SECTION: usize = 2;
/// One number per row.
const ROWS: [&str; 5] = ["align", "gather", "alignat", "flalign", "eqnarray"];
/// Only one number for the whole.
const SINGLE: [&str; 3] = ["equation", "multline", "math"];
/// The contents are not LaTeX.
const RAW: [&str; 6] = ["verbatim", "verbatim*", "lstlisting", "minted", "comment", "Verbatim"];
/// Read at most this many files per document, in case they include each other.
const MAX_FILES: usize = 1000;

#[derive(Default)]
struct Counter {
    value: i64,
    within: Option<String>,
    /// Letters are used in the appendix.
    letters: bool,
}

/// The equation row currently being written.
#[derive(Default)]
struct Row {
    labels: Vec<String>,
    tag: Option<String>,
    unnumbered: bool,
}

struct Open {
    name: String,
    /// Restored on leaving.
    current: Option<(String, Number)>,
    row: Option<Row>,
    items: i64,
    captioned: bool,
    subs: i64,
}

#[derive(Default)]
struct Scanner {
    dir: PathBuf,
    counters: HashMap<String, Counter>,
    /// Which counter each theorem-like environment uses.
    theorems: HashMap<String, String>,
    /// The printed name of each theorem-like environment.
    titles: HashMap<String, String>,
    /// Short names the user gave to `\begin{…}` and `\end{…}`.
    short: HashMap<String, String>,
    open: Vec<Open>,
    current: Option<(String, Number)>,
    /// The number of the `subequations`, and how far the count inside has got.
    sub: Option<(Number, i64)>,
    depth: i64,
    files: usize,
    reading: HashSet<PathBuf>,
    in_body: bool,
    done: bool,
    /// Unsaved text, used in place of what is on disk.
    unsaved: HashMap<PathBuf, String>,
    here: Here,
    /// A short name is being expanded; positions still count as the outer one's.
    expanding: bool,
    found: Scan,
    places: Places,
}

/// Scans `main` and the files it includes.
#[cfg(test)]
pub(crate) fn scan(main: &Path) -> Option<Scan> {
    Some(scan_unsaved(main, HashMap::new())?.0)
}

/// Scans `main` and the files it includes; those in `unsaved` are not read from disk.
pub(crate) fn scan_unsaved(main: &Path, unsaved: HashMap<PathBuf, String>) -> Option<(Scan, Places)> {
    let mut scanner = Scanner { dir: main.parent()?.to_owned(), depth: 3, unsaved, ..Scanner::default() };
    let text = scanner.load(main)?;
    for (name, within) in [
        ("part", None),
        ("section", None),
        ("subsection", Some("section")),
        ("subsubsection", Some("subsection")),
        ("paragraph", Some("subsubsection")),
        ("subparagraph", Some("paragraph")),
        ("equation", None),
        ("figure", None),
        ("table", None),
    ] {
        scanner.counter(name, within);
    }
    scanner.file(main, &text);
    Some((scanner.found, scanner.places))
}

/// Removes comments; also returns where each remaining line starts.
fn uncomment(text: &str) -> (String, Vec<usize>) {
    let mut lines = vec![];
    let mut out = String::with_capacity(text.len());
    let mut raw: Option<String> = None;
    for line in text.split_inclusive('\n') {
        lines.push(out.len());
        if let Some(end) = &raw {
            out.push_str(line);
            if line.contains(end.as_str()) {
                raw = None;
            }
            continue;
        }
        let bytes = line.as_bytes();
        let (mut at, mut end) = (0, line.len());
        while at < bytes.len() {
            match bytes[at] {
                b'\\' => at += 1,
                b'%' => {
                    end = at;
                    break;
                }
                _ => {}
            }
            at += 1;
        }
        out.push_str(&line[..end]);
        let begins = RAW.iter().find(|name| line[..end].contains(&format!("\\begin{{{name}}}")));
        raw = begins.map(|name| format!("\\end{{{name}}}")).filter(|end| !line.contains(end.as_str()));
    }
    (out, lines)
}

/// The argument starting at `at` (skipping leading whitespace) and the position after it.
fn group(text: &str, at: usize, open: u8, close: u8) -> Option<(&str, usize)> {
    let bytes = text.as_bytes();
    let start = at + bytes[at..].iter().position(|b| !b.is_ascii_whitespace())?;
    if bytes[start] != open {
        return None;
    }
    let (mut i, mut deep) = (start + 1, 0);
    while i < bytes.len() {
        match bytes[i] {
            b'\\' => i += 1,
            b if b == close && deep == 0 => return Some((&text[start + 1..i], i + 1)),
            b'{' => deep += 1,
            b'}' => deep -= 1,
            _ => {}
        }
        i += 1;
    }
    None
}

fn letter(n: i64, first: u8) -> String {
    match n {
        1..=26 => char::from(first + (n - 1) as u8).to_string(),
        _ => n.to_string(),
    }
}

impl Scanner {
    fn counter(&mut self, name: &str, within: Option<&str>) {
        let counter = self.counters.entry(name.to_owned()).or_default();
        counter.within = within.map(str::to_owned);
    }

    fn step(&mut self, name: &str) {
        self.set(name, |n| n + 1);
    }

    fn set(&mut self, name: &str, to: impl Fn(i64) -> i64) {
        let Some(counter) = self.counters.get_mut(name) else { return };
        let old = counter.value;
        counter.value = to(old);
        if counter.value > old {
            self.reset_below(name, 0);
        }
    }

    fn reset_below(&mut self, name: &str, deep: usize) {
        let below = |c: &Counter| c.within.as_deref() == Some(name);
        let names: Vec<_> = self.counters.iter().filter(|(_, c)| below(c)).map(|(name, _)| name.clone()).collect();
        for name in names {
            self.counters.get_mut(&name).unwrap().value = 0;
            if deep < 8 {
                self.reset_below(&name, deep + 1);
            }
        }
    }

    fn number(&self, name: &str) -> Number {
        let mut number = vec![];
        let mut next = self.counters.get(name);
        while let Some(counter) = next.filter(|_| number.len() < 8) {
            number.push(if counter.letters { letter(counter.value, b'A') } else { counter.value.to_string() });
            next = counter.within.as_ref().and_then(|name| self.counters.get(name));
        }
        number.reverse();
        number
    }

    fn load(&self, path: &Path) -> Option<String> {
        let unsaved = self.unsaved.get(path).cloned();
        unsaved.or_else(|| Some(String::from_utf8_lossy(&std::fs::read(path).ok()?).into_owned()))
    }

    fn file(&mut self, path: &Path, text: &str) {
        let (text, lines) = uncomment(text);
        let here = Here { file: self.places.files.len(), lines, at: 0 };
        self.places.files.push(path.to_owned());
        let outside = (std::mem::replace(&mut self.here, here), std::mem::take(&mut self.expanding));
        self.text(&text);
        (self.here, self.expanding) = outside;
    }

    /// The name of the current theorem environment; `kind` is the counter used for the number.
    fn theorem_title(&self, kind: &str) -> Option<String> {
        let theorem = self.theorems.values().any(|counter| counter == kind);
        self.open.iter().rev().filter(|_| theorem).find_map(|open| self.titles.get(&open.name)).cloned()
    }

    fn read(&mut self, name: &str, extension: &str) {
        let name = name.trim().trim_matches('"');
        let mut path = self.dir.join(name);
        if path.extension().is_none_or(|x| x != extension) {
            path = self.dir.join(format!("{name}.{extension}"));
        }
        if self.files < MAX_FILES
            && let Some(text) = self.load(&path)
            && self.reading.insert(path.clone())
        {
            self.files += 1;
            self.file(&path, &text);
            self.reading.remove(&path);
        }
    }

    fn label(&mut self, key: &str) {
        if let Some(row) = self.open.last_mut().and_then(|open| open.row.as_mut()) {
            return row.labels.push(key.to_owned());
        }
        let env = self.open.last().map_or("", |open| &open.name).to_owned();
        let (kind, number) = self.current.clone().map_or((String::new(), None), |(kind, number)| (kind, Some(number)));
        self.places.theorems.push(self.theorem_title(&kind));
        self.found.labels.push(Label {
            key: key.to_owned(),
            kind: (kind, env),
            number,
            place: self.number("section"),
            under: self.found.headings.len(),
        });
    }

    /// Only when an equation row is finished do we know whether it has a number.
    fn end_row(&mut self) {
        let Some(open) = self.open.last_mut() else { return };
        let (name, Some(row)) = (open.name.clone(), open.row.take()) else { return };
        let mut kind = "equation";
        let number = if let Some(tag) = row.tag {
            kind = "tag";
            Some(vec![tag])
        } else if row.unnumbered || name.ends_with('*') {
            None
        } else if let Some((parent, n)) = &mut self.sub {
            kind = "subequation";
            *n += 1;
            let mut number = parent.clone();
            number.last_mut().unwrap().push_str(&letter(*n, b'a'));
            Some(number)
        } else {
            self.step("equation");
            Some(self.number("equation"))
        };
        let (place, under) = (self.number("section"), self.found.headings.len());
        for key in row.labels {
            let (kind, number, place) = ((kind.to_owned(), name.clone()), number.clone(), place.clone());
            self.places.theorems.push(None);
            self.found.labels.push(Label { key, kind, number, place, under });
        }
    }

    fn begin(&mut self, name: &str) {
        if name == "document" {
            self.in_body = true;
            return;
        }
        let plain = name.trim_end_matches('*');
        let math = ROWS.contains(&plain) || SINGLE.contains(&plain);
        self.open.push(Open {
            name: name.to_owned(),
            current: self.current.clone(),
            row: math.then(Row::default),
            items: 0,
            captioned: false,
            subs: 0,
        });
        if name == "subequations" {
            self.step("equation");
            let number = self.number("equation");
            self.current = Some(("equation".to_owned(), number.clone()));
            self.sub = Some((number, 0));
        } else if let Some(counter) = self.theorems.get(name).cloned() {
            self.step(&counter);
            self.current = Some((counter.clone(), self.number(&counter)));
        }
    }

    fn end(&mut self, name: &str) {
        if name == "document" {
            self.done = true;
            return;
        }
        // Ignore ones that don't match, such as those hidden in commands
        let Some(at) = self.open.iter().rposition(|open| open.name == name) else { return };
        self.open.truncate(at + 1);
        self.end_row();
        if name == "subequations" {
            self.sub = None;
        }
        self.current = self.open.pop().unwrap().current;
    }

    fn caption(&mut self, kind: Option<&str>) {
        let float = |name: &str| ["figure", "table"].into_iter().find(|kind| name.contains(kind));
        let is_sub = |name: &str| matches!(name, "subfigure" | "subtable");
        let Some(at) = self.open.iter().rposition(|open| float(&open.name).is_some() && !is_sub(&open.name)) else {
            if let Some(kind) = kind {
                self.step(kind);
                self.current = Some((kind.to_owned(), self.number(kind)));
            }
            return;
        };
        let kind = kind.or(float(&self.open[at].name)).unwrap();
        if self.open[at + 1..].iter().any(|open| is_sub(&open.name)) {
            self.open[at].subs += 1;
            let mut number = self.number(kind);
            let last = number.last_mut().unwrap();
            if !self.open[at].captioned {
                *last = last.parse::<i64>().map_or(last.clone(), |n| (n + 1).to_string());
            }
            last.push_str(&letter(self.open[at].subs, b'a'));
            self.current = Some((format!("sub{kind}"), number));
        } else {
            self.step(kind);
            self.open[at].captioned = true;
            self.current = Some((kind.to_owned(), self.number(kind)));
        }
    }

    fn item(&mut self) {
        let lists = self.open.iter().rposition(|open| matches!(&*open.name, "enumerate" | "itemize" | "description"));
        let Some(at) = lists.filter(|at| self.open[*at].name == "enumerate") else { return };
        self.open[at].items += 1;
        let levels: Vec<_> = self.open.iter().filter(|open| open.name == "enumerate").map(|open| open.items).collect();
        let number = match levels[..] {
            [one] => one.to_string(),
            [one, two] => format!("{one}{}", letter(two, b'a')),
            _ => return self.current = None,
        };
        self.current = Some(("item".to_owned(), vec![number]));
    }

    fn heading(&mut self, level: usize, text: &str, at: usize) {
        if self.sub.is_some() || !self.in_body || text[at..].starts_with('*') {
            return;
        }
        let name = LEVELS[level];
        // Section depth counts from section as 1
        if level as i64 - SECTION as i64 + 1 > self.depth || !self.counters.contains_key(name) {
            return;
        }
        self.step(name);
        let number = self.number(name);
        self.current = Some((name.to_owned(), number.clone()));
        let short = group(text, at, b'[', b']').map(|(short, _)| short);
        if let Some(title) = short.or_else(|| Some(group(text, at, b'{', b'}')?.0)) {
            self.found.headings.push(Heading { level, title: without_label(title), number });
            let line = self.here.lines.partition_point(|start| *start <= self.here.at).saturating_sub(1);
            self.places.headings.push((self.here.file, line));
        }
    }

    /// `\newtheorem{name}[shared]{title}[parent]`.
    fn theorem(&mut self, text: &str, at: usize) {
        let Some((name, at)) = group(text, at, b'{', b'}') else { return };
        let shared = group(text, at, b'[', b']');
        let after = shared.map_or(at, |(_, at)| at);
        let Some((title, after)) = group(text, after, b'{', b'}') else { return };
        self.titles.insert(name.to_owned(), title.trim().to_owned());
        let counter = shared.map_or(name, |(shared, _)| shared);
        // A [ on a new line after the title isn't necessarily an argument, but in the preamble it can't be anything
        // else
        if shared.is_none() {
            let within = group(text, after, b'[', b']').map(|(within, _)| within);
            self.counter(name, within);
        }
        let counter = self.theorems.get(counter).cloned().unwrap_or_else(|| counter.to_owned());
        self.theorems.insert(name.to_owned(), counter);
    }

    fn text(&mut self, text: &str) {
        let bytes = text.as_bytes();
        let mut at = 0;
        while !self.done {
            let Some(found) = bytes[at..].iter().position(|b| *b == b'\\') else { return };
            let start = at + found + 1;
            if !self.expanding {
                self.here.at = start - 1;
            }
            let end = start + bytes[start..].iter().take_while(|b| b.is_ascii_alphabetic()).count();
            if end == start {
                // `\\` ends an equation row
                let row = self.open.last().is_some_and(|open| ROWS.contains(&open.name.trim_end_matches('*')));
                if bytes.get(start) == Some(&b'\\') && row {
                    self.end_row();
                    self.open.last_mut().unwrap().row = Some(Row::default());
                }
                at = (start + 1).min(bytes.len());
                while !text.is_char_boundary(at) {
                    at += 1;
                }
                continue;
            }
            at = end;
            at = self.command(&text[start..end], text, end).unwrap_or(at);
        }
    }

    /// Handles a command; returns where to continue, `None` meaning right after it.
    fn command(&mut self, name: &str, text: &str, at: usize) -> Option<usize> {
        let one = || group(text, at, b'{', b'}');
        let two = || {
            let (first, next) = one()?;
            let (second, next) = group(text, next, b'{', b'}')?;
            Some((first, second, next))
        };
        match name {
            "begin" => {
                let (env, next) = one()?;
                if RAW.contains(&env) {
                    let end = format!("\\end{{{env}}}");
                    return text[next..].find(&end).map(|i| next + i + end.len());
                }
                self.begin(env);
                return Some(next);
            }
            "end" => self.end(one()?.0),
            "label" => {
                let (key, next) = one()?;
                self.label(key);
                return Some(next);
            }
            "input" | "include" => {
                let (file, next) = one()?;
                self.read(file, "tex");
                return Some(next);
            }
            "verb" => {
                let mark = text[at..].trim_start_matches('*').chars().next()?;
                let from = at + text[at..].find(mark)? + mark.len_utf8();
                return Some(from + text[from..].find(mark)? + mark.len_utf8());
            }
            "documentclass" => {
                let from = group(text, at, b'[', b']').map_or(at, |(_, next)| next);
                let class = group(text, from, b'{', b'}')?.0;
                if ["book", "report", "memoir", "scrbook", "scrreprt", "amsbook"].contains(&class) {
                    self.counter("chapter", None);
                    self.depth = 2;
                    for name in ["section", "equation", "figure", "table"] {
                        self.counter(name, Some("chapter"));
                    }
                }
            }
            "usepackage" if !self.in_body => {
                let from = group(text, at, b'[', b']').map_or(at, |(_, next)| next);
                for package in group(text, from, b'{', b'}')?.0.split(',') {
                    // System packages aren't in this folder and can't be read
                    self.read(package, "sty");
                }
            }
            "newtheorem" => self.theorem(text, at),
            "numberwithin" | "counterwithin" => {
                let (name, within, _) = two()?;
                self.counter(name, Some(within));
            }
            "counterwithout" => self.counter(two()?.0, None),
            "newcounter" => {
                let (name, next) = one()?;
                let within = group(text, next, b'[', b']').map(|(within, _)| within);
                self.counter(name, within);
            }
            "setcounter" | "addtocounter" => {
                let (counter, value, _) = two()?;
                let value: i64 = value.trim().parse().ok()?;
                match counter {
                    "secnumdepth" => self.depth = value,
                    _ if name == "setcounter" => {
                        self.counters.get_mut(counter)?.value = value;
                    }
                    _ => self.counters.get_mut(counter)?.value += value,
                }
            }
            "refstepcounter" => {
                let name = one()?.0;
                self.step(name);
                self.current = Some((name.to_owned(), self.number(name)));
            }
            "stepcounter" => self.step(one()?.0),
            "appendix" => {
                let top = if self.counters.contains_key("chapter") { "chapter" } else { "section" };
                self.reset_below(top, 0);
                let counter = self.counters.get_mut(top)?;
                (counter.value, counter.letters) = (0, true);
            }
            "newcommand" | "renewcommand" | "providecommand" | "DeclareRobustCommand" | "def" => {
                return self.definition(text, at);
            }
            "newenvironment" | "renewenvironment" => {
                let (_, mut next) = one()?;
                while let Some((_, after)) = group(text, next, b'[', b']') {
                    next = after;
                }
                for _ in 0..2 {
                    next = group(text, next, b'{', b'}')?.1;
                }
                return Some(next);
            }
            "caption" if !text[at..].starts_with('*') => self.caption(None),
            "captionof" => {
                let kind = one()?.0.to_owned();
                self.caption(Some(kind.as_str()));
            }
            "item" if group(text, at, b'[', b']').is_none() => self.item(),
            "tag" => {
                let tag = group(text, at + usize::from(text[at..].starts_with('*')), b'{', b'}')?.0.to_owned();
                self.open.last_mut()?.row.as_mut()?.tag = Some(tag);
            }
            "notag" | "nonumber" => {
                // It may be written in an inner environment such as split
                self.open.iter_mut().rev().find_map(|open| open.row.as_mut())?.unnumbered = true;
            }
            _ => {
                if let Some(level) = LEVELS.iter().position(|level| *level == name) {
                    self.heading(level, text, at);
                } else if let Some(meaning) = self.short.get(name).cloned() {
                    let outside = std::mem::replace(&mut self.expanding, true);
                    self.text(&meaning);
                    self.expanding = outside;
                }
            }
        }
        None
    }

    /// Command definitions aren't body text; short names containing `\begin` or `\end` must be noted.
    fn definition(&mut self, text: &str, at: usize) -> Option<usize> {
        let at = at + usize::from(text[at..].starts_with('*'));
        let (name, mut next) = match group(text, at, b'{', b'}') {
            Some((name, next)) => (name.trim(), next),
            None => {
                let from = at + text[at..].find('\\')?;
                let len = text[from + 1..].bytes().take_while(u8::is_ascii_alphabetic).count();
                (&text[from..from + 1 + len], from + 1 + len)
            }
        };
        let mut plain = true;
        while let Some((_, after)) = group(text, next, b'[', b']') {
            (plain, next) = (false, after);
        }
        // \def\a#1{…}
        if text[next..].starts_with('#') {
            (plain, next) = (false, next + text[next..].find('{')?);
        }
        let (meaning, next) = group(text, next, b'{', b'}')?;
        if plain && (meaning.contains("\\begin{") || meaning.contains("\\end{")) {
            self.short.insert(name.trim_start_matches('\\').to_owned(), meaning.to_owned());
        }
        Some(next)
    }
}

fn without_label(title: &str) -> String {
    let Some(at) = title.find("\\label") else { return title.trim().to_owned() };
    let after = group(title, at + 6, b'{', b'}').map_or(title.len(), |(_, after)| after);
    format!("{}{}", &title[..at], &title[after..]).trim().to_owned()
}

#[cfg(test)]
mod tests {
    use super::scan;

    fn numbers(text: &str) -> String {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("one.tex"), "\\section{In}\\label{in}").unwrap();
        std::fs::write(dir.path().join("a.tex"), text).unwrap();
        let labels = scan(&dir.path().join("a.tex")).unwrap().labels;
        let show = |number: Option<Vec<String>>| number.map_or("?".to_owned(), |number| number.join("."));
        labels.into_iter().map(|l| format!("{}={}", l.key, show(l.number))).collect::<Vec<_>>().join(" ")
    }

    #[test]
    fn counts_headings_and_theorems() {
        let text = "\\documentclass{article}\\newtheorem{thm}{T}[section]\\newtheorem{lem}[thm]{L}\n\
            \\newcommand{\\no}{\\section{x}}\\begin{document}\\section*{A}\\section{B}\\label{b}% \\section{no}\n\
            \\subsection{C\\label{c}}\\begin{thm}\\label{t}\\end{thm}\\label{again}\\begin{lem}\\label{l}\\end{lem}\n\
            \\verb|\\section{x}|\\input{one}\\begin{lem}\\label{m}\\end{lem}\\appendix\\section{D}\\label{d}\n\
            \\end{document}\\section{E}\\label{e}";
        assert_eq!(numbers(text), "b=1 c=1.1 t=1.1 again=1.1 l=1.2 in=2 m=2.1 d=A");
    }

    #[test]
    fn counts_equations_and_floats() {
        let text = "\\documentclass{report}\\newcommand\\be{\\begin{equation}}\\def\\ee{\\end{equation}}\n\
            \\begin{document}\\chapter{A}\\be x\\label{a}\\ee\\begin{align}x\\label{b}\\\\y\\notag\\\\\n\
            \\begin{split}a\\\\b\\end{split}\\label{c}\\\\z\\tag{*}\\label{d}\\end{align}\n\
            \\begin{subequations}\\label{e}\\begin{align}x\\label{f}\\\\y\\label{g}\\end{align}\\end{subequations}\n\
            \\begin{equation*}x\\end{equation*}\\begin{figure}\\begin{subfigure}{1cm}\\caption{x}\\label{h}\\end{subfigure}\n\
            \\caption{x}\\label{i}\\end{figure}\\begin{enumerate}\\item\\item x\\label{j}\\end{enumerate}\n\
            \\begin{equation}\\label{k}\\end{equation}\\chapter{B}\\begin{table}\\caption{x}\\label{l}\\end{table}";
        assert_eq!(numbers(text), "a=1.1 b=1.2 c=1.3 d=* e=1.4 f=1.4a g=1.4b h=1.1a i=1.1 j=2 k=1.5 l=2.1");
    }
}
