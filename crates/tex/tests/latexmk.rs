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
        // For folders with Chinese names, TeX on Windows writes the short names
        let (found, at) = sync.at(s.page, s.x + 5., s.y + s.h / 2.).unwrap();
        assert_eq!((found.canonicalize().unwrap(), at), (file.canonicalize().unwrap(), line));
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

/// Whatever the settings file says, the results are where and what `latexmk` alone would make.
#[test]
fn follows_simple_settings() {
    if !has_tex() {
        return;
    }
    use overglyph_core::project;
    use overglyph_tex::quicktex::{Mode, Session, Why};
    let text = "\\documentclass{article}\n\\begin{document}\n\\section{A}\\label{a}See \\ref{a}.\n\\end{document}\n";
    for (rc, engine, out, fast) in [
        ("$pdf_mode = 1;\n$out_dir = $aux_dir = 'x';\n", None, "out", false),
        ("$pdf_mode = 1;\n$out_dir = 'build';\n", Some(Engine::PdfLatex), "build", true),
        ("$pdf_mode = 1;\n$pdflatex = 'lualatex %O %S';\n$aux_dir = 'b' . '';\n$out_dir = 'b';\n", None, "b", false),
        ("$pdf_mode = 1;\n$pdflatex = 'lualatex %O %S';\n$out_dir = 'a/b';\n", Some(Engine::LuaLatex), "a/b", true),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let main = dir.path().join("main.tex");
        std::fs::write(&main, text).unwrap();
        std::fs::write(dir.path().join(".latexmkrc"), rc).unwrap();
        let chosen = overglyph_tex::target::engine(&main, None, project::Engine::XeLatex);
        let job = overglyph_tex::job(&main, chosen);
        assert_eq!((job.engine, job.out()), (engine, out), "{rc}");
        let mut session = Session::new(job);
        assert_eq!(session.is_plain(), fast, "{rc}");
        let mut outputs = vec![];
        for more in ["", "More.\n"] {
            std::fs::write(&main, text.replace("\\end{d", &format!("{more}\\end{{d"))).unwrap();
            session.build(Mode::Quick, true, &Cancel::default(), &mut |output| outputs.push(output)).unwrap();
        }
        assert!(outputs.iter().all(|output| output.ok), "{outputs:?}");
        let whys: Vec<_> = outputs.iter().map(|output| output.why).collect();
        let expected = if fast { [Some(Why::First), None] } else { [Some(Why::Settings); 2] };
        assert_eq!(whys, expected, "{rc}");
        // Ask `latexmk` itself
        let pdf = outputs[1].pdf.clone().unwrap();
        let (ours, log) = (std::fs::read_to_string(pdf.with_extension("aux")), pdf.with_extension("log"));
        let banner =
            |log: &Path| String::from_utf8_lossy(&std::fs::read(log).unwrap()).lines().next().map(str::to_owned);
        let engine = banner(&log);
        std::fs::remove_file(&pdf).unwrap();
        let run =
            Command::new("latexmk").args(["-g", "-interaction=nonstopmode", "main.tex"]).current_dir(&dir).output();
        assert!(run.unwrap().status.success() && pdf.is_file(), "{rc}");
        assert_eq!(std::fs::read_to_string(pdf.with_extension("aux")).unwrap(), ours.unwrap(), "{rc}");
        let name = |line: Option<String>| line.unwrap().split(',').next().unwrap().to_owned();
        assert_eq!(name(banner(&log)), name(engine), "{rc}");
    }
}
