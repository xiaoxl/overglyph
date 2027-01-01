//! Pasting pictures: where to save them, what to call them, and what to write into the body.

use std::io::{self, Write as _};
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

use regex::Regex;

use crate::language::Language;

/// Pictures without a name (such as screenshots) go into this folder inside the pictures folder, sorted by date.
const UNNAMED: &str = "pics";

/// Where a picture without a name is saved and what it is called: `pics/2026-12-23/153012`.
pub fn unnamed(folder: &Path, date: &str, time: &str) -> (PathBuf, String) {
    (folder.join(UNNAMED).join(date), time.to_owned())
}

/// Removes characters that cause trouble in LaTeX and Markdown paths.
pub fn clean(name: &str) -> String {
    let kept: String = name.chars().map(|c| if c.is_alphanumeric() || "-_.+".contains(c) { c } else { '-' }).collect();
    let kept = kept.trim_matches(['-', '.']);
    if kept.is_empty() { "picture".to_owned() } else { kept.to_owned() }
}

/// Writes a new file without overwriting an existing one, and returns its location. Adds a number if the name is taken.
pub fn write_new(dir: &Path, stem: &str, extension: &str, bytes: &[u8]) -> io::Result<PathBuf> {
    std::fs::create_dir_all(dir)?;
    for n in 1u32.. {
        let name = if n == 1 { stem.to_owned() } else { format!("{stem}-{n}") };
        let path = dir.join(format!("{name}.{extension}"));
        // Claim the name first; if it is taken, try another
        let mut file = match std::fs::File::create_new(&path) {
            Ok(file) => file,
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e),
        };
        if let Err(e) = file.write_all(bytes) {
            drop(file);
            let _ = std::fs::remove_file(&path);
            return Err(e);
        }
        return Ok(path);
    }
    unreachable!("there is always an unused number")
}

/// How to write this file's path as seen from `base`, always with `/`.
pub fn relative(base: &Path, file: &Path) -> String {
    crate::complete::relative(base, file)
}

/// What to write to insert these pictures at `cursor`, and where in it the cursor goes afterwards. `unit` is one level
/// of indentation.
pub fn insertion(language: Language, text: &str, cursor: usize, pictures: &[String], unit: &str) -> (String, usize) {
    let (before, after) = text.split_at_checked(cursor).unwrap_or((text, ""));
    let line = before.rsplit('\n').next().unwrap_or_default();
    let rest = after.lines().next().unwrap_or_default();
    if language != Language::Latex {
        let one = |path: &String| {
            let path = if path.contains([' ', '(', ')']) { format!("<{path}>") } else { path.clone() };
            format!("![]({path})")
        };
        return (pictures.iter().map(one).collect::<Vec<_>>().join("\n\n"), 2);
    }
    let blank = line.trim().is_empty();
    // In the middle of a half-written sentence, or already inside a figure environment: only the picture itself
    if in_figure(before) || !rest.trim().is_empty() {
        let one = |path: &String| format!("\\includegraphics[width=0.8\\linewidth]{{{path}}}");
        let text = pictures.iter().map(one).collect::<Vec<_>>().join("\n");
        let end = text.len();
        return (text, end);
    }
    let indent = &line[..line.len() - line.trim_start().len()];
    let (mut out, mut caret) = (if blank { String::new() } else { format!("\n{indent}") }, None);
    for (i, path) in pictures.iter().enumerate() {
        if i > 0 {
            out.push_str(&format!("\n{indent}"));
        }
        let label = label(Path::new(path));
        out.push_str(&format!(
            "\\begin{{figure}}[htbp]\n{indent}{unit}\\centering\n{indent}{unit}\\includegraphics[width=0.8\\linewidth]{{{path}}}\n{indent}{unit}\\caption{{"
        ));
        caret.get_or_insert(out.len());
        out.push_str(&format!("}}\n{indent}{unit}\\label{{fig:{label}}}\n{indent}\\end{{figure}}"));
    }
    let caret = caret.unwrap_or(out.len());
    (out, caret)
}

/// The name used to reference this picture. Names made from the time include the date, so that the same time on another
/// day doesn't clash.
fn label(path: &Path) -> String {
    let name = |part: Option<&std::ffi::OsStr>| clean(&part.unwrap_or_default().to_string_lossy());
    let stem = name(path.file_stem());
    if stem.chars().all(|c| c.is_ascii_digit() || c == '-') {
        format!("{}-{stem}", name(path.parent().and_then(Path::file_name)))
    } else {
        stem
    }
}

/// Whether there is a `figure`, `subfigure`, `wrapfigure` or similar before this that has not ended yet.
fn in_figure(before: &str) -> bool {
    static ENDS: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"\\(begin|end)\s*\{[a-zA-Z]*figure\*?\}").expect("fixed expression"));
    let depth = ENDS.captures_iter(before).fold(0i32, |n, end| if &end[1] == "begin" { n + 1 } else { (n - 1).max(0) });
    depth > 0
}

/// Whether the main file seems not to load a package that can insert pictures. When in doubt, assumes it does, so as
/// not to bother the user.
pub fn lacks_graphicx(main: &str) -> bool {
    let preamble = main.split("\\begin{document}").next().unwrap_or_default();
    let known =
        ["graphic", "tikz", "pgf", "beamer", "\\input", "\\include", "subfiles", "standalone", "\\usepackage{./"];
    main.contains("\\begin{document}")
        && preamble.contains("\\documentclass")
        && !known.iter().any(|name| preamble.contains(name))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn insert(language: Language, text: &str, pictures: &[&str]) -> String {
        let cursor = text.find('|').unwrap();
        let text = text.replacen('|', "", 1);
        let pictures: Vec<_> = pictures.iter().map(|p| p.to_string()).collect();
        let (new, caret) = insertion(language, &text, cursor, &pictures, "  ");
        format!("{}{}|{}{}", &text[..cursor], &new[..caret], &new[caret..], &text[cursor..])
    }

    #[test]
    fn writes_the_right_syntax() {
        let tex = |text: &str| insert(Language::Latex, text, &["figures/a-1.png"]);
        let figure = "\\begin{figure}[htbp]\n  \\centering\n  \\includegraphics[width=0.8\\linewidth]{figures/a-1.png}\n  \\caption{|}\n  \\label{fig:a-1}\n\\end{figure}";
        assert_eq!(tex("x\n\n|\ny"), format!("x\n\n{figure}\ny"));
        assert_eq!(tex("一句话。|\n"), format!("一句话。\n{figure}\n"));
        let only = "\\includegraphics[width=0.8\\linewidth]{figures/a-1.png}|";
        assert_eq!(tex("\\begin{figure}\n  |\n\\end{figure}"), format!("\\begin{{figure}}\n  {only}\n\\end{{figure}}"));
        assert_eq!(tex("a | b"), format!("a {only} b"));
        assert!(tex("\\begin{figure}\\end{figure}\n|").contains("\\caption"));

        assert_eq!(insert(Language::Markdown, "见 |", &["img/a.png"]), "见 ![|](img/a.png)");
        assert_eq!(insert(Language::Quarto, "|", &["a b.png", "c.png"]), "![|](<a b.png>)\n\n![](c.png)");
    }

    #[test]
    fn finds_a_place_and_a_name() {
        let dir = tempfile::tempdir().unwrap();
        let assets = dir.path().join("assets");
        let write = |dir: &Path, stem: &str| write_new(dir, stem, "png", b"x").unwrap();
        assert_eq!(write(&assets, "论文"), assets.join("论文.png"));
        assert_eq!(write(&assets, "论文"), assets.join("论文-2.png"), "不覆盖");
        let (day, time) = unnamed(&assets, "2026-12-23", "153012");
        let shot = write(&day, &time);
        assert_eq!(relative(dir.path(), &shot), "assets/pics/2026-12-23/153012.png");
        assert_eq!(label(&shot), "2026-12-23-153012");
        assert_eq!(label(Path::new("assets/a.png")), "a");
        assert_eq!((clean("a b#1%.x"), clean("  ")), ("a-b-1-.x".to_owned(), "picture".to_owned()));
    }

    #[test]
    fn notices_a_missing_package() {
        let main = |line: &str| format!("\\documentclass{{article}}\n{line}\n\\begin{{document}}");
        assert!(lacks_graphicx(&main("")));
        assert!(!lacks_graphicx(&main("\\usepackage{amsmath,graphicx}")));
        assert!(!lacks_graphicx(&main("\\input{preamble}")));
        assert!(!lacks_graphicx("Chapter."));
    }
}
