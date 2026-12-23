//! 终端面板：R、Python 和命令行。

use std::ops::Range;
use std::path::PathBuf;
use std::time::Duration;

use gpui_kit::component::button::Button;
use gpui_kit::component::menu::{ContextMenuExt as _, PopupMenuItem};
use gpui_kit::component::{ActiveTheme as _, Sizable as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use i18n::{Msg, t};
use overglyph_terminal::keys::Mods;
use overglyph_terminal::plots::{self, Plot, Plots};
use overglyph_terminal::program::{self, Kind, Program};
use overglyph_terminal::{Color, CursorShape, Look, Note, Pick, Piece, Screen, Size as Cells, Start, Terminal};

use crate::dock::{Panel, Zone};

/// 多久没有动静，就当程序在等输入。刚启动时可能停顿久一点。
const QUIET: Duration = Duration::from_millis(300);
const FIRST_QUIET: Duration = Duration::from_millis(1500);

/// 有输出以后，过多久去看有没有新的图。
const LOOK: Duration = Duration::from_millis(50);

/// 边上留的空。
const PADDING: Pixels = px(6.);

/// 面板要窗口做的事。
pub enum ConsoleEvent {
    /// 关掉了。
    Closed,
    /// 程序正常结束，不用留着了。
    Done,
    /// 用户在用它。
    Focused,
    /// 画了新的图，或者改了刚才的。
    Plotted(Vec<Plot>),
}

enum State {
    /// 还不知道有多大，或者正在启动。
    Starting,
    Running(Terminal),
    /// 没有启动起来，这是原因。
    Failed(String),
    /// 程序出错结束了；屏幕留着给用户看。
    Ended(Terminal),
}

/// 画出来的格子。
#[derive(Clone, Copy)]
struct Grid {
    origin: Point<Pixels>,
    cell: Size<Pixels>,
}

/// 一个终端标签。
pub struct Console {
    focus: FocusHandle,
    program: Program,
    folder: PathBuf,
    state: State,
    /// 启动以前就要运行的代码。
    early: Vec<String>,
    /// 项目换了环境，重新启动以后用这个。
    next: Option<Program>,
    cells: Option<Cells>,
    grid: Option<Grid>,
    /// 输入法正在拼的字。
    marked: String,
    selecting: bool,
    /// 触摸板一次滚不到一行，攒着。
    scrolled: f32,
    settled: bool,
    /// 程序画的图放在哪里。
    plots: Option<Plots>,
    looking: Option<Task<()>>,
    waiting: Task<()>,
    running: Task<()>,
    _subscriptions: Vec<Subscription>,
}

impl EventEmitter<ConsoleEvent> for Console {}

/// 256 色里的前 16 个。和 VS Code 一样。
const DARK: [u32; 16] = [
    0x000000, 0xcd3131, 0x0dbc79, 0xe5e510, 0x2472c8, 0xbc3fbc, 0x11a8cd, 0xe5e5e5, 0x666666, 0xf14c4c, 0x23d18b,
    0xf5f543, 0x3b8eea, 0xd670d6, 0x29b8db, 0xe5e5e5,
];
const LIGHT: [u32; 16] = [
    0x000000, 0xcd3131, 0x107c10, 0x949800, 0x0451a5, 0xbc05bc, 0x0598bc, 0x555555, 0x666666, 0xcd3131, 0x14ce14,
    0xb5ba00, 0x0451a5, 0xbc05bc, 0x0598bc, 0xa5a5a5,
];

/// 环境换了以后，哪些不一样才算换了：R 的控制台不管 Python 换成了什么。
fn identity(program: &Program) -> (Option<&std::path::Path>, Option<&String>, Option<&String>) {
    let var = |name| program.env.get(name);
    match program.kind {
        Kind::Python => (Some(&program.path), None, None),
        Kind::R => (Some(&program.path), None, var("QUARTO_R")),
        Kind::Shell => (None, var("QUARTO_PYTHON"), var("QUARTO_R")),
    }
}

fn hsla(color: Color, cx: &App) -> Hsla {
    let hex = match color {
        Color::Text => return cx.theme().foreground,
        Color::Background => return cx.theme().background,
        Color::Rgb(r, g, b) => u32::from_be_bytes([0, r, g, b]),
        Color::Indexed(n @ 0..=15) => (if cx.theme().mode.is_dark() { DARK } else { LIGHT })[usize::from(n)],
        Color::Indexed(n @ 16..=231) => {
            let level = |n: u8| if n == 0 { 0 } else { 55 + 40 * n };
            let n = n - 16;
            u32::from_be_bytes([0, level(n / 36), level(n / 6 % 6), level(n % 6)])
        }
        Color::Indexed(n) => u32::from(8 + 10 * (n - 232)) * 0x01_01_01,
    };
    rgb(hex).into()
}

fn look(cx: &App) -> Look {
    let bytes = |color: Hsla| {
        let Rgba { r, g, b, .. } = color.to_rgb();
        [r, g, b].map(|part| (part.clamp(0., 1.) * 255.).round() as u8)
    };
    Look { text: bytes(cx.theme().foreground), background: bytes(cx.theme().background) }
}

impl Console {
    /// 建一个标签；画出来、知道有多大以后才启动程序。
    pub fn new(program: Program, folder: PathBuf, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let focus = cx.focus_handle();
        let this = cx.weak_entity();
        let subscriptions = vec![
            // 比程序的快捷键先看到，因为 Ctrl+W 这些在终端里有自己的意思
            cx.intercept_keystrokes(move |event, window, cx| {
                let used = this.update(cx, |this, cx| {
                    this.focus.is_focused(window) && this.marked.is_empty() && this.key(&event.keystroke, cx)
                });
                if used.unwrap_or(false) {
                    cx.stop_propagation();
                }
            }),
            cx.on_focus(&focus, window, |_, _, cx| {
                cx.emit(ConsoleEvent::Focused);
                cx.notify();
            }),
            cx.on_blur(&focus, window, |_, _, cx| cx.notify()),
        ];
        Console {
            focus,
            program,
            folder,
            state: State::Starting,
            early: vec![],
            next: None,
            cells: None,
            grid: None,
            marked: String::new(),
            selecting: false,
            scrolled: 0.,
            settled: false,
            plots: None,
            looking: None,
            waiting: Task::ready(()),
            running: Task::ready(()),
            _subscriptions: subscriptions,
        }
    }

    /// 是哪一种程序。
    pub fn kind(&self) -> Kind {
        self.program.kind
    }

    /// 在哪个文件夹里。
    pub fn folder(&self) -> &std::path::Path {
        &self.folder
    }

    /// 还能用，没有结束也没有启动失败。
    pub fn alive(&self) -> bool {
        matches!(self.state, State::Starting | State::Running(_))
    }

    /// 项目换了环境，这里还在用旧的。
    pub fn stale(&self) -> bool {
        self.next.is_some()
    }

    /// 屏幕上的文字。
    pub fn text(&self) -> String {
        self.terminal().map(|terminal| terminal.screen().all_text()).unwrap_or_default()
    }

    fn terminal(&self) -> Option<&Terminal> {
        match &self.state {
            State::Running(terminal) | State::Ended(terminal) => Some(terminal),
            _ => None,
        }
    }

    fn launch(&mut self, size: Cells, cx: &mut Context<Self>) {
        let (program, folder, look) = (self.program.clone(), self.folder.clone(), look(cx));
        let (to, notes) = async_channel::unbounded();
        let start = cx.background_spawn(async move {
            let program = program::prepare(program);
            // 图存不了的话，控制台照样能用
            let mut with_plots = program.clone();
            let plots = Plots::attach(&mut with_plots).ok().flatten();
            let start = Start { program: &with_plots, folder: &folder, size, look };
            let started = Terminal::start(start, move |note| {
                let _ = to.try_send(note);
            });
            (program, plots, started)
        });
        self.running = cx.spawn(async move |this, cx| {
            let (program, plots, started) = start.await;
            let begun = this.update(cx, |this, cx| {
                this.program = program;
                this.plots = plots;
                cx.notify();
                match started {
                    Ok(mut terminal) => {
                        // 启动的时候可能又变了大小
                        this.cells.inspect(|cells| terminal.resize(*cells));
                        this.early.drain(..).for_each(|code| terminal.run(&code));
                        this.state = State::Running(terminal);
                        this.wait(cx);
                    }
                    Err(e) => this.state = State::Failed(e.to_string()),
                }
            });
            if begun.is_err() {
                return;
            }
            while let Ok(note) = notes.recv().await {
                if this.update(cx, |this, cx| this.noted(note, cx)).is_err() {
                    return;
                }
            }
        });
    }

    fn noted(&mut self, note: Note, cx: &mut Context<Self>) {
        cx.notify();
        match note {
            Note::Changed => {
                self.look_for_plots(cx);
                if let State::Running(terminal) = &mut self.state
                    && terminal.send_waiting(false)
                {
                    self.wait(cx);
                }
            }
            Note::Exited(true) => cx.emit(ConsoleEvent::Done),
            Note::Exited(false) => {
                self.look_for_plots(cx);
                self.state = match std::mem::replace(&mut self.state, State::Starting) {
                    State::Running(terminal) => State::Ended(terminal),
                    other => other,
                };
            }
        }
    }

    /// 程序写完图才会显示下一个提示符，所以有输出时看一看就够了，不用一直盯着。
    fn look_for_plots(&mut self, cx: &mut Context<Self>) {
        let Some(folder) = self.plots.as_ref().map(Plots::folder).filter(|_| self.looking.is_none()) else { return };
        self.looking = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(LOOK).await;
            // 从这里开始，再有输出就要再看一次
            let _ = this.update(cx, |this, _| this.looking.take().map(Task::detach));
            let found = cx.background_spawn(async move { plots::take(&folder) }).await;
            if !found.is_empty() {
                let _ = this.update(cx, |_, cx| cx.emit(ConsoleEvent::Plotted(found)));
            }
        }));
    }

    /// 安静一会儿以后，再试着送排着的代码。
    fn wait(&mut self, cx: &mut Context<Self>) {
        let quiet = if self.settled { QUIET } else { FIRST_QUIET };
        self.waiting = cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(quiet).await;
                let more = this.update(cx, |this, _| {
                    this.settled = true;
                    let State::Running(terminal) = &mut this.state else { return false };
                    terminal.send_waiting(true)
                });
                if !more.unwrap_or(false) {
                    return;
                }
            }
        });
    }

    /// 运行一段代码；程序还没有准备好时先排着，已经结束了就重新启动。
    pub fn run(&mut self, code: &str, cx: &mut Context<Self>) {
        match &mut self.state {
            State::Starting => self.early.push(code.to_owned()),
            State::Running(terminal) => {
                terminal.run(code);
                self.wait(cx);
            }
            State::Failed(_) | State::Ended(_) => {
                self.early.push(code.to_owned());
                self.restart(cx);
            }
        }
        cx.notify();
    }

    fn copy(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(text) = self.terminal().and_then(Terminal::selected) else { return false };
        cx.write_to_clipboard(ClipboardItem::new_string(text));
        self.terminal().inspect(|terminal| terminal.unselect());
        cx.notify();
        true
    }

    fn paste(&mut self, cx: &mut Context<Self>) {
        let text = cx.read_from_clipboard().and_then(|item| item.text());
        if let (State::Running(terminal), Some(text)) = (&self.state, text) {
            terminal.paste(&text);
            cx.notify();
        }
    }

    /// 返回这个键有没有用上。没有用上的，是普通的字或者界面的快捷键。
    fn key(&mut self, stroke: &Keystroke, cx: &mut Context<Self>) -> bool {
        let Modifiers { control, alt, shift, platform, function } = stroke.modifiers;
        let _ = function;
        let key = stroke.key.as_str();
        let primary = if cfg!(target_os = "macos") { platform } else { control };
        match (key, primary && !alt, shift) {
            // 没有选中时，Ctrl+C 还是停止
            ("c", true, _) if self.copy(cx) => return true,
            ("c", true, true) => return true,
            ("v", true, _) => {
                self.paste(cx);
                return true;
            }
            ("insert", false, true) => {
                self.paste(cx);
                return true;
            }
            // 界面的：缩放、设置、切换标签，和所有的 Ctrl+Shift
            ("enter", true, _) => {}
            ("`" | "~" | "," | "=" | "+" | "-" | "0" | "tab" | "pageup" | "pagedown", true, _) | (_, true, true) => {
                return false;
            }
            _ => {}
        }
        if platform || (control && alt) {
            return false;
        }
        let State::Running(terminal) = &mut self.state else { return false };
        if shift && matches!(key, "pageup" | "pagedown") {
            terminal.scroll_page(key == "pageup");
            cx.notify();
            return true;
        }
        let used = terminal.key(key, stroke.key_char.as_deref(), Mods { control, alt, shift });
        if used {
            cx.notify();
        }
        used
    }

    /// 画的时候知道了有多大。
    fn measured(&mut self, bounds: Bounds<Pixels>, cell: Size<Pixels>, cx: &mut Context<Self>) {
        let origin = bounds.origin + point(PADDING, px(2.));
        self.grid = Some(Grid { origin, cell });
        let count = |space: Pixels, one: Pixels| (space / one).floor().max(1.) as usize;
        let cells = Cells {
            columns: count(bounds.size.width - PADDING * 2., cell.width),
            lines: count(bounds.size.height - px(4.), cell.height),
        };
        let first = self.cells.is_none();
        if self.cells.replace(cells) == Some(cells) {
            return;
        }
        if first {
            self.launch(cells, cx);
        } else if let State::Running(terminal) | State::Ended(terminal) = &mut self.state {
            terminal.resize(cells);
        }
    }

    /// 鼠标在第几行、第几格，是不是在右半边。
    fn at(&self, place: Point<Pixels>) -> Option<(usize, usize, bool)> {
        let Grid { origin, cell } = self.grid?;
        let x = ((place.x - origin.x) / cell.width).max(0.);
        let y = ((place.y - origin.y) / cell.height).max(0.);
        Some((y as usize, x as usize, x.fract() >= 0.5))
    }

    fn mouse_down(&mut self, event: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        self.focus.focus(window, cx);
        let Some((line, column, right)) = self.at(event.position) else { return };
        let Some(terminal) = self.terminal() else { return };
        let pick = match event.click_count {
            1 => Pick::Letters,
            2 => Pick::Words,
            _ => Pick::Lines,
        };
        terminal.select(line, column, right, pick);
        self.selecting = true;
        cx.notify();
    }

    fn mouse_move(&mut self, event: &MouseMoveEvent, _: &mut Window, cx: &mut Context<Self>) {
        self.selecting &= event.pressed_button == Some(MouseButton::Left);
        if self.selecting
            && let (Some((line, column, right)), Some(terminal)) = (self.at(event.position), self.terminal())
        {
            terminal.select_to(line, column, right);
            cx.notify();
        }
    }

    fn wheel(&mut self, event: &ScrollEvent, _: &mut Window, cx: &mut Context<Self>) {
        let Some(Grid { cell, .. }) = self.grid else { return };
        let lines = match event.delta {
            ScrollDelta::Lines(delta) => delta.y,
            delta => delta.pixel_delta(cell.height).y / cell.height,
        };
        self.scrolled += lines;
        let whole = self.scrolled.trunc();
        self.scrolled -= whole;
        if whole != 0. {
            self.terminal().inspect(|terminal| terminal.scroll(whole as i32));
            cx.notify();
        }
    }

    /// 项目的环境可能换了，`programs` 是现在应该用的。不打断正在运行的，等用户重新启动。
    pub fn offer(&mut self, programs: &[Program], cx: &mut Context<Self>) {
        let own = &self.program;
        let same = |other: &&Program| other.kind == own.kind && (own.kind != Kind::Shell || other.path == own.path);
        self.next = programs.iter().find(same).filter(|other| identity(other) != identity(own)).cloned();
        cx.notify();
    }

    fn restart(&mut self, cx: &mut Context<Self>) {
        if let Some(next) = self.next.take() {
            self.program = next;
        }
        self.state = State::Starting;
        self.settled = false;
        if let Some(cells) = self.cells {
            self.launch(cells, cx);
        }
        cx.notify();
    }
}

/// 一段字的样子。
fn style(piece: &Piece, font: &Font, cx: &App) -> (TextRun, Option<Hsla>) {
    let mut font = font.clone();
    if piece.bold {
        font.weight = FontWeight::BOLD;
    }
    if piece.italic {
        font.style = FontStyle::Italic;
    }
    let color = hsla(piece.color, cx).opacity(if piece.dim { 0.6 } else { 1. });
    let run = TextRun {
        len: piece.text.len(),
        font,
        color,
        background_color: None,
        underline: piece.underline.then(|| UnderlineStyle { thickness: px(1.), color: Some(color), wavy: false }),
        strikethrough: piece.strike.then(|| StrikethroughStyle { thickness: px(1.), color: Some(color) }),
    };
    let background = if piece.selected {
        Some(cx.theme().selection)
    } else {
        (piece.background != Color::Background).then(|| hsla(piece.background, cx))
    };
    (run, background)
}

struct Paint {
    screen: Screen,
    marked: String,
    focused: bool,
    font: Font,
    size: Pixels,
    cell: Size<Pixels>,
}

impl Paint {
    fn paint(&self, bounds: Bounds<Pixels>, window: &mut Window, cx: &mut App) {
        let origin = bounds.origin + point(PADDING, px(2.));
        let place = |line: usize, column: usize| {
            origin + point(self.cell.width * column as f32, self.cell.height * line as f32)
        };
        let area = |line, column, width: usize| {
            Bounds::new(place(line, column), size(self.cell.width * width as f32, self.cell.height))
        };
        let write = |text: &str, run: TextRun, at, window: &mut Window, cx: &mut App| {
            let line = window.text_system().shape_line(text.to_owned().into(), self.size, &[run], None);
            let _ = line.paint(at, self.cell.height, TextAlign::Left, None, window, cx);
        };
        for (n, line) in self.screen.lines.iter().enumerate() {
            for piece in line {
                let (run, background) = style(piece, &self.font, cx);
                if let Some(background) = background {
                    window.paint_quad(fill(area(n, piece.column, piece.width), background));
                }
                if !piece.text.trim().is_empty() {
                    write(&piece.text, run, place(n, piece.column), window, cx);
                }
            }
        }
        let Some(cursor) = self.screen.cursor else { return };
        let color = cx.theme().foreground;
        let run = |len, color, underline| TextRun {
            len,
            font: self.font.clone(),
            color,
            background_color: None,
            underline,
            strikethrough: None,
        };
        if !self.marked.is_empty() {
            let underline = Some(UnderlineStyle { thickness: px(1.), color: Some(color), wavy: false });
            let run = run(self.marked.len(), color, underline);
            let line = window.text_system().shape_line(self.marked.clone().into(), self.size, &[run], None);
            let at = place(cursor.line, cursor.column);
            let covered = Bounds::new(at, size(line.width(), self.cell.height));
            window.paint_quad(fill(covered, cx.theme().background));
            let _ = line.paint(at, self.cell.height, TextAlign::Left, None, window, cx);
            return;
        }
        let whole = area(cursor.line, cursor.column, if cursor.wide { 2 } else { 1 });
        if !self.focused {
            return window.paint_quad(outline(whole, color.opacity(0.6), BorderStyle::Solid));
        }
        match cursor.shape {
            CursorShape::Bar => {
                window.paint_quad(fill(Bounds { size: size(px(2.), whole.size.height), ..whole }, color))
            }
            CursorShape::Underline => {
                let at = whole.origin + point(px(0.), whole.size.height - px(2.));
                window.paint_quad(fill(Bounds::new(at, size(whole.size.width, px(2.))), color));
            }
            CursorShape::Block => {
                window.paint_quad(fill(whole, color));
                // 盖住的字用背景的颜色再写一遍
                let under = self.screen.lines.get(cursor.line).into_iter().flatten().find_map(|piece| {
                    let n = cursor.column.checked_sub(piece.column).filter(|n| *n < piece.width)?;
                    if piece.text.is_ascii() {
                        piece.text.get(n..=n).map(str::to_owned)
                    } else {
                        Some(piece.text.clone())
                    }
                });
                if let Some(under) = under.filter(|under| !under.trim().is_empty()) {
                    write(&under, run(under.len(), cx.theme().background, None), whole.origin, window, cx);
                }
            }
        }
    }
}

impl Focusable for Console {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Panel for Console {
    const ZONE: Zone = Zone::Bottom;

    fn title(&self) -> SharedString {
        self.program.name.clone().into()
    }

    fn on_closed(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        cx.emit(ConsoleEvent::Closed);
    }
}

impl EntityInputHandler for Console {
    fn text_for_range(
        &mut self,
        _: Range<usize>,
        _: &mut Option<Range<usize>>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<String> {
        None
    }

    fn selected_text_range(&mut self, _: bool, _: &mut Window, _: &mut Context<Self>) -> Option<UTF16Selection> {
        Some(UTF16Selection { range: 0..0, reversed: false })
    }

    fn marked_text_range(&self, _: &mut Window, _: &mut Context<Self>) -> Option<Range<usize>> {
        (!self.marked.is_empty()).then(|| 0..self.marked.encode_utf16().count())
    }

    fn unmark_text(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        self.marked.clear();
        cx.notify();
    }

    fn replace_text_in_range(&mut self, _: Option<Range<usize>>, text: &str, _: &mut Window, cx: &mut Context<Self>) {
        self.marked.clear();
        if let State::Running(terminal) = &self.state {
            terminal.type_text(text);
        }
        cx.notify();
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        _: Option<Range<usize>>,
        text: &str,
        _: Option<Range<usize>>,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        text.clone_into(&mut self.marked);
        cx.notify();
    }

    fn bounds_for_range(
        &mut self,
        _: Range<usize>,
        _: Bounds<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        let Grid { origin, cell } = self.grid?;
        let cursor = self.terminal()?.screen().cursor?;
        Some(Bounds::new(origin + point(cell.width * cursor.column as f32, cell.height * cursor.line as f32), cell))
    }

    fn character_index_for_point(&mut self, _: Point<Pixels>, _: &mut Window, _: &mut Context<Self>) -> Option<usize> {
        None
    }
}

impl Render for Console {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let font = font(cx.theme().mono_font_family.clone());
        let text_size = cx.theme().mono_font_size;
        let id = window.text_system().resolve_font(&font);
        let width = window.text_system().advance(id, text_size, 'm').map_or(text_size * 0.6, |size| size.width);
        let cell = size(width.max(px(1.)), (text_size * 1.4).round());
        let screen = self.terminal().map(|terminal| {
            terminal.set_look(look(cx));
            terminal.screen()
        });
        let paint = Paint {
            screen: screen.unwrap_or_default(),
            marked: self.marked.clone(),
            focused: self.focus.is_focused(window) && window.is_window_active() && self.alive(),
            font,
            size: text_size,
            cell,
        };
        let (this, focus) = (cx.entity(), self.focus.clone());
        let content = canvas(
            {
                let this = this.clone();
                move |bounds, _, cx| this.update(cx, |this, cx| this.measured(bounds, cell, cx))
            },
            {
                let this = this.clone();
                move |bounds, (), window, cx| {
                    window.handle_input(&focus, ElementInputHandler::new(bounds, this), cx);
                    window.with_content_mask(Some(ContentMask { bounds }), |window| paint.paint(bounds, window, cx));
                }
            },
        );
        let note = match &self.state {
            State::Starting | State::Running(_) => self.next.as_ref().map(|_| t(Msg::TerminalStale).to_owned()),
            State::Failed(e) => Some(fill_error(&self.program.name, e)),
            State::Ended(_) => Some(t(Msg::TerminalEnded).to_owned()),
        };
        let note = note.map(|note| {
            let again = Button::new("restart").small().label(t(Msg::TerminalRestart));
            let again = again.on_click(cx.listener(|this, _, window, cx| {
                this.restart(cx);
                this.focus.focus(window, cx);
            }));
            let row = h_flex().flex_none().justify_between().gap_2().px_3().py_1().text_sm();
            row.border_t_1().border_color(cx.theme().border).bg(cx.theme().muted).child(note).child(again)
        });
        let menu = cx.weak_entity();
        let selected = self.terminal().and_then(Terminal::selected).is_some();
        let screen = div()
            .id("console")
            .flex_1()
            .min_h_0()
            .cursor_text()
            .on_mouse_down(MouseButton::Left, cx.listener(Self::mouse_down))
            .on_mouse_move(cx.listener(Self::mouse_move))
            .on_mouse_up(MouseButton::Left, cx.listener(|this, _, _, _| this.selecting = false))
            .on_mouse_up_out(MouseButton::Left, cx.listener(|this, _, _, _| this.selecting = false))
            .on_scroll(cx.listener(Self::wheel))
            .child(content.size_full())
            .context_menu(move |items, _, _| {
                let act = |msg, run: fn(&mut Console, &mut Context<Console>)| {
                    let menu = menu.clone();
                    PopupMenuItem::new(t(msg)).on_click(move |_, _, cx| {
                        let _ = menu.update(cx, run);
                    })
                };
                let copy = act(Msg::CommandCopy, |this, cx| {
                    this.copy(cx);
                });
                items.item(copy.disabled(!selected)).item(act(Msg::CommandPaste, |this, cx| this.paste(cx)))
            });
        v_flex()
            .size_full()
            .track_focus(&self.focus)
            .key_context("Terminal")
            .bg(cx.theme().background)
            .child(screen)
            .when_some(note, |d, note| d.child(note))
    }
}

fn fill_error(name: &str, error: &str) -> String {
    i18n::fill(t(Msg::TerminalFailed), &[("name", &name), ("error", &error)])
}
