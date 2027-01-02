//! LaTeX: finds the main file and the engine. Building and reading logs are in `warmtex`, the PDF and its mapping to
//! the source in `foliosync`.

pub mod target;

use std::path::Path;

use overglyph_core::project::Engine;
pub use warmtex::{self, log, tidy};

/// Builds this file with this engine; if `None`, `latexmkrc` decides. The output folder is
/// the one it names, if any.
pub fn job(main: &Path, engine: Option<Engine>) -> warmtex::Job {
    let engine = engine.map(target::ours);
    warmtex::Job::new(main.to_owned(), engine).with_out(&warmtex::rc::out(main)).with_path(host::tools::path())
}
