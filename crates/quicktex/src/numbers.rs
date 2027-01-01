//! Works out the numbers before a build.
//!
//! The `.aux` from the last pass is correct; the scan is only used to find **what changed**. First count the previous
//! source by the same rules and compare with the `.aux`: if a single one doesn't match, no number of that kind is
//! guessed and the last pass's are reused. A wrong guess does no harm: after typesetting, it is compared with the real
//! `.aux`, and any difference means another build.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use crate::bib;
use crate::bookmarks;
use crate::scan::{Heading, LEVELS, Label, Number, Scan};

/// The contents of the `.aux` that affect the next pass.
#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct State {
    /// Labels and their values, written as in the `.aux`.
    labels: BTreeMap<String, String>,
    /// How bibliography entries appear in the body.
    bibs: BTreeMap<String, String>,
    /// Which reference context each `biblatex` entry belongs to, only needed when citing. The key is the section number
    /// and the entry's name.
    contexts: BTreeMap<(String, String), String>,
    /// The cited entries, in order of first appearance. Citing one again doesn't affect the bibliography.
    cited: Vec<String>,
    /// The line that says how many pages there are.
    last_page: String,
    /// Everything else, as is.
    rest: Vec<String>,
    /// Which files these contents came from.
    files: BTreeSet<PathBuf>,
}

/// The state after the last pass.
pub(crate) struct Known {
    state: State,
    scan: Option<Arc<Scan>>,
    contents: Option<String>,
    bookmarks: Option<String>,
    /// The bibliography was just replaced, and should look like this.
    bibs: Option<BTreeMap<String, String>>,
    /// The bibliography was just replaced.
    listed: bool,
}

/// What changed since the engine read the `.aux`.
pub(crate) struct Changes {
    /// TeX code to hand to the engine.
    pub code: String,
    /// The labels that changed, including added and removed ones.
    pub keys: Vec<String>,
}

/// What this pass should look like.
#[derive(Clone)]
pub(crate) struct Guess {
    pub state: State,
    /// The new table of contents; `None` if it is unchanged or we can't work it out.
    pub contents: Option<Vec<u8>>,
    /// The new bookmarks.
    pub bookmarks: Option<Vec<u8>>,
}

/// Lines in the `.aux` that BibTeX processes.
fn is_for_bibtex(line: &str) -> bool {
    ["\\bibdata", "\\bibstyle"].iter().any(|command| line.starts_with(command))
}

/// The bookmarks recorded by the `bookmark` package contain the source's file name and line number, which don't affect
/// the typeset result; our copy has a different name each time.
fn without_line(line: &str) -> String {
    let mut line = line.to_owned();
    if line.starts_with("\\BKM@entry") {
        for field in ["srcline={", "srcfile={"] {
            if let Some((before, rest)) = line.split_once(field)
                && let Some((_, after)) = rest.split_once('}')
            {
                line = format!("{before}{after}");
            }
        }
    }
    line
}

/// If it starts with `{…}`, splits it into the inside and what follows.
pub(crate) fn braced(text: &str) -> Option<(&str, &str)> {
    let mut deep = 0;
    let mut escaped = false;
    for (i, b) in text.bytes().enumerate() {
        match b {
            _ if escaped => escaped = false,
            b'\\' => escaped = true,
            b'{' => deep += 1,
            b'}' => deep -= 1,
            _ => {}
        }
        if deep == 0 {
            return (b == b'}').then(|| (&text[1..i], &text[i + 1..]));
        }
    }
    None
}

fn fields(mut text: &str) -> Option<Vec<String>> {
    let mut found = vec![];
    while !text.is_empty() {
        let (field, rest) = braced(text)?;
        found.push(field.to_owned());
        text = rest;
    }
    Some(found)
}

fn join(fields: &[String]) -> String {
    fields.iter().map(|field| format!("{{{field}}}")).collect()
}

impl State {
    /// The real numbers, without page numbers and the like.
    pub fn numbers(&self) -> HashMap<String, String> {
        let number = |value: &String| Some(fields(value)?.first()?.clone());
        self.labels.iter().filter_map(|(key, value)| Some((key.clone(), number(value)?))).collect()
    }

    /// Starting from the main file's `.aux`, reads everything in `files` that is used.
    pub fn read(job: &str, files: &HashMap<PathBuf, Vec<u8>>) -> Self {
        let (mut state, mut seen) = (Self::default(), HashSet::new());
        state.add(&PathBuf::from(format!("{job}.aux")), files, &mut seen);
        state
    }

    /// How to tell an engine that has read `self` about `now`. Some labels can't be passed on; those are changed back
    /// in `now` to what it knows. `None` if anything other than labels changed.
    pub fn changes(&self, now: &mut State) -> Option<Changes> {
        if self.rest != now.rest {
            return None;
        }
        let mut changes = Changes { code: String::new(), keys: vec![] };
        let odd = |(key, value): &(&String, &String)| {
            // `#` has a different meaning inside a definition
            value.contains('#') && self.labels.get(*key) != Some(value)
        };
        for key in now.labels.iter().filter(odd).map(|(key, _)| key.clone()).collect::<Vec<_>>() {
            match self.labels.get(&key) {
                Some(old) => now.labels.insert(key, old.clone()),
                None => now.labels.remove(&key),
            };
        }
        for (key, value) in now.labels.iter().filter(|(key, value)| self.labels.get(*key) != Some(value)) {
            changes.code += &format!("\\expandafter\\gdef\\csname r@\\detokenize{{{key}}}\\endcsname{{{value}}}%\n");
            changes.keys.push(key.clone());
        }
        for key in self.labels.keys().filter(|key| !now.labels.contains_key(*key)) {
            // The label was removed; references to it should show question marks
            let name = format!("r@\\detokenize{{{key}}}");
            changes.code += &format!("\\global\\expandafter\\let\\csname {name}\\endcsname\\overglyphundefined%\n");
            changes.keys.push(key.clone());
        }
        for (key, value) in &mut now.bibs {
            if value.contains('#') && self.bibs.get(key).is_some_and(|old| old != value) {
                value.clone_from(&self.bibs[key]);
            }
        }
        now.bibs.retain(|key, value| !value.contains('#') || self.bibs.contains_key(key));
        for key in self.bibs.keys().chain(now.bibs.keys()).collect::<BTreeSet<_>>() {
            let value = now.bibs.get(key);
            if self.bibs.get(key) != value {
                // Redefining an existing one would be reported as a duplicate
                let name = format!("b@\\detokenize{{{key}}}");
                changes.code += &format!("\\global\\expandafter\\let\\csname {name}\\endcsname\\overglyphundefined%\n");
                if let Some(value) = value {
                    changes.code += &format!("\\OGc{{{key}}}{{{value}}}%\n");
                }
                changes.keys.push(key.clone());
            }
        }
        for (part, key) in self.contexts.keys().chain(now.contexts.keys()).collect::<BTreeSet<_>>() {
            let of = |state: &State| state.contexts.get(&(part.clone(), key.clone())).cloned();
            let value = of(now);
            if of(self) != value {
                let name = format!("blx@assignedrefcontextbib@aux@{part}@\\detokenize{{{key}}}");
                changes.code += &match value {
                    Some(value) => {
                        format!("\\expandafter\\xdef\\csname {name}\\endcsname{{\\detokenize{{{value}}}}}%\n")
                    }
                    None => format!("\\global\\expandafter\\let\\csname {name}\\endcsname\\overglyphundefined%\n"),
                };
                changes.keys.push(key.clone());
            }
        }
        if self.last_page != now.last_page {
            changes.code += &now.last_page;
            changes.code.push('\n');
        }
        if !changes.code.is_empty() {
            changes.code = format!("\\begingroup\\makeatletter\\let\\@newl@bel\\OGn\n{}\\endgroup\n", changes.code);
        }
        Some(changes)
    }

    /// The cited entries changed, so BibTeX must run again.
    pub fn needs_bibtex(&self, now: &State) -> bool {
        now.rest.iter().any(|line| is_for_bibtex(line)) && self.cited != now.cited
    }

    /// The bibliography files or style were changed.
    pub fn other_bibtex(&self, now: &State) -> bool {
        let data = |state: &State| state.rest.iter().filter(|line| is_for_bibtex(line)).cloned().collect::<Vec<_>>();
        data(self) != data(now)
    }

    /// Whether this `.aux` was read.
    pub fn has_read(&self, name: &Path) -> bool {
        self.files.contains(name)
    }

    /// The typeset body will be the same. Which entries are cited only matters to BibTeX.
    pub fn same_text(&self, now: &State) -> bool {
        let same = (&self.labels, &self.bibs, &self.last_page) == (&now.labels, &now.bibs, &now.last_page);
        same && (&self.contexts, &self.rest) == (&now.contexts, &now.rest)
    }

    /// An engine that has read `self` can no longer be told about `now`.
    pub fn is_stuck(&self, now: &State) -> bool {
        self.rest != now.rest
    }

    /// Uses `biblatex`, which reads the bibliography at `\begin{document}`.
    pub fn is_biblatex(&self) -> bool {
        self.rest.iter().any(|line| line.starts_with("\\abx@aux@"))
    }

    /// Biber has just run for the cited entries, so each one's reference context should be the same as before. If there
    /// used to be more than one, don't guess.
    fn guess_contexts(&mut self) {
        let ways: BTreeSet<_> = self.contexts.values().cloned().collect();
        let ways: Vec<_> = ways.into_iter().collect();
        let ([way], false) = (&ways[..], self.rest.iter().any(|line| line.starts_with("\\abx@aux@nociteall"))) else {
            return;
        };
        let cited = self.rest.iter().filter_map(|line| fields(line.strip_prefix("\\abx@aux@cite")?));
        let cited = cited.filter_map(|fields| <[String; 2]>::try_from(fields).ok());
        self.contexts = cited.map(|[part, key]| ((part, key), way.clone())).collect();
    }

    /// How entries appear in the body after the bibliography changes from `old` to `new`.
    pub fn follow_bibs(&self, old: &[u8], new: &[u8]) -> Option<BTreeMap<String, String>> {
        bib::follow(&String::from_utf8_lossy(old), &String::from_utf8_lossy(new), &self.bibs)
    }

    fn add(&mut self, name: &Path, files: &HashMap<PathBuf, Vec<u8>>, seen: &mut HashSet<PathBuf>) {
        let Some(bytes) = files.get(name).filter(|_| seen.insert(name.to_owned())) else { return };
        self.files.insert(name.to_owned());
        let mut counters = false;
        for line in String::from_utf8_lossy(bytes).lines() {
            // The counters at the end of each chapter are only needed when \includeonly skips that chapter, and a
            // skipped one isn't rewritten either
            if counters || line.starts_with("\\@setckpt") {
                counters = line != "}";
                continue;
            }
            let call = |command: &str| line.strip_prefix(command).and_then(braced);
            if let Some((key, rest)) = call("\\newlabel")
                && let Some((value, "")) = braced(rest)
            {
                self.labels.insert(key.to_owned(), value.to_owned());
            } else if let Some((key, rest)) = call("\\bibcite")
                && let Some((value, "")) = braced(rest)
            {
                self.bibs.insert(key.to_owned(), value.to_owned());
            } else if let Some(Ok([part, key, value])) =
                line.strip_prefix("\\abx@aux@defaultrefcontext").and_then(fields).map(<[String; 3]>::try_from)
            {
                self.contexts.insert((part, key), value);
            } else if let Some((keys, _)) = call("\\citation") {
                for key in keys.split(',') {
                    if !self.cited.iter().any(|cited| cited == key) {
                        self.cited.push(key.to_owned());
                    }
                }
            } else if let Some((file, _)) = call("\\@input") {
                self.add(Path::new(file), files, seen);
            } else if line.starts_with("\\gdef \\@abspage@last{") {
                self.last_page = line.to_owned();
            } else if ["\\@writefile", "\\abx@aux@read@bbl"].iter().any(|command| line.starts_with(command)) {
                // The table of contents and the like have their own files and are compared separately; these from
                // biblatex only signal whether to build again
            } else if line.starts_with("\\xdef \\mintedoldcachechecksum{") {
                // Only tells minted whether to tidy up its files at the end
            } else if ["\\abx@aux@cite{", "\\abx@aux@segm{"].iter().any(|command| line.starts_with(command)) {
                // Citing again has no effect
                if !self.rest.iter().any(|old| old == line) {
                    self.rest.push(line.to_owned());
                }
            } else {
                self.rest.push(without_line(line));
            }
        }
    }
}

/// The number as `cleveref` records it: `[last segment][preceding segments]full`, preceded by the type.
fn clever(number: &Number) -> Option<String> {
    let (last, parents) = number.split_last()?;
    Some(format!("[{last}][{}]{}", parents.join(","), number.join(".")))
}

/// Replaces the number at the end of a name with the new one, e.g. `section.2`.
fn anchor(old: &str, was: &Label, now: &Label) -> Option<String> {
    let tail = |label: &Label| {
        let number = label.number.as_ref()?;
        let placed: Vec<_> = label.place.iter().chain(number.last()).cloned().collect();
        Some([number.join("."), placed.join(".")])
    };
    let (was, now) = (tail(was)?, tail(now)?);
    // Try longer ones first: `2.1` also ends in `.1`
    let mut pairs: Vec<_> = was.iter().zip(&now).collect();
    pairs.sort_by_key(|(was, _)| std::cmp::Reverse(was.len()));
    pairs
        .into_iter()
        .find_map(|(was, now)| Some(format!("{}{now}", old.strip_suffix(was)?.strip_suffix('.')?.to_owned() + ".")))
}

impl Known {
    /// `files` are left over from the last pass, `scan` is the source at that time.
    pub fn new(scan: Option<Arc<Scan>>, job: &str, files: &HashMap<PathBuf, Vec<u8>>) -> Self {
        let text = |end: &str| String::from_utf8(files.get(Path::new(&format!("{job}.{end}")))?.clone()).ok();
        Self {
            state: State::read(job, files),
            scan,
            contents: text("toc"),
            bookmarks: text("out"),
            bibs: None,
            listed: false,
        }
    }

    /// The bibliography was just replaced; the body should show `bibs`.
    pub fn with_bibs(self, bibs: Option<BTreeMap<String, String>>) -> Self {
        Self { bibs, listed: true, ..self }
    }

    /// After the source changes to `new`.
    pub fn guess(&self, new: Option<&Scan>) -> Guess {
        let mut guess = Guess { state: self.state.clone(), contents: None, bookmarks: None };
        if let Some(bibs) = &self.bibs {
            guess.state.bibs.clone_from(bibs);
        }
        if self.listed {
            guess.state.guess_contexts();
        }
        let (Some(old), Some(new)) = (&self.scan, new) else { return guess };
        if **old == *new {
            return guess;
        }
        self.labels(old, new, &mut guess.state);
        guess.contents = self.contents(&old.headings, &new.headings).map(String::into_bytes);
        let bookmarks = self.bookmarks.as_ref();
        let bookmarks = bookmarks.and_then(|text| bookmarks::follow(text, &old.headings, &new.headings));
        guess.bookmarks = bookmarks.map(String::into_bytes);
        guess
    }

    fn number(&self, key: &str) -> Option<String> {
        Some(fields(self.state.labels.get(key)?)?.first()?.clone())
    }

    fn labels(&self, old: &Scan, new: &Scan, state: &mut State) {
        // Which kinds are counted correctly
        let mut good: HashMap<&(String, String), bool> = HashMap::new();
        for label in &old.labels {
            let Some(real) = self.number(&label.key) else { continue };
            let right = label.number.as_ref().is_some_and(|number| number.join(".") == real);
            *good.entry(&label.kind).or_insert(true) &= right;
        }
        let before: HashMap<_, _> = old.labels.iter().map(|label| (label.key.as_str(), label)).collect();
        let after: HashSet<_> = new.labels.iter().map(|label| label.key.as_str()).collect();
        for key in before.keys().filter(|key| !after.contains(*key)) {
            state.labels.remove(*key);
            state.labels.remove(&format!("{key}@cref"));
        }
        for (at, label) in new.labels.iter().enumerate() {
            if good.get(&label.kind) != Some(&true) {
                continue;
            }
            // Write a new label like the nearest one of the same kind
            let sample = before.get(label.key.as_str()).copied().filter(|_| self.state.labels.contains_key(&label.key));
            let near = |labels: &mut dyn Iterator<Item = &Label>| {
                labels
                    .filter_map(|label| before.get(label.key.as_str()).copied())
                    .find(|other| other.kind == label.kind && self.state.labels.contains_key(&other.key))
            };
            let is_new = sample.is_none();
            let sample = sample
                .or_else(|| near(&mut new.labels[..at].iter().rev()))
                .or_else(|| near(&mut new.labels[at..].iter()))
                .or_else(|| near(&mut old.labels.iter()));
            let Some(sample) = sample else { continue };
            // The title of the enclosing section, before and now
            let title =
                |scan: &Scan, label: &Label| Some(scan.headings.get(label.under.checked_sub(1)?)?.title.clone());
            let titles = title(old, sample).zip(title(new, label)).filter(|(_, now)| !now.contains('\\'));
            let renamed = titles.as_ref().is_some_and(|(was, now)| was != now);
            if !is_new && sample.number == label.number && sample.place == label.place && !renamed {
                continue;
            }
            // A new label's page and section title are the same as those of the nearest one before it in the same
            // section
            let mut before_it = new.labels[..at].iter().rev().take_while(|other| other.under == label.under);
            let neighbour = before_it.find(|other| state.labels.contains_key(&other.key)).filter(|_| is_new);
            let neighbour = neighbour.map(|other| other.key.clone());
            if let Some(value) = self.plain(sample, label, neighbour.as_deref(), titles, state) {
                state.labels.insert(label.key.clone(), value);
            }
            if let Some(value) = self.cref(sample, label, neighbour.as_deref(), state) {
                state.labels.insert(format!("{}@cref", label.key), value);
            }
        }
    }

    /// `{number}{page}`, followed by `{title}{destination}{}` with `hyperref`.
    fn plain(
        &self,
        sample: &Label,
        label: &Label,
        neighbour: Option<&str>,
        titles: Option<(String, String)>,
        state: &State,
    ) -> Option<String> {
        let mut value = fields(self.state.labels.get(&sample.key)?)?;
        *value.first_mut()? = label.number.as_ref()?.join(".");
        if let Some(place) = value.get_mut(3)
            && let Some(new) = anchor(place, sample, label)
        {
            *place = new;
        }
        if let (Some(title), Some((was, now))) = (value.get_mut(2), titles)
            && *title == was
        {
            *title = now;
        }
        if let Some(near) = neighbour.and_then(|key| fields(state.labels.get(key)?)) {
            // Theorems have their own title; equations and the like use the section's
            for at in [1, 2] {
                if let (Some(to), Some(from)) = (value.get_mut(at), near.get(at)) {
                    to.clone_from(from);
                }
            }
        }
        Some(join(&value))
    }

    fn cref(&self, sample: &Label, label: &Label, neighbour: Option<&str>, state: &State) -> Option<String> {
        let mut value = fields(self.state.labels.get(&format!("{}@cref", sample.key))?)?;
        let first = value.first_mut()?;
        let kind = first.strip_suffix(&clever(sample.number.as_ref()?)?)?;
        *first = format!("{kind}{}", clever(label.number.as_ref()?)?);
        if let Some(near) = neighbour.and_then(|key| fields(state.labels.get(&format!("{key}@cref"))?)) {
            value.get_mut(1)?.clone_from(near.get(1)?);
        }
        Some(join(&value))
    }

    /// The new table of contents. Every line in the old one must match an old heading, otherwise nothing is computed.
    fn contents(&self, old: &[Heading], new: &[Heading]) -> Option<String> {
        let contents = self.contents.as_ref()?;
        let lines: Vec<_> = contents.lines().filter(|line| line.starts_with("\\contentsline ")).collect();
        // There is something else in the table of contents, such as babel's language
        if lines.len() != contents.lines().filter(|line| !line.trim().is_empty()).count() {
            return None;
        }
        let level = |line: &str| {
            let name = braced(line.strip_prefix("\\contentsline ")?)?.0;
            LEVELS.iter().position(|level| *level == name)
        };
        let deepest = lines.iter().map(|line| level(line)).collect::<Option<Vec<_>>>()?.into_iter().max()?;
        let shown = |headings: &[Heading]| -> Vec<Heading> {
            headings.iter().filter(|heading| heading.level <= deepest).cloned().collect()
        };
        let (old, new) = (shown(old), shown(new));
        if old == new || old.len() != lines.len() {
            return None;
        }
        let row = |from: usize, to: &Heading| {
            let (was, line) = (&old[from], lines[from]);
            let (a, b) = (was.number.join("."), to.number.join("."));
            let line = line.replacen(&format!("{{{a}}}"), &format!("{{{b}}}"), 1);
            let name = LEVELS[was.level];
            let line = line.replace(&format!("{{{name}.{a}}}"), &format!("{{{name}.{b}}}"));
            if was.title == to.title {
                return Some(line);
            }
            let at = line.find(was.title.as_str()).filter(|_| !was.title.is_empty())?;
            Some(format!("{}{}{}", &line[..at], to.title, &line[at + was.title.len()..]))
        };
        for (heading, line) in old.iter().zip(&lines) {
            let found =
                level(line) == Some(heading.level) && line.contains(&format!("{{{}}}", heading.number.join(".")));
            if !found {
                return None;
            }
        }
        let page = |line: &str| Some(fields_of_contents(line)?.2);
        let (mut out, mut from) = (String::new(), 0);
        let mut last_page = page(lines[0])?;
        for heading in &new {
            let same = |other: &Heading| (other.level, &other.title) == (heading.level, &heading.title);
            let line = match (from..old.len()).find(|&at| same(&old[at])) {
                Some(at) => {
                    from = at + 1;
                    row(at, heading)?
                }
                None => {
                    let sample = (0..old.len()).rev().find(|&at| old[at].level == heading.level)?;
                    let line = row(sample, heading)?;
                    let (before, after, _) = fields_of_contents(&line)?;
                    format!("{before}{{{last_page}}}{after}")
                }
            };
            last_page = page(&line)?;
            out += &line;
            out.push('\n');
        }
        Some(out)
    }
}

/// A line of the table of contents: what comes before the page number, what comes after it, and the page number.
fn fields_of_contents(line: &str) -> Option<(String, String, String)> {
    let (_, rest) = braced(line.strip_prefix("\\contentsline ")?)?;
    let (_, rest) = braced(rest)?;
    let (page, after) = braced(rest)?;
    Some((line[..line.len() - rest.len()].to_owned(), after.to_owned(), page.to_owned()))
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use std::path::PathBuf;

    use super::{Known, State};

    fn guess(old: &str, new: &str, aux: &str, toc: &str) -> (Vec<String>, Option<String>) {
        let dir = tempfile::tempdir().unwrap();
        let main = dir.path().join("a.tex");
        let files = [("a.aux", aux), ("a.toc", toc)];
        let files: HashMap<_, _> =
            files.into_iter().map(|(name, text)| (PathBuf::from(name), text.as_bytes().to_vec())).collect();
        std::fs::write(&main, format!("\\documentclass{{article}}\\begin{{document}}{old}")).unwrap();
        let known = Known::new(crate::scan::scan(&main).map(std::sync::Arc::new), "a", &files);
        std::fs::write(&main, format!("\\documentclass{{article}}\\begin{{document}}{new}")).unwrap();
        let guess = known.guess(crate::scan::scan(&main).as_ref());
        let labels = guess.state.labels.into_iter().map(|(key, value)| format!("{key}{value}")).collect();
        (labels, guess.contents.map(|bytes| String::from_utf8(bytes).unwrap()))
    }

    #[test]
    fn bookmarks_do_not_depend_on_where_the_source_is() {
        let entry = |line: &str, file: &str, title: &str| {
            super::without_line(&format!(
                "\\BKM@entry{{id=1,dest={{73}},srcline={{{line}}},srcfile={{{file}}}}}{{{title}}}"
            ))
        };
        assert_eq!(entry("5", "2E2F", "41"), entry("78", "6F7574", "41"));
        assert_ne!(entry("5", "2E2F", "41"), entry("5", "2E2F", "42"));
        assert_eq!(super::without_line("\\relax srcline={1}"), "\\relax srcline={1}");
    }

    #[test]
    fn numbers_follow_the_source() {
        let e = |key: &str| format!("\\begin{{equation}}\\label{{{key}}}\\end{{equation}}");
        let aux = "\\newlabel{s}{{1}{1}{S}{section.1}{}}\n\\newlabel{a}{{1}{3}{S}{equation.1.1}{}}\n\
            \\newlabel{a@cref}{{[equation][1][]1}{[1][3][]3}}\n";
        let old = format!("\\section{{S}}\\label{{s}}{}", e("a"));
        let (labels, _) = guess(&old, &format!("\\section{{T}}{}{}", e("b"), old), aux, "");
        assert_eq!(labels[0], "a{2}{3}{S}{equation.2.2}{}");
        assert_eq!(labels[1], "a@cref{[equation][2][]2}{[1][3][]3}");
        assert_eq!(labels[2], "b{1}{3}{T}{equation.1.1}{}");
        assert_eq!(labels[4], "s{2}{1}{S}{section.2}{}");
        // Already counted wrong last time, so don't guess
        let odd = aux.replace("{{1}{3}", "{{7}{3}");
        let (labels, _) = guess(&old, &format!("{}{old}", e("b")), &odd, "");
        assert_eq!(labels[0], "a{7}{3}{S}{equation.1.1}{}");
        assert_eq!(labels.len(), 3);
    }

    #[test]
    fn contents_follow_the_source() {
        let toc = "\\contentsline {section}{\\numberline {1}One}{1}{section.1}%\n\
            \\contentsline {section}{\\numberline {2}Two}{5}{section.2}%\n";
        let (_, new) = guess("\\section{One}\\section{Two}", "\\section{One}\\section{New}\\section{Two}", "", toc);
        let expected = "\\contentsline {section}{\\numberline {1}One}{1}{section.1}%\n\
            \\contentsline {section}{\\numberline {2}New}{1}{section.2}%\n\
            \\contentsline {section}{\\numberline {3}Two}{5}{section.3}%\n";
        assert_eq!(new.as_deref(), Some(expected));
        assert_eq!(guess("\\section{Other}\\section{Two}\\section{x}", "\\section{Two}", "", toc).1, None);
    }

    #[test]
    fn tells_what_changed() {
        let read = |text: &str| State::read("a", &HashMap::from([(PathBuf::from("a.aux"), text.as_bytes().to_vec())]));
        let old =
            read("\\newlabel{a}{{1}{1}}\n\\newlabel{b}{{2}{1}}\n\\newlabel{c}{{3}{1}}\n\\gdef \\@abspage@last{1}\n");
        let mut new = read("\\newlabel{a}{{1}{2}}\n\\newlabel{b}{{#}{1}}\n\\gdef \\@abspage@last{2}\n");
        let changes = old.changes(&mut new).unwrap();
        assert_eq!(changes.keys, ["a", "c"]);
        assert!(changes.code.contains("\\gdef \\@abspage@last{2}") && !changes.code.contains('#'), "{}", changes.code);
        assert_eq!(new.labels["b"], "{2}{1}", "没法告诉引擎的，当作没有变");
        assert!(old.changes(&mut read("\\other{x}\n")).is_none());
    }

    #[test]
    fn citing_again_changes_nothing() {
        let read = |text: &str| State::read("a", &HashMap::from([(PathBuf::from("a.aux"), text.as_bytes().to_vec())]));
        assert_eq!(read("\\citation{x,y}\n"), read("\\citation{x}\n\\citation{y}\n\\citation{x}\n"));
        assert_ne!(read("\\citation{x,y}\n"), read("\\citation{y,x}\n"));
    }
}
