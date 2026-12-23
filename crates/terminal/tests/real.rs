//! 真的启动程序。没有装的就跳过，用 `OVERGLYPH_R`、`OVERGLYPH_PYTHON` 可以指定。

use std::path::Path;
use std::sync::mpsc::{Receiver, channel};
use std::time::{Duration, Instant};

use overglyph_terminal::environment::{Chosen, Environment};
use overglyph_terminal::keys::Mods;
use overglyph_terminal::program::{self, Kind, Program, Wanted};
use overglyph_terminal::{Look, Note, Pick, Size, Start, Terminal};

struct Live {
    terminal: Terminal,
    notes: Receiver<Note>,
}

fn start(program: &Program, folder: &Path) -> Live {
    let (to, notes) = channel();
    let size = Size { columns: 100, lines: 30 };
    let look = Look { text: [0; 3], background: [255; 3] };
    let start = Start { program, folder, size, look };
    let terminal = Terminal::start(start, move |note| {
        let _ = to.send(note);
    })
    .unwrap();
    Live { terminal, notes }
}

impl Live {
    /// 等到屏幕上的字符合，同时像界面那样把排着的代码送出去。
    fn wait(&mut self, what: &str, found: impl Fn(&str) -> bool) -> String {
        let end = Instant::now() + Duration::from_secs(40);
        loop {
            let quiet = self.notes.recv_timeout(Duration::from_millis(400)).is_err();
            let text = self.terminal.screen().all_text();
            self.terminal.send_waiting(quiet && !text.trim().is_empty());
            if found(&text) {
                return text;
            }
            assert!(Instant::now() < end, "没有等到 {what}：\n{text}");
        }
    }
}

fn programs(kind: Kind) -> Option<Program> {
    let env = |name| std::env::var(name).unwrap_or_default();
    let wanted = Wanted { r: env("OVERGLYPH_R"), python: env("OVERGLYPH_PYTHON") };
    let environment = Environment::find(None, &Chosen::default(), &wanted);
    program::find(&environment, &wanted).into_iter().find(|program| program.kind == kind).map(program::prepare)
}

/// 有一行正好是这个。
fn line(text: &str, wanted: &str) -> bool {
    text.lines().any(|line| line.trim() == wanted || line.trim().ends_with(&format!(": {wanted}")))
}

#[test]
fn shell_runs_what_is_typed() {
    let dir = tempfile::tempdir().unwrap();
    let shell = programs(Kind::Shell).unwrap();
    let mut live = start(&shell, dir.path());
    live.wait("提示符", |text| !text.trim().is_empty());
    live.terminal.type_text("echo ab$(1+1)cd中文");
    live.terminal.key("enter", None, Mods::default());
    let text = live.wait("输出", |text| text.matches("cd中文").count() >= 2 || text.contains("ab2cd"));
    let at = text.lines().position(|line| line.contains("cd中文")).unwrap();
    live.terminal.select(at, 0, false, Pick::Lines);
    assert!(live.terminal.selected().unwrap().contains("cd中文"));
    assert!(live.terminal.screen().lines[at].iter().any(|piece| piece.selected));
    live.terminal.resize(Size { columns: 60, lines: 10 });
    assert_eq!(live.terminal.screen().lines.len(), 10);
    live.terminal.run("exit");
    let end = Instant::now() + Duration::from_secs(20);
    loop {
        match live.notes.recv_timeout(Duration::from_millis(500)) {
            Ok(Note::Exited(_)) => break,
            Ok(Note::Changed) => drop(live.terminal.screen()),
            Err(_) => assert!(Instant::now() < end, "没有结束"),
        }
        live.terminal.send_waiting(true);
    }
}

#[test]
fn python_keeps_variables_and_takes_whole_blocks() {
    let Some(python) = programs(Kind::Python) else { return };
    println!("{python:?}");
    let dir = tempfile::tempdir().unwrap();
    let mut live = start(&python, dir.path());
    // 一次送好几段，没有准备好的要排着
    live.terminal.run("x = 20");
    live.terminal.run("def f(a):\n    b = a + 1\n\n    return b * 2\n");
    live.terminal.run("for i in range(2):\n    print('i is', i, \"\\\\\")\n");
    live.terminal.run("print(f(x))");
    let text = live.wait("42", |text| line(text, "42"));
    println!("{text}");
    assert!(line(&text, "i is 1 \\"), "{text}");
    assert!(!text.contains("Error"), "{text}");
}

#[test]
fn r_keeps_variables_and_takes_whole_blocks() {
    let Some(r) = programs(Kind::R) else { return };
    println!("{r:?}");
    let dir = tempfile::tempdir().unwrap();
    let mut live = start(&r, dir.path());
    live.terminal.run("x <- 20");
    live.terminal.run("f <- function(a) {\n  b <- a + 1\n\n  b * 2\n}\n");
    live.terminal.run("for (i in 1:2) {\n  cat('i is', i, '\\n')\n}");
    live.terminal.run("f(x)");
    let text = live.wait("42", |text| line(text, "[1] 42"));
    println!("{text}");
    assert!(line(&text, "i is 2"), "{text}");
    assert!(!text.contains("Error"), "{text}");
}
