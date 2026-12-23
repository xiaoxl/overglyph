//! 项目：一个文件夹，加上它的类型、参考目录和上次打开的文件。

use std::fs::File;
use std::io::Read as _;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

/// 找 `\documentclass` 时每个文件最多读多少。
const HEAD: u64 = 64 * 1024;
/// 最多看多少个 `.tex` 文件，免得在很大的文件夹里耽搁太久。
const MAX_FILES: usize = 300;

/// 项目按什么方式编译。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    /// 整个文件夹是一个 Quarto 项目。
    Quarto,
    /// 有主文件的 LaTeX 项目。
    Latex,
    /// 普通文件夹，每个文件单独处理。
    Folder,
}

impl Kind {
    /// 所有类型，按优先顺序。
    pub const ALL: [Kind; 3] = [Kind::Quarto, Kind::Latex, Kind::Folder];
}

/// 看一个文件夹是什么项目。同时符合几种时取靠前的：Quarto、LaTeX、普通文件夹。
pub fn detect(root: &Path) -> Kind {
    if ["_quarto.yml", "_quarto.yaml"].iter().any(|name| root.join(name).is_file()) {
        Kind::Quarto
    } else if tex_files(root).any(|path| is_main_tex(&path)) {
        Kind::Latex
    } else {
        Kind::Folder
    }
}

/// 文件夹里和下一层的主文件，也就是有 `\documentclass` 的 `.tex`。最可能要编译的在前。
pub fn main_files(root: &Path) -> Vec<PathBuf> {
    let mut found: Vec<_> = tex_files(root).filter(|path| is_main_tex(path)).collect();
    // 顺序本来就是先外层再内层，各自按名字排
    found.sort_by_key(|path| path.file_stem().is_none_or(|stem| !stem.eq_ignore_ascii_case("main")));
    found
}

fn tex_files(root: &Path) -> impl Iterator<Item = PathBuf> {
    let list = |dir: &Path| crate::folder::list(dir).unwrap_or_default();
    let top = list(root);
    // `_book`、`.git` 这类是工具生成的
    let below = top.iter().filter(|e| e.is_dir && !e.name.starts_with(['.', '_'])).flat_map(|e| list(&e.path));
    let files: Vec<_> = top.iter().filter(|e| !e.is_dir).cloned().chain(below.filter(|e| !e.is_dir)).collect();
    let tex = |path: &PathBuf| path.extension().is_some_and(|x| x.eq_ignore_ascii_case("tex"));
    files.into_iter().map(|e| e.path).filter(tex).take(MAX_FILES)
}

/// 这个文件里有没有 `\documentclass`。
pub fn is_main_tex(path: &Path) -> bool {
    let mut head = vec![];
    let read = File::open(path).and_then(|f| f.take(HEAD).read_to_end(&mut head));
    // 命令都是 ASCII，不用管文件是什么编码
    read.is_ok()
        && String::from_utf8_lossy(&head).lines().any(|line| {
            let line = line.trim_start_matches('\u{feff}').trim_start();
            ["\\documentclass", "\\documentstyle"]
                .iter()
                .any(|c| line.strip_prefix(c).is_some_and(|rest| !rest.starts_with(|c: char| c.is_ascii_alphabetic())))
        })
}

/// LaTeX 引擎。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Engine {
    /// LuaLaTeX。
    #[default]
    LuaLatex,
    /// XeLaTeX。
    XeLatex,
    /// pdfLaTeX。
    PdfLatex,
}

impl Engine {
    /// 所有引擎。
    pub const ALL: [Engine; 3] = [Engine::LuaLatex, Engine::XeLatex, Engine::PdfLatex];

    /// 显示给用户的名字。
    pub fn name(self) -> &'static str {
        match self {
            Engine::LuaLatex => "LuaLaTeX",
            Engine::XeLatex => "XeLaTeX",
            Engine::PdfLatex => "pdfLaTeX",
        }
    }
}

/// 记住的一个项目。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Project {
    /// 文件夹。
    pub path: PathBuf,
    /// 用户指定的类型；没有指定就自动检测。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<Kind>,
    /// 用户指定的 LaTeX 引擎；没有指定就按文件和 `.latexmkrc`，再没有就用 LuaLaTeX。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub engine: Option<Engine>,
    /// 用户指定的 LaTeX 主文件；没有指定就看正在写哪个。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub entry: Option<PathBuf>,
    /// 上次编译的 LaTeX 主文件。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub main: Option<PathBuf>,
    /// 参考目录。
    #[serde(default)]
    pub references: Vec<PathBuf>,
    /// 上次打开着的文件。
    #[serde(default)]
    pub files: Vec<PathBuf>,
    /// 侧栏里收起来的几段。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub folded: Vec<Section>,
    /// 上次拆出来的窗口。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub outs: Vec<Out>,
}

/// 一个拆出来的窗口。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Out {
    /// 在屏幕上哪里。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub place: Option<Place>,
    /// 里面的标签，按顺序。
    pub panels: Vec<OutPanel>,
    /// 正显示的那个。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shown: Option<OutPanel>,
}

/// 拆出来的窗口里的一个标签。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum OutPanel {
    /// 正在写的文件。
    File(PathBuf),
    /// PDF。
    Pdf(PathBuf),
    /// 快速预览。
    Markdown,
    /// 网页。
    Web,
}

impl Place {
    /// 几乎没有动过。恢复窗口时系统算边框会差一两个像素，每次都记下来，窗口就越来越大。
    pub fn near(self, other: Place) -> bool {
        let slack = (self.scale / 25).max(4);
        let same = |(a, b): (i32, i32)| a.abs_diff(b) <= slack;
        Place { bounds: other.bounds, ..self } == other && self.bounds.into_iter().zip(other.bounds).all(same)
    }
}

/// 窗口在屏幕上的位置和大小。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Place {
    /// 左、上、宽、高。
    pub bounds: [i32; 4],
    /// 屏幕放大到百分之多少。
    pub scale: u32,
    /// 上面的数字是放大以前的，不是真的像素。
    #[serde(default)]
    pub logical: bool,
    /// 占满屏幕；`bounds` 是还原以后的。
    #[serde(default)]
    pub maximized: bool,
}

/// 侧栏里可以收起来的一段。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Section {
    /// 项目的文件。
    Project,
    /// 参考。
    References,
    /// 大纲。
    Outline,
}

impl Project {
    /// 第一次打开的项目。
    pub fn new(path: PathBuf) -> Project {
        let (references, files, folded) = (vec![], vec![], vec![]);
        Project { path, kind: None, engine: None, entry: None, main: None, references, files, folded, outs: vec![] }
    }
}

/// `path` 是不是在 `root` 里面，或者就是它。同一个位置写法不同时也认得出来。
pub fn contains(root: &Path, path: &Path) -> bool {
    if path.starts_with(root) {
        return true;
    }
    // 文件可能还不存在，那就看它所在的文件夹
    let real = path.canonicalize().or_else(|e| path.parent().ok_or(e)?.canonicalize());
    matches!((root.canonicalize(), real), (Ok(root), Ok(path)) if path.starts_with(&root))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn folder(files: &[(&str, &str)]) -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        for (name, text) in files {
            let path = dir.path().join(name);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        }
        dir
    }

    #[test]
    fn small_moves_do_not_count() {
        let place = |bounds| Place { bounds, scale: 100, logical: false, maximized: false };
        let old = place([307, 130, 606, 493]);
        assert!(old.near(place([306, 130, 608, 494])));
        assert!(!old.near(place([307, 140, 606, 493])));
        assert!(!old.near(Place { maximized: true, ..old }));
    }

    #[test]
    fn detects_the_kind() {
        let main = "% 注释\n  \\documentclass[a4paper]{ctexart}\n";
        for (files, kind) in [
            (&[("_quarto.yml", ""), ("a.tex", main)][..], Kind::Quarto),
            (&[("_quarto.yaml", "")], Kind::Quarto),
            (&[("a.md", ""), ("论文.TEX", main)], Kind::Latex),
            (&[("b.tex", "\u{feff}\\documentclass{article}")], Kind::Latex),
            (&[("paper/a.tex", main)], Kind::Latex),
            // 只有章节、被注释掉的、太深的、生成的，都不算
            (&[("a.tex", "\\section{x}\n% \\documentclass{x}\n\\documentclassx")], Kind::Folder),
            (&[("a/b/c.tex", main), ("_book/a.tex", main)], Kind::Folder),
            // Markdown 和单独的 qmd 按文件处理
            (&[("a.md", ""), ("b.qmd", ""), ("c.html", "")], Kind::Folder),
        ] {
            assert_eq!(detect(folder(files).path()), kind, "{files:?}");
        }
        assert_eq!(detect(Path::new("/没有这个文件夹")), Kind::Folder);
    }

    #[test]
    fn finds_what_is_inside() {
        let dir = folder(&[("a/x.md", ""), ("ab/y.md", "")]);
        let (a, d) = (dir.path().join("a"), dir.path());
        assert!(contains(&a, &a) && contains(&a, &a.join("x.md")) && contains(&a, &a.join("还没有.md")));
        assert!(contains(&a, &d.join("ab/../a/x.md")));
        assert!(!contains(&a, &d.join("ab/y.md")) && !contains(&a, d));
    }

    #[test]
    fn old_records_still_load() {
        let p: Project = serde_json::from_str(r#"{"path": "/x"}"#).unwrap();
        assert_eq!(p, Project::new("/x".into()));
        let p = Project { kind: Some(Kind::Latex), ..p };
        let json = serde_json::to_string(&p).unwrap();
        assert!(json.contains(r#""kind":"latex""#));
        assert_eq!(serde_json::from_str::<Project>(&json).unwrap(), p);
    }
}
