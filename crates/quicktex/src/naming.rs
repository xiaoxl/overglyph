//! Numbers for the UI: "2.1" in the outline, "Equation (2.4)" in completions.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use crate::numbers::{State, braced};
use crate::scan::{self, LEVELS, Scan};
use crate::{Job, rc, standby};

/// What a number refers to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Kind {
    /// A part.
    Part,
    /// A chapter.
    Chapter,
    /// A section of any level.
    Section,
    /// An appendix.
    Appendix,
    /// An equation.
    Equation,
    /// A figure.
    Figure,
    /// A table.
    Table,
    /// An item in a list.
    Item,
    /// A theorem or similar, with the name the document gives it.
    Theorem(String),
    /// Something else.
    Other,
}

/// What a label refers to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Named {
    /// What it is.
    pub kind: Kind,
    /// The number, e.g. `2.4`.
    pub number: String,
}

/// A numbered heading.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NumberedHeading {
    /// Which file it is in.
    pub file: PathBuf,
    /// The line number, counting from 0.
    pub line: usize,
    /// The number.
    pub number: String,
}

/// The numbers in a document.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Numbers {
    /// Headings, in document order.
    pub headings: Vec<NumberedHeading>,
    /// Labels.
    pub labels: HashMap<String, Named>,
}

/// The real numbers from a build, used to check whether we count correctly.
#[derive(Clone, Debug, Default)]
pub struct Evidence {
    real: HashMap<String, String>,
    /// The kinds of labels and levels of headings we count wrong.
    wrong: HashSet<(String, String)>,
    wrong_levels: HashSet<usize>,
}

impl Evidence {
    /// `scan` is the source at the time of the build, `files` are the files it produced.
    pub(crate) fn new(scan: &Scan, job: &str, files: &HashMap<PathBuf, Vec<u8>>) -> Self {
        let real = State::read(job, files).numbers();
        let mut wrong = HashSet::new();
        for label in &scan.labels {
            let ours = label.number.as_ref().map(|number| number.join("."));
            if real.get(&label.key).is_some_and(|real| ours.as_ref() != Some(real)) {
                wrong.insert(label.kind.clone());
            }
        }
        let titles = titles(job, files);
        let same = |level: &usize| {
            let ours = scan.headings.iter().filter(|heading| heading.level == *level);
            ours.map(|heading| heading.number.join("."))
                .eq(titles.iter().filter(|(real, _)| real == level).map(|(_, number)| number.clone()))
        };
        // If nothing has been built yet, there is no right or wrong
        let built = files.contains_key(Path::new(&format!("{job}.aux")));
        let wrong_levels = (0..LEVELS.len()).filter(|level| built && !same(level)).collect();
        Self { real, wrong, wrong_levels }
    }

    /// Uses an earlier build if it is still there and no source file has changed since.
    pub fn from_disk(main: &Path) -> Option<Self> {
        let whole = Job::new(main.to_owned(), None).with_out(&rc::out(main));
        let job = main.file_stem()?.to_str()?;
        let built = whole.folder().join(format!("{job}.aux")).metadata().ok()?.modified().ok()?;
        let (scan, places) = scan::scan_unsaved(main, HashMap::new())?;
        let older = |file: &PathBuf| file.metadata().and_then(|data| data.modified()).is_ok_and(|time| time <= built);
        places.files.iter().all(older).then(|| Some(Self::new(&scan, job, &standby::carried(&whole).ok()?)))?
    }
}

/// The numbered headings in the `.aux` that go in the table of contents, in file order.
fn titles(job: &str, files: &HashMap<PathBuf, Vec<u8>>) -> Vec<(usize, String)> {
    let (mut found, mut seen) = (vec![], HashSet::new());
    let mut next = vec![(PathBuf::from(format!("{job}.aux")), 0)];
    // The .aux of an \include sits in the middle; read it, then carry on
    while let Some((name, from)) = next.pop() {
        let Some(bytes) = files.get(&name) else { continue };
        let text = String::from_utf8_lossy(bytes);
        for (at, line) in text.lines().enumerate().skip(from) {
            if let Some((file, _)) = line.strip_prefix("\\@input").and_then(braced) {
                if seen.insert(PathBuf::from(file)) {
                    next.push((name.clone(), at + 1));
                    next.push((PathBuf::from(file), 0));
                    break;
                }
                continue;
            }
            let title = || {
                let (_, entry) = braced(line.strip_prefix("\\@writefile")?)?;
                let (level, rest) = braced(braced(entry)?.0.strip_prefix("\\contentsline ")?)?;
                let number = braced(braced(rest)?.0.split_once("\\numberline ")?.1)?.0;
                Some((LEVELS.iter().position(|name| *name == level)?, number.to_owned()))
            };
            found.extend(title());
        }
    }
    found
}

impl Numbers {
    /// Counts the numbers in `main`; `unsaved` is text that hasn't been saved yet.
    ///
    /// With `evidence`, the kinds we count wrong only use what the build produced, so newly added ones have no number.
    pub fn read(main: &Path, unsaved: HashMap<PathBuf, String>, evidence: Option<&Evidence>) -> Option<Self> {
        let (scan, places) = scan::scan_unsaved(main, unsaved)?;
        let mut found = Self::default();
        for (heading, &(file, line)) in scan.headings.iter().zip(&places.headings) {
            if evidence.is_none_or(|evidence| !evidence.wrong_levels.contains(&heading.level)) {
                let (file, number) =
                    (crate::tidy(Path::new(""), &places.files[file].to_string_lossy()), heading.number.join("."));
                found.headings.push(NumberedHeading { file, line, number });
            }
        }
        for (label, theorem) in scan.labels.iter().zip(places.theorems) {
            let number = match evidence.filter(|evidence| evidence.wrong.contains(&label.kind)) {
                Some(evidence) => evidence.real.get(&label.key).cloned(),
                None => label.number.as_ref().map(|number| number.join(".")),
            };
            // With commands in it, it can't be read without typesetting
            let Some(number) = number.filter(|n| !n.is_empty() && !n.contains(['\\', '{', '$'])) else { continue };
            let kind = theorem.filter(|title| !title.contains(['\\', '{', '$'])).map(Kind::Theorem);
            let kind = kind.unwrap_or_else(|| kind_of(&label.kind.0, label.number.as_deref().unwrap_or_default()));
            found.labels.insert(label.key.clone(), Named { kind, number });
        }
        Some(found)
    }
}

/// `number` is our own count: it only contains letters after `\appendix`.
fn kind_of(name: &str, number: &[String]) -> Kind {
    let letters = number.first().is_some_and(|top| top.starts_with(|c: char| c.is_ascii_uppercase()));
    match name {
        "part" => Kind::Part,
        _ if LEVELS.contains(&name) && letters => Kind::Appendix,
        "chapter" => Kind::Chapter,
        _ if LEVELS.contains(&name) => Kind::Section,
        "equation" | "subequation" | "tag" => Kind::Equation,
        "figure" | "subfigure" => Kind::Figure,
        "table" | "subtable" => Kind::Table,
        "item" => Kind::Item,
        _ => Kind::Other,
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use std::path::PathBuf;

    use super::{Evidence, Kind, Numbers};
    use crate::scan::scan;

    #[test]
    fn names_what_labels_mean() {
        let dir = tempfile::tempdir().unwrap();
        let (main, one) = (dir.path().join("a.tex"), dir.path().join("one.tex"));
        std::fs::write(&one, "old").unwrap();
        let text = "\\documentclass{article}\n\\newtheorem{thm}{Theorem}[section]\\newtheorem{lem}[thm]{Lemma}\n\
            \\begin{document}\n% note\n\\section{A}\\label{a}\n\\subsection*{No}\n\\input{one}\n\\appendix\n\
            \\section%\n{B}\\label{b}\n\\begin{equation}\\tag{$x$}\\label{t}\\end{equation}\\end{document}";
        std::fs::write(&main, text).unwrap();
        let new = "% x\n\n\\subsection{In}\\begin{lem}\\begin{itemize}\\item\\label{l}\\end{itemize}\\end{lem}\n\
            \\begin{equation}\\label{e}\\end{equation}";
        let unsaved = HashMap::from([(one.clone(), new.to_owned())]);
        let numbers = Numbers::read(&main, unsaved.clone(), None).unwrap();
        let headings: Vec<_> = numbers.headings.iter().map(|h| (h.file.clone(), h.line, &*h.number)).collect();
        assert_eq!(headings, [(main.clone(), 4, "1"), (one, 2, "1.1"), (main.clone(), 8, "A")]);
        let label = |key: &str| numbers.labels.get(key).map(|named| (named.kind.clone(), &*named.number));
        assert_eq!(label("a"), Some((Kind::Section, "1")));
        assert_eq!(label("b"), Some((Kind::Appendix, "A")));
        assert_eq!(label("l"), Some((Kind::Theorem("Lemma".to_owned()), "1.1")));
        assert_eq!(label("e"), Some((Kind::Equation, "1")));
        assert_eq!(label("t"), None, "没法直接显示的");

        // The section numbers have a changed style, the equations don't
        let aux = "\\@writefile{toc}{\\contentsline {section}{\\numberline {I}A}{1}{}\\protected@file@percent }\n\
            \\newlabel{a}{{I}{1}}\n\\newlabel{b}{{II}{1}}\n";
        let files = HashMap::from([(PathBuf::from("a.aux"), aux.as_bytes().to_vec())]);
        let evidence = Evidence::new(&scan(&main).unwrap(), "a", &files);
        let numbers = Numbers::read(&main, unsaved, Some(&evidence)).unwrap();
        assert_eq!(numbers.headings.iter().map(|h| &*h.number).collect::<Vec<_>>(), ["1.1"]);
        assert_eq!((&*numbers.labels["a"].number, &*numbers.labels["e"].number), ("I", "1"));
    }

    /// Files found through `TEXINPUTS` count too.
    #[test]
    fn numbers_from_other_folders() {
        let dir = tempfile::tempdir().unwrap();
        let (main, part) = (dir.path().join("a.tex"), dir.path().join("tex/deep/one.tex"));
        std::fs::create_dir_all(part.parent().unwrap()).unwrap();
        std::fs::write(dir.path().join("latexmkrc"), "ensure_path('TEXINPUTS', './tex//');\n").unwrap();
        std::fs::write(&part, "\\section{B}\\label{b}\n").unwrap();
        let text = "\\documentclass{article}\n\\begin{document}\n\\section{A}\n\\input{one}\n\\end{document}\n";
        std::fs::write(&main, text).unwrap();
        let numbers = Numbers::read(&main, HashMap::new(), None).unwrap();
        assert_eq!(numbers.labels["b"].number, "2");
        assert_eq!(numbers.headings[1].file, part);
        assert!(crate::latexmk::sources(&main).contains(&part));
    }
}
