//! Starts real programs. Those not installed are skipped; `OVERGLYPH_R` and `OVERGLYPH_PYTHON` can choose them.

use std::path::Path;
use std::sync::mpsc::{Receiver, channel};
use std::time::{Duration, Instant};

use overglyph_terminal::environment::{Chosen, Environment};
use overglyph_terminal::keys::Mods;
use overglyph_terminal::plots::{self, Plots};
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
    /// Waits until the text on the screen matches, sending queued code along the way as the UI does.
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

/// One line is exactly this.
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
    // Send several pieces at once; those the program is not ready for must be queued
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

/// Starts with the script that saves plots, runs some pieces of code, and collects the plots after each.
fn draws(kind: Kind, blocks: &[&str]) -> Option<Vec<Vec<u32>>> {
    let mut program = programs(kind)?;
    let plots = Plots::attach(&mut program).unwrap().unwrap();
    let dir = tempfile::tempdir().unwrap();
    // The user's own startup file must still run
    let (name, text) = if kind == Kind::R { (".Rprofile", "mine <- 6") } else { ("mine.py", "mine = 6") };
    std::fs::write(dir.path().join(name), text).unwrap();
    if kind == Kind::Python {
        let own = dir.path().join(name).to_string_lossy().into_owned();
        program.env.insert("OVERGLYPH_PYTHONSTARTUP".into(), own);
    }
    let mut live = start(&program, dir.path());
    let taken = blocks.iter().enumerate().map(|(i, block)| {
        live.terminal.run(block);
        live.terminal.run(&format!("print({i} * 1000 + mine * 7)"));
        let done = i * 1000 + 42;
        let text = live.wait("画完", |text| line(text, &done.to_string()) || line(text, &format!("[1] {done}")));
        assert!(!text.contains("Error"), "{text}");
        let plots = plots::take(&plots.folder());
        assert!(plots.iter().all(|plot| plot.png.starts_with(b"\x89PNG") && plot.png.ends_with(b"IEND\xaeB`\x82")));
        plots.into_iter().map(|plot| plot.number).collect()
    });
    Some(taken.collect())
}

#[test]
fn r_plots_are_saved() {
    let blocks = [
        "par(mar = c(4, 4, 2, 1))",
        "plot(1:10, main = '中文')",
        "lines(1:10)",
        "x <- 1",
        "for (i in 1:3) plot(i)",
        "par(mfrow = c(1, 2)); plot(1); plot(2)",
        "png(tempfile()); plot(3); invisible(dev.off())",
        "grid::grid.newpage(); grid::grid.rect()",
        "invisible(dev.off()); plot(4)",
        "invisible(dev.off())",
        "grid::grid.newpage(); grid::grid.circle()",
    ];
    let Some(taken) = draws(Kind::R, &blocks) else { return };
    assert!(taken[0].is_empty(), "只改了设置，没有图");
    assert_eq!(taken[1], [1]);
    assert_eq!(taken[2], [1], "加了线，还是那一张");
    assert!(taken[3].is_empty());
    assert_eq!(taken[4], [2, 3, 4], "循环里的每一张都要");
    assert_eq!(taken[5].last(), Some(&5), "拼在一起的是一张");
    assert!(taken[6].is_empty(), "用户自己存成文件的不显示：{taken:?}");
    assert_eq!(taken[7], [6]);
    assert_eq!(taken[8], [7]);
    assert_eq!(taken[10], [8], "第一张就是 grid 画的");
}

#[test]
fn python_plots_are_saved() {
    let Some(python) = programs(Kind::Python) else { return };
    let mut ask = std::process::Command::new(&python.path);
    if !ask.args(["-c", "import matplotlib.pyplot"]).output().is_ok_and(|output| output.status.success()) {
        return println!("没有 matplotlib，跳过");
    }
    let blocks = [
        "import matplotlib.pyplot as plt",
        "fig, ax = plt.subplots()",
        "line = ax.plot([1, 2, 3])",
        "x = 1",
        "plt.show()",
        "title = ax.set_title('later')",
        "a = plt.plot([3, 1])\nb = plt.title('whole')\n",
        "a = plt.plot([1, 3])\nb = plt.title('again')\n",
        "a = plt.plot([1]); plt.close()",
    ];
    let taken = draws(Kind::Python, &blocks).unwrap();
    if python.name == "IPython" {
        let wanted: [&[u32]; 9] = [&[], &[1], &[1], &[], &[], &[1], &[2], &[3], &[]];
        assert_eq!(taken, wanted);
    } else {
        assert_eq!(taken[..6], [vec![], vec![1], vec![1], vec![], vec![], vec![1]]);
    }
}
