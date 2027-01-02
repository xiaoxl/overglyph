//! What is said between the editor and [`serve`](crate::serve).
//!
//! Every message is a JSON object on one line. Paths are absolute, lines count from 1, times are in seconds. Unknown
//! fields are ignored, so either side can be newer than the other.

use std::path::{Path, PathBuf};

use quicktex::log::{Level, Problem};
use quicktex::queue::{Waiting, What};
use quicktex::{Engine, Held, Why};
use serde::{Deserialize, Serialize};

use crate::quarto::Wanted;

/// From the editor, such as `{"saved":{"path":"/d/main.tex"}}`.
#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Request {
    /// How to do things from now on. Replaces all earlier settings.
    Settings(Settings),
    /// The user typed: this is the whole text now, not saved yet.
    Changed {
        #[serde(flatten)]
        place: Place,
        text: String,
    },
    /// What is on disk counts again: the file was closed, or reverted.
    Discarded { path: PathBuf },
    /// The file was saved. Builds, unless it was saved automatically.
    Saved {
        #[serde(flatten)]
        place: Place,
        #[serde(default)]
        auto: bool,
    },
    /// The user asks for a build. `full`: by `latexmk` from start to end.
    Build {
        #[serde(flatten)]
        place: Place,
        #[serde(default)]
        full: bool,
    },
    /// Stop building.
    Stop {},
    /// A stand-in asks for what Quarto wants. The answer is [`Event::Typeset`].
    Typeset {
        /// Given back with the answer.
        id: u64,
        #[serde(flatten)]
        wanted: Wanted,
    },
    /// Say what was done lately and why, for reporting a problem.
    Report {},
}

/// Where the user is.
#[derive(Clone, Debug, Deserialize)]
pub struct Place {
    /// The file being written.
    pub path: PathBuf,
    /// The project folder, to look for the main file in.
    pub root: Option<PathBuf>,
    /// The main file, if the user chose one.
    pub main: Option<PathBuf>,
}

/// See [`Request::Settings`].
#[derive(Clone, Debug, Deserialize)]
#[serde(default)]
pub struct Settings {
    /// The engine, unless the document or a `latexmkrc` names one.
    engine: Name,
    /// Where results go, relative to the main file's folder, unless a `latexmkrc` says so.
    pub out: String,
    /// The folder with TeX's programs; looked for in `PATH` if empty.
    pub tex: String,
    /// A folder for what only this program needs. Without it, Quarto documents aren't updated while typing.
    pub cache: Option<PathBuf>,
    /// Update the PDF while typing.
    pub live: bool,
    /// Have engines stand by. Without them, nothing is faster and nothing is updated while typing.
    pub standby: bool,
    /// One more that stands by close to where the user writes.
    pub standby_edit: bool,
    /// One more for saving while the machine is busy.
    pub standby_save: bool,
    /// They end when not used for this many minutes.
    pub standby_minutes: u32,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            engine: Name::Pdf,
            out: ".".to_owned(),
            tex: String::new(),
            cache: None,
            live: true,
            standby: true,
            standby_edit: true,
            standby_save: true,
            standby_minutes: 10,
        }
    }
}

impl Settings {
    pub fn engine(&self) -> Engine {
        match self.engine {
            Name::Lua => Engine::LuaLatex,
            Name::Xe => Engine::XeLatex,
            Name::Pdf => Engine::PdfLatex,
        }
    }
}

#[derive(Clone, Copy, Debug, Deserialize)]
enum Name {
    #[serde(rename = "lualatex")]
    Lua,
    #[serde(rename = "xelatex")]
    Xe,
    #[serde(rename = "pdflatex")]
    Pdf,
}

/// To the editor, such as `{"event":"started","main":"/d/main.tex","live":false}`.
#[derive(Debug, Serialize)]
#[serde(rename_all = "snake_case", tag = "event")]
pub enum Event<'a> {
    /// The first message.
    Ready { version: &'a str },
    /// `live`: what is being typeset is not saved yet.
    Started { main: &'a Path, live: bool },
    /// It takes longer than usual. With `what` missing, that is over.
    Waiting {
        what: Option<&'static str>,
        #[serde(skip_serializing_if = "Option::is_none")]
        seconds: Option<f64>,
        busy: bool,
    },
    /// A result. Unless it is the `last` one, the numbers may still be wrong and another one follows.
    Result {
        main: &'a Path,
        live: bool,
        ok: bool,
        last: bool,
        /// After an error it may be an old one, or missing.
        pdf: Option<&'a Path>,
        log: Option<&'a Path>,
        problems: Vec<Fault<'a>>,
        seconds: f64,
        /// Why `latexmk` did it all; missing if it was fast.
        why: Option<&'static str>,
        /// How long it usually takes, if this was much slower because the machine is busy.
        usual: Option<f64>,
    },
    /// Half-written, so the last result stays. Without `file`, we can't say where.
    Held {
        main: &'a Path,
        file: Option<&'a Path>,
        line: Option<usize>,
        /// What is not closed.
        open: Option<&'a str>,
        message: Option<&'a str>,
    },
    /// Nothing is updated while typing, and this is why. `file` and `line`: because of this line in a `latexmkrc`.
    Off {
        main: Option<&'a Path>,
        why: &'static str,
        #[serde(skip_serializing_if = "Option::is_none")]
        file: Option<&'a Path>,
        #[serde(skip_serializing_if = "Option::is_none")]
        line: Option<usize>,
    },
    /// A build couldn't be done at all. `why`: `no_main`, `no_latexmk`, `no_perl`, `request` or `other`.
    Failed { why: &'static str, message: &'a str },
    /// The answer to [`Request::Typeset`]; if not `done`, the real engine has to do it.
    Typeset {
        id: u64,
        done: bool,
        /// Quarto only ran the engine once more for the same render, so there is nothing new.
        again: bool,
        /// What was rendered.
        document: Option<&'a Path>,
        /// A copy of the PDF that stays where it is. Next to it is the SyncTeX, and in a `.lines.json` which lines of
        /// the document it stands for.
        pdf: Option<&'a Path>,
        seconds: f64,
        why: Option<&'static str>,
    },
    /// Nothing is being done any more.
    Idle,
    /// The answer to [`Request::Report`].
    Report { text: &'a str },
}

/// A problem in the document.
#[derive(Debug, Serialize)]
pub struct Fault<'a> {
    level: &'static str,
    message: &'a str,
    file: Option<&'a Path>,
    line: Option<usize>,
}

impl<'a> From<&'a Problem> for Fault<'a> {
    fn from(problem: &'a Problem) -> Self {
        let level = match problem.level {
            Level::Error => "error",
            Level::Warning => "warning",
            Level::Layout => "layout",
        };
        Self { level, message: &problem.message, file: problem.file.as_deref(), line: problem.line }
    }
}

impl<'a> Event<'a> {
    pub fn waiting(waiting: Option<Waiting>) -> Self {
        let what = waiting.as_ref().map(|waiting| match waiting.what {
            What::Rest => "rest",
            What::Saved => "saved",
            What::Typing => "typing",
            What::Engine => "engine",
            What::Update => "update",
        });
        let seconds = waiting.as_ref().map(|waiting| waiting.time.as_secs_f64());
        Self::Waiting { what, seconds, busy: waiting.is_some_and(|waiting| waiting.busy) }
    }

    pub fn held(main: &'a Path, held: Option<&'a Held>) -> Self {
        Self::Held {
            main,
            file: held.map(|held| held.file.as_path()),
            line: held.map(|held| held.line),
            open: held.and_then(|held| held.open.as_deref()),
            message: held.map(|held| held.message.as_str()).filter(|message| !message.is_empty()),
        }
    }
}

pub fn why(why: Why) -> &'static str {
    match why {
        Why::Asked => "asked",
        Why::First => "first",
        Why::Settings => "settings",
        Why::Changed => "changed",
        Why::Error => "error",
        Why::Tools => "tools",
        Why::Unfinished => "unfinished",
        Why::Elsewhere => "elsewhere",
    }
}
