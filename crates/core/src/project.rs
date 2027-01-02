//! A project: a folder, plus its kind, reference folders and the files open last time.

use std::path::{Path, PathBuf};

pub use quicktex::target::{is_main_tex, main_files};
use serde::{Deserialize, Serialize};

/// How a project is built.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    /// The whole folder is a Quarto project.
    Quarto,
    /// A LaTeX project with a main file.
    Latex,
    /// A plain folder, where each file is handled on its own.
    Folder,
}

impl Kind {
    /// All kinds, in order of priority.
    pub const ALL: [Kind; 3] = [Kind::Quarto, Kind::Latex, Kind::Folder];
}

/// Tells what kind of project a folder is. When several fit, the first one wins: Quarto, LaTeX, plain folder.
pub fn detect(root: &Path) -> Kind {
    if ["_quarto.yml", "_quarto.yaml"].iter().any(|name| root.join(name).is_file()) {
        Kind::Quarto
    } else if !main_files(root).is_empty() {
        Kind::Latex
    } else {
        Kind::Folder
    }
}

/// A LaTeX engine.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Engine {
    /// LuaLaTeX.
    #[default]
    LuaLatex,
    /// XeLaTeX.
    XeLatex,
    /// pdfLaTeX.
    PdfLatex,
}

impl Engine {
    /// All engines.
    pub const ALL: [Engine; 3] = [Engine::LuaLatex, Engine::XeLatex, Engine::PdfLatex];

    /// The name shown to the user.
    pub fn name(self) -> &'static str {
        match self {
            Engine::LuaLatex => "LuaLaTeX",
            Engine::XeLatex => "XeLaTeX",
            Engine::PdfLatex => "pdfLaTeX",
        }
    }
}

/// A remembered project.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Project {
    /// The folder.
    pub path: PathBuf,
    /// The kind the user chose; detected automatically if not set.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<Kind>,
    /// The LaTeX engine the user chose; if not set, follows the file and `.latexmkrc`, and otherwise uses LuaLaTeX.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub engine: Option<Engine>,
    /// The LaTeX main file the user chose; if not set, depends on which file is being written.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub entry: Option<PathBuf>,
    /// The LaTeX main file built last time.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub main: Option<PathBuf>,
    /// Reference folders.
    #[serde(default)]
    pub references: Vec<PathBuf>,
    /// The files open last time.
    #[serde(default)]
    pub files: Vec<PathBuf>,
    /// The folded sections in the sidebar.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub folded: Vec<Section>,
    /// The windows pulled out last time.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub outs: Vec<Out>,
}

/// A pulled-out window.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Out {
    /// Where it is on the screen.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub place: Option<Place>,
    /// The tabs in it, in order.
    pub panels: Vec<OutPanel>,
    /// The one being shown.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shown: Option<OutPanel>,
}

/// A tab in a pulled-out window.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum OutPanel {
    /// A file being written.
    File(PathBuf),
    /// A PDF.
    Pdf(PathBuf),
    /// The quick preview.
    Markdown,
    /// A web page.
    Web,
}

impl Place {
    /// Hardly moved at all. When restoring a window, the system's border calculation is off by a pixel or two;
    /// recording that every time would make the window grow and grow.
    pub fn near(self, other: Place) -> bool {
        let slack = (self.scale / 25).max(4);
        let same = |(a, b): (i32, i32)| a.abs_diff(b) <= slack;
        Place { bounds: other.bounds, ..self } == other && self.bounds.into_iter().zip(other.bounds).all(same)
    }
}

/// A window's position and size on the screen.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Place {
    /// Left, top, width, height.
    pub bounds: [i32; 4],
    /// The screen's scaling in percent.
    pub scale: u32,
    /// The numbers above are from before scaling, not real pixels.
    #[serde(default)]
    pub logical: bool,
    /// Fills the screen; `bounds` is the size after restoring.
    #[serde(default)]
    pub maximized: bool,
}

/// A section in the sidebar that can be folded.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Section {
    /// The project's files.
    Project,
    /// References.
    References,
    /// The outline.
    Outline,
}

impl Project {
    /// A project opened for the first time.
    pub fn new(path: PathBuf) -> Project {
        let (references, files, folded) = (vec![], vec![], vec![]);
        Project { path, kind: None, engine: None, entry: None, main: None, references, files, folded, outs: vec![] }
    }
}

/// Whether `path` is inside `root`, or is `root` itself. Also recognizes the same location written in different ways.
pub fn contains(root: &Path, path: &Path) -> bool {
    if path.starts_with(root) {
        return true;
    }
    // The file may not exist yet; in that case look at the folder it is in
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
            // Files with only sections, commented out, too deep or generated don't count
            (&[("a.tex", "\\section{x}\n% \\documentclass{x}\n\\documentclassx")], Kind::Folder),
            (&[("a/b/c.tex", main), ("_book/a.tex", main)], Kind::Folder),
            // Markdown and single qmd files are handled as files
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
