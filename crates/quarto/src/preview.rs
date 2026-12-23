//! 常驻的实时预览：`q2 preview`，没有装 q2 时用 Quarto 1 的 `quarto preview`。
//! 它自己盯着磁盘上的文件，我们只管启动、找到网址和结束。

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU32, Ordering};

use host::process::{self, Cancel};

use crate::{Failure, Tool, Vars, io_failure, plain, programs};

/// 不是网页的格式，预览每次都要重新做一份文件。
const FILES: [&str; 17] = [
    "pdf",
    "typst",
    "beamer",
    "latex",
    "context",
    "docx",
    "odt",
    "rtf",
    "pptx",
    "epub",
    "ipynb",
    "md",
    "gfm",
    "commonmark",
    "markdown",
    "hugo",
    "jats",
];

/// 文档写了哪些格式，按先后。文档没有写就看项目配置 `project` 里的。
pub fn declared(text: &str, project: Option<&str>) -> Vec<String> {
    let head = text.trim_start_matches('\u{feff}').strip_prefix("---").map(|rest| {
        let lines = rest.lines().skip(1).take_while(|line| !matches!(line.trim_end(), "---" | "..."));
        lines.collect::<Vec<_>>().join("\n")
    });
    let names = head.map(|head| formats(&head)).unwrap_or_default();
    if names.is_empty() { project.map(formats).unwrap_or_default() } else { names }
}

/// 要用 `--to` 指定哪一种网页格式；`None` 表示文档自己的就是。没有写网页格式的，也可以当网页看。
pub fn web_format(names: &[String]) -> Option<String> {
    // 扩展的格式写成 `期刊-pdf`
    let last = |name: &str| name.rsplit('-').next().unwrap_or_default().to_owned();
    match names.iter().position(|name| !FILES.contains(&&*last(name))) {
        Some(0) => None,
        Some(ix) => Some(names[ix].clone()),
        None => match last(names.first()?).as_str() {
            "beamer" | "pptx" => Some("revealjs".to_owned()),
            _ => Some("html".to_owned()),
        },
    }
}

/// YAML 最外层的 `format` 里有哪些名字。只认常见的几种写法，认不出来就当没有写。
fn formats(yaml: &str) -> Vec<String> {
    let clean = |text: &str| {
        let text = text.split(" #").next().unwrap_or_default().trim().trim_start_matches("- ");
        text.split(':').next().unwrap_or_default().trim().trim_matches(['"', '\'']).to_owned()
    };
    let mut lines = yaml.lines().skip_while(|line| !line.starts_with("format:"));
    let Some(first) = lines.next() else { return vec![] };
    let value = first["format:".len()..].split(" #").next().unwrap_or_default().trim();
    let names: Vec<String> = if let Some(list) = value.strip_prefix(['[', '{']) {
        list.trim_end_matches([']', '}']).split(',').map(clean).collect()
    } else if !value.is_empty() {
        vec![clean(value)]
    } else {
        let blank = |line: &&str| !line.trim().is_empty() && !line.trim_start().starts_with('#');
        let inside: Vec<_> = lines.filter(blank).take_while(|line| line.starts_with([' ', '-'])).collect();
        let indent = |line: &str| line.len() - line.trim_start().len();
        let outer = inside.first().map_or(0, |line| indent(line));
        inside.into_iter().filter(|line| indent(line) == outer).map(clean).collect()
    };
    names.into_iter().filter(|name| !name.is_empty()).collect()
}

/// 这个文件属于哪个 Quarto 项目：往上找最近的 `_quarto.yml`。
pub fn project(file: &Path) -> Option<(PathBuf, PathBuf)> {
    file.ancestors().skip(1).find_map(|folder| {
        let config = ["_quarto.yml", "_quarto.yaml"].map(|name| folder.join(name)).into_iter().find(|p| p.is_file())?;
        Some((folder.to_owned(), config))
    })
}

/// 以前渲染好的 PDF 和网页，最近做的在前：先看项目的输出文件夹，再看文件旁边。
pub fn made(file: &Path) -> Vec<PathBuf> {
    let output = project(file).and_then(|(root, config)| {
        let folder = output_folder(&std::fs::read_to_string(config).ok()?)?;
        Some(root.join(folder).join(file.strip_prefix(&root).ok()?))
    });
    let newest = |extensions: &[&str]| {
        let paths = output.iter().map(PathBuf::as_path).chain([file]);
        let paths = paths.flat_map(|path| extensions.iter().map(|extension| path.with_extension(extension)));
        // 两处都有时，旁边的是以前留下的
        paths.filter(|path| path != file).find_map(|path| {
            let about = path.metadata().ok().filter(|about| about.is_file())?;
            Some((about.modified().ok()?, path))
        })
    };
    let mut found: Vec<_> = [newest(&["pdf"]), newest(&["html", "htm"])].into_iter().flatten().collect();
    found.sort_by_key(|(time, _)| std::cmp::Reverse(*time));
    found.into_iter().map(|(_, path)| path).collect()
}

/// 项目配置里的输出文件夹；没有写就按项目类型。`None` 表示放在文件旁边。
fn output_folder(yaml: &str) -> Option<String> {
    let lines = yaml.lines().skip_while(|line| !line.starts_with("project:")).skip(1);
    let lines: Vec<_> = lines.take_while(|line| line.is_empty() || line.starts_with([' ', '#'])).collect();
    let value = |key: &str| {
        let value = lines.iter().find_map(|line| line.trim().strip_prefix(key)?.strip_prefix(':'))?;
        let value = value.split(" #").next()?.trim().trim_matches(['"', '\'']);
        (!value.is_empty()).then(|| value.to_owned())
    };
    value("output-dir").or_else(|| match value("type")?.as_str() {
        "website" => Some("_site".to_owned()),
        "book" => Some("_book".to_owned()),
        _ => None,
    })
}

/// 一个实时预览。丢掉它，程序就结束。
pub struct Preview {
    cancel: Cancel,
    /// q2 的临时文件；强制结束时它来不及自己删。
    data: PathBuf,
}

impl Default for Preview {
    fn default() -> Self {
        static COUNT: AtomicU32 = AtomicU32::new(0);
        let name = format!("overglyph-preview-{}-{}", std::process::id(), COUNT.fetch_add(1, Ordering::Relaxed));
        Preview { cancel: Cancel::default(), data: std::env::temp_dir().join(name) }
    }
}

impl Preview {
    /// 准备好在另一个线程里运行的那一部分。`folder` 是项目文件夹，没有项目时是文件所在的文件夹。
    pub fn runner(&self, file: PathBuf, folder: PathBuf, to: Option<String>, vars: Vars) -> Runner {
        Runner { cancel: self.cancel.clone(), data: self.data.clone(), file, folder, to, vars }
    }

    /// 结束它和它启动的程序。
    pub fn stop(&self) {
        self.cancel.cancel();
        let _ = std::fs::remove_dir_all(&self.data);
    }
}

impl Drop for Preview {
    fn drop(&mut self) {
        self.stop();
    }
}

/// 见 [`Preview::runner`]。
pub struct Runner {
    cancel: Cancel,
    data: PathBuf,
    file: PathBuf,
    folder: PathBuf,
    to: Option<String>,
    vars: Vars,
}

impl Runner {
    /// 一直运行到它结束。能看了就调用 `ready`，给出网址。自己停下来时返回它最后说的话。
    pub fn run(self, mut ready: impl FnMut(Tool, String)) -> Result<String, Failure> {
        let ended = match self.serve(Tool::Q2, &mut ready) {
            Err(Failure::NoQuarto) => self.serve(Tool::Quarto1, &mut ready),
            ended => ended,
        };
        let _ = std::fs::remove_dir_all(&self.data);
        ended
    }

    fn serve(&self, tool: Tool, ready: &mut impl FnMut(Tool, String)) -> Result<String, Failure> {
        let inside = self.file.strip_prefix(&self.folder).unwrap_or(&self.file);
        let mut result = Err(process::Failure::NotFound);
        let mut said: Vec<String> = vec![];
        for program in programs(tool) {
            let mut command = Command::new(program);
            // 以 - 开头的文件名不能当成选项
            command.arg("preview").arg(Path::new(".").join(inside)).arg("--no-browser");
            command.current_dir(&self.folder).envs(&self.vars).env("NO_COLOR", "1");
            if tool == Tool::Q2 {
                std::fs::create_dir_all(&self.data).map_err(Failure::Io)?;
                command.arg("--data-dir").arg(&self.data);
            }
            if let Some(to) = &self.to {
                command.args(["--to", to]);
            }
            let mut found = false;
            result = process::serve(command, &self.cancel, |line| {
                let line = plain(line);
                if !found && let Some(url) = address(&line) {
                    found = true;
                    ready(tool, url);
                }
                if !line.trim().is_empty() {
                    // 只留最后几行，它可能一直开着
                    if said.len() == 6 {
                        said.remove(0);
                    }
                    said.push(line);
                }
            });
            if !matches!(result, Err(process::Failure::NotFound)) {
                break;
            }
        }
        result.map_err(io_failure)?;
        Ok(said.join("\n"))
    }
}

fn address(line: &str) -> Option<String> {
    let local = ["http://127.0.0.1:", "http://localhost:"];
    line.split_whitespace().find(|word| local.iter().any(|start| word.starts_with(start))).map(str::to_owned)
}

/// q2 预览项目时，另一页的网址。`page` 从项目文件夹算起。
pub fn page(url: &str, page: &Path) -> String {
    let mut out = url.split(['?', '#']).next().unwrap_or_default().to_owned() + "?page=";
    for (i, part) in page.components().enumerate() {
        if i > 0 {
            out.push_str("%2F");
        }
        for byte in part.as_os_str().to_string_lossy().bytes() {
            match byte {
                b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'-' | b'_' | b'.' => out.push(byte.into()),
                _ => out.push_str(&format!("%{byte:02X}")),
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn picks_a_web_format() {
        let of = |yaml: &str| declared(&format!("---\ntitle: a\n{yaml}\n---\n\nformat: pdf\n"), None);
        let web = |yaml: &str| web_format(&of(yaml));
        let to = |name: &str| Some(name.to_owned());
        assert_eq!(web(""), None);
        assert_eq!(web("format: html"), None);
        assert_eq!(web("format: revealjs # 幻灯片"), None);
        assert_eq!((of("format: \"pdf\""), web("format: \"pdf\"")), (vec!["pdf".to_owned()], to("html")));
        assert_eq!(web("format: acm-pdf"), to("html"));
        assert_eq!(web("format: beamer"), to("revealjs"));
        assert_eq!(web("format:\n  pdf:\n    toc: true\n  html: default\nlang: zh"), to("html"));
        assert_eq!(web("format:\n  html:\n    toc: true\n  pdf: default"), None);
        assert_eq!(web("format:\n- typst\n- revealjs"), to("revealjs"));
        assert_eq!(web("format: [pdf, docx]"), to("html"));
        let project = Some("project:\n  type: website\nformat:\n  pdf: default\n");
        assert_eq!(declared("text", project), ["pdf"]);
        assert_eq!(declared("---\r\nformat: html\r\n---\r\n", project), ["html"]);
    }

    #[test]
    fn finds_and_builds_addresses() {
        let url = address("  → http://127.0.0.1:4100/?page=a.qmd").unwrap();
        assert_eq!(url, "http://127.0.0.1:4100/?page=a.qmd");
        assert_eq!(address("Browse at http://localhost:3467/").unwrap(), "http://localhost:3467/");
        assert_eq!(address("see https://quarto.org"), None);
        assert_eq!(page(&url, &Path::new("s").join("中 a.qmd")), "http://127.0.0.1:4100/?page=s%2F%E4%B8%AD%20a.qmd");
    }

    #[test]
    fn finds_the_project() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("a/b/c.qmd");
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        let config = dir.path().join("a/_quarto.yml");
        std::fs::write(&config, "").unwrap();
        assert_eq!(project(&file), Some((dir.path().join("a"), config)));
    }

    #[test]
    fn finds_what_was_made_before() {
        let dir = tempfile::tempdir().unwrap();
        let file = |name: &str, text: &str, age: u64| {
            let path = dir.path().join(name);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, text).unwrap();
            let time = std::time::SystemTime::now() - std::time::Duration::from_secs(age);
            std::fs::File::options().write(true).open(&path).unwrap().set_modified(time).unwrap();
            path
        };
        let doc = file("s/a.qmd", "", 0);
        assert!(made(&doc).is_empty());
        let pdf = file("s/a.pdf", "", 20);
        let old = file("s/a.html", "", 30);
        assert_eq!(made(&doc), [pdf.clone(), old]);
        file("_quarto.yml", "project:\n  type: website\n", 0);
        let page = file("_site/s/a.html", "", 10);
        assert_eq!(made(&doc), [page, pdf]);

        let folder = |yaml: &str| output_folder(yaml);
        assert_eq!(folder("project:\n  type: book\n  output-dir: \"docs\" # 发布\n").as_deref(), Some("docs"));
        assert_eq!(folder("project:\n  type: book\n").as_deref(), Some("_book"));
        assert_eq!(folder("format:\n  type: website\n"), None);
    }
}
