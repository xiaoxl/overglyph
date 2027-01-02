//! The parts of the editor that don't depend on the UI.

pub mod comment;
pub mod config;
pub mod file;
pub mod folder;
pub mod picture;
pub mod project;
pub mod recovery;
pub mod render;
pub mod search;
pub mod settings;

pub use warmtex_editing::{complete, language, outline, run};
