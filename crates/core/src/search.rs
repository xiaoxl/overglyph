//! Searches a whole folder.

use std::collections::HashMap;
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use ignore::{WalkBuilder, WalkState};
use regex::{Regex, RegexBuilder};

use crate::file;

/// The most matches to find; nobody could look through more.
pub const LIMIT: usize = 5000;
/// Larger files are not searched.
const MAX_SIZE: u64 = 10 << 20;
/// Files produced by a build, which repeat the text of the document.
const GENERATED: [&str; 14] =
    ["aux", "log", "out", "toc", "lof", "lot", "fls", "fdb_latexmk", "bbl", "bcf", "blg", "nav", "snm", "gz"];

/// What to look for.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Query {
    /// The text, or a regular expression.
    pub text: String,
    /// Match case.
    pub case: bool,
    /// Match whole words only.
    pub word: bool,
    /// `text` is a regular expression.
    pub regex: bool,
}

impl Query {
    /// Returns the reason if the regular expression is invalid.
    pub fn compile(&self) -> Result<Regex, String> {
        let text = if self.regex { self.text.clone() } else { regex::escape(&self.text) };
        let text = if self.word { format!(r"\b(?:{text})\b") } else { text };
        RegexBuilder::new(&text).case_insensitive(!self.case).build().map_err(|e| {
            // Only the last line is the reason; the lines before it draw the position
            let e = e.to_string();
            e.lines().last().unwrap_or(&e).trim_start_matches("error: ").to_owned()
        })
    }
}

/// One match.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Hit {
    /// The line, counted from 0.
    pub line: usize,
    /// The byte range within the line.
    pub columns: Range<usize>,
    /// The excerpt to show.
    pub text: String,
    /// Where the match is in `text`.
    pub mark: Range<usize>,
}

/// The matches in one file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileHits {
    /// The file.
    pub path: PathBuf,
    /// In order of position; never empty.
    pub hits: Vec<Hit>,
}

/// Searches `root`, calling `found` after each file. Files in `open` use the given content instead of the disk. Returns
/// whether the search stopped because there were too many matches.
pub fn search(
    root: &Path,
    regex: &Regex,
    open: &HashMap<PathBuf, String>,
    cancel: &AtomicBool,
    found: impl Fn(FileHits) + Sync,
) -> bool {
    let count = AtomicUsize::new(0);
    let walk = WalkBuilder::new(root)
        .require_git(false)
        .max_filesize(Some(MAX_SIZE))
        .filter_entry(|entry| entry.depth() == 0 || !rendered_folder(&entry.file_name().to_string_lossy()))
        .build_parallel();
    walk.run(|| {
        Box::new(|entry| {
            if cancel.load(Ordering::Relaxed) || count.load(Ordering::Relaxed) >= LIMIT {
                return WalkState::Quit;
            }
            let Ok(entry) = entry else { return WalkState::Continue };
            if !entry.file_type().is_some_and(|kind| kind.is_file()) || generated(entry.path()) {
                return WalkState::Continue;
            }
            let path = entry.into_path();
            let hits = match open.get(&path) {
                Some(text) => find(text, regex),
                None => read(&path).map(|text| find(&text, regex)).unwrap_or_default(),
            };
            if !hits.is_empty() {
                count.fetch_add(hits.len(), Ordering::Relaxed);
                found(FileHits { path, hits });
            }
            WalkState::Continue
        })
    });
    count.into_inner() >= LIMIT
}

/// Folders where Quarto puts its results.
fn rendered_folder(name: &str) -> bool {
    matches!(name, "_site" | "_book" | "_freeze" | "node_modules") || name.ends_with("_files")
}

fn generated(path: &Path) -> bool {
    let rendered = |x| path.with_extension(x).is_file();
    if path.extension().is_some_and(|x| x == "html") && (rendered("qmd") || rendered("ipynb")) {
        return true;
    }
    path.extension().is_some_and(|x| GENERATED.iter().any(|other| x == *other))
}

fn read(path: &Path) -> Option<String> {
    let bytes = std::fs::read(path).ok()?;
    let utf16 = bytes.starts_with(&[0xff, 0xfe]) || bytes.starts_with(&[0xfe, 0xff]);
    if !utf16 && bytes[..bytes.len().min(8192)].contains(&0) {
        return None;
    }
    match String::from_utf8(bytes) {
        Ok(text) => Some(text.strip_prefix('\u{feff}').map(str::to_owned).unwrap_or(text)),
        Err(_) => file::load(path).ok().map(|loaded| loaded.text),
    }
}

fn find(text: &str, regex: &Regex) -> Vec<Hit> {
    let mut hits = vec![];
    for (line, text) in text.lines().enumerate() {
        for found in regex.find_iter(text).filter(|found| !found.is_empty()) {
            hits.push(hit(line, text, found.range()));
            if hits.len() >= LIMIT {
                return hits;
            }
        }
    }
    hits
}

/// A line can be very long, so keep only the part around the match.
fn hit(line: usize, text: &str, columns: Range<usize>) -> Hit {
    let indent = text.len() - text.trim_start().len();
    let mut start = indent.min(columns.start);
    let (mut shown, near) = (String::new(), text[..columns.start].char_indices().rev().nth(29).map_or(0, |(i, _)| i));
    if near > start {
        start = near;
        shown.push('…');
    }
    let end = text[columns.end..].char_indices().nth(120).map_or(text.len(), |(i, _)| columns.end + i);
    let mark = shown.len() + columns.start - start..shown.len() + columns.end - start;
    shown.push_str(&text[start..end]);
    Hit { line, columns, text: shown, mark }
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use super::*;

    fn query(text: &str) -> Query {
        Query { text: text.to_owned(), ..Query::default() }
    }

    #[test]
    fn matches_as_asked() {
        let found = |q: Query| find("  Lemma lemmas\nx.y xzy", &q.compile().unwrap());
        assert_eq!(found(query("lemma")).len(), 2);
        assert_eq!(found(Query { case: true, ..query("lemma") }).len(), 1);
        assert_eq!(found(Query { word: true, ..query("lemma") }).len(), 1);
        assert_eq!(found(query("x.y")).len(), 1);
        assert_eq!(found(Query { regex: true, ..query("x.y") }).len(), 2);
        assert!(Query { regex: true, ..query("(") }.compile().is_err());
        let first = &found(query("lemma"))[0];
        assert_eq!((first.line, first.columns.clone(), &*first.text), (0, 2..7, "Lemma lemmas"));
        assert_eq!(&first.text[first.mark.clone()], "Lemma");
        let long = "中".repeat(100) + "here" + &"文".repeat(300);
        let hit = &find(&long, &query("here").compile().unwrap())[0];
        assert_eq!(&hit.text[hit.mark.clone()], "here");
        assert!(hit.text.chars().count() < 160 && hit.text.starts_with('…'));
    }

    #[test]
    fn searches_a_folder() {
        let dir = tempfile::tempdir().unwrap();
        let file = |name: &str, bytes: &[u8]| {
            let path = dir.path().join(name);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, bytes).unwrap();
            path
        };
        let gbk = file("gbk.tex", &[0xb6, 0xa8, 0xc0, 0xed, b'\n', 0xb6, 0xa8, 0xc0, 0xed]);
        let open = file("a/open.md", "旧".as_bytes());
        for name in ["main.aux", ".quarto/x.md", "skip/x.md", "r.html", "r_files/x.js"] {
            file(name, "定理".as_bytes());
        }
        file("r.qmd", b"");
        file("bin", "\0定理".as_bytes());
        file(".gitignore", b"skip/\n");
        let found = Mutex::new(vec![]);
        let regex = query("定理").compile().unwrap();
        let edited = HashMap::from([(open.clone(), "新 定理".to_owned())]);
        let run =
            |cancel| search(dir.path(), &regex, &edited, &AtomicBool::new(cancel), |f| found.lock().unwrap().push(f));
        assert!(!run(false));
        let mut files: Vec<_> = found.lock().unwrap().drain(..).map(|f| (f.path, f.hits.len())).collect();
        files.sort();
        assert_eq!(files, [(open, 1), (gbk, 2)]);
        run(true);
        assert!(found.lock().unwrap().is_empty());
    }
}
