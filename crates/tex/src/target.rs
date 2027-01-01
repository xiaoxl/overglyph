//! Which file to build, and with which engine.

use std::fs::File;
use std::io::{BufRead as _, BufReader};
use std::path::{Path, PathBuf};

use overglyph_core::project::{self, Engine};
use quicktex::rc::Settings;

/// Magic comments are only looked for in this many lines at the start.
const MAGIC_LINES: usize = 20;

/// `% !TEX name = value` at the start of the file.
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

/// Which main file to build while the user is editing `active`. `entry` was chosen by the user and always wins as long
/// as it exists; `last` is the one built last time.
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
    let named = || root.map(named_mains).into_iter().flatten();
    let mains = || last.iter().cloned().chain(named()).chain(root.map(project::main_files).into_iter().flatten());
    // With several main files, the right one is the one that reads it; if none does, stay with the last one
    let reads = |main: &PathBuf| active.is_some_and(|active| quicktex::latexmk::sources(main).contains(active));
    mains().find(reads).or_else(|| mains().next())
}

/// The main files that the `latexmkrc` in this folder names.
fn named_mains(root: &Path) -> Vec<PathBuf> {
    let names = Settings::of(&root.join("x.tex")).mains.into_iter();
    let files = names.map(|name| crate::tidy(root, &name)).map(|path| match path.extension() {
        Some(_) => path,
        None => path.with_extension("tex"),
    });
    files.filter(|path| path.is_file()).collect()
}

/// Which engine to use; `usual` if nothing says otherwise. `None` means that a `latexmkrc` decides in a way we don't
/// understand, and we should not interfere.
pub fn engine(main: &Path, chosen: Option<Engine>, usual: Engine) -> Option<Engine> {
    let named = magic(main, &["program", "ts-program"]).and_then(|name| match name.to_ascii_lowercase().as_str() {
        "lualatex" => Some(Engine::LuaLatex),
        "xelatex" => Some(Engine::XeLatex),
        "pdflatex" | "latex" => Some(Engine::PdfLatex),
        _ => None,
    });
    let decided = named.or(chosen);
    if decided.is_some() {
        return decided;
    }
    let settings = Settings::of(main);
    match settings.engine.filter(|_| settings.odd.is_none()) {
        Some(quicktex::Engine::LuaLatex) => Some(Engine::LuaLatex),
        Some(quicktex::Engine::XeLatex) => Some(Engine::XeLatex),
        Some(quicktex::Engine::PdfLatex) => Some(Engine::PdfLatex),
        None => (!settings.has_engine).then_some(usual),
    }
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
        file("deep/er/paper.tex", "\\documentclass{article}");
        let rc = file("latexmkrc", "@default_files = ('deep/er/paper');");
        assert_eq!(find(None, None), Some(d.join("deep/er/paper.tex")), "latexmkrc 里写的优先于猜的");
        std::fs::remove_file(rc).unwrap();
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
        assert_eq!(engine(&main, None, Engine::LuaLatex), Some(Engine::XeLatex));
        std::fs::write(dir.path().join(".latexmkrc"), "$pdf_mode = $ENV{MODE};\n").unwrap();
        assert_eq!(engine(&main, None, Engine::LuaLatex), None, "看不懂就不干涉");
        assert_eq!(engine(&main, Some(Engine::PdfLatex), Engine::LuaLatex), Some(Engine::PdfLatex));
        std::fs::write(&main, "% !TEX program = XeLaTeX\n").unwrap();
        assert_eq!(engine(&main, Some(Engine::PdfLatex), Engine::LuaLatex), Some(Engine::XeLatex), "文件里写的优先");
    }
}
