//! 用本机的 Quarto 和 LuaLaTeX 试替身。没有装的就跳过。

use std::fs;
use std::path::Path;
use std::time::Instant;

use host::process::Cancel;
use overglyph_quarto::engine::Typesetter;
use overglyph_quarto::{Output, Setup, Vars, run};
use overglyph_tex::quicktex::Why;

fn has(program: &str) -> bool {
    let found = std::process::Command::new(program).arg("--version").output().is_ok();
    if !found {
        eprintln!("没有 {program}，跳过");
    }
    found
}

fn render(path: &Path, typesetter: Option<&mut Typesetter>) -> Output {
    let begun = Instant::now();
    let kind = if typesetter.is_some() { "替身" } else { "照旧" };
    let setup = Setup { execute: false, vars: &Vars::new(), typesetter };
    let output = run(path, Some("pdf"), setup, &Cancel::default()).unwrap();
    eprintln!("{kind} {:.2} 秒 {:?}", begun.elapsed().as_secs_f32(), output.tool);
    output
}

/// PDF 里的文字；没有 `pdftotext` 时是空的。
fn text(pdf: &Path) -> String {
    let said = std::process::Command::new("pdftotext").args(["-layout"]).arg(pdf).arg("-").output();
    said.map(|said| String::from_utf8_lossy(&said.stdout).into_owned()).unwrap_or_default()
}

#[test]
fn quarto_uses_the_waiting_engine() {
    if !(has("q2") || has("quarto")) || !has("lualatex") {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let cache = dir.path().join("cache");
    let mut typesetter = Typesetter::new(Path::new(env!("CARGO_BIN_EXE_quarto-tex-stand-in")), &cache).unwrap();
    let file = dir.path().join("doc/a b.qmd");
    fs::create_dir_all(file.parent().unwrap()).unwrap();
    let write = |words: &str| {
        let head = "---\ntitle: T\nformat:\n  pdf:\n    documentclass: article\n---\n\n";
        fs::write(&file, format!("{head}See @sec-two.\n\n# One\n\n{words}\n\n# Two {{#sec-two}}\n\nEnd.\n")).unwrap();
    };
    write("First words.");
    let output = render(&file, Some(&mut typesetter));
    assert!(output.ok, "{:?}", output.problems);
    assert!(output.sync.is_some(), "对应关系");
    eprintln!("{}", overglyph_tex::quicktex::notes::all().join("\n"));
    assert_eq!(typesetter.why, Some(Why::First));
    typesetter.settle();

    write("Other words.");
    let output = render(&file, Some(&mut typesetter));
    assert_eq!((output.ok, typesetter.why), (true, None), "{:?}", output.problems);
    let pdf = output.result.unwrap();
    let ours = text(&pdf);
    // 和 Quarto 自己做的一样
    assert_eq!(ours, text(&render(&file, None).result.unwrap()));
    let left: Vec<_> = fs::read_dir(file.parent().unwrap()).unwrap().map(|e| e.unwrap().file_name()).collect();
    assert_eq!(left.len(), 3, "只多了 PDF 和 .quarto：{left:?}");

    // 有错误时由真的引擎来，和平常一样说明
    write("Bad.\n\n```{=latex}\n\\undefinedcommand\n```");
    let (output, plain) = (render(&file, Some(&mut typesetter)), render(&file, None));
    assert_eq!((output.ok, plain.ok), (false, false));
    assert_eq!(output.problems, plain.problems);
    write("Good again.");
    assert!(render(&file, Some(&mut typesetter)).ok);
}
