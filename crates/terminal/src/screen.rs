//! What is on the screen now, arranged so that it is easy to draw.

use alacritty_terminal::Term;
use alacritty_terminal::event::EventListener;
use alacritty_terminal::grid::Dimensions as _;
use alacritty_terminal::term::cell::{Cell, Flags};
use alacritty_terminal::vte::ansi::{self, NamedColor, Rgb};

/// A color; the UI decides what it actually is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Color {
    /// Normal text.
    Text,
    /// Normal background.
    Background,
    /// One of the 256 colors; the first 16 follow the UI's light or dark mode.
    Indexed(u8),
    /// Set by the program.
    Rgb(u8, u8, u8),
}

/// A run of adjacent text in a line with the same style.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Piece {
    /// The column where it starts.
    pub column: usize,
    /// How many columns it takes up.
    pub width: usize,
    /// The text.
    pub text: String,
    /// The text color.
    pub color: Color,
    /// The background.
    pub background: Color,
    /// Bold.
    pub bold: bool,
    /// Italic.
    pub italic: bool,
    /// Dimmed.
    pub dim: bool,
    /// Underlined.
    pub underline: bool,
    /// Struck through.
    pub strike: bool,
    /// Selected.
    pub selected: bool,
}

/// The shape of the cursor.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CursorShape {
    /// A block.
    Block,
    /// A vertical bar.
    Bar,
    /// An underline.
    Underline,
}

/// Where the cursor is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Cursor {
    /// The line on the screen.
    pub line: usize,
    /// The column.
    pub column: usize,
    /// It is on a character two columns wide.
    pub wide: bool,
    /// The shape.
    pub shape: CursorShape,
}

/// The contents of the screen.
#[derive(Clone, Debug, Default)]
pub struct Screen {
    /// The lines.
    pub lines: Vec<Vec<Piece>>,
    /// The cursor; `None` if the program hides it or the view is scrolled up.
    pub cursor: Option<Cursor>,
    /// How many lines the view is scrolled up.
    pub scrolled: usize,
    /// How many lines there are above in total.
    pub history: usize,
}

fn color(from: ansi::Color, normal: Color) -> Color {
    match from {
        ansi::Color::Spec(Rgb { r, g, b }) => Color::Rgb(r, g, b),
        ansi::Color::Indexed(n) => Color::Indexed(n),
        ansi::Color::Named(name) => match name {
            NamedColor::Foreground | NamedColor::BrightForeground | NamedColor::DimForeground => Color::Text,
            NamedColor::Background => Color::Background,
            _ => match name as usize {
                n @ 0..=15 => Color::Indexed(n as u8),
                n if n >= NamedColor::DimBlack as usize && n <= NamedColor::DimWhite as usize => {
                    Color::Indexed((n - NamedColor::DimBlack as usize) as u8)
                }
                _ => normal,
            },
        },
    }
}

fn piece(cell: &Cell, column: usize, selected: bool) -> Piece {
    let flags = cell.flags;
    let (mut text_color, mut background) = (color(cell.fg, Color::Text), color(cell.bg, Color::Background));
    if flags.contains(Flags::INVERSE) {
        std::mem::swap(&mut text_color, &mut background);
    }
    let mut text = String::new();
    text.push(if flags.contains(Flags::HIDDEN) || cell.c.is_control() { ' ' } else { cell.c });
    text.extend(cell.zerowidth().into_iter().flatten());
    Piece {
        column,
        width: if flags.contains(Flags::WIDE_CHAR) { 2 } else { 1 },
        text,
        color: text_color,
        background,
        bold: flags.contains(Flags::BOLD),
        italic: flags.contains(Flags::ITALIC),
        dim: flags.contains(Flags::DIM),
        underline: flags.intersects(Flags::ALL_UNDERLINES),
        strike: flags.contains(Flags::STRIKEOUT),
        selected,
    }
}

impl Piece {
    /// Non-ASCII characters may use another font whose widths don't match, so each is drawn separately.
    fn takes(&self, next: &Piece) -> bool {
        let same = self.color == next.color
            && self.background == next.background
            && (self.bold, self.italic, self.dim) == (next.bold, next.italic, next.dim)
            && (self.underline, self.strike, self.selected) == (next.underline, next.strike, next.selected);
        same && self.text.is_ascii() && next.text.is_ascii() && self.column + self.width == next.column
    }

    fn is_blank(&self) -> bool {
        self.text.trim_matches(' ').is_empty()
            && self.background == Color::Background
            && !(self.underline || self.strike || self.selected)
    }
}

pub(crate) fn read<T: EventListener>(term: &Term<T>) -> Screen {
    let content = term.renderable_content();
    let scrolled = content.display_offset;
    let mut lines: Vec<Vec<Piece>> = vec![vec![]; term.screen_lines()];
    for cell in content.display_iter {
        let Some(line) = lines.get_mut((cell.point.line.0 + scrolled as i32) as usize) else { continue };
        if cell.flags.intersects(Flags::WIDE_CHAR_SPACER | Flags::LEADING_WIDE_CHAR_SPACER) {
            continue;
        }
        let selected = content.selection.is_some_and(|range| range.contains(cell.point));
        let next = piece(cell.cell, cell.point.column.0, selected);
        match line.last_mut() {
            Some(last) if last.takes(&next) => {
                last.text.push_str(&next.text);
                last.width += next.width;
            }
            _ => line.push(next),
        }
    }
    for line in &mut lines {
        while line.last().is_some_and(Piece::is_blank) {
            line.pop();
        }
    }
    let at = content.cursor.point;
    let line = at.line.0 + scrolled as i32;
    let shape = match content.cursor.shape {
        ansi::CursorShape::Hidden => None,
        ansi::CursorShape::Beam => Some(CursorShape::Bar),
        ansi::CursorShape::Underline => Some(CursorShape::Underline),
        _ => Some(CursorShape::Block),
    };
    let cursor = shape.filter(|_| line < term.screen_lines() as i32).map(|shape| Cursor {
        line: line as usize,
        column: at.column.0,
        wide: term.grid()[at].flags.contains(Flags::WIDE_CHAR),
        shape,
    });
    Screen { lines, cursor, scrolled, history: term.history_size() }
}

impl Screen {
    /// The text of a line, without padding spaces for characters two columns wide.
    pub fn text(&self, line: usize) -> String {
        let mut out = String::new();
        let mut column = 0;
        for piece in self.lines.get(line).into_iter().flatten() {
            out.extend(std::iter::repeat_n(' ', piece.column - column));
            out += &piece.text;
            column = piece.column + piece.width;
        }
        out.truncate(out.trim_end().len());
        out
    }

    /// All the text.
    pub fn all_text(&self) -> String {
        (0..self.lines.len()).map(|line| self.text(line) + "\n").collect()
    }
}
