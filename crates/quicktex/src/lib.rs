//! 加在 LaTeX 外面的一层，让反复编译同一份文档更快。不改引擎，也不改宏包，设计见 `docs/QUICKTEX.md`。
//!
//! 用的时候给每份文档一个 [`Session`]。它在两次编译之间让引擎提前读好宏包等着（`standby`），编译之前先把变了的编号
//! 算好（`numbers`），拿不准时一律回到 [`latexmk`]。

mod bib;
mod bookmarks;
pub mod latexmk;
pub mod log;
mod naming;
pub mod notes;
mod numbers;
mod open;
mod outside;
mod scan;
mod session;
mod standby;
mod stops;
mod texts;

use std::path::{Component, Path, PathBuf};

pub use latexmk::Failure;
pub use naming::{Evidence, Kind, Named, NumberedHeading, Numbers};
pub use session::{Held, Mode, Session, Unsaved};

/// 没有另外说的话，编译产生的文件都放在主文件旁边的这个文件夹里。
pub const OUT: &str = "out";

/// 用哪个引擎。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Engine {
    /// LuaLaTeX。
    LuaLatex,
    /// XeLaTeX。
    XeLatex,
    /// pdfLaTeX。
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

/// 怎么编译一份文档。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Job {
    /// 主文件。
    pub main: PathBuf,
    /// `None` 时由 `latexmkrc` 决定。
    pub engine: Option<Engine>,
    /// 编译产生的文件放在哪里，从主文件所在的文件夹算起，用 `/` 分开。
    pub out: String,
}

impl Job {
    /// 输出放在 [`OUT`] 里。
    pub fn new(main: PathBuf, engine: Option<Engine>) -> Self {
        Self { main, engine, out: OUT.to_owned() }
    }

    /// 输出文件夹。
    pub fn folder(&self) -> PathBuf {
        self.main.with_file_name(&self.out)
    }
}

/// 编译的结果。
#[derive(Clone, Debug)]
pub struct Output {
    /// 成功了。
    pub ok: bool,
    /// 不会再有新的了。`false` 时编号可能还不对，正在接着编译。
    pub last: bool,
    /// 生成的 PDF；出错时可能是旧的，或者没有。
    pub pdf: Option<PathBuf>,
    /// 日志文件。
    pub log: Option<PathBuf>,
    /// 错误和警告。
    pub problems: Vec<log::Problem>,
    /// 为什么用了 `latexmk` 完整地编译；`None`：用的是等着的引擎。
    pub why: Option<Why>,
}

/// 为什么要完整地编译。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Why {
    /// 用户要的。
    Asked,
    /// 第一次。
    First,
    /// 有 `latexmkrc`，或者没有说用哪个引擎。
    Settings,
    /// 导言区或它读的文件变了，或者等着的引擎用不上了。
    Changed,
    /// 出现了新的错误，要确认一次。
    Error,
    /// 用了我们不认识的程序，或者参考文献、索引的程序出错了。
    Tools,
    /// 上次没有做完。
    Unfinished,
}

/// 去掉路径里的 `.`，相对路径接在 `dir` 后面。
pub fn tidy(dir: &Path, path: &str) -> PathBuf {
    dir.join(path).components().filter(|c| *c != Component::CurDir).collect()
}
