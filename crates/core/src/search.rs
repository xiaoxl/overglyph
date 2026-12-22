//! 在整个文件夹里搜索。

use std::collections::HashMap;
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use ignore::{WalkBuilder, WalkState};
use regex::{Regex, RegexBuilder};

use crate::file;

/// 最多找这么多处，再多也看不过来。
pub const LIMIT: usize = 5000;
/// 更大的文件不搜。
const MAX_SIZE: u64 = 10 << 20;
/// 编译产生的文件，里面是正文的重复。
const GENERATED: [&str; 14] =
    ["aux", "log", "out", "toc", "lof", "lot", "fls", "fdb_latexmk", "bbl", "bcf", "blg", "nav", "snm", "gz"];

/// 要找什么。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Query {
    /// 文字，或者正则表达式。
    pub text: String,
    /// 区分大小写。
    pub case: bool,
    /// 只找完整的词。
    pub word: bool,
    /// `text` 是正则表达式。
    pub regex: bool,
}

impl Query {
    /// 写错的正则表达式返回原因。
    pub fn compile(&self) -> Result<Regex, String> {
        let text = if self.regex { self.text.clone() } else { regex::escape(&self.text) };
        let text = if self.word { format!(r"\b(?:{text})\b") } else { text };
        RegexBuilder::new(&text).case_insensitive(!self.case).build().map_err(|e| {
            // 只有最后一行是原因，前面是画出来的位置
            let e = e.to_string();
            e.lines().last().unwrap_or(&e).trim_start_matches("error: ").to_owned()
        })
    }
}

/// 找到的一处。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Hit {
    /// 第几行，从 0 开始。
    pub line: usize,
    /// 在这一行里的字节位置。
    pub columns: Range<usize>,
    /// 显示用的一段。
    pub text: String,
    /// 找到的文字在 `text` 里的位置。
    pub mark: Range<usize>,
}

/// 一个文件里找到的。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileHits {
    /// 文件。
    pub path: PathBuf,
    /// 按位置排好，至少有一处。
    pub hits: Vec<Hit>,
}

/// 搜索 `root`，每搜完一个文件就调用 `found`。`open` 里的文件用给出的内容，不读磁盘。
/// 返回是不是因为找到太多而停下。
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

/// Quarto 放结果的文件夹。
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

/// 一行可能很长，只留找到的地方附近。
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
