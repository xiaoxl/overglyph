//! 调用本机的 Quarto 渲染：先用 q2，它不支持这份文档时改用 Quarto 1。

pub mod engine;
pub mod pdf;
pub mod preview;

use std::cell::RefCell;
use std::collections::HashMap;
use std::io;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use engine::Typesetter;
use host::process::{self, Cancel};
use host::tools;
use overglyph_tex::log::{Level, Problem};
use overglyph_tex::synctex::SyncTex;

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
    /// PDF 和 `.qmd` 的对应关系。
    pub sync: Option<SyncTex>,
    /// 文档里的 Python 没有运行，因为用的那一套里没有 Jupyter。
    pub no_jupyter: bool,
}

/// 怎么运行。
pub struct Setup<'a> {
    /// 运行文档里的代码。
    pub execute: bool,
    /// 另外设置的环境变量。
    pub vars: &'a Vars,
    /// 用等着的引擎排 PDF；没有就由 Quarto 自己排。
    pub typesetter: Option<&'a mut Typesetter>,
}

/// 没能渲染。
#[derive(Debug)]
pub enum Failure {
    /// 两个都没有装。
    NoQuarto,
    /// 被取消。
    Cancelled,
    /// 渲染 PDF 会覆盖这个手写的 `.tex`，所以没有做。
    Overwrites(PathBuf),
    /// 其他原因。
    Io(io::Error),
}

/// 程序说缺少 Jupyter。
pub fn needs_jupyter(console: &str) -> bool {
    [
        "Engine 'jupyter' is registered but its runtime is not available",
        "Jupyter is not available in this Python",
        // Quarto 1 在 Windows 上这样说，其实找到了 Python，只是里面没有 Jupyter
        "Unable to locate an installed version of Python 3",
    ]
    .iter()
    .any(|text| console.contains(text))
}

/// 启动 Quarto 时另外设置的环境变量，让它用项目的 Python 和 R。
pub type Vars = HashMap<String, String>;

/// 渲染一个文件，或者整个项目文件夹。`to` 是指定的格式。
pub fn run(input: &Path, to: Option<&str>, setup: Setup, cancel: &Cancel) -> Result<Output, Failure> {
    let Setup { execute, vars, typesetter } = setup;
    let typesetter = &RefCell::new(typesetter);
    let Some(to) = to.filter(|to| pdf::is_pdf(to) && input.is_file()) else {
        return attempt(&Order { input, to, execute, sync: false, vars, typesetter }, cancel);
    };
    let tex = pdf::tex_file(input, to);
    let before = tex.exists();
    // Quarto 会把旁边同名的 `.tex` 覆盖，再删掉
    if before && !pdf::generated(&tex) {
        return Err(Failure::Overwrites(tex));
    }
    let text = std::fs::read_to_string(input).unwrap_or_default();
    let output =
        attempt(&Order { input, to: Some(to), execute, sync: pdf::uses_latex(&text), vars, typesetter }, cancel);
    let output = output.map(|output| {
        let sync = if output.ok { pdf::sync(input, &tex) } else { None };
        Output { sync, ..output }
    });
    // 这两个是为了对应关系才留下的
    let config = preview::project(input).and_then(|(_, config)| std::fs::read_to_string(config).ok());
    let kept = [Some(text), config].into_iter().flatten().any(|text| text.contains("keep-tex: true"));
    if !before && !kept {
        let _ = std::fs::remove_file(&tex);
    }
    let _ = std::fs::remove_file(tex.with_extension("synctex.gz"));
    output
}

/// 渲染什么，怎么渲染。
struct Order<'a> {
    input: &'a Path,
    to: Option<&'a str>,
    execute: bool,
    /// 留下 SyncTeX 和中间的 `.tex`。
    sync: bool,
    vars: &'a Vars,
    typesetter: &'a RefCell<Option<&'a mut Typesetter>>,
}

fn attempt(order: &Order, cancel: &Cancel) -> Result<Output, Failure> {
    match render(Tool::Q2, order, cancel) {
        // 没有装 Python 或 R：至少把文字渲染出来，再说明代码没有运行
        Ok((output, console)) if order.execute && !output.ok && console.contains("runtime is not available") => {
            let mut second = attempt(&Order { execute: false, ..*order }, cancel)?;
            let why = output.problems.into_iter().filter(|p| p.level == Level::Error);
            second.no_jupyter = output.no_jupyter;
            second.problems.extend(why.map(|p| Problem { level: Level::Warning, ..p }));
            Ok(second)
        }
        // 这些都发生在运行代码之前，换一个重来不会让代码跑两遍
        Ok((output, console)) if !output.ok && unsupported(&console) => {
            match render(Tool::Quarto1, order, cancel) {
                Ok((second, _)) if second.ok => Ok(second),
                Err(Failure::Cancelled) => Err(Failure::Cancelled),
                // q2 的说明写明了位置，更有用
                _ => Ok(output),
            }
        }
        Ok((output, _)) => Ok(output),
        Err(Failure::NoQuarto) => render(Tool::Quarto1, order, cancel).map(|(output, _)| output),
        Err(e) => Err(e),
    }
}

/// q2 还不支持这份文档，或者缺少它要的东西。
fn unsupported(console: &str) -> bool {
    ["Parse error", "Pandoc Version Too Old", "Pandoc Not Found", "Unsupported"].iter().any(|t| console.contains(t))
}

/// 程序叫什么，前面的找不到就试后面的。
fn programs(tool: Tool) -> &'static [&'static str] {
    match tool {
        Tool::Q2 => &["q2"],
        Tool::Quarto1 if cfg!(windows) => &["quarto", "quarto.cmd"],
        Tool::Quarto1 => &["quarto"],
    }
}

fn io_failure(e: process::Failure) -> Failure {
    match e {
        process::Failure::NotFound => Failure::NoQuarto,
        process::Failure::Cancelled => Failure::Cancelled,
        process::Failure::Io(e) => Failure::Io(e),
    }
}

fn render(tool: Tool, order: &Order, cancel: &Cancel) -> Result<(Output, String), Failure> {
    let &Order { input, to, execute, sync, vars, typesetter } = order;
    let folder = if input.is_dir() { input } else { input.parent().unwrap_or(Path::new("")) };
    let started = SystemTime::now();
    let mut result = Err(process::Failure::NotFound);
    for program in programs(tool) {
        let mut command = tools::command(program);
        command.arg("render").current_dir(folder).envs(vars).env("NO_COLOR", "1");
        if let Some(name) = input.file_name().filter(|_| !input.is_dir()) {
            // 以 - 开头的文件名不能当成选项
            command.arg(Path::new(".").join(name));
        }
        if !execute {
            command.arg("--no-execute");
        }
        if let Some(to) = to {
            command.args(["--to", to]);
        }
        if sync {
            command.args(["-M", "keep-tex:true"]);
            // 加在文档自己写的后面；q2 要放在 `--` 后面
            match tool {
                Tool::Q2 => command.args(["--", "--pdf-engine-opt", "-synctex=1"]),
                Tool::Quarto1 => command.arg("--pdf-engine-opt=-synctex=1"),
            };
        }
        result = match typesetter.borrow_mut().as_deref_mut().filter(|_| sync) {
            Some(typesetter) => typesetter.serve(command, cancel, |command| process::run(command, cancel)),
            None => process::run(command, cancel),
        };
        if !matches!(result, Err(process::Failure::NotFound)) {
            break;
        }
    }
    let (ok, console) = result.map_err(io_failure)?;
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
    let result = if ok { find_result(input, to, folder, &console, started) } else { None };
    let no_jupyter = !ok && needs_jupyter(&console);
    Ok((Output { ok, tool, result, problems, sync: None, no_jupyter }, console))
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
fn find_result(input: &Path, to: Option<&str>, folder: &Path, console: &str, started: SystemTime) -> Option<PathBuf> {
    let said = console.lines().rev().find_map(|l| l.trim().strip_prefix("Output created: "));
    if let Some(path) = said.map(|name| overglyph_tex::tidy(folder, name)).filter(|path| path.is_file()) {
        return Some(path);
    }
    let root =
        console.lines().find_map(|l| l.strip_prefix("Rendering project: ")?.rsplit_once(" (").map(|(root, _)| root));
    let site = console.lines().find_map(|l| {
        let (_, to) = l.strip_prefix("Rendered ")?.split_once(" files to ")?;
        Some(to.split(" — ").next().unwrap_or(to).trim())
    });
    let base = match (root, site) {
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
    let wanted = to.filter(|to| pdf::is_pdf(to)).map(|_| "pdf");
    wanted.iter().chain(&FORMATS).map(|format| base.with_extension(format)).find(fresh)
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
            last.file = path.map(|path| overglyph_tex::tidy(folder, path));
        } else if let Some((_, why)) = line.split_once("╰─") {
            last.message = format!("{}: {}", last.message, why.trim_start_matches('─').trim());
        } else if line.starts_with("───") || line.trim().is_empty() {
            open = line.starts_with("───") && open;
        } else if last.file.is_none() && !line.starts_with([' ', 'ℹ']) {
            last.message.push('\n');
            last.message.push_str(line);
        }
    }
    // LaTeX 的一条警告有好几行，q2 把每一行当成一条，后面的都以 `(宏包)` 开头
    let mut joined: Vec<Problem> = vec![];
    for problem in found {
        let rest = problem.message.strip_prefix("LaTeX warning\n(").and_then(|text| text.split_once(')'));
        match (rest, joined.last_mut()) {
            (Some((_, rest)), Some(last)) if last.message.starts_with("LaTeX warning\n") => {
                last.message.push(' ');
                last.message.push_str(rest.trim());
            }
            _ => joined.push(problem),
        }
    }
    // 同一个错误会说两遍
    let mut seen: Vec<Problem> = vec![];
    for problem in joined {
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
    fn joins_long_latex_warnings() {
        let one = |line: &str| format!("Warning: LaTeX warning\n{line}\nℹ Set it.\n\n");
        let console = ["Package a Warning: Unknown", "(a)      slot", "(a)   number", "Package b Warning: x"].map(one);
        let found: Vec<_> = parse(&console.concat(), Path::new("/d")).into_iter().map(|p| p.message).collect();
        assert_eq!(
            found,
            ["LaTeX warning\nPackage a Warning: Unknown slot number", "LaTeX warning\nPackage b Warning: x"]
        );
    }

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
        let found = std::process::Command::new(program).arg("--version").output().is_ok();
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
        let render = |path: &Path| {
            run(path, None, Setup { execute: false, vars: &Vars::new(), typesetter: None }, &Cancel::default()).unwrap()
        };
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

    #[test]
    fn makes_a_pdf_that_knows_its_source() {
        if !has("q2") || !has("lualatex") {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let render = |path: &Path| {
            run(path, Some("pdf"), Setup { execute: false, vars: &Vars::new(), typesetter: None }, &Cancel::default())
        };
        let check = |folder: &Path| {
            let one = folder.join("a b.qmd");
            std::fs::write(&one, "---\ntitle: T\n---\n\n## One\n\nFirst words.\n\n$$\nx^2\n$$ {#eq-a}\n\nSee @eq-a.\n")
                .unwrap();
            let output = render(&one).unwrap();
            assert!(output.ok, "{:?}", output.problems);
            assert!(output.result.as_ref().is_some_and(|path| path.ends_with("a b.pdf")), "{:?}", output.result);
            let sync = output.sync.expect("没有对应关系");
            // 页码也会算作某一行的
            let lines = [5, 7, 10, 13].map(|line| {
                let mut spots = sync.lines(&one, line..=line);
                spots.retain(|spot| spot.y < 600.);
                spots
            });
            assert!(lines.iter().all(|spots| spots.len() == 1), "{lines:?}");
            assert!(lines.windows(2).all(|w| w[0][0].y < w[1][0].y), "{lines:?}");
            let spot = lines[1][0];
            assert_eq!(sync.at(spot.page, spot.x, spot.y), Some((one.as_path(), 7)));
            assert!(!folder.join("a-b.tex").exists() && !folder.join("a-b.synctex.gz").exists());
        };
        check(dir.path());
        // 在项目里，结果放在别的文件夹
        let project = dir.path().join("p");
        std::fs::create_dir(&project).unwrap();
        std::fs::write(project.join("_quarto.yml"), "project:\n  output-dir: out\n").unwrap();
        check(&project);
        assert!(project.join("out/a b.pdf").is_file());

        // 手写的 `.tex` 不能丢
        let tex = dir.path().join("a-b.tex");
        std::fs::write(&tex, "mine").unwrap();
        assert!(matches!(render(&dir.path().join("a b.qmd")), Err(Failure::Overwrites(path)) if path == tex));
        assert_eq!(std::fs::read_to_string(&tex).unwrap(), "mine");
    }
}
