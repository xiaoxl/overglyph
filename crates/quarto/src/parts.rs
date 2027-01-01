//! Documents made of several files with `{{< include >}}`: puts them together and remembers where each line came from.

use std::fs;
use std::path::{Component, Path, PathBuf};

use crate::preview;

/// Files that include each other don't go on forever.
const DEEPEST: usize = 8;

/// A document with the files it includes put in.
#[derive(Debug, Default)]
pub struct Parts {
    /// In the order they begin. The first is the document itself, and a file included twice is there twice.
    parts: Vec<Part>,
    /// The whole text. An include that can't be read stays as it is.
    pub(crate) text: String,
    /// For each line of `text`, the part and the line in it, counting from 1.
    lines: Vec<(u32, u32)>,
    /// Every include could be read.
    pub(crate) whole: bool,
}

#[derive(Debug)]
struct Part {
    path: PathBuf,
    text: String,
    /// The line of the document itself that brings it in.
    line: usize,
}

/// A piece of a web page that says which lines of which part it comes from. The parts have q2's own numbers.
#[derive(Clone, Debug, PartialEq)]
pub struct Sample {
    /// The number of the part.
    pub part: u32,
    /// The first line, counting from 1.
    pub from: usize,
    /// The last line.
    pub to: usize,
    /// What it says.
    pub text: String,
}

impl Parts {
    /// `text` is that of the document `input`; the others are read from disk.
    pub fn new(input: &Path, text: &str) -> Self {
        let mut all = Parts { whole: true, ..Parts::default() };
        all.parts.push(Part { path: input.to_owned(), text: text.to_owned(), line: 1 });
        let body = front(text).1;
        let head = text.len() - body.len();
        for (i, line) in text[..head].split_inclusive('\n').enumerate() {
            all.push(line, 0, i as u32 + 1);
        }
        all.walk(input, 0, text, head, 0);
        all
    }

    fn push(&mut self, piece: &str, part: u32, line: u32) {
        if self.text.is_empty() || self.text.ends_with('\n') {
            self.lines.push((part, line));
        }
        self.text += piece;
    }

    /// Adds `text` from `start` on.
    fn walk(&mut self, input: &Path, part: u32, text: &str, start: usize, deep: usize) {
        let first = text[..start].matches('\n').count() + 1;
        let mut fence = 0;
        for (i, line) in text[start..].split_inclusive('\n').enumerate() {
            let number = (first + i) as u32;
            let ticks = line.trim_start().bytes().take_while(|b| *b == b'`').count();
            if fence > 0 {
                if ticks >= fence && line.trim_start()[ticks..].trim().is_empty() {
                    fence = 0;
                }
            } else if ticks >= 3 {
                fence = ticks;
            } else if let Some(name) = included(line) {
                let path = find(input, &self.parts[part as usize].path, name);
                if let Some(inner) = fs::read_to_string(&path).ok().filter(|_| deep < DEEPEST) {
                    let line = if part == 0 { number as usize } else { self.parts[part as usize].line };
                    self.parts.push(Part { path, text: inner.clone(), line });
                    let new = self.parts.len() as u32 - 1;
                    self.walk(input, new, &inner, inner.len() - front(&inner).1.len(), deep + 1);
                    self.push("\n", part, number);
                    continue;
                }
                self.whole = false;
            }
            self.push(line, part, number);
        }
    }

    /// The files, in the order they begin.
    pub fn files(&self) -> impl ExactSizeIterator<Item = &Path> {
        self.parts.iter().map(|part| &*part.path)
    }

    /// The file of this part.
    pub fn file(&self, part: usize) -> Option<&Path> {
        self.parts.get(part).map(|part| &*part.path)
    }

    /// Which line of the document itself brings in this part.
    pub fn line_in_document(&self, part: usize) -> Option<usize> {
        self.parts.get(part).map(|part| part.line)
    }

    /// The part and line that a line of the whole text comes from.
    pub(crate) fn origin(&self, line: u32) -> Option<(u32, u32)> {
        self.lines.get((line as usize).checked_sub(1)?).copied()
    }

    /// Finds out which of q2's numbers mean which part. q2 counts them one by one in the same order as we do, but
    /// doesn't start at 1.
    pub fn recognize(&self, samples: &[Sample]) -> Vec<(u32, usize)> {
        let fits = |sample: &Sample, part: usize| {
            let Some(part) = self.parts.get(part).filter(|_| part > 0) else { return false };
            let lines = part.text.lines().skip(sample.from.saturating_sub(1));
            let source: Vec<_> = lines.take((sample.to + 1).saturating_sub(sample.from)).flat_map(words).collect();
            let said: Vec<_> = words(&sample.text).collect();
            let known = said.iter().filter(|word| source.contains(word)).count();
            !said.is_empty() && known * 2 >= said.len()
        };
        let telling: Vec<_> = samples.iter().filter(|sample| words(&sample.text).next().is_some()).collect();
        let score = |before: u32| {
            let part = |sample: &Sample| sample.part.checked_sub(before).map_or(0, |part| part as usize);
            telling.iter().filter(|sample| fits(sample, part(sample))).count()
        };
        let all = samples.iter().map(|sample| sample.part);
        let (Some(first), Some(last)) = (all.clone().min(), all.clone().max()) else { return vec![] };
        // The first one seen may be any of ours, but the last one seen must still be one of ours
        let count = self.parts.len() as u32 - 1;
        let befores = (last.saturating_sub(count)..first).rev();
        let Some((score, before)) = befores.map(|before| (score(before), before)).max_by_key(|(score, _)| *score)
        else {
            return vec![];
        };
        if score == 0 || score * 2 < telling.len() {
            return vec![];
        }
        let mut found: Vec<_> = all.map(|part| (part, (part - before) as usize)).collect();
        found.sort_unstable();
        found.dedup();
        found
    }
}

fn words(text: &str) -> impl Iterator<Item = &str> {
    text.split(|c: char| !c.is_alphanumeric()).filter(|word| !word.is_empty())
}

/// The file name of an `include` in a line.
pub(crate) fn included(line: &str) -> Option<&str> {
    let (_, rest) = line.split_once("{{< include ")?;
    Some(rest.split(">}}").next()?.trim().trim_matches(['"', '\'']))
}

/// The file that `name` means inside `file`, which belongs to the document `input`.
pub(crate) fn find(input: &Path, file: &Path, name: &str) -> PathBuf {
    let beside = |file: &Path| file.parent().unwrap_or(Path::new("")).to_owned();
    if let Some(name) = name.strip_prefix('/') {
        return plain(preview::project(input).map_or_else(|| beside(input), |(root, _)| root).join(name));
    }
    let path = beside(file).join(name);
    let other = beside(input).join(name);
    plain(if !path.exists() && other.exists() { other } else { path })
}

/// Resolves `..`, so that it is the same path the file is opened with.
fn plain(path: PathBuf) -> PathBuf {
    let mut plain = PathBuf::new();
    for part in path.components() {
        match part {
            Component::CurDir => {}
            Component::ParentDir if plain.file_name().is_some() => drop(plain.pop()),
            part => plain.push(part),
        }
    }
    plain
}

/// The front matter and the rest.
pub(crate) fn front(text: &str) -> (&str, &str) {
    let text = text.trim_start_matches('\u{feff}');
    let start = text.strip_prefix("---").filter(|rest| rest.starts_with(['\n', '\r']));
    let end = start.and_then(|rest| ["\n---", "\n..."].iter().filter_map(|mark| rest.find(mark)).min());
    match (start, end) {
        (Some(rest), Some(end)) => (&rest[..end], &rest[end + 4..]),
        _ => ("", text),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn example() -> (tempfile::TempDir, Parts) {
        let dir = tempfile::tempdir().unwrap();
        let write = |name: &str, text: &str| fs::write(dir.path().join(name), text).unwrap();
        fs::create_dir(dir.path().join("sub")).unwrap();
        write("_quarto.yml", "");
        write("sub/_one.qmd", "---\ntitle: x\n---\n\nFirst part.\n\n{{< include _two.qmd >}}\n\nIts end.");
        write("sub/_two.qmd", "$$\nx\n$$\n\nDeep inside.\n");
        let text = "---\ntitle: T\n---\n\nStart.\n\n{{< include sub/_one.qmd >}}\n\n```\n{{< include no.qmd >}}\n```\n\n{{< include sub/../sub/_two.qmd >}}\nEnd.\n";
        let parts = Parts::new(&dir.path().join("a.qmd"), text);
        (dir, parts)
    }

    #[test]
    fn knows_where_every_line_comes_from() {
        let (dir, parts) = example();
        assert!(parts.whole);
        let names: Vec<_> = parts.files().map(|file| file.strip_prefix(dir.path()).unwrap().to_owned()).collect();
        assert_eq!(names, ["a.qmd", "sub/_one.qmd", "sub/_two.qmd", "sub/_two.qmd"].map(PathBuf::from));
        assert_eq!((0..4).map(|part| parts.line_in_document(part).unwrap()).collect::<Vec<_>>(), [1, 7, 7, 13]);
        assert_eq!(parts.text.lines().count(), parts.lines.len());
        let origin = |words: &str| {
            let found = parts.text.lines().enumerate().filter(|(_, line)| line.contains(words));
            found.map(|(i, _)| parts.origin(i as u32 + 1).unwrap()).collect::<Vec<_>>()
        };
        assert_eq!(origin("title: T"), [(0, 2)]);
        assert_eq!(origin("Start"), [(0, 5)]);
        assert_eq!(origin("First part"), [(1, 5)]);
        assert_eq!(origin("Deep inside"), [(2, 5), (3, 5)]);
        assert_eq!(origin("Its end"), [(1, 9)]);
        assert_eq!(origin("End."), [(0, 14)]);
        assert!(!Parts::new(&dir.path().join("a.qmd"), "{{< include none.qmd >}}\n").whole);
        let myself = dir.path().join("loop.qmd");
        fs::write(&myself, "a\n\n{{< include loop.qmd >}}\n").unwrap();
        assert!(!Parts::new(&myself, "{{< include loop.qmd >}}\n").whole);
    }

    #[test]
    fn finds_files_like_quarto() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        fs::create_dir_all(root.join("doc/sub")).unwrap();
        for name in ["_quarto.yml", "_top.qmd", "doc/_near.qmd", "doc/sub/_near.qmd", "doc/_main.qmd"] {
            fs::write(root.join(name), "").unwrap();
        }
        let (input, inner) = (root.join("doc/a.qmd"), root.join("doc/sub/_in.qmd"));
        for (name, to) in [
            ("/_top.qmd", "_top.qmd"),
            ("../../_top.qmd", "_top.qmd"),
            ("_near.qmd", "doc/sub/_near.qmd"),
            ("_main.qmd", "doc/_main.qmd"),
        ] {
            assert_eq!(find(&input, &inner, name), root.join(to), "{name}");
        }
    }

    #[test]
    fn recognizes_parts_by_what_they_say() {
        let (_dir, parts) = example();
        let sample = |part, from, to, text: &str| Sample { part, from, to, text: text.into() };
        let one = sample(18, 5, 5, "First part.");
        // A formula looks different on the page
        let all = [one.clone(), sample(19, 1, 3, "𝑥"), sample(20, 5, 5, "Deep inside.")];
        assert_eq!(parts.recognize(&all), [(18, 1), (19, 2), (20, 3)]);
        assert_eq!(parts.recognize(&[one]), [(18, 1)]);
        assert_eq!(parts.recognize(&[sample(20, 5, 5, "Deep inside.")]).len(), 1);
        assert_eq!(parts.recognize(&[sample(18, 5, 5, "Something else.")]), []);
        assert_eq!(parts.recognize(&[]), []);
        assert_eq!(parts.recognize(&[sample(1, 1, 1, "a"), sample(900, 1, 1, "b")]), []);
    }
}
