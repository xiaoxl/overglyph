//! 终端：找到本机的 R、Python 和命令行，运行它们，记住屏幕上有什么。不依赖界面。
//!
//! 屏幕内容由 `alacritty_terminal` 解析，它也负责各系统的伪终端。只有这里直接用它。

pub mod environment;
pub mod keys;
pub mod plots;
pub mod program;
mod screen;
mod session;
pub mod tools;

pub use screen::{Color, Cursor, CursorShape, Piece, Screen};
pub use session::{Look, Note, Pick, Size, Start, Terminal};
