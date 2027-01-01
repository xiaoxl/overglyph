//! A running terminal.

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

/// How many lines can be scrolled back.
const HISTORY: usize = 10_000;

/// How long to wait for the last output after the program ends.
const LAST_WORDS: Duration = Duration::from_millis(200);

/// The size of the screen.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Size {
    /// Width in columns.
    pub columns: usize,
    /// Height in lines.
    pub lines: usize,
}

impl Size {
    fn sane(self) -> Size {
        // Windows doesn't accept sizes that are too small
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

/// Something that happened in the terminal.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Note {
    /// The screen changed.
    Changed,
    /// The program ended, and whether it ended normally.
    Exited(bool),
}

/// The UI's colors. Programs ask for them to decide between a dark and a light color scheme.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Look {
    /// The text, as red, green and blue.
    pub text: [u8; 3],
    /// The background.
    pub background: [u8; 3],
}

/// How much to select at a time.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Pick {
    /// By character.
    Letters,
    /// By word.
    Words,
    /// By line.
    Lines,
}

/// What is shared with the thread that reads the program's output.
struct Shared {
    note: Box<dyn Fn(Note) + Send + Sync>,
    /// We already said that the screen changed, and the UI has not looked yet.
    told: AtomicBool,
    sender: OnceLock<EventLoopSender>,
    look: Mutex<Look>,
}

impl Shared {
    fn write(&self, bytes: impl Into<Cow<'static, [u8]>>) {
        let bytes = bytes.into();
        if let Some(sender) = self.sender.get().filter(|_| !bytes.is_empty()) {
            // This fails if the program has already ended, which doesn't matter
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
                // This runs in the thread that reads the output, which reads only once more afterwards. Windows
                // delivers the last output a little late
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
            // Programs may not touch the clipboard themselves
            _ => {}
        }
    }
}

/// Code to send once the program is ready.
#[derive(Default)]
struct Waiting {
    code: VecDeque<String>,
    /// The program can recognize pasted text. Programs that can only turn this on while waiting for input, which
    /// conveniently tells us whether they are busy.
    pastes: bool,
    /// A piece was sent and the program has not started running it yet.
    sent: bool,
}

/// How to start.
pub struct Start<'a> {
    /// What to run.
    pub program: &'a Program,
    /// Which folder to run it in.
    pub folder: &'a Path,
    /// The initial size.
    pub size: Size,
    /// The UI's colors.
    pub look: Look,
}

/// A terminal. Dropping it also ends the program inside.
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
    /// Starts the program. `note` is called on another thread when something happens; after reporting a screen change,
    /// it reports no more until [`Terminal::screen`] has looked at it.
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
        // On Windows, arguments get quoted but the program's path doesn't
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

    /// Which kind of program is inside.
    pub fn kind(&self) -> Kind {
        self.kind
    }

    /// The folder it was started in.
    pub fn folder(&self) -> &Path {
        &self.folder
    }

    /// What is on the screen now.
    pub fn screen(&self) -> Screen {
        self.shared.told.store(false, Ordering::Release);
        screen::read(&self.term.lock())
    }

    /// The UI was resized.
    pub fn resize(&mut self, size: Size) {
        let size = size.sane();
        if std::mem::replace(&mut self.size, size) != size {
            self.term.lock().resize(size);
            if let Some(sender) = self.shared.sender.get() {
                let _ = sender.send(Msg::Resize(size.window()));
            }
        }
    }

    /// The UI changed its colors.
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

    /// The user pressed a key. Returns whether it was used; if not, it is ordinary text.
    pub fn key(&mut self, key: &str, typed: Option<&str>, mods: Mods) -> bool {
        let application = self.mode().contains(TermMode::APP_CURSOR);
        let Some(bytes) = keys::bytes(key, typed, mods, application) else { return false };
        if bytes == [3] {
            // The user wants to stop, so drop the queued code too
            self.waiting.code.clear();
        }
        self.input(bytes);
        true
    }

    /// Text typed by the user.
    pub fn type_text(&self, text: &str) {
        self.input(text.replace('\n', "\r").into_bytes());
    }

    /// Pastes text.
    pub fn paste(&self, text: &str) {
        self.input(keys::paste(text, self.mode().contains(TermMode::BRACKETED_PASTE)));
    }

    /// Scrolls up or down; positive is up. Full-screen programs scroll by themselves.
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

    /// Scrolls up or down by one screen.
    pub fn scroll_page(&self, up: bool) {
        self.term.lock().scroll_display(if up { Scroll::PageUp } else { Scroll::PageDown });
    }

    fn point(&self, term: &Term<Listener>, line: usize, column: usize) -> Point {
        let (line, column) = (line.min(term.screen_lines() - 1), column.min(term.columns() - 1));
        viewport_to_point(term.grid().display_offset(), Point::new(line, Column(column)))
    }

    /// Starts selecting at this cell of the screen. `right`: the click was in the right half of the cell.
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

    /// Extends the selection to this cell.
    pub fn select_to(&self, line: usize, column: usize, right: bool) {
        let mut term = self.term.lock();
        let point = self.point(&term, line, column);
        if let Some(selection) = &mut term.selection {
            selection.update(point, side(right));
        }
    }

    /// The selected text.
    pub fn selected(&self) -> Option<String> {
        self.term.lock().selection_to_string().filter(|text| !text.is_empty())
    }

    /// Clears the selection.
    pub fn unselect(&self) {
        self.term.lock().selection = None;
    }

    /// Runs a piece of code; it is queued while the program is busy.
    pub fn run(&mut self, code: &str) {
        let code = code.trim_end().trim_matches('\n');
        if !code.is_empty() {
            self.waiting.code.push_back(code.to_owned());
            self.send_waiting(false);
        }
    }

    /// After the screen changed, checks whether the queued code can be sent. `quiet`: it has been quiet for a while, so
    /// programs that don't recognize pasted text should be ready too. Returns whether anything is still queued.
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

/// The bytes to send to the program, ending with what makes it run the code.
fn sent(kind: Kind, code: &str, ready: bool) -> Vec<u8> {
    let lines = code.contains('\n');
    if ready {
        let mut out = keys::paste(code, true);
        // With several lines in IPython, Enter only inserts a new line; Esc followed by Enter always runs. Other
        // Pythons finish with a blank line
        out.extend_from_slice(if lines && kind == Kind::Python { b"\x1b\r" } else { b"\r" });
        return out;
    }
    if lines && kind == Kind::Python {
        // Sent line by line, a blank line inside a function would end it early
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
