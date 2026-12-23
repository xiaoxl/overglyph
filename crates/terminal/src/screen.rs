//! 屏幕上现在有什么，整理成容易画的样子。

use alacritty_terminal::Term;
use alacritty_terminal::event::EventListener;
use alacritty_terminal::grid::Dimensions as _;
use alacritty_terminal::term::cell::{Cell, Flags};
use alacritty_terminal::vte::ansi::{self, NamedColor, Rgb};

/// 颜色，由界面决定具体是什么。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Color {
    /// 平常的文字。
    Text,
    /// 平常的背景。
    Background,
    /// 256 色里的一个；前 16 个跟着界面的明暗。
    Indexed(u8),
    /// 程序指定的。
    Rgb(u8, u8, u8),
}

/// 一行里样子相同、挨着的一段字。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Piece {
    /// 从第几格开始。
    pub column: usize,
    /// 占几格。
    pub width: usize,
    /// 文字。
    pub text: String,
    /// 文字的颜色。
    pub color: Color,
    /// 背景。
    pub background: Color,
    /// 粗体。
    pub bold: bool,
    /// 斜体。
    pub italic: bool,
    /// 淡一些。
    pub dim: bool,
    /// 下划线。
    pub underline: bool,
    /// 删除线。
    pub strike: bool,
    /// 选中了。
    pub selected: bool,
}

/// 光标的样子。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CursorShape {
    /// 方块。
    Block,
    /// 竖线。
    Bar,
    /// 下划线。
    Underline,
}

/// 光标在哪里。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Cursor {
    /// 屏幕上的第几行。
    pub line: usize,
    /// 第几格。
    pub column: usize,
    /// 在两格宽的字上。
    pub wide: bool,
    /// 样子。
    pub shape: CursorShape,
}

/// 屏幕上的内容。
#[derive(Clone, Debug, Default)]
pub struct Screen {
    /// 每一行。
    pub lines: Vec<Vec<Piece>>,
    /// 光标；程序把它藏起来，或者滚到了上面时没有。
    pub cursor: Option<Cursor>,
    /// 往上滚了多少行。
    pub scrolled: usize,
    /// 上面一共还有多少行。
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
    /// 不是 ASCII 的字可能用别的字体，宽度对不上，所以各画各的。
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
    /// 一行的文字，两格宽的字不补空格。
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

    /// 所有的文字。
    pub fn all_text(&self) -> String {
        (0..self.lines.len()).map(|line| self.text(line) + "\n").collect()
    }
}
