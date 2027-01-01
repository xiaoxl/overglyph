//! LaTeX: finds the main file and maps between source and PDF. Building and reading logs are in `quicktex`.

pub mod synctex;
pub mod target;

use std::path::Path;

use overglyph_core::project::Engine;
pub use quicktex::{self, log, tidy};

/// Builds this file with this engine; if `None`, `latexmkrc` decides. The output folder is
/// the one it names, if any.
pub fn job(main: &Path, engine: Option<Engine>) -> quicktex::Job {
    let engine = engine.map(|engine| match engine {
        Engine::LuaLatex => quicktex::Engine::LuaLatex,
        Engine::XeLatex => quicktex::Engine::XeLatex,
        Engine::PdfLatex => quicktex::Engine::PdfLatex,
    });
    quicktex::Job::new(main.to_owned(), engine).with_out(&quicktex::rc::out(main)).with_path(host::tools::path())
}
