//! Measures each item in turn and writes `phase0-report/report.md`.

use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode, Stdio};
use std::time::Duration;

pub const WEB_ENV: &str = "GPUI_DISABLE_DIRECT_COMPOSITION";
const MARK: &str = "@@";

/// A result with a number. `limit` is the condition for passing (not exceeding it).
pub fn row(name: &str, value: f64, unit: &str, limit: Option<f64>) {
    let verdict = match limit {
        Some(l) if value <= l => format!("≤ {l} {unit} | 通过"),
        Some(l) => format!("≤ {l} {unit} | **没通过**"),
        None => " | ".to_owned(),
    };
    println!("{MARK}| {name} | {value:.1} {unit} | {verdict} |");
}

pub fn note(name: &str, text: &str) {
    println!("{MARK}| {name} | {} | | |", text.replace('|', "/"));
}

pub fn this_program(args: &[&str]) -> Command {
    let mut c = Command::new(std::env::current_exe().expect("知道自己的位置"));
    c.args(args);
    if args.contains(&"web") {
        c.env(WEB_ENV, "true");
    }
    c
}

struct Report {
    dir: PathBuf,
    text: String,
}

impl Report {
    fn section(&mut self, title: &str) {
        println!("{title}……");
        let _ = write!(self.text, "\n## {title}\n\n");
    }

    fn line(&mut self, s: &str) {
        println!("  {s}");
        let _ = writeln!(self.text, "{s}");
    }

    fn save(&self) -> std::io::Result<()> {
        std::fs::write(self.dir.join("report.md"), &self.text)
    }

    fn measure(&mut self, title: &str, args: &[&str]) {
        self.section(title);
        let _ = writeln!(self.text, "| 项目 | 结果 | 条件 | 结论 |\n|---|---|---|---|");
        let mut full = vec!["measure"];
        full.extend(args);
        match exec(&mut this_program(&full), Duration::from_secs(180)) {
            Ok(out) => {
                for l in out.stdout.lines().filter_map(|l| l.strip_prefix(MARK)) {
                    self.line(l);
                }
                if !out.ok {
                    self.line(&format!("\n程序出错退出：\n\n```\n{}\n```", tail(&out.stderr)));
                }
            }
            Err(e) => self.line(&format!("\n没有测成：{e}")),
        }
    }
}

struct Output {
    ok: bool,
    stdout: String,
    stderr: String,
}

fn tail(s: &str) -> String {
    let lines: Vec<&str> = s.lines().collect();
    lines[lines.len().saturating_sub(20)..].join("\n")
}

/// Runs a program and kills it on timeout.
fn exec(c: &mut Command, limit: Duration) -> Result<Output, String> {
    use std::io::Read;
    let mut child = c
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("启动不了 {}：{e}", c.get_program().to_string_lossy()))?;
    let read = |mut p: Box<dyn Read + Send>| {
        std::thread::spawn(move || {
            let mut b = Vec::new();
            let _ = p.read_to_end(&mut b);
            String::from_utf8_lossy(&b).into_owned()
        })
    };
    let out = read(Box::new(child.stdout.take().expect("有管道")));
    let err = read(Box::new(child.stderr.take().expect("有管道")));
    let start = std::time::Instant::now();
    let status = loop {
        if let Some(s) = child.try_wait().map_err(|e| e.to_string())? {
            break s;
        }
        if start.elapsed() > limit {
            let _ = child.kill();
            let _ = child.wait();
            return Err(format!("超过 {} 秒没有结束", limit.as_secs()));
        }
        std::thread::sleep(Duration::from_millis(50));
    };
    Ok(Output { ok: status.success(), stdout: out.join().unwrap_or_default(), stderr: err.join().unwrap_or_default() })
}

const TEX: &str = r"\documentclass{ctexart}
\usepackage{amsmath,tikz,hyperref}
\title{非参数回归的收敛速度}
\author{测试}
\date{}
\begin{document}
\maketitle
\tableofcontents
BODY
\end{document}
";

const TEX_PAGE: &str = r"\section{收敛速度}
在噪声条件下，估计量 $\hat\theta_n$ 满足\textbf{相合性}和\emph{渐近正态性}，见公式~\eqref{eq:NUM} 和图~\ref{fig:NUM}。
“引号”、破折号——以及省略号……都要正常显示。
\begin{equation}\label{eq:NUM}
  \sqrt{n}\,(\hat\theta_n-\theta) \xrightarrow{d} \mathcal{N}\left(0,\ \sigma^2\int_{-\infty}^{\infty} K(u)^2\,du\right)
\end{equation}
\begin{figure}[h]\centering
\begin{tikzpicture}
  \shade[left color=blue!20,right color=red!40] (0,0) rectangle (6,2);
  \draw[->] (0,0) -- (6.5,0) node[right] {时间}; \draw[->] (0,0) -- (0,2.5) node[above] {误差};
  \draw[thick,domain=0.4:6,samples=80] plot (\x,{0.8/\x});
\end{tikzpicture}
\caption{误差随时间下降}\label{fig:NUM}
\end{figure}
\clearpage
";

const QMD: &str = r#"---
title: "非参数回归的收敛速度"
format:
  revealjs: default
  pdf: default
---

## 第一页

在噪声条件下，估计量 $\hat\theta_n$ 满足相合性。

$$
\sqrt{n}(\hat\theta_n - \theta) \to N(0, \sigma^2)
$$

## 第二页

- 方向键能翻页
- 汉字正常显示
"#;

/// Builds the Chinese sample with the local TeX: LuaLaTeX first, then XeLaTeX if it is missing or fails.
fn chinese_pdf(r: &mut Report) -> Option<PathBuf> {
    r.section("本机 TeX 编译中文论文");
    let body: String = (1..=10).map(|n| TEX_PAGE.replace("NUM", &n.to_string())).collect();
    std::fs::write(r.dir.join("paper.tex"), TEX.replace("BODY", &body)).ok()?;
    let pdf = r.dir.join("paper.pdf");
    if ["lualatex", "xelatex"].into_iter().any(|engine| compile(r, engine)) {
        return Some(pdf);
    }
    r.line("- 跳过 PDF 面板，可以用 `phase0 pdf 文件` 测自己的 PDF。");
    None
}

/// Builds twice (the table of contents needs two passes to be right) and reports the time of each.
fn compile(r: &mut Report, engine: &str) -> bool {
    // Auxiliary files left from last time affect the result, and can even cause errors when switching engines.
    for ext in ["aux", "out", "toc", "pdf"] {
        let _ = std::fs::remove_file(r.dir.join("paper").with_extension(ext));
    }
    let args = ["-interaction=nonstopmode", "-halt-on-error", "-no-shell-escape", "paper.tex"];
    for round in 1..=2 {
        let t = std::time::Instant::now();
        // The first run may have to build the font cache, and MiKTeX may also have to download packages, so wait a bit
        // longer.
        match exec(Command::new(engine).args(args).current_dir(&r.dir), Duration::from_secs(900)) {
            Ok(o) if o.ok => r.line(&format!("- {engine} 第 {round} 次：{:.1} 秒", t.elapsed().as_secs_f64())),
            Ok(o) => {
                r.line(&format!("- {engine} 编译失败：\n\n```\n{}\n```\n", tail(&o.stdout)));
                return false;
            }
            Err(e) => {
                r.line(&format!("- {e}"));
                return false;
            }
        }
    }
    true
}

/// Renders slides and a PDF with q2, and returns the slides.
fn quarto(r: &mut Report) -> Option<PathBuf> {
    r.section("q2");
    match exec(Command::new("pandoc").arg("--version"), Duration::from_secs(30)) {
        Ok(o) => r.line(&format!("- 本机 {}", o.stdout.lines().next().unwrap_or("pandoc 没有输出版本"))),
        Err(e) => r.line(&format!("- {e}（输出 PDF 需要 3.13 以上）")),
    }
    std::fs::write(r.dir.join("slides.qmd"), QMD).ok()?;
    let mut slides = None;
    for (to, file) in [("revealjs", "slides.html"), ("pdf", "slides.pdf")] {
        let t = std::time::Instant::now();
        let args = ["render", "slides.qmd", "--to", to, "--no-execute"];
        match exec(Command::new("q2").args(args).current_dir(&r.dir), Duration::from_secs(300)) {
            Ok(o) if o.ok && r.dir.join(file).exists() => {
                r.line(&format!("- {to}：成功，{:.1} 秒", t.elapsed().as_secs_f64()));
                if to == "revealjs" {
                    slides = Some(r.dir.join(file));
                }
            }
            Ok(o) => r.line(&format!("- {to}：失败\n\n```\n{}{}\n```", tail(&o.stdout), tail(&o.stderr))),
            Err(e) => {
                r.line(&format!("- {e}。跳过。"));
                return None;
            }
        }
    }
    slides
}

pub fn run_all() -> Result<PathBuf, String> {
    let dir = Path::new("phase0-report");
    std::fs::create_dir_all(dir).map_err(|e| format!("建不了 phase0-report：{e}"))?;
    let dir = std::path::absolute(dir).map_err(|e| e.to_string())?;
    let mut r = Report { dir, text: String::from("# 阶段 0 测量结果\n\n") };
    let _ = writeln!(
        r.text,
        "系统：{} {}，{}",
        sysinfo::System::long_os_version().unwrap_or_default(),
        std::env::consts::ARCH,
        if cfg!(debug_assertions) { "**调试版，数字没有意义，请加 --release**" } else { "正式版" }
    );
    r.measure("空窗口", &["empty"]);
    r.measure("编辑器：1 MB 的 LaTeX", &["edit"]);
    r.measure("编辑器：5 万行 LaTeX", &["big"]);
    r.measure("编辑器：一行 1 万个汉字", &["long"]);
    r.measure("Markdown 和公式", &["md"]);
    if let Some(pdf) = chinese_pdf(&mut r) {
        r.measure("PDF 面板：中文论文", &["pdf", &pdf.to_string_lossy()]);
    }
    let slides = quarto(&mut r);
    if cfg!(windows) {
        let page = slides.map_or("https://example.com".into(), |p| p.to_string_lossy().into_owned());
        r.measure("网页面板", &["web", &page]);
    }
    r.save().map_err(|e| format!("写不进 report.md：{e}"))?;
    Ok(r.dir.join("report.md"))
}

pub fn run() -> ExitCode {
    println!("测量期间会自动打开和关闭几个窗口，大约 5 分钟，请不要操作电脑。\n");
    match run_all() {
        Ok(p) => {
            println!("\n结果在 {}", p.display());
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("{e}");
            ExitCode::FAILURE
        }
    }
}
