//! 要编译哪个文件，用什么引擎。

use std::fs::File;
use std::io::{BufRead as _, BufReader};
use std::path::{Path, PathBuf};

use overglyph_core::project::{self, Engine};

/// 特殊注释只在开头这么多行里找。
const MAGIC_LINES: usize = 20;

/// 文件开头的 `% !TEX 名字 = 值`。
fn magic(path: &Path, names: &[&str]) -> Option<String> {
    let mut reader = BufReader::new(File::open(path).ok()?);
    let mut line = vec![];
    for _ in 0..MAGIC_LINES {
        line.clear();
        if reader.read_until(b'\n', &mut line).ok()? == 0 {
            break;
        }
        let text = String::from_utf8_lossy(&line);
        let Some(rest) = text.trim_start_matches('\u{feff}').trim_start().strip_prefix('%') else { continue };
        let Some(rest) = rest.trim_start_matches(['%', ' ', '\t']).strip_prefix('!') else { continue };
        let Some((key, value)) = rest.split_once('=') else { continue };
        let mut key = key.split_whitespace();
        if key.next().is_some_and(|tex| tex.eq_ignore_ascii_case("tex"))
            && key.next().is_some_and(|key| names.iter().any(|name| key.eq_ignore_ascii_case(name)))
        {
            return Some(value.trim().to_owned());
        }
    }
    None
}

/// 用户正在写 `active` 时应该编译哪个主文件。`entry` 是用户指定的，只要还在就总是它；`last` 是上次编译的。
pub fn main_file(
    entry: Option<&Path>,
    active: Option<&Path>,
    root: Option<&Path>,
    last: Option<&Path>,
) -> Option<PathBuf> {
    if let Some(entry) = entry.filter(|p| p.is_file()) {
        return Some(entry.to_owned());
    }
    let active = active.filter(|p| p.extension().is_some_and(|x| x.eq_ignore_ascii_case("tex")));
    if let Some(active) = active {
        if let Some(main) = magic(active, &["root"]) {
            let main = crate::tidy(active.parent()?, &main);
            if main.is_file() {
                return Some(main);
            }
        }
        if project::is_main_tex(active) {
            return Some(active.to_owned());
        }
    }
    let last = last.filter(|p| p.is_file()).map(Path::to_owned);
    let mains = || last.iter().cloned().chain(root.map(project::main_files).into_iter().flatten());
    // 几个主文件时，读它的那个才对；都没有读就接着上次的
    let reads = |main: &PathBuf| active.is_some_and(|active| quicktex::latexmk::sources(main).contains(active));
    mains().find(reads).or_else(|| mains().next())
}

/// 用哪个引擎；都没有说时用 `usual`。`None` 表示项目的 `.latexmkrc` 自己有规定，不要干涉。
pub fn engine(main: &Path, chosen: Option<Engine>, usual: Engine) -> Option<Engine> {
    let named = magic(main, &["program", "ts-program"]).and_then(|name| match name.to_ascii_lowercase().as_str() {
        "lualatex" => Some(Engine::LuaLatex),
        "xelatex" => Some(Engine::XeLatex),
        "pdflatex" | "latex" => Some(Engine::PdfLatex),
        _ => None,
    });
    let decided = named.or(chosen);
    let own = || quicktex::latexmk::settings(main).lines().any(|l| l.trim_start().starts_with("$pdf_mode"));
    if decided.is_none() && own() { None } else { Some(decided.unwrap_or(usual)) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_the_main_file() {
        let dir = tempfile::tempdir().unwrap();
        let d = dir.path();
        let file = |name: &str, text: &str| {
            let path = d.join(name);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, text).unwrap();
            path
        };
        let slides = file("a-slides.tex", "\\documentclass{beamer}");
        let main = file("main.tex", "\\documentclass{article}");
        let chapter = file("ch/one.tex", "一章");
        let marked = file("ch/two.tex", "%% 说明\n% !TeX root = ../a-slides.tex\n");
        let find = |active: Option<&Path>, last: Option<&Path>| main_file(None, active, Some(d), last);
        assert_eq!(find(None, None).as_ref(), Some(&main), "名字叫 main 的优先");
        assert_eq!(find(Some(&slides), None).as_ref(), Some(&slides), "正在写的就是主文件");
        assert_eq!(find(Some(&chapter), Some(&slides)).as_ref(), Some(&slides), "接着上次的");
        assert_eq!(find(Some(&chapter), Some(&d.join("删了.tex"))).as_ref(), Some(&main));
        let other = file("main_v2.tex", "\\documentclass{article}\n% \\input{ch/one}\n\\input{ch/three.tex}");
        let read = file("ch/three.tex", "三");
        assert_eq!(find(Some(&read), Some(&main)).as_ref(), Some(&other), "读它的那个，不是上次的");
        let found = find(Some(&marked), None).unwrap();
        assert_eq!(found.canonicalize().unwrap(), slides.canonicalize().unwrap());
        assert_eq!(main_file(None, Some(&chapter), None, None), None);
        let fixed = |entry: &Path| main_file(Some(entry), Some(&slides), Some(d), None);
        assert_eq!(fixed(&main).as_ref(), Some(&main), "指定了就总是它");
        assert_eq!(fixed(&d.join("删了.tex")).as_ref(), Some(&slides));
    }

    #[test]
    fn chooses_the_engine() {
        let dir = tempfile::tempdir().unwrap();
        let main = dir.path().join("a.tex");
        std::fs::write(&main, "\\documentclass{article}").unwrap();
        assert_eq!(engine(&main, None, Engine::LuaLatex), Some(Engine::LuaLatex));
        assert_eq!(engine(&main, None, Engine::XeLatex), Some(Engine::XeLatex));
        std::fs::write(dir.path().join(".latexmkrc"), "# x\n$pdf_mode = 5;\n").unwrap();
        assert_eq!(engine(&main, None, Engine::LuaLatex), None);
        assert_eq!(engine(&main, Some(Engine::PdfLatex), Engine::LuaLatex), Some(Engine::PdfLatex));
        std::fs::write(&main, "% !TEX program = XeLaTeX\n").unwrap();
        assert_eq!(engine(&main, Some(Engine::PdfLatex), Engine::LuaLatex), Some(Engine::XeLatex), "文件里写的优先");
    }
}
