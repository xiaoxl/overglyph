//! Which file to build, and with which engine.

use std::path::Path;

use overglyph_core::project::Engine;
use warmtex::target;
pub use warmtex::target::main_file;

/// See [`target::engine`].
pub fn engine(main: &Path, chosen: Option<Engine>, usual: Engine) -> Option<Engine> {
    target::engine(main, chosen.map(ours), ours(usual)).map(|engine| match engine {
        warmtex::Engine::LuaLatex => Engine::LuaLatex,
        warmtex::Engine::XeLatex => Engine::XeLatex,
        warmtex::Engine::PdfLatex => Engine::PdfLatex,
    })
}

pub(crate) fn ours(engine: Engine) -> warmtex::Engine {
    match engine {
        Engine::LuaLatex => warmtex::Engine::LuaLatex,
        Engine::XeLatex => warmtex::Engine::XeLatex,
        Engine::PdfLatex => warmtex::Engine::PdfLatex,
    }
}
