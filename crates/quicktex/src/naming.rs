//! 给界面看的编号：大纲里的“2.1”，补全里的“公式 (2.4)”。

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use crate::numbers::{State, braced};
use crate::scan::{self, LEVELS, Scan};
use crate::{OUT, standby};

/// 编号说的是什么。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Kind {
    /// 部分。
    Part,
    /// 章。
    Chapter,
    /// 各级小节。
    Section,
    /// 附录。
    Appendix,
    /// 公式。
    Equation,
    /// 图。
    Figure,
    /// 表。
    Table,
    /// 列表里的一项。
    Item,
    /// 定理一类，带着文档里给它起的名字。
    Theorem(String),
    /// 别的。
    Other,
}

/// 一个标签指的是什么。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Named {
    /// 是什么。
    pub kind: Kind,
    /// 编号，例如 `2.4`。
    pub number: String,
}

/// 一个有编号的标题。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NumberedHeading {
    /// 在哪个文件。
    pub file: PathBuf,
    /// 第几行，从 0 开始。
    pub line: usize,
    /// 编号。
    pub number: String,
}

/// 一份文档里的编号。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Numbers {
    /// 标题，按文档里的顺序。
    pub headings: Vec<NumberedHeading>,
    /// 标签。
    pub labels: HashMap<String, Named>,
}

/// 编译出来的真的编号，用来看我们数得对不对。
#[derive(Clone, Debug, Default)]
pub struct Evidence {
    real: HashMap<String, String>,
    /// 数得不对的标签种类和标题层级。
    wrong: HashSet<(String, String)>,
    wrong_levels: HashSet<usize>,
}

impl Evidence {
    /// `scan` 是编译时的源码，`files` 是编译出来的文件。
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
        // 还没有编译出来的，谈不上对不对
        let built = files.contains_key(Path::new(&format!("{job}.aux")));
        let wrong_levels = (0..LEVELS.len()).filter(|level| built && !same(level)).collect();
        Self { real, wrong, wrong_levels }
    }

    /// 以前编译的还在，而且之后没有改过源文件，就用它。
    pub fn from_disk(main: &Path) -> Option<Self> {
        let out = main.with_file_name(OUT);
        let job = main.file_stem()?.to_str()?;
        let built = out.join(format!("{job}.aux")).metadata().ok()?.modified().ok()?;
        let (scan, places) = scan::scan_unsaved(main, HashMap::new())?;
        let older = |file: &PathBuf| file.metadata().and_then(|data| data.modified()).is_ok_and(|time| time <= built);
        places.files.iter().all(older).then(|| Some(Self::new(&scan, job, &standby::carried(&out).ok()?)))?
    }
}

/// `.aux` 里要写进目录的、有编号的标题，按文件的顺序。
fn titles(job: &str, files: &HashMap<PathBuf, Vec<u8>>) -> Vec<(usize, String)> {
    let (mut found, mut seen) = (vec![], HashSet::new());
    let mut next = vec![(PathBuf::from(format!("{job}.aux")), 0)];
    // \include 的 .aux 夹在中间，读完它再接着读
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
    /// 数一遍 `main` 里的编号；`unsaved` 是还没有保存的文字。
    ///
    /// 有 `evidence` 时，数得不对的那几类只用编译出来的，新加的就没有编号。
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
            // 里面有命令的，不排版就没法看
            let Some(number) = number.filter(|n| !n.is_empty() && !n.contains(['\\', '{', '$'])) else { continue };
            let kind = theorem.filter(|title| !title.contains(['\\', '{', '$'])).map(Kind::Theorem);
            let kind = kind.unwrap_or_else(|| kind_of(&label.kind.0, label.number.as_deref().unwrap_or_default()));
            found.labels.insert(label.key.clone(), Named { kind, number });
        }
        Some(found)
    }
}

/// `number` 是我们数的：只有 `\appendix` 后面才会是字母。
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

        // 小节的编号改了样子，公式没有
        let aux = "\\@writefile{toc}{\\contentsline {section}{\\numberline {I}A}{1}{}\\protected@file@percent }\n\
            \\newlabel{a}{{I}{1}}\n\\newlabel{b}{{II}{1}}\n";
        let files = HashMap::from([(PathBuf::from("a.aux"), aux.as_bytes().to_vec())]);
        let evidence = Evidence::new(&scan(&main).unwrap(), "a", &files);
        let numbers = Numbers::read(&main, unsaved, Some(&evidence)).unwrap();
        assert_eq!(numbers.headings.iter().map(|h| &*h.number).collect::<Vec<_>>(), ["1.1"]);
        assert_eq!((&*numbers.labels["a"].number, &*numbers.labels["e"].number), ("I", "1"));
    }
}
