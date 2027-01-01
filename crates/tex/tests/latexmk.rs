//! Builds for real with the local TeX. Skipped if TeX is not installed.

use std::path::Path;
use std::process::Command;
use std::time::{Duration, Instant};

use host::process::Cancel;
use overglyph_tex::log::Level;
use overglyph_tex::quicktex::latexmk::{Failure, run};
use overglyph_tex::quicktex::{Engine, Job};
use overglyph_tex::synctex::SyncTex;

fn job(main: &Path, engine: Option<Engine>) -> Job {
    Job::new(main.to_owned(), engine)
}

fn has_tex() -> bool {
    let found = ["latexmk", "lualatex"].iter().all(|c| Command::new(c).arg("--version").output().is_ok());
    if !found {
        eprintln!("没有 latexmk 或 lualatex，跳过");
    }
    found
}

#[test]
fn compiles_reports_and_locates() {
    if !has_tex() {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    // Spaces and Chinese must both work
    let dir = dir.path().join("我的 论文");
    std::fs::create_dir_all(dir.join("ch")).unwrap();
    let (main, one) = (dir.join("main.tex"), dir.join("ch/one.tex"));
    let text = "\\documentclass{article}\n\\begin{document}\nFirst line.\n\n\\include{ch/one}\n\\end{document}\n";
    std::fs::write(&main, text).unwrap();
    // A file built next to the source earlier must not be taken for this result
    std::fs::write(dir.join("main.pdf"), "旧的").unwrap();
    std::fs::write(&one, "Chapter \\oops\n\nSecond \\ref{no}.\n").unwrap();

    let out = run(&job(&main, Some(Engine::LuaLatex)), false, &Cancel::default()).unwrap();
    assert!(!out.ok);
    let first = &out.problems[0];
    assert_eq!((first.level, first.file.as_deref(), first.line), (Level::Error, Some(&*one), Some(1)));
    assert!(first.message.contains("\\oops"), "{first:?}");

    // latexmk doesn't run again when it finds that no file changed; the errors must still be shown
    let again = run(&job(&main, Some(Engine::LuaLatex)), false, &Cancel::default()).unwrap();
    assert_eq!((again.ok, &again.problems), (false, &out.problems));

    std::fs::write(&one, "Chapter\n\nSecond \\ref{no}.\n").unwrap();
    let out = run(&job(&main, Some(Engine::LuaLatex)), false, &Cancel::default()).unwrap();
    assert!(out.ok, "{:?}", out.problems);
    assert!(
        out.problems.iter().any(|p| p.level == Level::Warning && p.line == Some(3) && p.file.as_deref() == Some(&one))
    );
    let pdf = out.pdf.unwrap();
    assert_eq!(pdf, dir.join("out").join("main.pdf"));
    let mut names: Vec<_> = std::fs::read_dir(&dir).unwrap().map(|e| e.unwrap().file_name()).collect();
    names.sort();
    assert_eq!(names, ["ch", "main.pdf", "main.tex", "out"], "别的地方不留文件");

    let sync = SyncTex::open(&pdf).unwrap().unwrap();
    let spot = |file: &Path, line| sync.lines(file, line..=line)[0];
    let (a, b, c) = (spot(&main, 3), spot(&one, 1), spot(&one, 3));
    assert!(a.page < b.page && b.page == c.page && b.y < c.y, "{a:?} {b:?} {c:?}");
    for (file, line, s) in [(&main, 3, a), (&one, 1, b), (&one, 3, c)] {
        assert_eq!(sync.at(s.page, s.x + 5., s.y + s.h / 2.), Some((&**file, line)));
    }
}

#[test]
fn cancelling_stops_everything() {
    if !has_tex() {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let main = dir.path().join("a.tex");
    std::fs::write(&main, "\\documentclass{article}\\begin{document}\\loop\\iftrue\\repeat\\end{document}").unwrap();
    let cancel = Cancel::default();
    std::thread::scope(|s| {
        let running = s.spawn(|| run(&job(&main, Some(Engine::LuaLatex)), false, &cancel));
        std::thread::sleep(Duration::from_secs(2));
        let t = Instant::now();
        cancel.cancel();
        assert!(matches!(running.join().unwrap(), Err(Failure::Cancelled)));
        assert!(t.elapsed() < Duration::from_secs(5));
    });
    assert!(matches!(run(&job(&main, None), false, &cancel), Err(Failure::Cancelled)), "取消过的不再启动");
}
