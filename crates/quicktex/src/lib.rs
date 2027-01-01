//! A layer around LaTeX that makes repeated builds of the same document faster. It changes neither the engine nor the
//! packages; see `docs/QUICKTEX.md` for the design.
//!
//! To use it, give each document a [`Session`], and let a [`queue::Queue`] decide when to build. Between builds it has an engine read the packages ahead of time and
//! stand by (`standby`), and before a build it works out the numbers that changed (`numbers`). Whenever it is unsure,
//! it falls back to [`latexmk`].

mod bib;
mod bookmarks;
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
mod texts;

use std::path::{Component, Path, PathBuf};

pub use folders::Folders;
pub use latexmk::Failure;
pub use naming::{Evidence, Kind, Named, NumberedHeading, Numbers};
pub use session::{Held, Keep, Mode, Refusal, Session, Unsaved};
pub use sketch::{Drawn, Sketch, Sketcher};

/// Unless told otherwise, all files produced by a build go in this folder next to the main file.
pub const OUT: &str = "out";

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
    fn program(self) -> &'static str {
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
    /// Where the files produced by a build go, relative to the main file's folder and separated by `/`.
    pub out: String,
}

impl Job {
    /// Output goes in [`OUT`].
    pub fn new(main: PathBuf, engine: Option<Engine>) -> Self {
        Self { main, engine, out: OUT.to_owned() }
    }

    /// The output folder.
    pub fn folder(&self) -> PathBuf {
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
}

/// Removes `.` from the path; relative paths are appended to `dir`.
pub fn tidy(dir: &Path, path: &str) -> PathBuf {
    dir.join(path).components().filter(|c| *c != Component::CurDir).collect()
}
