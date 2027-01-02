//! One picture of the document on a page of its own, just large enough for it.
//!
//! The engine reads the document's own preamble and is fed only the picture. It starts in the document's folder like a
//! normal build, and gets the numbers of the last one, so references inside the picture are right too. Nothing in the
//! output folder changes except a folder of our own.

use std::collections::HashMap;
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use runner::process::Cancel;

use crate::latexmk::Failure;
use crate::log::{Level, Problem};
use crate::notes::{note, seconds};
use crate::numbers::{Known, State};
use crate::outside::Others;
use crate::session::Slot;
use crate::standby::{self, Finished, Now, Seen, Standby};
use crate::texts::Texts;
use crate::{Job, PRIVATE, rc, shell, stops};

/// Environments that are pictures.
const PICTURES: [&str; 6] = ["tikzpicture", "tikzcd", "circuitikz", "forest", "pgfpicture", "dependency"];
/// What is in these is not LaTeX.
const RAW: [&str; 6] = ["verbatim", "verbatim*", "lstlisting", "minted", "comment", "Verbatim"];
/// Commands in the text that change what pictures after them look like.
const SETTINGS: [&str; 22] = [
    "DeclareMathOperator",
    "DeclareRobustCommand",
    "NewDocumentCommand",
    "RenewDocumentCommand",
    "colorlet",
    "ctikzset",
    "def",
    "definecolor",
    "edef",
    "forestset",
    "gdef",
    "newcommand",
    "pgfdeclarelayer",
    "pgfmathsetmacro",
    "pgfmathsetseed",
    "pgfplotsset",
    "pgfsetlayers",
    "providecommand",
    "renewcommand",
    "tikzset",
    "usepgfplotslibrary",
    "usetikzlibrary",
];
/// The output goes here, inside our own folder.
const FOLDER: &str = "picture";

/// Before the picture. `\tikzexternalize` would run another engine for it.
const BEFORE: &str = r"\ifdefined\tikzexternaldisable\tikzexternaldisable\fi\setbox0\hbox{\ignorespaces";
/// After the picture: a page of its size with a small margin.
const AFTER: &str = r"\unskip}%
\dimen0=\dimexpr\wd0+8bp\relax\dimen2=\dimexpr\ht0+\dp0+8bp\relax
\ifdefined\pagewidth\pagewidth=\dimen0 \pageheight=\dimen2 \else\pdfpagewidth=\dimen0 \pdfpageheight=\dimen2 \fi
\hoffset=\dimexpr-1in+4bp\relax\voffset=\hoffset
\shipout\box0
\end{document}
";

/// A picture in the source.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Sketch {
    /// The file it is in.
    pub file: PathBuf,
    /// Its first line, counted from 0.
    pub line: usize,
    code: String,
    /// What the text before it sets up.
    settings: String,
}

/// How drawing went.
#[derive(Debug)]
pub enum Drawn {
    /// Here is the PDF.
    Made(PathBuf),
    /// Nothing changed since the last time.
    Same,
    /// There are errors; the last PDF is kept.
    Held(Vec<Problem>),
    /// It can't be drawn on its own, for example because only `latexmk` can build this document.
    Unable,
}

/// The `\begin` and `\end` commands outside comments, with their place and what they name.
fn marks(text: &str) -> impl Iterator<Item = (Range<usize>, bool, &str)> {
    let mut from = 0;
    text.split_inclusive('\n').flat_map(move |line| {
        let start = from;
        from += line.len();
        let code = stops::code(line);
        code.match_indices('\\').filter_map(move |(at, _)| {
            let rest = &code[at + 1..];
            let (begins, rest) = match rest.strip_prefix("begin{") {
                Some(rest) => (true, rest),
                None => (false, rest.strip_prefix("end{")?),
            };
            let name = rest.split_once('}')?.0;
            let end = start + code.len() - rest.len() + name.len() + 1;
            Some((start + at..end, begins, name))
        })
    })
}

/// Every complete picture that isn't inside another one.
fn pictures(text: &str) -> Vec<Range<usize>> {
    let (mut found, mut raw) = (vec![], None);
    // Where the outermost one begins, and the names still open
    let (mut from, mut open): (usize, Vec<&str>) = (0, vec![]);
    for (at, begins, name) in marks(text) {
        if raw.is_some() {
            raw = raw.filter(|raw| begins || *raw != name);
        } else if begins && RAW.contains(&name) {
            raw = Some(name);
        } else if PICTURES.contains(&name) {
            if begins {
                if open.is_empty() {
                    from = at.start;
                }
                open.push(name);
            } else if open.last() == Some(&name) {
                open.pop();
                if open.is_empty() {
                    found.push(from..at.end);
                }
            }
        }
    }
    found
}

/// The end of the group that begins at `at`, if one does.
fn group(text: &str, at: usize) -> Option<usize> {
    let bytes = text.as_bytes();
    let (open, close) = match bytes.get(at)? {
        b'{' => (b'{', b'}'),
        b'[' => (b'[', b']'),
        _ => return None,
    };
    let (mut i, mut deep) = (at + 1, 0);
    while i < bytes.len() {
        match bytes[i] {
            b'\\' => i += 1,
            b if b == close && deep == 0 => return Some(i + 1),
            b'{' => deep += 1,
            b'}' => deep -= 1,
            b if b == open => deep += 1,
            b if b == close => deep -= 1,
            _ => {}
        }
        i += 1;
    }
    None
}

/// The commands in `text` that matter to what comes after them.
fn settings(text: &str) -> String {
    let skipped = pictures(text);
    let (mut all, mut from) = (String::new(), 0);
    let mut lines = text.split_inclusive('\n').scan(0, |at, line| {
        let start = *at;
        *at += line.len();
        Some((start, stops::code(line)))
    });
    let clean = |range: Range<usize>| -> String {
        text[range].split_inclusive('\n').map(|line| stops::code(line).trim_end().to_owned() + "%\n").collect()
    };
    lines.try_for_each(|(start, line)| {
        for (at, _) in line.match_indices('\\') {
            let at = start + at;
            if at < from || skipped.iter().any(|range| range.contains(&at)) {
                continue;
            }
            let name: &str = &text[at + 1..];
            let name = &name[..name.bytes().take_while(u8::is_ascii_alphabetic).count()];
            if !SETTINGS.contains(&name) {
                continue;
            }
            let mut end = at + 1 + name.len();
            if name.ends_with("def") {
                // The parameters come before the group
                end += text[end..].find('{').unwrap_or(0);
            }
            let mut whole = false;
            loop {
                let space = text[end..].len() - text[end..].trim_start().len();
                let next = end + space;
                if let Some(after) = group(text, next) {
                    (end, whole) = (after, true);
                    if name.ends_with("def") {
                        break;
                    }
                } else if !whole && text[next..].starts_with(['*', '\\']) {
                    let rest = &text[next + 1..];
                    end = next + 1 + rest.bytes().take_while(|b| b.is_ascii_alphabetic() || *b == b'@').count();
                } else {
                    break;
                }
            }
            if whole {
                all += &clean(at..end);
                from = end;
            }
        }
        Some(())
    });
    all
}

/// What comes after `\begin{document}`, or all of it.
fn body(text: &str) -> &str {
    marks(text).find(|(_, begins, name)| *begins && *name == "document").map_or(text, |(at, ..)| &text[at.end..])
}

impl Sketch {
    /// The picture around `cursor` in `text`, the content of `file`. `None` if the cursor isn't in one, or if it has
    /// no end yet.
    pub fn at(file: &Path, text: &str, cursor: usize) -> Option<Self> {
        let range = pictures(text).into_iter().find(|range| (range.start..=range.end).contains(&cursor))?;
        Some(Self {
            file: file.to_owned(),
            line: text[..range.start].matches('\n').count(),
            settings: settings(body(&text[..range.start])),
            code: text[range].to_owned(),
        })
    }

    /// The whole document for it, and the line its code begins at, counted from 0.
    fn document(&self, main: &str, same_file: bool) -> Option<(String, usize)> {
        let (begin, ..) = marks(main).find(|(_, begins, name)| *begins && *name == "document")?;
        let more = if same_file { String::new() } else { settings(&main[begin.end..]) };
        let head = format!("{}\n{more}{}{BEFORE}%\n", &main[..begin.end], self.settings);
        let line = head.matches('\n').count();
        Some((format!("{head}{}{AFTER}", self.code), line))
    }
}

fn failure(e: runner::process::Failure) -> Failure {
    match e {
        runner::process::Failure::Cancelled => Failure::Cancelled,
        runner::process::Failure::Io(e) => Failure::Io(e),
        runner::process::Failure::NotFound => Failure::NoLatexmk,
    }
}

/// Draws the pictures of one document, one at a time.
pub struct Sketcher {
    /// How the whole document is built.
    whole: Job,
    /// The same with a different output folder.
    job: Job,
    /// The engine for next time.
    slot: Option<Slot>,
    last: Option<(Vec<u8>, HashMap<PathBuf, String>)>,
    /// How long an engine may wait; `None`: none waits.
    rest: Option<Duration>,
}

impl Sketcher {
    /// For the document that `job` builds. `rest` is how long an engine may wait for the next change; without it, each
    /// drawing starts one and ends it.
    pub fn new(job: &Job, rest: Option<Duration>) -> Self {
        let (whole, out) = (job.clone(), job.inside(&format!("{PRIVATE}/{FOLDER}")));
        Self { whole, job: Job { out, ..job.clone() }, slot: None, last: None, rest }
    }

    /// Whether this is for the document that `job` builds.
    pub fn is_for(&self, job: &Job) -> bool {
        self.whole == *job
    }

    /// Changes how long an engine may wait.
    pub fn rest(&mut self, rest: Option<Duration>) {
        if self.rest != rest {
            self.rest = rest;
            self.slot = None;
        }
    }

    /// Draws `sketch`. `unsaved` is what is in the editor but not on disk.
    pub fn draw(
        &mut self,
        sketch: &Sketch,
        unsaved: HashMap<PathBuf, String>,
        cancel: &Cancel,
    ) -> Result<Drawn, Failure> {
        let begun = Instant::now();
        let drawn = self.pass(sketch, unsaved, cancel);
        let said = match &drawn {
            Ok(Drawn::Made(_)) => "made".to_owned(),
            Ok(Drawn::Held(problems)) => format!("{} problems", problems.len()),
            other => format!("{other:?}"),
        };
        note(format!("picture: {said}, {}, line {}", seconds(begun.elapsed()), sketch.line + 1));
        drawn
    }

    fn pass(
        &mut self,
        sketch: &Sketch,
        mut unsaved: HashMap<PathBuf, String>,
        cancel: &Cancel,
    ) -> Result<Drawn, Failure> {
        let main = self.job.main.clone();
        let (Some(dir), Some(name)) = (main.parent(), main.file_name()) else { return Ok(Drawn::Unable) };
        if rc::blocks(&self.whole).is_some() {
            return Ok(Drawn::Unable);
        }
        let texts = Texts::new(dir, std::mem::take(&mut unsaved));
        let whole = texts.text(Path::new(name)).and_then(|text| sketch.document(&text, sketch.file == main));
        let Some((text, first)) = whole else { return Ok(Drawn::Unable) };
        if shell::is_open(&self.job) && shell::runs_directly(&text) {
            return Ok(Drawn::Unable);
        }
        let mut texts = texts;
        texts.unsaved.insert(name.into(), text.clone());
        let made = self.job.folder().join(name).with_extension("pdf");
        let now = (text.clone().into_bytes(), texts.unsaved.clone());
        if self.last.as_ref() == Some(&now) && made.is_file() {
            return Ok(Drawn::Same);
        }
        std::fs::create_dir_all(self.job.folder()).map_err(Failure::Io)?;
        let files = standby::carried(&self.whole).unwrap_or_default();
        let stem = main.file_stem().unwrap_or_default().to_string_lossy();
        let guess = Known::new(None, &stem, &files).guess(None);
        let seen = Arc::new(Seen { text: text.into_bytes(), scan: None, texts: texts.clone() });
        let now_files = Now { files: files.clone(), guess, texts };
        let fits = |standby: &Standby| standby.fits(&self.job, &now_files);
        let plan = self.slot.as_ref().and_then(|slot| slot.look(true, fits));
        let mut ready = self.slot.take().filter(|_| plan.is_some()).and_then(Slot::take).zip(plan);
        let mut finished = Finished::Doubtful;
        // The first time a font is used, LuaLaTeX writes its own file about it, either while starting or at the end,
        // which makes that engine look outdated. The next one only reads it
        for attempt in 0..3 {
            if ready.is_none() {
                let standby = Standby::prepare(&self.job, &seen, None, files.clone(), cancel).map_err(failure)?;
                let Some(standby) = standby else { return Ok(Drawn::Unable) };
                ready = standby.fits(&self.job, &now_files).map(|plan| (standby, plan));
            }
            let Some((standby, plan)) = ready.take() else { continue };
            if attempt == 0 || self.slot.is_none() {
                self.slot = self.rest.map(|rest| {
                    let (job, seen, given) = (self.job.clone(), seen.clone(), files.clone());
                    let look = (seen.clone(), files.clone());
                    Slot::new(State::read(&stem, &files), None, look, rest, None, move |cancel| {
                        Standby::prepare(&job, &seen, None, given, cancel).ok().flatten()
                    })
                });
            }
            finished = standby.finish(plan, &now_files, &Others::default(), &|_| false, cancel).map_err(failure)?;
            if !matches!(finished, Finished::Doubtful) {
                break;
            }
        }
        let problems = match finished {
            Finished::Made(done) if done.output.ok && made.is_file() => {
                self.last = Some(now);
                return Ok(Drawn::Made(made));
            }
            Finished::Made(done) => done.output.problems,
            Finished::Held(problems) => problems,
            Finished::Doubtful => return Ok(Drawn::Unable),
        };
        let problems = problems.into_iter().filter(|problem| problem.level == Level::Error).map(|problem| {
            // Counted from 1 in the log
            let line = problem.line.filter(|_| problem.file.as_ref() == Some(&main)).filter(|line| *line > first);
            match line {
                Some(line) => {
                    let most = sketch.code.matches('\n').count();
                    let line = sketch.line + (line - first - 1).min(most) + 1;
                    Problem { file: Some(sketch.file.clone()), line: Some(line), ..problem }
                }
                None => problem,
            }
        });
        Ok(Drawn::Held(problems.collect()))
    }

    /// Waits until the next engine is ready. For tests and benchmarks.
    pub fn settle(&self) {
        if let Some(slot) = &self.slot {
            let _ = slot.look(true, |_| Some(()));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const TEXT: &str = "\\documentclass{article}\n\\begin{document}\n\\tikzset{a/.style={draw, % note\n  fill=red}}\n\
        % \\begin{tikzpicture}\n\\begin{tikzpicture}\n  \\def\\x{1}\n  \\begin{tikzcd}a\\end{tikzcd}\n\\end{tikzpicture}\n\
        \\newcommand\\foo[1]{x#1} and \\def\\y#1{\\z{#1}} more.\n\\begin{tikzcd}\nA\n\\end{tikzcd}\n\\begin{tikzpicture}\n";

    #[test]
    fn finds_the_picture_around_the_cursor() {
        let at = |what: &str| Sketch::at(Path::new("a.tex"), TEXT, TEXT.find(what).unwrap());
        let first = at("a\\end{tikzcd}").unwrap();
        assert_eq!(first.line, 5);
        assert!(first.code.starts_with("\\begin{tikzpicture}\n") && first.code.ends_with("\\end{tikzpicture}"));
        assert_eq!(first.settings, "\\tikzset{a/.style={draw,%\n  fill=red}}%\n");
        let second = at("A\n").unwrap();
        assert!(second.settings.ends_with("\\newcommand\\foo[1]{x#1}%\n\\def\\y#1{\\z{#1}}%\n"), "{}", second.settings);
        assert!(!second.settings.contains("\\x"));
        assert!(at("more.").is_none() && at("% note").is_none());
        assert!(Sketch::at(Path::new("a.tex"), TEXT, TEXT.len()).is_none(), "it has no end yet");
    }

    #[test]
    fn makes_a_document_of_it() {
        let sketch = Sketch::at(Path::new("a.tex"), TEXT, TEXT.find("A\n").unwrap()).unwrap();
        let (text, line) = sketch.document(TEXT, true).unwrap();
        assert_eq!(text.lines().nth(line), Some("\\begin{tikzcd}"));
        assert!(text.starts_with("\\documentclass{article}\n\\begin{document}\n\\tikzset"));
    }
}
