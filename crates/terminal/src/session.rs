//! 一个正在运行的终端。

use std::borrow::Cow;
use std::collections::VecDeque;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use alacritty_terminal::Term;
use alacritty_terminal::event::{Event, EventListener, WindowSize};
use alacritty_terminal::event_loop::{EventLoop, EventLoopSender, Msg};
use alacritty_terminal::grid::{Dimensions, Scroll};
use alacritty_terminal::index::{Column, Direction, Point};
use alacritty_terminal::selection::{Selection, SelectionType};
use alacritty_terminal::sync::FairMutex;
use alacritty_terminal::term::{Config, TermMode, viewport_to_point};
use alacritty_terminal::tty::{self, Options, Shell};
use alacritty_terminal::vte::ansi::{NamedColor, Rgb};

use crate::keys::{self, Mods};
use crate::program::{Kind, Program};
use crate::screen::{self, Screen};

/// 往上能滚多少行。
const HISTORY: usize = 10_000;

/// 程序结束以后，等多久最后的输出。
const LAST_WORDS: Duration = Duration::from_millis(200);

/// 屏幕有多大。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Size {
    /// 几格宽。
    pub columns: usize,
    /// 几行高。
    pub lines: usize,
}

impl Size {
    fn sane(self) -> Size {
        // 太小的话，Windows 不接受
        Size { columns: self.columns.clamp(8, 1000), lines: self.lines.clamp(2, 500) }
    }

    fn window(self) -> WindowSize {
        WindowSize { num_lines: self.lines as u16, num_cols: self.columns as u16, cell_width: 1, cell_height: 1 }
    }
}

impl Dimensions for Size {
    fn total_lines(&self) -> usize {
        self.lines
    }

    fn screen_lines(&self) -> usize {
        self.lines
    }

    fn columns(&self) -> usize {
        self.columns
    }
}

/// 终端里发生了什么。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Note {
    /// 屏幕变了。
    Changed,
    /// 程序结束了，是不是正常结束。
    Exited(bool),
}

/// 界面的颜色，程序会来问，好决定用深色还是浅色的配色。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Look {
    /// 文字，红绿蓝。
    pub text: [u8; 3],
    /// 背景。
    pub background: [u8; 3],
}

/// 选多大的一段。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Pick {
    /// 按字。
    Letters,
    /// 按词。
    Words,
    /// 按行。
    Lines,
}

/// 和读程序输出的线程共用的东西。
struct Shared {
    note: Box<dyn Fn(Note) + Send + Sync>,
    /// 已经说过屏幕变了，界面还没有来看。
    told: AtomicBool,
    sender: OnceLock<EventLoopSender>,
    look: Mutex<Look>,
}

impl Shared {
    fn write(&self, bytes: impl Into<Cow<'static, [u8]>>) {
        let bytes = bytes.into();
        if let Some(sender) = self.sender.get().filter(|_| !bytes.is_empty()) {
            // 程序已经结束时送不出去，没有关系
            let _ = sender.send(Msg::Input(bytes));
        }
    }
}

#[derive(Clone)]
struct Listener(Arc<Shared>);

impl EventListener for Listener {
    fn send_event(&self, event: Event) {
        match event {
            Event::Wakeup if !self.0.told.swap(true, Ordering::AcqRel) => (self.0.note)(Note::Changed),
            Event::ChildExit(status) => {
                // 这时在读输出的线程里，之后只再读一次。Windows 会晚一点才把最后的输出送来
                if cfg!(windows) {
                    std::thread::sleep(LAST_WORDS);
                }
                (self.0.note)(Note::Exited(status.success()));
            }
            Event::PtyWrite(text) => self.0.write(text.into_bytes()),
            Event::ColorRequest(n, answer) => {
                let look = *self.0.look.lock().unwrap();
                let [r, g, b] = match n {
                    n if n == NamedColor::Foreground as usize || n == NamedColor::Cursor as usize => look.text,
                    n if n == NamedColor::Background as usize => look.background,
                    _ => return,
                };
                self.0.write(answer(Rgb { r, g, b }).into_bytes());
            }
            // 不让程序自己动剪贴板
            _ => {}
        }
    }
}

/// 等程序准备好了再送的代码。
#[derive(Default)]
struct Waiting {
    code: VecDeque<String>,
    /// 程序认得“这是贴进来的”。认得的程序只在等输入时才打开这个，正好知道它忙不忙。
    pastes: bool,
    /// 送过一段，程序还没有开始运行它。
    sent: bool,
}

/// 怎么启动。
pub struct Start<'a> {
    /// 运行什么。
    pub program: &'a Program,
    /// 在哪个文件夹里。
    pub folder: &'a Path,
    /// 开头多大。
    pub size: Size,
    /// 界面的颜色。
    pub look: Look,
}

/// 一个终端。没有了，里面的程序也就结束。
pub struct Terminal {
    kind: Kind,
    folder: PathBuf,
    term: Arc<FairMutex<Term<Listener>>>,
    shared: Arc<Shared>,
    size: Size,
    waiting: Waiting,
}

impl Drop for Terminal {
    fn drop(&mut self) {
        if let Some(sender) = self.shared.sender.get() {
            let _ = sender.send(Msg::Shutdown);
        }
    }
}

impl Terminal {
    /// 启动程序。有事时在别的线程里调用 `note`；说过屏幕变了以后，要等 [`Terminal::screen`] 看过才会再说。
    pub fn start(start: Start, note: impl Fn(Note) + Send + Sync + 'static) -> io::Result<Terminal> {
        let Start { program, folder, size, look } = start;
        let size = size.sane();
        let shared = Arc::new(Shared {
            note: Box::new(note),
            told: AtomicBool::new(false),
            sender: OnceLock::new(),
            look: Mutex::new(look),
        });
        let mut env = program.env.clone();
        env.insert("TERM".into(), "xterm-256color".into());
        env.insert("COLORTERM".into(), "truecolor".into());
        let path = program.path.to_string_lossy().into_owned();
        // 在 Windows 上，参数会加引号，程序的路径不会
        let path = if cfg!(windows) && path.contains(' ') { format!("\"{path}\"") } else { path };
        let options = Options {
            shell: Some(Shell::new(path, program.args.clone())),
            working_directory: Some(folder.to_owned()),
            drain_on_exit: true,
            env,
            #[cfg(windows)]
            escape_args: true,
        };
        let pty = tty::new(&options, size.window(), 0)?;
        let config = Config { scrolling_history: HISTORY, ..Config::default() };
        let listener = Listener(shared.clone());
        let term = Arc::new(FairMutex::new(Term::new(config, &size, listener.clone())));
        let events = EventLoop::new(term.clone(), listener, pty, true, false)?;
        let _ = shared.sender.set(events.channel());
        events.spawn();
        Ok(Terminal { kind: program.kind, folder: folder.to_owned(), term, shared, size, waiting: Waiting::default() })
    }

    /// 里面是哪一种程序。
    pub fn kind(&self) -> Kind {
        self.kind
    }

    /// 在哪个文件夹里启动的。
    pub fn folder(&self) -> &Path {
        &self.folder
    }

    /// 现在屏幕上有什么。
    pub fn screen(&self) -> Screen {
        self.shared.told.store(false, Ordering::Release);
        screen::read(&self.term.lock())
    }

    /// 界面变大变小了。
    pub fn resize(&mut self, size: Size) {
        let size = size.sane();
        if std::mem::replace(&mut self.size, size) != size {
            self.term.lock().resize(size);
            if let Some(sender) = self.shared.sender.get() {
                let _ = sender.send(Msg::Resize(size.window()));
            }
        }
    }

    /// 界面换了颜色。
    pub fn set_look(&self, look: Look) {
        *self.shared.look.lock().unwrap() = look;
    }

    fn mode(&self) -> TermMode {
        *self.term.lock().mode()
    }

    fn input(&self, bytes: Vec<u8>) {
        let mut term = self.term.lock();
        term.selection = None;
        term.scroll_display(Scroll::Bottom);
        drop(term);
        self.shared.write(bytes);
    }

    /// 用户按了一个键。返回有没有用上；没有用上的是普通的字。
    pub fn key(&mut self, key: &str, typed: Option<&str>, mods: Mods) -> bool {
        let application = self.mode().contains(TermMode::APP_CURSOR);
        let Some(bytes) = keys::bytes(key, typed, mods, application) else { return false };
        if bytes == [3] {
            // 用户要停下来，排着的也不要了
            self.waiting.code.clear();
        }
        self.input(bytes);
        true
    }

    /// 用户打的字。
    pub fn type_text(&self, text: &str) {
        self.input(text.replace('\n', "\r").into_bytes());
    }

    /// 贴一段文字。
    pub fn paste(&self, text: &str) {
        self.input(keys::paste(text, self.mode().contains(TermMode::BRACKETED_PASTE)));
    }

    /// 上下滚动，正的是往上。返回有没有用上；全屏的程序由它自己滚。
    pub fn scroll(&self, lines: i32) {
        let mode = self.mode();
        if mode.contains(TermMode::ALT_SCREEN | TermMode::ALTERNATE_SCROLL) {
            let end = if lines > 0 { 'A' } else { 'B' };
            let start = if mode.contains(TermMode::APP_CURSOR) { "\x1bO" } else { "\x1b[" };
            self.shared.write(format!("{start}{end}").repeat(lines.unsigned_abs() as usize).into_bytes());
        } else {
            self.term.lock().scroll_display(Scroll::Delta(lines));
        }
    }

    /// 上下滚一屏。
    pub fn scroll_page(&self, up: bool) {
        self.term.lock().scroll_display(if up { Scroll::PageUp } else { Scroll::PageDown });
    }

    fn point(&self, term: &Term<Listener>, line: usize, column: usize) -> Point {
        let (line, column) = (line.min(term.screen_lines() - 1), column.min(term.columns() - 1));
        viewport_to_point(term.grid().display_offset(), Point::new(line, Column(column)))
    }

    /// 从屏幕上的这一格开始选。`right`：点在这一格的右半边。
    pub fn select(&self, line: usize, column: usize, right: bool, pick: Pick) {
        let mut term = self.term.lock();
        let point = self.point(&term, line, column);
        let kind = match pick {
            Pick::Letters => SelectionType::Simple,
            Pick::Words => SelectionType::Semantic,
            Pick::Lines => SelectionType::Lines,
        };
        term.selection = Some(Selection::new(kind, point, side(right)));
    }

    /// 选到这一格。
    pub fn select_to(&self, line: usize, column: usize, right: bool) {
        let mut term = self.term.lock();
        let point = self.point(&term, line, column);
        if let Some(selection) = &mut term.selection {
            selection.update(point, side(right));
        }
    }

    /// 选中的文字。
    pub fn selected(&self) -> Option<String> {
        self.term.lock().selection_to_string().filter(|text| !text.is_empty())
    }

    /// 不选了。
    pub fn unselect(&self) {
        self.term.lock().selection = None;
    }

    /// 运行一段代码：程序正忙时先排着。
    pub fn run(&mut self, code: &str) {
        let code = code.trim_end().trim_matches('\n');
        if !code.is_empty() {
            self.waiting.code.push_back(code.to_owned());
            self.send_waiting(false);
        }
    }

    /// 屏幕变了以后，看看能不能送排着的代码。`quiet`：已经安静了一会儿，不认得“贴进来”的程序也该准备好了。
    /// 返回还有没有排着的。
    pub fn send_waiting(&mut self, quiet: bool) -> bool {
        let ready = self.mode().contains(TermMode::BRACKETED_PASTE);
        self.waiting.pastes |= ready;
        self.waiting.sent &= ready && !quiet;
        let can = if self.waiting.pastes { ready && !self.waiting.sent } else { quiet };
        if can && let Some(code) = self.waiting.code.pop_front() {
            self.input(sent(self.kind, &code, ready));
            self.waiting.sent = true;
        }
        !self.waiting.code.is_empty()
    }
}

fn side(right: bool) -> Direction {
    if right { Direction::Right } else { Direction::Left }
}

/// 送给程序的字节，最后让它运行。
fn sent(kind: Kind, code: &str, ready: bool) -> Vec<u8> {
    let lines = code.contains('\n');
    if ready {
        let mut out = keys::paste(code, true);
        // IPython 里有好几行时，回车只是换行；Esc 加回车总是运行。别的 Python 用空行结束
        out.extend_from_slice(if lines && kind == Kind::Python { b"\x1b\r" } else { b"\r" });
        return out;
    }
    if lines && kind == Kind::Python {
        // 一行一行地送，函数里的空行会提前结束它
        let quoted: String = code.chars().flat_map(|c| if c == '\n' { vec!['\\', 'n'] } else { escaped(c) }).collect();
        return format!("exec(compile(\"{quoted}\", \"<editor>\", \"exec\"))\r").into_bytes();
    }
    let mut out = keys::paste(code, false);
    out.push(b'\r');
    out
}

fn escaped(c: char) -> Vec<char> {
    if matches!(c, '"' | '\\') { vec!['\\', c] } else { vec![c] }
}
