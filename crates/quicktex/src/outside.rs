//! 引擎以外的程序：参考文献和索引。
//!
//! 第一次由 `latexmk` 编译，它记下了用过哪些程序、它们读了什么。以后哪个的输入变了就只运行哪个，运行的办法和
//! `latexmk` 一样。

use std::env;
use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use host::process::{self, Cancel, Failure};
use host::tools;

use crate::Job;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Tool {
    Bibtex,
    Biber,
    Makeindex,
}

impl Tool {
    const ALL: [Tool; 3] = [Tool::Bibtex, Tool::Biber, Tool::Makeindex];

    fn program(self) -> &'static str {
        match self {
            Tool::Bibtex => "bibtex",
            Tool::Biber => "biber",
            Tool::Makeindex => "makeindex",
        }
    }

    /// 它做出来的文件。
    pub fn makes(self) -> &'static str {
        match self {
            Tool::Bibtex | Tool::Biber => "bbl",
            Tool::Makeindex => "ind",
        }
    }

    /// 在输出文件夹里运行它，返回成功了没有。
    fn run(self, job: &Job, cancel: &Cancel) -> Result<bool, Failure> {
        let dir = std::path::absolute(job.main.parent().unwrap_or(Path::new(""))).map_err(Failure::Io)?;
        let stem = job.main.file_stem().unwrap_or_default().to_string_lossy();
        let mut command = tools::command(self.program());
        match self {
            // 它自己找得到输出文件夹里的东西
            Tool::Biber => {
                command.arg(format!("{}/{stem}.bcf", job.out)).current_dir(&dir);
            }
            // 旧的 bibtex 在别的文件夹里找不到各章的 .aux，而且不肯往那里写
            Tool::Bibtex => {
                command.arg(format!("{stem}.aux")).current_dir(dir.join(&job.out));
                for name in ["BIBINPUTS", "BSTINPUTS"] {
                    command.env(name, search(&dir, env::var_os(name)));
                }
            }
            Tool::Makeindex => {
                command.args(["-o", &format!("{stem}.ind"), &format!("{stem}.idx")]).current_dir(dir.join(&job.out));
                command.env("INDEXSTYLE", search(&dir, env::var_os("INDEXSTYLE")));
            }
        }
        Ok(process::run_paced(command, cancel)?.0)
    }
}

/// 先在 `dir` 里找，然后是原来的；原来的里面相对的路径从 `dir` 算起。空的一项是 TeX 自己的地方。
fn search(dir: &Path, old: Option<OsString>) -> OsString {
    let old = old.unwrap_or_default();
    let places = env::split_paths(&old).map(|path| if path.as_os_str().is_empty() { path } else { dir.join(path) });
    let all: Vec<PathBuf> = [dir.to_owned()].into_iter().chain(places).collect();
    let all = if old.is_empty() { vec![dir.to_owned(), PathBuf::new()] } else { all };
    env::join_paths(all).unwrap_or_else(|_| dir.into())
}

/// 别的程序读过的文件，和它读的时候的样子。
#[derive(Debug, Clone, PartialEq)]
struct Source {
    name: String,
    /// 1970 年以来的秒数。
    time: f64,
    size: u64,
    /// 哪个程序读的；不是我们会运行的就是 `None`。
    tool: Option<Tool>,
}

impl Source {
    fn now(&self, dir: &Path) -> Option<(f64, u64)> {
        let found = fs::metadata(dir.join(&self.name)).ok()?;
        Some((found.modified().ok()?.duration_since(UNIX_EPOCH).ok()?.as_secs_f64(), found.len()))
    }

    fn same(&self, dir: &Path) -> bool {
        // 有的 Perl 只记到秒
        let near =
            |time: f64| (time - self.time).abs() < 0.01 || self.time == self.time.floor() && time.floor() == self.time;
        self.now(dir).is_some_and(|(time, size)| size == self.size && near(time))
    }
}

/// 这份文档用到的程序，和它们读的文件，例如 `.bib`。
#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct Others {
    tools: Vec<Tool>,
    sources: Vec<Source>,
}

impl Others {
    /// 刚用 `latexmk` 编译完，看它记下了什么。没有记录就是 `None`。
    pub fn after_latexmk(job: &Job) -> Option<Self> {
        let record = job.folder().join(job.main.with_extension("fdb_latexmk").file_name()?);
        let stem = job.main.file_stem()?.to_str()?;
        Self::read(&String::from_utf8_lossy(&fs::read(record).ok()?), job.engine?.program(), &job.out, stem)
    }

    fn read(record: &str, engine: &str, out: &str, stem: &str) -> Option<Self> {
        let quoted = |line: &str| Some(line.split_once('"')?.1.split_once('"')?.0.to_owned());
        let (mut found, mut outside, mut any, mut tool) = (Self::default(), false, false, None);
        for line in record.lines() {
            if line.starts_with('[') {
                any = true;
                // latexmk 把 pdfLaTeX 那一步叫作 pdflatex，XeLaTeX 的叫 xelatex
                let rule = quoted(line)?;
                outside = rule != engine;
                tool = Tool::ALL.into_iter().find(|tool| {
                    let end = if *tool == Tool::Makeindex { ".idx" } else { "" };
                    rule == format!("{} {out}/{stem}{end}", tool.program())
                });
                found.tools.extend(tool);
            } else if outside && line.starts_with("  \"") {
                let name = quoted(line)?;
                let inside = name.trim_start_matches("./").starts_with(&format!("{out}/"));
                if !inside && !line.trim_end().ends_with(')') {
                    let mut rest = line.trim_start()[name.len() + 2..].split_whitespace();
                    let (time, size) = (rest.next()?.parse().ok()?, rest.next()?.parse().ok()?);
                    found.sources.push(Source { name, time, size, tool });
                }
            }
        }
        any.then_some(found)
    }

    fn record(job: &Job) -> Option<PathBuf> {
        Some(job.folder().join(format!("overglyph-{}.last", job.main.file_stem()?.to_str()?)))
    }

    /// 输出文件夹里的结果是完整的，记下来，下次打开还能接着用。写法跟 `latexmk` 的一样。
    pub fn remember(&self, job: &Job) {
        let (Some(path), Some(engine), Some(stem)) = (Self::record(job), job.engine, job.main.file_stem()) else {
            return;
        };
        let mut text = format!("[\"{}\"]\n", engine.program());
        for tool in Tool::ALL.into_iter().map(Some).chain([None]) {
            let sources = self.sources.iter().filter(|source| source.tool == tool);
            match tool {
                Some(tool) if !self.has(tool) => continue,
                Some(tool) => {
                    let end = if tool == Tool::Makeindex { ".idx" } else { "" };
                    text += &format!("[\"{} {}/{}{end}\"]\n", tool.program(), job.out, stem.to_string_lossy());
                }
                None => text += "[\"?\"]\n",
            }
            for Source { name, time, size, .. } in sources {
                text += &format!("  \"{name}\" {time} {size}\n");
            }
        }
        // 写不了就算了，下次完整地编译
        let _ = fs::write(path, text);
    }

    /// 结果不完整了。
    pub fn forget(job: &Job) {
        if let Some(path) = Self::record(job) {
            let _ = fs::remove_file(path);
        }
    }

    /// 以前记下的；没有、不完整，或者是别的引擎的，就是 `None`。
    pub fn recall(job: &Job) -> Option<Self> {
        let text = fs::read_to_string(Self::record(job)?).ok()?;
        let engine = job.engine?.program();
        let whole = text.starts_with(&format!("[\"{engine}\"]\n")) && text.contains("\n[\"?\"]\n");
        Self::read(&text, engine, &job.out, job.main.file_stem()?.to_str()?).filter(|_| whole)
    }

    /// 用过的程序。
    pub fn tools(&self) -> impl Iterator<Item = Tool> {
        self.tools.iter().copied()
    }

    pub fn has(&self, tool: Tool) -> bool {
        self.tools.contains(&tool)
    }

    /// 读的文件变了，要重新运行的。不知道该怎么办就是 `None`。
    pub fn stale(&self, job: &Job) -> Option<Vec<Tool>> {
        let dir = job.main.parent()?;
        let mut stale = vec![];
        for source in self.sources.iter().filter(|source| !source.same(dir)) {
            let tool = source.tool.filter(|_| dir.join(&source.name).is_file())?;
            if !stale.contains(&tool) {
                stale.push(tool);
            }
        }
        Some(stale)
    }

    /// 运行这个程序，返回成功了没有。
    pub fn run(&mut self, tool: Tool, job: &Job, cancel: &Cancel) -> Result<bool, Failure> {
        let dir = job.main.parent().unwrap_or(Path::new(""));
        // 运行的时候可能又改了，所以先看
        for source in self.sources.iter_mut().filter(|source| source.tool == Some(tool)) {
            if let Some(now) = source.now(dir) {
                (source.time, source.size) = now;
            }
        }
        tool.run(job, cancel)
    }
}

/// 清掉别的程序突然结束时留下的文件夹；新的可能是别的窗口正在用的。
pub(crate) fn sweep(folder: &Path, old: Duration) {
    for entry in fs::read_dir(folder).into_iter().flatten().flatten() {
        let time: Option<SystemTime> = entry.metadata().and_then(|data| data.modified()).ok();
        if time.and_then(|time| time.elapsed().ok()).is_some_and(|age| age > old) {
            let _ = fs::remove_dir_all(entry.path());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{Others, Source, Tool, search};

    #[test]
    fn finds_what_other_programs_read() {
        let record = "# Fdb version 4\n[\"bibtex out/a\"] 1 \"out/a.aux\"\n  \"./refs.bib\" 1 2 abc \"\"\n  \
            \"out/a.aux\" 1 2 abc \"lualatex\"\n  (generated)\n  \"out/a.bbl\"\n[\"lualatex\"] 1 \"a.tex\"\n  \
            \"a.tex\" 1 2 abc \"\"\n[\"xdvipdfmx\"] 1 \"a.xdv\"\n  \"b.png\" 3 4 abc \"\"\n";
        let source = |name: &str, time, size, tool| Source { name: name.to_owned(), time, size, tool };
        let sources = vec![source("./refs.bib", 1., 2, Some(Tool::Bibtex)), source("b.png", 3., 4, None)];
        assert_eq!(Others::read(record, "lualatex", "out", "a"), Some(Others { tools: vec![Tool::Bibtex], sources }));
        assert_eq!(Others::read("", "lualatex", "out", "a"), None);
    }

    #[test]
    fn searches_the_project_first() {
        let dir = std::env::temp_dir();
        let places = |old: Option<&str>| {
            let all = search(&dir, old.map(Into::into));
            std::env::split_paths(&all).collect::<Vec<_>>()
        };
        assert_eq!(places(None), [dir.clone(), "".into()]);
        assert_eq!(places(Some("bib")), [dir.clone(), dir.join("bib")]);
    }
}
