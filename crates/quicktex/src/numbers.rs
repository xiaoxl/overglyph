//! 编译之前先把编号算好。
//!
//! 上一遍的 `.aux` 是对的，扫出来的只用来找出**变了什么**。先用同样的规则数一遍上次的源码，和 `.aux` 对照：有一个
//! 对不上，那一类编号就都不猜，照旧用上一遍的。猜错了也没关系，排完以后会和真的 `.aux` 比较，不一样就再编译。

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use crate::scan::{self, Heading, LEVELS, Label, Number, Scan};

/// `.aux` 里影响下一遍的内容。
#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct State {
    /// 标签和它的值，写法和 `.aux` 里一样。
    labels: BTreeMap<String, String>,
    /// 引用过的文献，按第一次出现的顺序。再引用一次不影响参考文献。
    cited: Vec<String>,
    /// 一共几页的那一行。
    last_page: String,
    /// 其余的，照原样。
    rest: Vec<String>,
}

/// 上一遍的情况。
pub(crate) struct Known {
    state: State,
    scan: Option<Arc<Scan>>,
    contents: Option<String>,
}

/// 引擎读过 `.aux` 以后变了什么。
pub(crate) struct Changes {
    /// 交给引擎的 TeX 代码。
    pub code: String,
    /// 变了的标签，包括新加的和删掉的。
    pub keys: Vec<String>,
}

/// 这一遍应该是什么样子。
#[derive(Clone)]
pub(crate) struct Guess {
    pub state: State,
    /// 新的目录；没有变，或者不会算，就是 `None`。
    pub contents: Option<Vec<u8>>,
}

/// 开头是 `{…}` 时，拆成里面的和后面的。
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
    /// 真的编号，不含页码这些。
    pub fn numbers(&self) -> HashMap<String, String> {
        let number = |value: &String| Some(fields(value)?.first()?.clone());
        self.labels.iter().filter_map(|(key, value)| Some((key.clone(), number(value)?))).collect()
    }

    /// 从主文件的 `.aux` 开始，读 `files` 里所有用到的。
    pub fn read(job: &str, files: &HashMap<PathBuf, Vec<u8>>) -> Self {
        let (mut state, mut seen) = (Self::default(), HashSet::new());
        state.add(&PathBuf::from(format!("{job}.aux")), files, &mut seen);
        state
    }

    /// 引擎读的是 `self`，怎样让它知道 `now`。有的标签没法告诉它，`now` 里就改回它知道的。
    /// 标签以外的也变了就是 `None`。
    pub fn changes(&self, now: &mut State) -> Option<Changes> {
        if self.rest != now.rest {
            return None;
        }
        let mut changes = Changes { code: String::new(), keys: vec![] };
        let odd = |(key, value): &(&String, &String)| {
            // `#` 在定义里有别的意思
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
            // 标签删掉了，引用它的地方要显示成问号
            let name = format!("r@\\detokenize{{{key}}}");
            changes.code += &format!("\\global\\expandafter\\let\\csname {name}\\endcsname\\overglyphundefined%\n");
            changes.keys.push(key.clone());
        }
        if self.last_page != now.last_page {
            changes.code += &now.last_page;
            changes.code.push('\n');
        }
        if !changes.code.is_empty() {
            changes.code = format!("\\begingroup\\makeatletter\n{}\\endgroup\n", changes.code);
        }
        Some(changes)
    }

    /// 要由 BibTeX 这类程序处理的变了。
    pub fn needs_others(&self, now: &State) -> bool {
        self.cited != now.cited || self.rest != now.rest
    }

    fn add(&mut self, name: &Path, files: &HashMap<PathBuf, Vec<u8>>, seen: &mut HashSet<PathBuf>) {
        let Some(bytes) = files.get(name).filter(|_| seen.insert(name.to_owned())) else { return };
        let mut counters = false;
        for line in String::from_utf8_lossy(bytes).lines() {
            // 每一章结束时的计数，只有 \includeonly 跳过这一章时才用得到，跳过的也不会重写
            if counters || line.starts_with("\\@setckpt") {
                counters = line != "}";
                continue;
            }
            let call = |command: &str| line.strip_prefix(command).and_then(braced);
            if let Some((key, rest)) = call("\\newlabel")
                && let Some((value, "")) = braced(rest)
            {
                self.labels.insert(key.to_owned(), value.to_owned());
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
            } else if !line.starts_with("\\@writefile") {
                // 目录这类有自己的文件，另外比较
                self.rest.push(line.to_owned());
            }
        }
    }
}

/// `cleveref` 记的编号：`[最后一段][前面几段]完整的`，前面还有类型。
fn clever(number: &Number) -> Option<String> {
    let (last, parents) = number.split_last()?;
    Some(format!("[{last}][{}]{}", parents.join(","), number.join(".")))
}

/// 名字结尾的编号换成新的，例如 `section.2`。
fn anchor(old: &str, was: &Label, now: &Label) -> Option<String> {
    let tail = |label: &Label| {
        let number = label.number.as_ref()?;
        let placed: Vec<_> = label.place.iter().chain(number.last()).cloned().collect();
        Some([number.join("."), placed.join(".")])
    };
    let (was, now) = (tail(was)?, tail(now)?);
    // 长的先试：`2.1` 也是以 `.1` 结尾的
    let mut pairs: Vec<_> = was.iter().zip(&now).collect();
    pairs.sort_by_key(|(was, _)| std::cmp::Reverse(was.len()));
    pairs
        .into_iter()
        .find_map(|(was, now)| Some(format!("{}{now}", old.strip_suffix(was)?.strip_suffix('.')?.to_owned() + ".")))
}

impl Known {
    /// `files` 是上一遍留下来的，`scan` 是那时候的源码。
    pub fn new(scan: Option<Arc<Scan>>, job: &str, files: &HashMap<PathBuf, Vec<u8>>) -> Self {
        let contents = files.get(Path::new(&format!("{job}.toc")));
        Self {
            state: State::read(job, files),
            scan,
            contents: contents.and_then(|bytes| String::from_utf8(bytes.clone()).ok()),
        }
    }

    /// 源码改成现在这样以后。
    pub fn guess(&self, main: &Path) -> Guess {
        let mut guess = Guess { state: self.state.clone(), contents: None };
        let (Some(old), Some(new)) = (&self.scan, scan::scan(main)) else { return guess };
        if **old == new {
            return guess;
        }
        self.labels(old, &new, &mut guess.state);
        guess.contents = self.contents(&old.headings, &new.headings).map(String::into_bytes);
        guess
    }

    fn number(&self, key: &str) -> Option<String> {
        Some(fields(self.state.labels.get(key)?)?.first()?.clone())
    }

    fn labels(&self, old: &Scan, new: &Scan, state: &mut State) {
        // 哪几类数得对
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
            // 新的标签照着最近的同一类写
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
            if !is_new && sample.number == label.number && sample.place == label.place {
                continue;
            }
            // 新标签的页码和小节名，跟同一节里前面最近的一样
            let mut before_it = new.labels[..at].iter().rev().take_while(|other| other.under == label.under);
            let neighbour = before_it.find(|other| state.labels.contains_key(&other.key)).filter(|_| is_new);
            let neighbour = neighbour.map(|other| other.key.clone());
            if let Some(value) = self.plain(sample, label, neighbour.as_deref(), state) {
                state.labels.insert(label.key.clone(), value);
            }
            if let Some(value) = self.cref(sample, label, neighbour.as_deref(), state) {
                state.labels.insert(format!("{}@cref", label.key), value);
            }
        }
    }

    /// `{编号}{页码}`，有 `hyperref` 时后面还有 `{标题}{位置}{}`。
    fn plain(&self, sample: &Label, label: &Label, neighbour: Option<&str>, state: &State) -> Option<String> {
        let mut value = fields(self.state.labels.get(&sample.key)?)?;
        *value.first_mut()? = label.number.as_ref()?.join(".");
        if let Some(place) = value.get_mut(3)
            && let Some(new) = anchor(place, sample, label)
        {
            *place = new;
        }
        if let Some(near) = neighbour.and_then(|key| fields(state.labels.get(key)?)) {
            // 定理有自己的标题，公式这类用小节的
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

    /// 新的目录。旧的目录里每一行都要和旧的标题对得上，不然就不算。
    fn contents(&self, old: &[Heading], new: &[Heading]) -> Option<String> {
        let contents = self.contents.as_ref()?;
        let lines: Vec<_> = contents.lines().filter(|line| line.starts_with("\\contentsline ")).collect();
        // 目录里有别的东西，例如 babel 的语言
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

/// 目录的一行：页码以前的、以后的、页码。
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
        let guess = known.guess(&main);
        let labels = guess.state.labels.into_iter().map(|(key, value)| format!("{key}{value}")).collect();
        (labels, guess.contents.map(|bytes| String::from_utf8(bytes).unwrap()))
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
        assert_eq!(labels[2], "b{1}{3}{S}{equation.1.1}{}");
        assert_eq!(labels[4], "s{2}{1}{S}{section.2}{}");
        // 上次就数不对的，不猜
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
        assert!(old.changes(&mut read("\\bibcite{x}{1}\n")).is_none());
    }

    #[test]
    fn citing_again_changes_nothing() {
        let read = |text: &str| State::read("a", &HashMap::from([(PathBuf::from("a.aux"), text.as_bytes().to_vec())]));
        assert_eq!(read("\\citation{x,y}\n"), read("\\citation{x}\n\\citation{y}\n\\citation{x}\n"));
        assert_ne!(read("\\citation{x,y}\n"), read("\\citation{y,x}\n"));
    }
}
