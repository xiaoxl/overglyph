//! Places in the body where the engine can be stopped: between two paragraphs, outside any environment, group or
//! conditional.
//!
//! The engine typesets up to there and waits. It gets the rest only at build time, and the result is the same as
//! typesetting in one go.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use crate::Folders;
use crate::texts::Texts;

/// A place to stop.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Stop {
    /// How many lines come before it, across all files.
    pub at: usize,
    /// The files entered one inside another, starting from the main file, and the line in each after which it stops.
    pub chain: Vec<(PathBuf, usize)>,
}

/// What an engine stopped partway has already read.
pub(crate) struct Deep {
    pub stop: Stop,
    /// The part before the stop of each file it stopped inside.
    pub heads: Vec<String>,
    /// Files that were read to the end.
    pub finished: Vec<(PathBuf, String)>,
}

/// A walk through the body in typesetting order.
#[derive(Debug, Default)]
pub(crate) struct Walk {
    /// The files used and their text; paths are relative to the main file's folder.
    pub files: Vec<(PathBuf, String)>,
    /// Every line visited: which file and which line (from 0).
    lines: Vec<(usize, usize)>,
    /// The line at which each file starts being read.
    starts: Vec<usize>,
    stops: Vec<Stop>,
}

struct Walker<'a> {
    dir: PathBuf,
    folders: Folders,
    texts: &'a Texts,
    walk: Walk,
    chain: Vec<(PathBuf, usize)>,
    seen: HashSet<PathBuf>,
    depth: i64,
    /// The line above is blank, so the paragraph has already ended.
    blank: bool,
    in_body: bool,
    done: bool,
    raw: Option<String>,
}

const RAW: [&str; 6] = ["verbatim", "verbatim*", "lstlisting", "minted", "comment", "Verbatim"];

/// Walks through `main`. Returns `None` for documents that are not suited to stopping partway.
pub(crate) fn walk(main: &Path, texts: &Texts) -> Option<Walk> {
    let mut walker = Walker {
        dir: main.parent()?.to_owned(),
        folders: Folders::of(main),
        texts,
        walk: Walk::default(),
        chain: vec![],
        seen: HashSet::new(),
        depth: 0,
        blank: false,
        in_body: false,
        done: false,
        raw: None,
    };
    walker.file(Path::new(main.file_name()?));
    let only = walker.walk.files.iter().any(|(_, text)| text.contains("\\includeonly"));
    (!only).then_some(walker.walk)
}

/// A line without its comment.
pub(crate) fn code(line: &str) -> &str {
    let mut escaped = false;
    for (i, b) in line.bytes().enumerate() {
        match b {
            _ if escaped => escaped = false,
            b'\\' => escaped = true,
            b'%' => return &line[..i],
            _ => {}
        }
    }
    line
}

fn argument(text: &str) -> Option<&str> {
    Some(text.trim_start().strip_prefix('{')?.split_once('}')?.0.trim())
}

impl Walker<'_> {
    fn open(&mut self, name: &Path) -> Option<usize> {
        self.walk.files.push((name.to_owned(), self.texts.text(name)?));
        self.walk.starts.push(self.walk.lines.len());
        Some(self.walk.files.len() - 1)
    }

    /// The file that `\input{name}` refers to.
    fn name(&self, name: &str) -> PathBuf {
        let path = self.folders.find(name, "tex", Path::is_file);
        path.strip_prefix(&self.dir).map(Path::to_owned).unwrap_or(path)
    }

    fn file(&mut self, name: &Path) {
        // If a file is read twice, a copy can't tell which time it is
        let Some(index) = Some(name).filter(|name| self.seen.insert(name.to_path_buf())).and_then(|n| self.open(n))
        else {
            // No stops from here on
            self.depth += 1000;
            return;
        };
        let text = self.walk.files[index].1.clone();
        self.chain.push((name.to_owned(), 0));
        for (i, line) in text.lines().enumerate() {
            if self.done {
                break;
            }
            self.chain.last_mut().unwrap().1 = i;
            self.line(line);
            self.walk.lines.push((index, i));
            // The included file sits inside this line
            if let Some((command, inner)) = self.included(line) {
                self.chain.last_mut().unwrap().1 = i + 1;
                self.blank = command == "include";
                self.file(&inner);
                self.blank = command == "include";
            }
        }
        self.chain.pop();
    }

    /// The line is nothing but one `\input` or `\include`, and is at the outermost level.
    fn included(&self, line: &str) -> Option<(&'static str, PathBuf)> {
        if !self.in_body || self.depth != 0 || self.raw.is_some() || self.done {
            return None;
        }
        let code = code(line).trim();
        ["input", "include"].into_iter().find_map(|command| {
            let rest = code.strip_prefix('\\')?.strip_prefix(command)?;
            let name = argument(rest).filter(|_| rest.trim_start().starts_with('{') && rest.ends_with('}'))?;
            (rest.matches('}').count() == 1).then(|| (command, self.name(name)))
        })
    }

    fn line(&mut self, line: &str) {
        if let Some(end) = &self.raw {
            if line.contains(end.as_str()) {
                self.raw = None;
                self.depth -= 1;
            }
            self.blank = false;
            return;
        }
        if line.trim().is_empty() {
            self.blank = true;
            return;
        }
        let code = code(line);
        if code.trim().is_empty() {
            return;
        }
        // The engine can't be given a copy of a file outside the project
        let inside = self.chain.iter().all(|(file, _)| file.is_relative());
        if self.blank && self.in_body && self.depth == 0 && inside {
            self.walk.stops.push(Stop { at: self.walk.lines.len(), chain: self.chain.clone() });
        }
        self.blank = false;
        let whole = self.included(line).is_some();
        let mut rest = code;
        while let Some(i) = rest.find(['\\', '{', '}']) {
            let (mark, after) = (rest.as_bytes()[i], &rest[i + 1..]);
            rest = after;
            if mark != b'\\' {
                self.depth += if !self.in_body {
                    0
                } else if mark == b'{' {
                    1
                } else {
                    -1
                };
                continue;
            }
            let len = after.bytes().take_while(u8::is_ascii_alphabetic).count();
            if len == 0 {
                let next = after.chars().next().map_or(0, char::len_utf8);
                self.depth += match after.as_bytes().first() {
                    Some(b'[' | b'(') if self.in_body => 1,
                    Some(b']' | b')') if self.in_body => -1,
                    _ => 0,
                };
                rest = &after[next..];
                continue;
            }
            rest = &after[len..];
            match &after[..len] {
                "begin" if argument(rest) == Some("document") => {
                    self.in_body = true;
                    rest = &rest[rest.find('}').unwrap() + 1..];
                }
                "end" if argument(rest) == Some("document") => {
                    self.done = true;
                    return;
                }
                _ if !self.in_body => {}
                "begin" => {
                    self.depth += 1;
                    if let Some(name) = argument(rest).filter(|name| RAW.contains(name)) {
                        let end = format!("\\end{{{name}}}");
                        if let Some(at) = rest.find(&end) {
                            self.depth -= 1;
                            rest = &rest[at + end.len()..];
                        } else {
                            self.raw = Some(end);
                            return;
                        }
                    }
                }
                "bgroup" | "begingroup" => self.depth += 1,
                "end" | "egroup" | "endgroup" | "fi" => self.depth -= 1,
                "verb" => {
                    let inner = rest.trim_start_matches('*');
                    let end = inner.chars().next().and_then(|mark| {
                        let from = mark.len_utf8();
                        Some(from + inner[from..].find(mark)? + from)
                    });
                    rest = end.map_or("", |end| &inner[end..]);
                }
                "input" | "include" if !whole => {
                    // Inside an environment: we still need to know whether it was edited
                    if let Some(name) = argument(rest).map(|name| self.name(name)) {
                        self.open(&name);
                    }
                }
                "iff" => {}
                name if name.starts_with("if") => self.depth += 1,
                _ => {}
            }
        }
    }
}

impl Walk {
    /// The number of lines from start to end.
    pub fn len(&self) -> usize {
        self.lines.len()
    }

    /// The first line that differs from the old text; `None` if nothing was edited.
    pub fn edited(&self, old: &HashMap<PathBuf, String>) -> Option<usize> {
        let mut first: HashMap<usize, usize> = HashMap::new();
        for (index, (name, text)) in self.files.iter().enumerate() {
            let Some(old) = old.get(name) else { continue };
            if old != text {
                let same = old.lines().zip(text.lines()).take_while(|(a, b)| a == b).count();
                first.insert(index, same.min(text.lines().count().saturating_sub(1)));
            }
        }
        self.lines.iter().position(|(file, line)| first.get(file) == Some(line))
    }

    /// A stop before line `line`, at least `margin` lines away: the next edit is often slightly earlier.
    pub fn before(&self, line: usize, margin: usize) -> Option<&Stop> {
        self.stops.iter().rev().find(|stop| stop.at + margin <= line)
    }

    /// The text already read when stopped at `stop`.
    pub fn read_until(&self, stop: Stop) -> Deep {
        let inside = |name: &Path| stop.chain.iter().any(|(file, _)| file == name);
        let files = self.files.iter().zip(&self.starts);
        let finished = files.filter(|((name, _), start)| **start < stop.at && !inside(name));
        let finished = finished.map(|(file, _)| file.clone()).collect();
        let head_of = |(name, lines): &(PathBuf, usize)| {
            let text = self.files.iter().find(|(file, _)| file == name).map_or("", |(_, text)| text);
            head(text, *lines).to_owned()
        };
        let heads = stop.chain.iter().map(head_of).collect();
        Deep { stop, heads, finished }
    }
}

/// The first `count` lines, including newlines.
pub(crate) fn head(text: &str, count: usize) -> &str {
    let end = text.split_inclusive('\n').take(count).map(str::len).sum();
    &text[..end]
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use std::collections::HashMap;

    use super::walk;
    use crate::texts::Texts;

    #[test]
    fn stops_between_paragraphs() {
        let dir = tempfile::tempdir().unwrap();
        let write = |name: &str, text: &str| std::fs::write(dir.path().join(name), text).unwrap();
        let main = dir.path().join("a.tex");
        write(
            "a.tex",
            "\\documentclass{article}\n\n\\begin{document}\n\nOne.\n\n\\begin{proof}\n\nIn.\n\n\\input{two}\n\
            \\end{proof}\n\n{\n\nIn.\n}\n\n\\include{one}\n\nLast.\n\\end{document}\n\nAfter.\n",
        );
        write("one.tex", "First.\n\n\\iftrue\n\nIn.\n\\fi\n\n% note\nSecond.\n");
        write("two.tex", "Two.\n");
        let found = walk(&main, &Texts::new(dir.path(), HashMap::new())).unwrap();
        let places: Vec<_> = found.stops.iter().map(|stop| stop.chain.last().unwrap().clone()).collect();
        let place = |name: &str, line| (PathBuf::from(name), line);
        assert_eq!(
            places,
            [
                place("a.tex", 4),
                place("a.tex", 6),
                place("a.tex", 13),
                place("a.tex", 18),
                place("one.tex", 0),
                place("one.tex", 2),
                place("one.tex", 8),
                place("a.tex", 20),
            ]
        );
        let inside = &found.stops[6];
        assert_eq!(inside.chain, [place("a.tex", 19), place("one.tex", 8)]);
        let read = found.read_until(inside.clone());
        assert!(read.heads[0].ends_with("\\include{one}\n") && read.heads[1].ends_with("% note\n"));
        assert_eq!(read.finished, [(PathBuf::from("two.tex"), "Two.\n".to_owned())]);

        let old = found.files.iter().cloned().collect();
        assert_eq!(found.edited(&old), None);
        write("one.tex", "First.\n\n\\iftrue\n\nIn.\n\\fi\n\n% note\nChanged.\n");
        let now = walk(&main, &Texts::new(dir.path(), HashMap::new())).unwrap();
        let edited = now.edited(&old).unwrap();
        assert_eq!(edited, inside.at);
        assert_eq!(now.before(edited, 1).unwrap().chain[1], place("one.tex", 2));
    }
}
