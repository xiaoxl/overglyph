//! LaTeX：找主文件、在源码和 PDF 之间定位。编译和读日志在 `quicktex`。

pub mod synctex;
pub mod target;

use std::path::Path;

use overglyph_core::project::Engine;
pub use quicktex::{self, log, tidy};

/// 用这个引擎编译这个文件；`None` 时由 `latexmkrc` 决定。
pub fn job(main: &Path, engine: Option<Engine>) -> quicktex::Job {
    let engine = engine.map(|engine| match engine {
        Engine::LuaLatex => quicktex::Engine::LuaLatex,
        Engine::XeLatex => quicktex::Engine::XeLatex,
        Engine::PdfLatex => quicktex::Engine::PdfLatex,
    });
    quicktex::Job { main: main.to_owned(), engine }
}
