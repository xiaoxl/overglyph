//! Terminal: finds the local R, Python and shells, runs them, and keeps track of what is on the screen. Does not depend
//! on the UI.
//!
//! The screen contents are parsed by `alacritty_terminal`, which also handles the pseudoterminals of each system. Only
//! this crate uses it directly.

pub mod keys;
pub mod plots;
pub mod program;
mod screen;
mod session;
pub use consoles::finder as tools;

pub use consoles::environment;
pub use screen::{Color, Cursor, CursorShape, Piece, Screen};
pub use session::{Look, Note, Pick, Size, Start, Terminal};
