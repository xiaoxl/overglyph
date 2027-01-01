//! Programs other than the engine: bibliography and index.
//!
//! The first build is done by `latexmk`, which records which programs were used and what they read. After that, only
//! the programs whose input changed are run, in the same way `latexmk` does it.

use std::env;
use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use runner::process::{self, Cancel, Failure};

use crate::rc::Start;
use crate::{Job, PRIVATE};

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

    /// The file it makes.
    pub fn makes(self) -> &'static str {
        match self {
            Tool::Bibtex | Tool::Biber => "bbl",
            Tool::Makeindex => "ind",
        }
    }

    /// Runs it in the output folder and returns whether it succeeded.
    fn run(self, job: &Job, cancel: &Cancel) -> Result<bool, Failure> {
        let dir = std::path::absolute(job.main.parent().unwrap_or(Path::new(""))).map_err(Failure::Io)?;
        let stem = job.main.file_stem().unwrap_or_default().to_string_lossy();
        let mut command = job.command(self.program());
        let start = Start::of(job);
        command.envs(&start.env);
        match self {
            // It finds things in the output folder by itself
            Tool::Biber => {
                command.arg(job.inside(&format!("{stem}.bcf"))).current_dir(&dir);
            }
            // Older bibtex versions can't find the chapters' .aux files from another folder, and refuse to write there
            Tool::Bibtex => {
                command.arg(format!("{stem}.aux")).current_dir(job.folder());
                for name in ["BIBINPUTS", "BSTINPUTS"] {
                    command.env(name, search(&dir, start.var(name)));
                }
            }
            Tool::Makeindex => {
                command.args(["-o", &format!("{stem}.ind"), &format!("{stem}.idx")]).current_dir(job.folder());
                command.env("INDEXSTYLE", search(&dir, start.var("INDEXSTYLE")));
            }
        }
        Ok(process::run_paced(command, cancel)?.0)
    }
}

/// Searches `dir` first, then the original places; relative paths in those start from `dir`. An empty entry stands for
/// TeX's own places.
fn search(dir: &Path, old: Option<OsString>) -> OsString {
    let old = old.unwrap_or_default();
    let places = env::split_paths(&old).map(|path| if path.as_os_str().is_empty() { path } else { dir.join(path) });
    let all: Vec<PathBuf> = [dir.to_owned()].into_iter().chain(places).collect();
    let all = if old.is_empty() { vec![dir.to_owned(), PathBuf::new()] } else { all };
    env::join_paths(all).unwrap_or_else(|_| dir.into())
}

/// A file read by another program, and what it was like when it was read.
#[derive(Debug, Clone, PartialEq)]
struct Source {
    name: String,
    /// Seconds since 1970.
    time: f64,
    size: u64,
    /// Which program read it; `None` if it isn't one we can run.
    tool: Option<Tool>,
}

impl Source {
    fn now(&self, dir: &Path) -> Option<(f64, u64)> {
        let found = fs::metadata(dir.join(&self.name)).ok()?;
        Some((found.modified().ok()?.duration_since(UNIX_EPOCH).ok()?.as_secs_f64(), found.len()))
    }

    fn same(&self, dir: &Path) -> bool {
        // Some Perl versions only record whole seconds
        let near =
            |time: f64| (time - self.time).abs() < 0.01 || self.time == self.time.floor() && time.floor() == self.time;
        self.now(dir).is_some_and(|(time, size)| size == self.size && near(time))
    }
}

/// The programs this document uses, and the files they read, such as `.bib`.
#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct Others {
    tools: Vec<Tool>,
    sources: Vec<Source>,
}

impl Others {
    /// Looks at what `latexmk` recorded right after a build with it. `None` if there is no record.
    pub fn after_latexmk(job: &Job) -> Option<Self> {
        let record = job.folder().join(job.main.with_extension("fdb_latexmk").file_name()?);
        let stem = job.main.file_stem()?.to_str()?;
        Self::read(&String::from_utf8_lossy(&fs::read(record).ok()?), job.engine?.program(), job, stem)
    }

    fn read(record: &str, engine: &str, job: &Job, stem: &str) -> Option<Self> {
        let quoted = |line: &str| Some(line.split_once('"')?.1.split_once('"')?.0.to_owned());
        let (mut found, mut outside, mut any, mut tool) = (Self::default(), false, false, None);
        let own = if job.is_beside() { format!("{PRIVATE}/") } else { job.inside("") };
        for line in record.lines() {
            if line.starts_with('[') {
                any = true;
                // latexmk calls the pdfLaTeX step pdflatex, and the XeLaTeX one xelatex
                let rule = quoted(line)?;
                outside = rule != engine;
                tool = Tool::ALL.into_iter().find(|tool| {
                    let end = if *tool == Tool::Makeindex { ".idx" } else { "" };
                    rule == format!("{} {}", tool.program(), job.inside(&format!("{stem}{end}")))
                });
                found.tools.extend(tool);
            } else if line == "  (generated)" {
                // What it made, up to the next program
                outside = false;
            } else if outside && line.starts_with("  \"") {
                let name = quoted(line)?;
                // At the end is which program made it. Next to the main file, only this tells them from the user's
                let made = line.trim_end().strip_suffix('"').is_some_and(|line| !line.ends_with(" \""));
                let inside = name.trim_start_matches("./").starts_with(&own) || job.is_beside() && made;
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
        Some(job.private().join(format!("{}.last", job.main.file_stem()?.to_str()?)))
    }

    /// The results in the output folder are complete; records that so the next session can carry on from them. Written
    /// the same way as `latexmk` does.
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
                    let input = job.inside(&format!("{}{end}", stem.to_string_lossy()));
                    text += &format!("[\"{} {input}\"]\n", tool.program());
                }
                None => text += "[\"?\"]\n",
            }
            for Source { name, time, size, .. } in sources {
                text += &format!("  \"{name}\" {time} {size}\n");
            }
        }
        crate::claim::make(&job.private());
        // If it can't be written, never mind: next time will be a full build
        let _ = fs::write(path, text);
    }

    /// The results are no longer complete.
    pub fn forget(job: &Job) {
        if let Some(path) = Self::record(job) {
            let _ = fs::remove_file(path);
        }
    }

    /// Earlier versions kept the record among the results.
    pub fn adopt(job: &Job) {
        let old = job.main.file_stem().unwrap_or_default().to_string_lossy();
        let old = job.folder().join(format!("overglyph-{old}.last"));
        if let Some(path) = Self::record(job).filter(|path| old.is_file() && !path.exists()) {
            crate::claim::make(&job.private());
            let _ = fs::rename(old, path);
        }
    }

    /// What was recorded earlier; `None` if there is nothing, it is incomplete, or it is from a different engine.
    pub fn recall(job: &Job) -> Option<Self> {
        let text = fs::read_to_string(Self::record(job)?).ok()?;
        let engine = job.engine?.program();
        let whole = text.starts_with(&format!("[\"{engine}\"]\n")) && text.contains("\n[\"?\"]\n");
        Self::read(&text, engine, job, job.main.file_stem()?.to_str()?).filter(|_| whole)
    }

    /// The programs used.
    pub fn tools(&self) -> impl Iterator<Item = Tool> {
        self.tools.iter().copied()
    }

    pub fn has(&self, tool: Tool) -> bool {
        self.tools.contains(&tool)
    }

    /// The programs to run again because files they read changed. `None` if we don't know what to do.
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

    /// Runs the program and returns whether it succeeded.
    pub fn run(&mut self, tool: Tool, job: &Job, cancel: &Cancel) -> Result<bool, Failure> {
        let dir = job.main.parent().unwrap_or(Path::new(""));
        // It may change again while running, so look first
        for source in self.sources.iter_mut().filter(|source| source.tool == Some(tool)) {
            if let Some(now) = source.now(dir) {
                (source.time, source.size) = now;
            }
        }
        tool.run(job, cancel)
    }
}

/// The name of an engine's folder: the process and a number.
pub(crate) fn is_engine(name: &str) -> bool {
    let number = |part: &str| !part.is_empty() && part.bytes().all(|b| b.is_ascii_digit());
    name.split_once('-').is_some_and(|(process, count)| number(process) && number(count))
}

/// Cleans up folders left behind when another program ended abruptly; recent ones may be in use by another window.
pub(crate) fn sweep(folder: &Path, old: Duration) {
    let all = fs::read_dir(folder).into_iter().flatten().flatten();
    for entry in all.filter(|entry| is_engine(&entry.file_name().to_string_lossy())) {
        let time: Option<SystemTime> = entry.metadata().and_then(|data| data.modified()).ok();
        if time.and_then(|time| time.elapsed().ok()).is_some_and(|age| age > old) {
            let _ = fs::remove_dir_all(entry.path());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{Others, Source, Tool, is_engine, search};
    use crate::Job;

    #[test]
    fn finds_what_other_programs_read() {
        let record = "# Fdb version 4\n[\"bibtex out/a\"] 1 \"out/a.aux\"\n  \"./refs.bib\" 1 2 abc \"\"\n  \
            \"out/a.aux\" 1 2 abc \"lualatex\"\n  (generated)\n  \"out/a.bbl\"\n[\"lualatex\"] 1 \"a.tex\"\n  \
            \"a.tex\" 1 2 abc \"\"\n[\"xdvipdfmx\"] 1 \"a.xdv\"\n  \"b.png\" 3 4 abc \"\"\n";
        let source = |name: &str, time, size, tool| Source { name: name.to_owned(), time, size, tool };
        let sources = vec![source("./refs.bib", 1., 2, Some(Tool::Bibtex)), source("b.png", 3., 4, None)];
        let job = Job::new("d/a.tex".into(), None);
        let found = Some(Others { tools: vec![Tool::Bibtex], sources });
        assert_eq!(Others::read(record, "lualatex", &job, "a"), found);
        assert_eq!(Others::read(&record.replace("out/", ""), "lualatex", &job.clone().with_out("."), "a"), found);
        assert_eq!(Others::read("", "lualatex", &job, "a"), None);
        assert!(is_engine("12-0") && !is_engine("a-1") && !is_engine("main.last") && !is_engine("-1"));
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
