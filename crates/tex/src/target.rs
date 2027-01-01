//! Which file to build, and with which engine.

use std::path::Path;

use overglyph_core::project::Engine;
use quicktex::target;
pub use quicktex::target::main_file;

/// See [`target::engine`].
pub fn engine(main: &Path, chosen: Option<Engine>, usual: Engine) -> Option<Engine> {
    target::engine(main, chosen.map(ours), ours(usual)).map(|engine| match engine {
        quicktex::Engine::LuaLatex => Engine::LuaLatex,
        quicktex::Engine::XeLatex => Engine::XeLatex,
        quicktex::Engine::PdfLatex => Engine::PdfLatex,
    })
}

pub(crate) fn ours(engine: Engine) -> quicktex::Engine {
    match engine {
        Engine::LuaLatex => quicktex::Engine::LuaLatex,
        Engine::XeLatex => quicktex::Engine::XeLatex,
        Engine::PdfLatex => quicktex::Engine::PdfLatex,
    }
}
