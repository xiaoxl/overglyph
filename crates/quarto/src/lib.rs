//! 调用本机的 Quarto 渲染：先用 q2，它不支持这份文档时改用 Quarto 1。

use std::io;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, SystemTime};

use host::process::{self, Cancel};
use triscript_tex::log::{Level, Problem};

/// 结果可能是这些格式，按这个顺序找。
const FORMATS: [&str; 6] = ["html", "pdf", "docx", "pptx", "epub", "typ"];

/// 用的是哪一个 Quarto。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tool {
    /// Quarto 2。
    Q2,
    /// Quarto 1。
    Quarto1,
}

/// 渲染的结果。
#[derive(Debug)]
pub struct Output {
    /// 成功了。
    pub ok: bool,
    /// 用的是哪一个。
    pub tool: Tool,
    /// 生成的文件。
    pub result: Option<PathBuf>,
    /// 错误和警告。
    pub problems: Vec<Problem>,
}

/// 没能渲染。
#[derive(Debug)]
pub enum Failure {
    /// 两个都没有装。
    NoQuarto,
    /// 被取消。
    Cancelled,
    /// 其他原因。
    Io(io::Error),
}

/// 渲染一个文件，或者整个项目文件夹。`execute` 为假时不运行文档里的代码。
pub fn run(input: &Path, execute: bool, cancel: &Cancel) -> Result<Output, Failure> {
    match render(Tool::Q2, input, execute, cancel) {
        // 没有装 Python 或 R：至少把文字渲染出来，再说明代码没有运行
        Ok((output, console)) if execute && !output.ok && console.contains("runtime is not available") => {
            let mut second = run(input, false, cancel)?;
            let why = output.problems.into_iter().filter(|p| p.level == Level::Error);
            second.problems.extend(why.map(|p| Problem { level: Level::Warning, ..p }));
            Ok(second)
        }
        // 这些都发生在运行代码之前，换一个重来不会让代码跑两遍
        Ok((output, console)) if !output.ok && unsupported(&console) => {
            match render(Tool::Quarto1, input, execute, cancel) {
                Ok((second, _)) if second.ok => Ok(second),
                Err(Failure::Cancelled) => Err(Failure::Cancelled),
                // q2 的说明写明了位置，更有用
                _ => Ok(output),
            }
        }
        Ok((output, _)) => Ok(output),
        Err(Failure::NoQuarto) => render(Tool::Quarto1, input, execute, cancel).map(|(output, _)| output),
        Err(e) => Err(e),
    }
}

/// q2 还不支持这份文档，或者缺少它要的东西。
fn unsupported(console: &str) -> bool {
    ["Parse error", "Pandoc Version Too Old", "Pandoc Not Found", "Unsupported"].iter().any(|t| console.contains(t))
}

fn render(tool: Tool, input: &Path, execute: bool, cancel: &Cancel) -> Result<(Output, String), Failure> {
    let folder = if input.is_dir() { input } else { input.parent().unwrap_or(Path::new("")) };
    let programs: &[&str] = match tool {
        Tool::Q2 => &["q2"],
        Tool::Quarto1 if cfg!(windows) => &["quarto", "quarto.cmd"],
        Tool::Quarto1 => &["quarto"],
    };
    let started = SystemTime::now();
    let mut result = Err(process::Failure::NotFound);
    for program in programs {
        let mut command = Command::new(program);
        command.arg("render").current_dir(folder).env("NO_COLOR", "1");
        if let Some(name) = input.file_name().filter(|_| !input.is_dir()) {
            // 以 - 开头的文件名不能当成选项
            command.arg(Path::new(".").join(name));
        }
        if !execute {
            command.arg("--no-execute");
        }
        result = process::run(command, cancel);
        if !matches!(result, Err(process::Failure::NotFound)) {
            break;
        }
    }
    let (ok, console) = result.map_err(|e| match e {
        process::Failure::NotFound => Failure::NoQuarto,
        process::Failure::Cancelled => Failure::Cancelled,
        process::Failure::Io(e) => Failure::Io(e),
    })?;
    let console = plain(&String::from_utf8_lossy(&console));
    let mut problems = parse(&console, folder);
    if !ok && !problems.iter().any(|p| p.level == Level::Error) {
        // Quarto 1 出错时后面跟着很长的调用记录
        let lines: Vec<_> = console
            .lines()
            .map(str::trim_end)
            .filter(|l| !l.is_empty() && !l.trim_start().starts_with("at "))
            .collect();
        let message = lines[lines.len().saturating_sub(6)..].join("\n");
        problems.insert(0, Problem { level: Level::Error, message, file: None, line: None });
    }
    let result = if ok { find_result(input, folder, &console, started) } else { None };
    Ok((Output { ok, tool, result, problems }, console))
}

/// 去掉终端颜色。
fn plain(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars();
    while let Some(c) = chars.next() {
        match c {
            '\u{1b}' => {
                chars.by_ref().find(char::is_ascii_alphabetic);
            }
            '\r' => {}
            c => out.push(c),
        }
    }
    out
}

/// 生成的文件在哪里。Quarto 1 会说；q2 只在项目里说输出文件夹。
fn find_result(input: &Path, folder: &Path, console: &str, started: SystemTime) -> Option<PathBuf> {
    let said = console.lines().rev().find_map(|l| l.trim().strip_prefix("Output created: "));
    if let Some(path) = said.map(|name| triscript_tex::tidy(folder, name)).filter(|path| path.is_file()) {
        return Some(path);
    }
    let root =
        console.lines().find_map(|l| l.strip_prefix("Rendering project: ")?.rsplit_once(" (").map(|(root, _)| root));
    let to = console.lines().find_map(|l| {
        let (_, to) = l.strip_prefix("Rendered ")?.split_once(" files to ")?;
        Some(to.split(" — ").next().unwrap_or(to).trim())
    });
    let base = match (root, to) {
        (Some(root), Some(to)) if !input.is_dir() => {
            let (root, input) = (Path::new(root).canonicalize().ok()?, input.canonicalize().ok()?);
            Path::new(to).join(input.strip_prefix(root).ok()?)
        }
        (_, Some(to)) => Path::new(to).join("index.html"),
        _ if input.is_dir() => return None,
        _ => input.to_owned(),
    };
    // 旁边可能有以前留下的别的格式；文件系统的时间可能只精确到秒
    let fresh = |path: &PathBuf| {
        let time = path.metadata().and_then(|m| m.modified()).ok();
        time.is_some_and(|time| time + Duration::from_secs(2) >= started)
    };
    FORMATS.iter().map(|format| base.with_extension(format)).find(fresh)
}

/// 从输出里找问题：说明在 `Error` 或 `Warning` 开头的一行，位置在后面的 `╭─[ 文件:行:列 ]`。
fn parse(console: &str, folder: &Path) -> Vec<Problem> {
    let mut found: Vec<Problem> = vec![];
    let mut open = false;
    for line in console.lines() {
        // 第一遍扫描的错误前面还有一段话
        let start = ["Error", "ERROR", "Warning", "WARN"].iter().filter_map(|w| line.find(w)).min();
        let start = start.filter(|&i| i == 0 || line[..i].starts_with("warning: "));
        if let Some(i) = start {
            let level = if line[i..].starts_with(['E']) { Level::Error } else { Level::Warning };
            let message = line[i..].split_once(": ").map_or(&line[i..], |(_, message)| message).to_owned();
            found.push(Problem { level, message, file: None, line: None });
            open = true;
            continue;
        }
        let Some(last) = found.last_mut().filter(|_| open) else { continue };
        if let Some((_, place)) = line.split_once("─[ ") {
            let place = place.trim_end_matches([' ', ']']);
            let mut parts = place.rsplitn(3, ':');
            let (_, number, path) = (parts.next(), parts.next(), parts.next());
            last.line = number.and_then(|n| n.parse().ok());
            last.file = path.map(|path| triscript_tex::tidy(folder, path));
        } else if let Some((_, why)) = line.split_once("╰─") {
            last.message = format!("{}: {}", last.message, why.trim_start_matches('─').trim());
        } else if line.starts_with("───") || line.trim().is_empty() {
            open = line.starts_with("───") && open;
        } else if last.file.is_none() && !line.starts_with([' ', 'ℹ']) {
            last.message.push('\n');
            last.message.push_str(line);
        }
    }
    // 同一个错误会说两遍
    let mut seen: Vec<Problem> = vec![];
    for problem in found {
        if !seen.contains(&problem) {
            seen.push(problem);
        }
    }
    seen.sort_by_key(|p| p.level != Level::Error);
    seen
}

#[cfg(test)]
mod tests {
    use super::*;

    const Q2_ERROR: &str = "Rendering single file: /d/a.qmd
warning: profile-pass skipped /d/a.qmd: Error: Parse error
   ╭─[ /d/a.qmd:7:13 ]
   │
 7 │ \\newcommand{\\E}
   │             ┬
   │             ╰── unexpected character or token here
───╯

Error: Parse error
   ╭─[ /d/a.qmd:7:13 ]
   │
   │             ╰── unexpected character or token here
───╯
Warning [Q-5-53]: `_quarto.yml` does not declare a Quarto version
Without it, more.

Error [Q-20-2]: Pandoc Version Too Old
pandoc reported 3.1

1 error
";

    #[test]
    fn reads_problems() {
        let problems = parse(Q2_ERROR, Path::new("/d"));
        let error = |message: &str, line: Option<usize>| Problem {
            level: Level::Error,
            message: message.to_owned(),
            file: line.map(|_| PathBuf::from("/d/a.qmd")),
            line,
        };
        assert_eq!(problems.len(), 3, "{problems:#?}");
        assert_eq!(problems[0], error("Parse error: unexpected character or token here", Some(7)));
        assert_eq!(problems[1], error("Pandoc Version Too Old\npandoc reported 3.1", None));
        assert_eq!(problems[2].level, Level::Warning);
        assert!(unsupported(Q2_ERROR));
        assert_eq!(plain("\u{1b}[1mmeta\u{1b}[22m\r\n"), "meta\n");
    }

    fn has(program: &str) -> bool {
        let found = Command::new(program).arg("--version").output().is_ok();
        if !found {
            eprintln!("没有 {program}，跳过");
        }
        found
    }

    #[test]
    fn renders_with_the_local_quarto() {
        if !has("q2") {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let file = |name: &str, text: &str| {
            let path = dir.path().join(name);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, text).unwrap();
            path
        };
        let render = |path: &Path| run(path, false, &Cancel::default()).unwrap();
        let one = file("a b.qmd", "---\ntitle: T\n---\n\n正文\n");
        let output = render(&one);
        assert_eq!((output.ok, output.tool, output.result), (true, Tool::Q2, Some(one.with_extension("html"))));

        file("p/_quarto.yml", "project:\n  type: website\n  output-dir: out\n");
        file("p/index.qmd", "x\n");
        let page = file("p/docs/b.qmd", "y\n");
        assert!(render(&page).result.unwrap().ends_with("p/out/docs/b.html"));
        assert!(render(&dir.path().join("p")).result.unwrap().ends_with("p/out/index.html"));

        // q2 不支持的写法
        let strict = file("m.qmd", "a\n\n\\newcommand{\\R}{\\mathbb{R}}\n\nb\n");
        let output = render(&strict);
        if has("quarto") {
            assert_eq!(
                (output.ok, output.tool, output.result),
                (true, Tool::Quarto1, Some(strict.with_extension("html")))
            );
        } else {
            assert_eq!((output.ok, output.problems[0].line), (false, Some(3)));
        }
    }
}
