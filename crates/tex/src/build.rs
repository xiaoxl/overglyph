//! 调用本机的 `latexmk`。

use std::collections::HashSet;
use std::io;
use std::path::{Component, Path, PathBuf};
use std::process::Command;

use host::process::{self, Cancel};
use overglyph_core::project::Engine;
pub use quicktex::{Recipe, Standby};

use crate::log::{self, Level, Problem};
use crate::target;

/// 编译产生的文件都放在主文件旁边的这个文件夹里。
pub const OUT: &str = "out";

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
    // 项目自己规定了放在哪里，就照它的
    let own =
        target::latexmkrc(main).lines().any(|l| ["$out_dir", "$aux_dir"].iter().any(|v| l.trim_start().starts_with(v)));
    if !own {
        make_folders(main, &dir.join(OUT)).map_err(Failure::Io)?;
        command.arg(format!("-outdir={OUT}"));
    }
    command
        .args(["-synctex=1", "-interaction=nonstopmode", "-file-line-error", "-pvc-", "-pv-"])
        // 以 - 开头的文件名不能当成选项
        .arg(Path::new(".").join(name))
        .current_dir(dir)
        // 日志默认 79 列折行，会把路径和说明切断
        .env("max_print_line", "2000");
    let console = process::run(command, cancel).map_err(|e| match e {
        process::Failure::NotFound => Failure::NoLatexmk,
        process::Failure::Cancelled => Failure::Cancelled,
        process::Failure::Io(e) => Failure::Io(e),
    })?;
    let (ok, console) = (console.0, String::from_utf8_lossy(&console.1).into_owned());
    if console.contains("script engine") && console.contains("perl") {
        return Err(Failure::NoPerl);
    }

    let existing = |path: PathBuf| Some(path).filter(|p| p.is_file());
    let named = |before: &str, after: &[char]| {
        let from = console.rfind(before)? + before.len();
        let name = console[from..].lines().next()?.split(after).next()?;
        existing(crate::tidy(dir, name))
    };
    // Windows 上的 LuaLaTeX 在日志里只写 `main.pdf`，不说在 `out` 里；旁边要是还有以前的 PDF，就会认错。
    // 所以自己定的位置最先看
    let pdf = existing(dir.join(OUT).join(name).with_extension("pdf"))
        .filter(|_| !own)
        .or_else(|| named("All targets (", &[')', ',']))
        .or_else(|| named("Log file says output to '", &['\'']))
        .or_else(|| existing(main.with_extension("pdf")));
    let log = named("Getting log file '", &['\''])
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

/// 能不能用等着的引擎编译 `main`。`latexmk` 有自己的设置时不能：我们不知道它要做什么。
pub fn recipe(main: &Path, engine: Option<Engine>) -> Option<Recipe> {
    let engine = match engine? {
        Engine::LuaLatex => "lualatex",
        Engine::XeLatex => "xelatex",
        Engine::PdfLatex => "pdflatex",
    };
    let home = ["HOME", "USERPROFILE"].iter().filter_map(std::env::var_os).map(PathBuf::from);
    let config = std::env::var_os("XDG_CONFIG_HOME").map(PathBuf::from);
    let mut places = home
        .flat_map(|home| [home.join(".latexmkrc"), home.join(".config/latexmk/latexmkrc")])
        .chain(config.map(|config| config.join("latexmk/latexmkrc")));
    if !target::latexmkrc(main).trim().is_empty() || places.any(|place| place.is_file()) {
        return None;
    }
    Some(Recipe { engine: engine.to_owned(), main: main.to_owned(), out: OUT.to_owned() })
}

/// 让等着的引擎排正文。`None`：要用 [`run`] 正常编译；后面的 `bool` 是编号都已经对了，不用再编译。
pub fn quick(standby: Standby, main: &Path, cancel: &Cancel) -> Result<Option<(Output, bool)>, Failure> {
    let made = match standby.finish(cancel) {
        Ok(Some(made)) => made,
        Err(process::Failure::Cancelled) => return Err(Failure::Cancelled),
        // 不管什么原因，正常编译时会再遇到，由它来说
        Ok(None) | Err(_) => return Ok(None),
    };
    let text = std::fs::read(&made.log).map_err(Failure::Io)?;
    let mut problems = log::parse(&String::from_utf8_lossy(&text), main);
    for problem in &mut problems {
        if problem.file.as_ref().is_some_and(|file| file.ends_with(quicktex::COPY)) {
            problem.file = Some(main.to_owned());
        }
    }
    Ok(Some((Output { ok: true, pdf: Some(made.pdf), log: Some(made.log), problems }, made.settled)))
}

/// `\include{ch/one}` 要写 `out/ch/one.aux`，TeX 和 `latexmk` 都不会建 `out/ch`，所以先建好。
fn make_folders(main: &Path, out: &Path) -> io::Result<()> {
    std::fs::create_dir_all(out)?;
    let dir = main.parent().unwrap_or(Path::new(""));
    let mut seen = HashSet::new();
    let mut next = vec![main.to_owned()];
    while let Some(file) = next.pop() {
        if !seen.insert(file.clone()) {
            continue;
        }
        // 读不到的，编译时 TeX 自己会报告
        let Ok(text) = std::fs::read(&file) else { continue };
        for (command, name) in inputs(&String::from_utf8_lossy(&text)) {
            let path = Path::new(&name);
            if command == "include"
                && let Some(folder) = path.parent()
                && folder.components().all(|c| matches!(c, Component::Normal(_) | Component::CurDir))
            {
                std::fs::create_dir_all(out.join(folder))?;
            }
            let path = dir.join(path);
            next.push(if path.extension().is_some_and(|x| x == "tex") {
                path
            } else {
                let mut name = path.into_os_string();
                name.push(".tex");
                name.into()
            });
        }
    }
    Ok(())
}

/// 文字里的 `\include{…}` 和 `\input{…}`，不管注释。
fn inputs(text: &str) -> impl Iterator<Item = (&str, String)> {
    text.lines().flat_map(|line| {
        let end = line.match_indices('%').find(|(i, _)| !line[..*i].ends_with('\\')).map_or(line.len(), |(i, _)| i);
        line[..end].split('\\').filter_map(|part| {
            let (command, rest) = part.split_once('{')?;
            let command = command.trim_end();
            let name = rest.split_once('}')?.0.trim().trim_matches('"');
            (matches!(command, "include" | "input") && !name.is_empty()).then(|| (command, name.to_owned()))
        })
    })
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

#[cfg(test)]
mod tests {
    use super::{inputs, reason};

    #[test]
    fn finds_included_files() {
        let text = "\\include{ch/one} % \\include{no}\n50\\% \\input {b.tex}\\includegraphics{x}\\include{\n";
        let found: Vec<_> = inputs(text).collect();
        assert_eq!(found, [("include", "ch/one".to_owned()), ("input", "b.tex".to_owned())]);
    }

    #[test]
    fn tells_why_a_step_failed() {
        let console = "Latexmk: applying rule 'lualatex'...\n------------\nRunning 'lualatex \"main.tex\"'\n------------\n\
            Unable to read locale data. Exiting now.\nLatexmk: No log file was found.\n\
            Collected error summary (may duplicate other messages):\n  lualatex: gave a non-zero error code\n";
        assert_eq!(reason(console), "Unable to read locale data. Exiting now.");
        assert_eq!(reason("one\n\ntwo\n"), "one\ntwo", "看不懂时给最后几行");
    }
}
