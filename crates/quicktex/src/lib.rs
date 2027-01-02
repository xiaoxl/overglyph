//! A layer around LaTeX that makes repeated builds of the same document faster. It changes neither the engine nor the
//! packages; see `docs/QUICKTEX.md` for the design.
//!
//! To use it, give each document a [`Session`], and let a [`queue::Queue`] decide when to build. Between builds it has
//! an engine read the packages ahead of time and stand by (`standby`), and before a build it works out the numbers that
//! changed (`numbers`). Whenever it is unsure, it falls back to [`latexmk`].

mod bib;
mod bookmarks;
mod claim;
mod folders;
pub mod latexmk;
pub mod log;
mod naming;
pub mod notes;
mod numbers;
mod open;
mod outside;
pub mod queue;
pub mod rc;
mod scan;
mod session;
mod shell;
mod sketch;
mod standby;
mod stops;
pub mod target;
mod texts;

use std::ffi::OsString;
use std::path::{Component, Path, PathBuf};
use std::process::Command;

pub use folders::Folders;
pub use latexmk::Failure;
pub use naming::{Evidence, Kind, Named, NumberedHeading, Numbers};
pub use session::{Held, Keep, Mode, Refusal, Session, Unsaved};
pub use sketch::{Drawn, Sketch, Sketcher};
pub use standby::wait_ended;

/// Unless told otherwise, all files produced by a build go in this folder next to the main file.
pub const OUT: &str = "out";

/// What only concerns us goes in this folder inside the output folder. Programs that list files skip hidden ones.
const PRIVATE: &str = ".quicktex";

/// Which engine to use.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Engine {
    /// LuaLaTeX.
    LuaLatex,
    /// XeLaTeX.
    XeLatex,
    /// pdfLaTeX.
    PdfLatex,
}

impl Engine {
    /// The name of its program.
    pub fn program(self) -> &'static str {
        match self {
            Engine::LuaLatex => "lualatex",
            Engine::XeLatex => "xelatex",
            Engine::PdfLatex => "pdflatex",
        }
    }
}

/// How to build a document.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Job {
    /// The main file.
    pub main: PathBuf,
    /// If `None`, `latexmkrc` decides.
    pub engine: Option<Engine>,
    /// See [`out`](Self::out).
    out: String,
    /// See [`with_path`](Self::with_path).
    path: Option<OsString>,
}

impl Job {
    /// Output goes in [`OUT`].
    pub fn new(main: PathBuf, engine: Option<Engine>) -> Self {
        Self { main, engine, out: OUT.to_owned(), path: None }
    }

    /// Output goes in this folder instead, relative to the main file's folder; `.` is right next to the main file.
    pub fn with_out(self, out: &str) -> Self {
        let out = out.replace('\\', "/");
        let out = out.strip_prefix("./").unwrap_or(&out).trim_end_matches('/');
        Self { out: if out.is_empty() { "." } else { out }.to_owned(), ..self }
    }

    /// Finds TeX through this `PATH` instead of this program's own.
    pub fn with_path(self, path: Option<OsString>) -> Self {
        Self { path, ..self }
    }

    /// Where the files produced by a build go, relative to the main file's folder and separated by `/`; `.` if they go
    /// next to the main file.
    pub fn out(&self) -> &str {
        &self.out
    }

    /// The results are next to the main file, among the user's own files.
    fn is_beside(&self) -> bool {
        self.out == "."
    }

    /// A name in the output folder, relative to the main file's folder.
    fn inside(&self, name: &str) -> String {
        if self.is_beside() { name.to_owned() } else { format!("{}/{name}", self.out) }
    }

    /// Our own folder.
    fn private(&self) -> PathBuf {
        self.folder().join(PRIVATE)
    }

    /// Starts one of TeX's programs.
    fn command(&self, program: &str) -> Command {
        let mut command = Command::new(program);
        if let Some(path) = &self.path {
            command.env("PATH", path);
        }
        command
    }

    /// The output folder.
    pub fn folder(&self) -> PathBuf {
        if self.is_beside() {
            return self.main.parent().unwrap_or(Path::new("")).to_owned();
        }
        self.main.with_file_name(&self.out)
    }
}

/// The result of a build.
#[derive(Clone, Debug)]
pub struct Output {
    /// Whether it succeeded.
    pub ok: bool,
    /// Nothing newer will follow. If `false`, the numbers may still be wrong and the build is continuing.
    pub last: bool,
    /// The generated PDF; after an error it may be an old one, or missing.
    pub pdf: Option<PathBuf>,
    /// The log file.
    pub log: Option<PathBuf>,
    /// Errors and warnings.
    pub problems: Vec<log::Problem>,
    /// Why `latexmk` did a full build; `None`: the standby engine was used.
    pub why: Option<Why>,
}

/// Why a full build is needed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Why {
    /// The user asked for it.
    Asked,
    /// The first time.
    First,
    /// There is a `latexmkrc` we don't fully understand, or no engine was specified.
    Settings,
    /// The preamble or a file it reads changed, or the standby engine could no longer be used.
    Changed,
    /// A new error appeared and needs to be confirmed once.
    Error,
    /// A program we don't know was used, or the bibliography or index program failed.
    Tools,
    /// The last one was not finished.
    Unfinished,
    /// Another window or program has the standby engines for this document.
    Elsewhere,
}

/// Removes `.` from the path; relative paths are appended to `dir`.
pub fn tidy(dir: &Path, path: &str) -> PathBuf {
    dir.join(path).components().filter(|c| *c != Component::CurDir).collect()
}

#[cfg(test)]
mod tests {
    use super::Job;

    #[test]
    fn knows_where_things_go() {
        let job = |out: &str| Job::new("d/a.tex".into(), None).with_out(out);
        for (out, is, private) in [
            ("", ".", "d/.quicktex"),
            (".", ".", "d/.quicktex"),
            ("./", ".", "d/.quicktex"),
            ("./build/", "build", "d/build/.quicktex"),
            ("a\\b", "a/b", "d/a/b/.quicktex"),
        ] {
            assert_eq!((job(out).out(), job(out).private()), (is, private.into()), "{out}");
        }
        assert_eq!((job(".").inside("x"), job("b").inside("x")), ("x".to_owned(), "b/x".to_owned()));
    }
}
