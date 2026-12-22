//! 调用本机的 `latexmk`。

use std::io::{self, Read as _};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};

use triscript_core::project::Engine;

use crate::log::{self, Level, Problem};

/// 编译的结果。
#[derive(Debug)]
pub struct Output {
    /// `latexmk` 认为成功了。
    pub ok: bool,
    /// 生成的 PDF；出错时可能是旧的，或者没有。
    pub pdf: Option<PathBuf>,
    /// 日志文件。
    pub log: Option<PathBuf>,
    /// 错误和警告。
    pub problems: Vec<Problem>,
}

/// 没能编译。
#[derive(Debug)]
pub enum Failure {
    /// 没有装 `latexmk`。
    NoLatexmk,
    /// MiKTeX 的 `latexmk` 需要 Perl。
    NoPerl,
    /// 被取消。
    Cancelled,
    /// 其他原因。
    Io(io::Error),
}

#[derive(Default)]
struct State {
    cancelled: bool,
    /// 正在运行、还没有回收的进程。
    running: Option<u32>,
}

/// 用来取消编译。
#[derive(Clone, Default)]
pub struct Cancel(Arc<Mutex<State>>);

impl Cancel {
    /// 已经取消了。
    pub fn cancelled(&self) -> bool {
        self.0.lock().unwrap().cancelled
    }

    /// 结束 `latexmk` 和它启动的所有程序。
    pub fn cancel(&self) {
        let mut state = self.0.lock().unwrap();
        state.cancelled = true;
        // 进程还没有回收，编号不会被别的程序占用
        if let Some(id) = state.running {
            kill_tree(id);
        }
    }
}

/// 编译 `main`，直到完成。`engine` 是 `None` 时由 `.latexmkrc` 决定。
pub fn run(main: &Path, engine: Option<Engine>, cancel: &Cancel) -> Result<Output, Failure> {
    let (Some(dir), Some(name)) = (main.parent(), main.file_name()) else {
        return Err(Failure::Io(io::ErrorKind::InvalidInput.into()));
    };
    let mut command = Command::new("latexmk");
    command.args(engine.map(|engine| match engine {
        Engine::LuaLatex => "-lualatex",
        Engine::XeLatex => "-xelatex",
        Engine::PdfLatex => "-pdf",
    }));
    command
        .args(["-synctex=1", "-interaction=nonstopmode", "-file-line-error", "-pvc-", "-pv-"])
        // 以 - 开头的文件名不能当成选项
        .arg(Path::new(".").join(name))
        .current_dir(dir)
        // 日志默认 79 列折行，会把路径和说明切断
        .env("max_print_line", "2000")
        .stdin(Stdio::null());
    let console = exec(command, cancel)?;
    let (ok, console) = (console.0, String::from_utf8_lossy(&console.1).into_owned());
    if console.contains("script engine") && console.contains("perl") {
        return Err(Failure::NoPerl);
    }

    let existing = |path: PathBuf| Some(path).filter(|p| p.is_file());
    let named = |before: &str, after: &str| {
        let from = console.rfind(before)? + before.len();
        let name = console[from..].lines().next()?.split(after).next()?;
        existing(crate::tidy(dir, name))
    };
    let pdf = named("Log file says output to '", "'")
        .or_else(|| named("All targets (", ")"))
        .or_else(|| existing(main.with_extension("pdf")));
    let log = named("Getting log file '", "'")
        .or_else(|| existing(pdf.as_ref()?.with_extension("log")))
        .or_else(|| existing(main.with_extension("log")));
    let text = log.as_ref().and_then(|log| std::fs::read(log).ok()).unwrap_or_default();
    let mut problems = log::parse(&String::from_utf8_lossy(&text), main);
    if !ok && !problems.iter().any(|p| p.level == Level::Error) {
        // 日志里看不出原因，例如参考文献程序出错，或者 TeX 没能启动
        let message = reason(&console);
        problems.insert(0, Problem { level: Level::Error, message, file: None, line: None });
    }
    Ok(Output { ok, pdf, log, problems })
}

/// 从 `latexmk` 的输出里找出失败的那一步说了什么。
fn reason(console: &str) -> String {
    let summary = console.rsplit_once("Collected error summary").map_or(console, |(_, rest)| rest);
    let failed = summary.lines().skip(1).find_map(|line| line.trim().split_once(':')).map(|(rule, _)| rule);
    let said = failed.and_then(|rule| {
        let step = &console[console.rfind(&format!("applying rule '{rule}'"))?..];
        // 命令那一行之后，到 latexmk 自己再说话之前
        let (_, said) = step.split_once("\nRunning '")?.1.split_once('\n')?;
        said.split("\nLatexmk:").next()
    });
    let last = |text: &str| {
        let lines: Vec<_> = text.lines().filter(|l| !l.trim_matches(['-', ' ', '\r']).is_empty()).collect();
        lines[lines.len().saturating_sub(6)..].join("\n")
    };
    said.map(last).filter(|said| !said.is_empty()).unwrap_or_else(|| last(console))
}

/// 运行到结束，返回是否成功和所有输出。
fn exec(mut command: Command, cancel: &Cancel) -> Result<(bool, Vec<u8>), Failure> {
    own_group(&mut command);
    let (mut from, to) = io::pipe().map_err(Failure::Io)?;
    command.stdout(to.try_clone().map_err(Failure::Io)?).stderr(to);
    let mut child = {
        let mut state = cancel.0.lock().unwrap();
        if state.cancelled {
            return Err(Failure::Cancelled);
        }
        let child = command.spawn().map_err(|e| match e.kind() {
            io::ErrorKind::NotFound => Failure::NoLatexmk,
            _ => Failure::Io(e),
        })?;
        state.running = Some(child.id());
        child
    };
    // 我们手里的写端要关掉，否则永远读不完
    drop(command);
    let mut output = vec![];
    let read = from.read_to_end(&mut output);
    let mut state = cancel.0.lock().unwrap();
    state.running = None;
    let status = child.wait();
    if state.cancelled {
        return Err(Failure::Cancelled);
    }
    read.map_err(Failure::Io)?;
    Ok((status.map_err(Failure::Io)?.success(), output))
}

#[cfg(windows)]
const NO_WINDOW: u32 = 0x0800_0000;

#[cfg(windows)]
fn own_group(command: &mut Command) {
    std::os::windows::process::CommandExt::creation_flags(command, NO_WINDOW);
}

#[cfg(windows)]
fn kill_tree(id: u32) {
    let mut command = Command::new("taskkill");
    own_group(&mut command);
    let _ = command.args(["/T", "/F", "/PID", &id.to_string()]).output();
}

#[cfg(unix)]
fn own_group(command: &mut Command) {
    std::os::unix::process::CommandExt::process_group(command, 0);
}

#[cfg(unix)]
fn kill_tree(id: u32) {
    let _ = Command::new("kill").args(["-KILL", "--", &format!("-{id}")]).output();
}

#[cfg(test)]
mod tests {
    use super::reason;

    #[test]
    fn tells_why_a_step_failed() {
        let console = "Latexmk: applying rule 'lualatex'...\n------------\nRunning 'lualatex \"main.tex\"'\n------------\n\
            Unable to read locale data. Exiting now.\nLatexmk: No log file was found.\n\
            Collected error summary (may duplicate other messages):\n  lualatex: gave a non-zero error code\n";
        assert_eq!(reason(console), "Unable to read locale data. Exiting now.");
        assert_eq!(reason("one\n\ntwo\n"), "one\ntwo", "看不懂时给最后几行");
    }
}
