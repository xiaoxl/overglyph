//! If the code has not changed, there is no need to run it again.
//!
//! After the code has run once, the document structure right after Quarto ran it (`after`) is aligned with the
//! structure before running it (`before`): whatever is extra in between is the output of each piece of code. Next time
//! [`FILTER`] puts it back, so that Quarto does not run the code. If the two structures don't match, there is no record
//! and the code runs as usual.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use serde_json::{Value, json};

use crate::{Vars, preview};

/// The filter that exports the structure and puts the results back.
pub(crate) const FILTER: &str = include_str!("fill.lua");

/// A group of adjacent code cells and their output.
#[derive(Debug, Clone, PartialEq)]
struct Cell {
    code: Vec<String>,
    made: Vec<Value>,
}

/// What the code in a document produced.
#[derive(Debug, Clone, PartialEq, Default)]
struct Cells {
    blocks: Vec<Cell>,
    inlines: Vec<Cell>,
}

/// What the code adds to the preamble.
#[derive(Debug, Clone, PartialEq)]
struct Extra {
    /// Added after these lines, which occur only once in the preamble.
    after: String,
    lines: String,
}

/// The record of the last time the code ran, kept in the output folder.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Record {
    /// What the output depends on; if it changes, the code must run again.
    key: Value,
    cells: Cells,
    extra: Vec<Extra>,
    /// Figures drawn by the code, relative to the document's folder.
    figures: Vec<String>,
}

const RECORD: &str = "cells.json";
const FIGURES: &str = "figures";

impl Record {
    /// Finds the output of each piece of code from the structures before and after running.
    pub fn new(key: Value, before: &str, after: &str, folder: &Path) -> Option<Self> {
        let read = |text: &str| Some(plain(serde_json::from_str::<Value>(text).ok()?["blocks"].take()));
        let cells = Cells::find(&read(before)?, &read(after)?)?;
        let mut figures = vec![];
        for cell in cells.blocks.iter().chain(&cells.inlines) {
            cell.made.iter().for_each(|made| images(made, &mut figures));
        }
        // URLs and the user's own figures don't matter here
        figures.retain(|name| name.contains("_files/") && !name.contains("..") && folder.join(name).is_file());
        figures.sort();
        figures.dedup();
        Some(Self { key, cells, extra: vec![], figures })
    }

    /// There is no code, so this is not needed.
    pub fn is_empty(&self) -> bool {
        self.cells.blocks.is_empty() && self.cells.inlines.is_empty()
    }

    /// The `.tex` from running the code and the one from putting the output back should be the same. Only the preamble
    /// may have extra lines, which are recorded so they can be added later. Returns `None` if they differ.
    pub fn check(&mut self, ran: &str, filled: &str) -> Option<()> {
        let ((ran, body), (filled, same)) = (split(ran)?, split(filled)?);
        if body != same {
            return None;
        }
        let old: Vec<&str> = filled.lines().collect();
        let (mut at, mut extra) = (0, vec![]);
        for line in ran.lines() {
            if old.get(at) == Some(&line) {
                at += 1;
                continue;
            }
            let starts = extra.last().is_none_or(|(place, _): &(usize, String)| *place != at);
            if starts {
                extra.push((at, String::new()));
            }
            let (_, lines) = extra.last_mut()?;
            lines.push_str(line);
            lines.push('\n');
        }
        if at != old.len() {
            return None;
        }
        self.extra = vec![];
        for (at, lines) in extra {
            // The previous line may be common, so take more lines until there is only one match
            let after = (0..at).rev().map(|from| old[from..at].concat_lines()).find(|text| once(filled, text))?;
            self.extra.push(Extra { after, lines });
        }
        Some(())
    }

    /// Adds what the code puts in the preamble; `None` if the place for it cannot be found.
    pub fn complete(&self, tex: &str) -> Option<String> {
        let (head, body) = split(tex)?;
        let mut head = head.to_owned();
        for Extra { after, lines } in &self.extra {
            let at = head.find(after).filter(|_| once(&head, after))? + after.len();
            head.insert_str(at, lines);
        }
        Some(head + body)
    }

    /// The form used by the filter.
    pub fn for_filter(&self) -> String {
        let list = |cells: &[Cell], inline: bool| -> Vec<Value> {
            let wrap = |made: &Vec<Value>| if inline { json!([{"t": "Plain", "c": made}]) } else { json!(made) };
            let doc = |made| json!({"pandoc-api-version": [1, 23, 1], "meta": {}, "blocks": wrap(made)}).to_string();
            cells.iter().map(|cell| json!({"code": cell.code, "made": doc(&cell.made)})).collect()
        };
        json!({"blocks": list(&self.cells.blocks, false), "inlines": list(&self.cells.inlines, true)}).to_string()
    }

    /// Saves the record in `out`, along with a copy of the figures.
    pub fn save(&self, out: &Path, folder: &Path) -> io::Result<()> {
        let pictures = out.join(FIGURES);
        let _ = fs::remove_dir_all(&pictures);
        for name in &self.figures {
            let to = pictures.join(name);
            fs::create_dir_all(to.parent().unwrap_or(out))?;
            fs::copy(folder.join(name), to)?;
        }
        let list = |cells: &[Cell]| -> Vec<Value> {
            cells.iter().map(|cell| json!({"code": cell.code, "made": cell.made})).collect()
        };
        let extra: Vec<_> = self.extra.iter().map(|e| json!({"after": e.after, "lines": e.lines})).collect();
        let (blocks, inlines) = (list(&self.cells.blocks), list(&self.cells.inlines));
        let all = json!({
            "key": self.key, "blocks": blocks, "inlines": inlines, "extra": extra, "figures": self.figures
        });
        fs::write(out.join(RECORD), all.to_string())
    }

    /// Loads an earlier record.
    pub fn load(out: &Path) -> Option<Self> {
        let all: Value = serde_json::from_slice(&fs::read(out.join(RECORD)).ok()?).ok()?;
        let text = |value: &Value| value.as_str().map(str::to_owned);
        let list = |name: &str| -> Option<Vec<Cell>> {
            let cell = |cell: &Value| {
                let code = cell["code"].as_array()?.iter().map(text).collect::<Option<_>>()?;
                Some(Cell { code, made: cell["made"].as_array()?.clone() })
            };
            all[name].as_array()?.iter().map(cell).collect()
        };
        let extra = |e: &Value| Some(Extra { after: text(&e["after"])?, lines: text(&e["lines"])? });
        Some(Self {
            key: all["key"].clone(),
            cells: Cells { blocks: list("blocks")?, inlines: list("inlines")? },
            extra: all["extra"].as_array()?.iter().map(extra).collect::<Option<_>>()?,
            figures: all["figures"].as_array()?.iter().map(text).collect::<Option<_>>()?,
        })
    }

    pub fn forget(out: &Path) {
        let _ = fs::remove_file(out.join(RECORD));
        let _ = fs::remove_dir_all(out.join(FIGURES));
    }

    pub fn fits(&self, key: &Value) -> bool {
        self.key == *key
    }

    /// Puts figures back if they were deleted or replaced.
    pub fn restore(&self, out: &Path, folder: &Path) -> io::Result<()> {
        for name in &self.figures {
            let (from, to) = (out.join(FIGURES).join(name), folder.join(name));
            let old = fs::read(&from)?;
            if fs::read(&to).ok().as_ref() != Some(&old) {
                fs::create_dir_all(to.parent().unwrap_or(folder))?;
                fs::write(to, old)?;
            }
        }
        Ok(())
    }
}

trait Lines {
    fn concat_lines(&self) -> String;
}

impl Lines for [&str] {
    fn concat_lines(&self) -> String {
        self.iter().flat_map(|line| [line, "\n"]).collect()
    }
}

/// Returns whether it occurs exactly once, starting at the beginning of a line.
fn once(text: &str, part: &str) -> bool {
    let starts = |at: usize| at == 0 || text.as_bytes()[at - 1] == b'\n';
    text.match_indices(part).filter(|(at, _)| starts(*at)).count() == 1 && text.matches(part).count() == 1
}

/// The preamble and the body.
fn split(tex: &str) -> Option<(&str, &str)> {
    Some(tex.split_at(tex.find("\n\\begin{document}")? + 1))
}

/// Removes source positions, which differ every time.
fn plain(value: Value) -> Value {
    match value {
        Value::Object(map) => {
            let here = |name: &String| name != "s" && name != "a" && !name.ends_with('S');
            Value::Object(map.into_iter().filter(|(k, _)| here(k)).map(|(k, v)| (k, plain(v))).collect())
        }
        Value::Array(list) => Value::Array(list.into_iter().map(plain).collect()),
        other => other,
    }
}

fn images(value: &Value, found: &mut Vec<String>) {
    match value {
        Value::Object(map) => {
            if map.get("t").is_some_and(|t| t == "Image")
                && let Some(name) = value["c"][2][0].as_str()
            {
                found.push(name.replace('\\', "/"));
            }
            map.values().for_each(|value| images(value, found));
        }
        Value::Array(list) => list.iter().for_each(|value| images(value, found)),
        _ => {}
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Code {
    Block,
    Inline,
}

/// If this is code to run, returns what it says. The test must be the same as in the filter.
fn code(node: &Value) -> Option<(Code, &str)> {
    let text = node["c"][1].as_str()?;
    match node["t"].as_str()? {
        "CodeBlock" => {
            let class = node["c"][0][1][0].as_str()?;
            (class.starts_with('{') && class.ends_with('}')).then_some((Code::Block, text))
        }
        "Code" => is_inline(text).then_some((Code::Inline, text)),
        _ => None,
    }
}

fn is_inline(text: &str) -> bool {
    let named = text.strip_prefix('{').and_then(|rest| rest.split_once('}'));
    named.is_some_and(|(_, rest)| rest.starts_with(' ')) || text.starts_with("r ")
}

fn has_code(value: &Value) -> bool {
    match value {
        Value::Object(map) => code(value).is_some() || map.values().any(has_code),
        Value::Array(list) => list.iter().any(has_code),
        _ => false,
    }
}

impl Cells {
    fn find(before: &Value, after: &Value) -> Option<Self> {
        let mut cells = Self::default();
        cells.node(before, after)?;
        Some(cells)
    }

    fn node(&mut self, before: &Value, after: &Value) -> Option<()> {
        if !has_code(before) {
            return (before == after).then_some(());
        }
        match (before, after) {
            (Value::Array(old), Value::Array(new)) if old.iter().any(|node| code(node).is_some()) => {
                self.list(old, new)
            }
            (Value::Array(old), Value::Array(new)) => {
                let same = old.len() == new.len();
                same.then(|| old.iter().zip(new).try_for_each(|(old, new)| self.node(old, new)))?
            }
            (Value::Object(old), Value::Object(new)) => {
                let same = old.len() == new.len();
                same.then(|| old.iter().try_for_each(|(name, old)| self.node(old, new.get(name)?)))?
            }
            _ => None,
        }
    }

    /// A list that directly contains code. Records this level first and then goes deeper, in the same order as the
    /// filter.
    fn list(&mut self, old: &[Value], new: &[Value]) -> Option<()> {
        let (mut i, mut j, mut inside) = (0, 0, vec![]);
        while i < old.len() {
            let Some((kind, _)) = code(&old[i]) else {
                inside.push((&old[i], new.get(j)?));
                (i, j) = (i + 1, j + 1);
                continue;
            };
            let codes: Vec<String> = old[i..].iter().map_while(|node| Some(code(node)?.1.to_owned())).collect();
            i += codes.len();
            // The output goes on until the next item that did not change
            let end = match old.get(i) {
                Some(next) => (j..new.len()).find(|&at| Cells::default().node(next, &new[at]).is_some())?,
                None => new.len(),
            };
            let cell = Cell { code: codes, made: new[j..end].to_vec() };
            match kind {
                Code::Block => self.blocks.push(cell),
                Code::Inline => self.inlines.push(cell),
            }
            j = end;
        }
        if j != new.len() {
            return None;
        }
        inside.into_iter().try_for_each(|(old, new)| self.node(old, new))
    }
}

/// Settings that don't affect the code when changed.
const WORDS: [&str; 9] =
    ["title", "subtitle", "author", "date", "abstract", "keywords", "bibliography", "csl", "thanks"];

/// Everything the output of the code depends on: code, settings, format and environment. Text does not count. `None` if
/// there is no code or it cannot be determined.
pub(crate) fn key(input: &Path, text: &str, to: &str, vars: &Vars) -> Option<Value> {
    let (head, body) = front(text);
    let settings = settings(head, &WORDS);
    // There is code in the settings too, and its result is not in the body
    if has_inline(head) {
        return None;
    }
    let mut codes = vec![];
    collect(input.parent()?, body, &mut codes, 0)?;
    if codes.is_empty() {
        return None;
    }
    let mut files = vec![];
    for folder in input.ancestors().skip(1) {
        for name in ["_quarto.yml", "_quarto.yaml", "_metadata.yml"] {
            files.extend(fs::read_to_string(folder.join(name)).ok());
        }
        if preview::project(input).is_none_or(|(root, _)| root == folder) {
            break;
        }
    }
    let mut vars: Vec<_> = vars.iter().collect();
    vars.sort();
    let read = stamps(input, &codes);
    Some(json!({
        "version": 2, "to": to, "settings": settings, "code": codes, "project": files, "vars": vars, "read": read
    }))
}

/// The code may write files itself, so after it has run, use the times from then.
pub(crate) fn after_run(key: &mut Value, input: &Path) {
    let codes: Vec<String> = serde_json::from_value(key["code"].clone()).unwrap_or_default();
    key["read"] = json!(stamps(input, &codes));
}

/// When the files mentioned in the code were modified: file names in quotes, and modules imported by Python.
fn stamps(input: &Path, codes: &[String]) -> Vec<(String, u64, u64)> {
    let mut names = vec![];
    for line in codes.iter().flat_map(|code| code.lines()) {
        for quote in ['"', '\''] {
            names.extend(line.split(quote).skip(1).step_by(2).map(str::to_owned));
        }
        let mut words = line.split_whitespace();
        if matches!(words.next(), Some("import" | "from")) {
            names.extend(words.map(|word| word.trim_end_matches(',').replace('.', "/") + ".py"));
        }
    }
    names.sort();
    names.dedup();
    let root = preview::project(input).map(|(root, _)| root);
    let folders = [input.parent().map(Path::to_owned), root];
    let find = |name: String| {
        let files = folders.iter().flatten().map(|folder| folder.join(&name));
        let info = files.filter_map(|file| fs::metadata(file).ok()).find(|info| info.is_file())?;
        let time = info.modified().ok()?.duration_since(UNIX_EPOCH).ok()?;
        Some((name, time.as_micros() as u64, info.len()))
    };
    names.into_iter().filter_map(find).collect()
}

/// The settings in the front matter other than `words`.
fn settings(head: &str, words: &[&str]) -> String {
    let mut settings = String::new();
    let mut skip = false;
    for line in head.lines() {
        if !line.starts_with([' ', '\t', '-']) && !line.trim().is_empty() {
            skip = words.contains(&line.split(':').next().unwrap_or_default());
        }
        if !skip {
            settings += line;
            settings.push('\n');
        }
    }
    settings
}

/// Returns whether there is code in the front matter.
fn has_inline(head: &str) -> bool {
    head.contains("`r ") || head.contains("`{")
}

/// The document as it is in the editor, for the filter to put in.
pub(crate) struct Draft {
    /// Settings the filter cannot replace. If they differ from those on disk, it has to wait for a save.
    pub settings: String,
    /// The text, with every `include` replaced by the contents of that file.
    pub text: String,
    /// There is code to run.
    pub runs: bool,
}

impl Draft {
    /// Returns `None` if it cannot be typeset correctly without saving.
    pub fn new(input: &Path, text: &str) -> Option<Self> {
        // Bibliography and styles are outside the text, so the filter cannot replace them
        const TEXTS: [&str; 7] = ["title", "subtitle", "author", "date", "abstract", "keywords", "thanks"];
        let (head, body) = front(text);
        let (folder, mut codes) = (input.parent()?, vec![]);
        collect(folder, body, &mut codes, 0)?;
        if has_inline(head) {
            return None;
        }
        let head_size = text.len() - body.len();
        let text = text[..head_size].to_owned() + &expand(folder, body, 0)?;
        Some(Self { settings: settings(head, &TEXTS), text, runs: !codes.is_empty() })
    }
}

/// The file name of an `include` in a line.
fn included(line: &str) -> Option<&str> {
    let (_, rest) = line.split_once("{{< include ")?;
    Some(rest.split(">}}").next()?.trim().trim_matches(['"', '\'']))
}

fn expand(folder: &Path, body: &str, deep: usize) -> Option<String> {
    let mut all = String::with_capacity(body.len());
    let mut fence = 0;
    for line in body.split_inclusive('\n') {
        let ticks = line.trim_start().bytes().take_while(|b| *b == b'`').count();
        if fence > 0 {
            if ticks >= fence && line.trim_start()[ticks..].trim().is_empty() {
                fence = 0;
            }
        } else if ticks >= 3 {
            fence = ticks;
        } else if let Some(name) = included(line) {
            let path = folder.join(name.trim_start_matches('/'));
            let text = fs::read_to_string(&path).ok().filter(|_| deep < 8)?;
            all += &expand(path.parent()?, front(&text).1, deep + 1)?;
            all.push('\n');
            continue;
        }
        all += line;
    }
    Some(all)
}

/// The front matter and the body.
fn front(text: &str) -> (&str, &str) {
    let text = text.trim_start_matches('\u{feff}');
    let start = text.strip_prefix("---").filter(|rest| rest.starts_with(['\n', '\r']));
    let end = start.and_then(|rest| ["\n---", "\n..."].iter().filter_map(|mark| rest.find(mark)).min());
    match (start, end) {
        (Some(rest), Some(end)) => (&rest[..end], &rest[end + 4..]),
        _ => ("", text),
    }
}

/// Collects the code to run in the body, including code in files brought in by `include`.
fn collect(folder: &Path, body: &str, codes: &mut Vec<String>, deep: usize) -> Option<()> {
    let mut fence: Option<(usize, bool, String)> = None;
    for line in body.lines() {
        let short = line.trim_start().trim_start_matches("> ");
        let ticks = short.bytes().take_while(|b| *b == b'`').count();
        if let Some((open, runs, text)) = &mut fence {
            if ticks >= *open && short[ticks..].trim().is_empty() {
                if *runs {
                    codes.push(std::mem::take(text));
                }
                fence = None;
            } else if *runs {
                text.push_str(line);
                text.push('\n');
            }
            continue;
        }
        if ticks >= 3 && !short[ticks..].contains('`') {
            fence = Some((
                ticks,
                short[ticks..].starts_with('{') && !short[ticks..].starts_with("{."),
                format!("{line}\n"),
            ));
            continue;
        }
        let inline = line.split('`').skip(1).step_by(2).filter(|code| is_inline(code));
        codes.extend(inline.map(str::to_owned));
        if let Some(name) = included(line) {
            // It is not consistent whether paths inside are relative to that file or to the main file; if it cannot be
            // read, take no risks
            let path: PathBuf = folder.join(name.trim_start_matches('/'));
            let text = fs::read_to_string(&path).ok().filter(|_| deep < 8)?;
            collect(path.parent()?, front(&text).1, codes, deep + 1)?;
        }
    }
    Some(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn word(text: &str) -> Value {
        json!({"t": "Para", "c": [{"t": "Str", "c": text}]})
    }

    fn cell(text: &str) -> Value {
        json!({"t": "CodeBlock", "c": [["", ["{r}"], []], text]})
    }

    #[test]
    fn finds_what_each_cell_made() {
        let inline = json!({"t": "Para", "c": [{"t": "Code", "c": [["", [], []], "{r} 1"]}, {"t": "Str", "c": "x"}]});
        let filled = json!({"t": "Para", "c": [{"t": "Str", "c": "1"}, {"t": "Str", "c": "x"}]});
        let div = |inside: Value| json!({"t": "Div", "c": [["fig-a", [], []], inside]});
        let before = json!([word("a"), cell("one"), cell("two"), word("b"), div(json!([cell("three")])), inline]);
        let after = json!([word("a"), word("out"), word("b"), div(json!([word("x"), word("y")])), filled]);
        let cells = Cells::find(&before, &after).unwrap();
        let found: Vec<_> = cells.blocks.iter().map(|cell| (cell.code.join(","), cell.made.len())).collect();
        assert_eq!(found, [("one,two".to_owned(), 1), ("three".to_owned(), 2)]);
        assert_eq!(cells.inlines, [Cell { code: vec!["{r} 1".to_owned()], made: vec![json!({"t": "Str", "c": "1"})] }]);
        // Something other than code changed too
        assert_eq!(Cells::find(&before, &json!([word("z")])), None);
        assert_eq!(Cells::find(&json!([word("a"), cell("one")]), &json!([word("b")])), None);
    }

    #[test]
    fn remembers_what_the_code_adds_to_the_preamble() {
        let mut record = Record { key: json!(1), cells: Cells::default(), extra: vec![], figures: vec![] };
        let tex = |head: &str, body: &str| format!("{head}\\begin{{document}}\n{body}\n\\end{{document}}\n");
        let (ran, filled) = (tex("a\nb\nx\ny\nb\nc\n", "B"), tex("a\nb\nb\nc\n", "B"));
        record.check(&ran, &filled).unwrap();
        assert_eq!(record.complete(&filled), Some(ran.clone()));
        assert_eq!(record.complete(&tex("new\na\nb\nb\nc\n", "C")), Some(tex("new\na\nb\nx\ny\nb\nc\n", "C")));
        assert_eq!(record.complete(&tex("other\n", "C")), None, "不知道加在哪里");
        assert_eq!(record.check(&ran, &tex("a\nb\nb\nc\n", "other")), None);
        assert_eq!(record.check(&tex("a\n", "B"), &filled), None);
        let dir = tempfile::tempdir().unwrap();
        record.save(dir.path(), dir.path()).unwrap();
        assert_eq!(Record::load(dir.path()), Some(record));
    }

    #[test]
    fn only_code_and_settings_count() {
        let dir = tempfile::tempdir().unwrap();
        let input = dir.path().join("a.qmd");
        let key = |text: &str| super::key(&input, text, "pdf", &Vars::new());
        let doc = |title: &str, width: u8, words: &str, code: &str| {
            format!(
                "---\ntitle: {title}\nauthor:\n  - x{title}\nfig-width: {width}\n---\n\n{words}\n\n```{{r}}\n{code}\n```\n"
            )
        };
        let base = key(&doc("A", 1, "w", "x")).unwrap();
        assert_eq!(key(&doc("B", 1, "other `code`", "x")), Some(base.clone()));
        for other in [doc("A", 2, "w", "x"), doc("A", 1, "w", "y"), doc("A", 1, "w `r 1`", "x")] {
            assert_ne!(key(&other), Some(base.clone()));
        }
        assert_eq!(key("words\n\n```r\nshown\n```\n\n```{.r}\nshown\n```\n"), None, "没有要运行的");
        fs::write(dir.path().join("_b.qmd"), "```{r}\n1\n```\n").unwrap();
        let with = key("{{< include _b.qmd >}}\n").unwrap();
        fs::write(dir.path().join("_b.qmd"), "```{r}\n2\n```\n").unwrap();
        assert_ne!(key("{{< include _b.qmd >}}\n"), Some(with));
        // Files read by the code
        for (file, code) in [("d.csv", "read.csv('d.csv')"), ("help.py", "import numpy, help")] {
            let doc = format!("```{{python}}\n{code}\n```\n");
            fs::write(dir.path().join(file), "1").unwrap();
            let mut before = key(&doc).unwrap();
            fs::write(dir.path().join(file), "1,2").unwrap();
            assert_ne!(key(&doc), Some(before.clone()), "{file}");
            after_run(&mut before, &input);
            assert_eq!(key(&doc), Some(before));
        }
        assert_eq!(key("{{< include none.qmd >}}\n\n```{r}\n1\n```\n"), None);
    }
}
