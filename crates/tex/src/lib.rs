//! LaTeX: finds the main file and the engine. Building and reading logs are in `quicktex`, the PDF and its mapping to
//! the source in `quickfolio`.

pub mod target;

use std::path::Path;

use overglyph_core::project::Engine;
pub use quicktex::{self, log, tidy};

/// Builds this file with this engine; if `None`, `latexmkrc` decides. The output folder is
/// the one it names, if any.
pub fn job(main: &Path, engine: Option<Engine>) -> quicktex::Job {
    let engine = engine.map(target::ours);
    quicktex::Job::new(main.to_owned(), engine).with_out(&quicktex::rc::out(main)).with_path(host::tools::path())
}
