//! 用本机的 TeX 真的排一遍，和正常编译的结果比较。没有装 TeX 时跳过。

use std::io::Read as _;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use host::process::Cancel;
use quicktex::log::Level;
use quicktex::{Engine, Job, Mode, Session};

fn has(program: &str) -> bool {
    let found = Command::new(program).arg("--version").output().is_ok();
    if !found {
        eprintln!("没有 {program}，跳过");
    }
    found
}

fn session(main: &Path, engine: Engine) -> Session {
    Session::new(Job { main: main.to_owned(), engine: Some(engine) })
}

/// 编译一次，返回每个结果是不是最后一个。
fn build(session: &mut Session, mode: Mode) -> Vec<bool> {
    let mut results = vec![];
    let mut each = |output: quicktex::Output| {
        assert!(output.ok, "{:?}", output.problems);
        assert!(output.pdf.unwrap().is_file() && output.log.unwrap().is_file());
        results.push(output.last);
    };
    session.build(mode, true, &Cancel::default(), &mut each).unwrap();
    results
}

/// `latexmk` 编译过才有它；我们自己排的会删掉它。
fn used_latexmk(main: &Path) -> bool {
    main.with_file_name("out").join(main.with_extension("fdb_latexmk").file_name().unwrap()).is_file()
}

fn aux(main: &Path) -> String {
    std::fs::read_to_string(main.with_file_name("out").join("my paper.aux")).unwrap()
}

/// 和从头编译的一样。
fn same_as_latexmk(main: &Path, engine: Engine) {
    let ours = aux(main);
    let _ = std::fs::remove_dir_all(main.with_file_name("ours"));
    let dir = main.parent().unwrap();
    std::fs::create_dir(dir.join("ours")).unwrap();
    for entry in std::fs::read_dir(dir.join("out")).unwrap().flatten().filter(|e| e.path().is_file()) {
        std::fs::remove_file(entry.path()).unwrap();
    }
    quicktex::latexmk::run(&Job { main: main.to_owned(), engine: Some(engine) }, &Cancel::default()).unwrap();
    assert_eq!(aux(main), ours);
}

fn text(pieces: &str) -> String {
    format!(
        "\\documentclass{{article}}\n\\usepackage{{amsmath,hyperref,makeidx}}\\makeindex\n\\input{{macros}}\n\
        \\newenvironment{{twice}}{{\\begin{{quote}}}}{{\\end{{quote}}}}\n% \\begin{{document}}\n\\begin{{document}}\n\
        \\tableofcontents\n{pieces}\n\\section{{Last}}\\label{{last}}\\index{{word}}\n\\include{{ch/one}}\n\
        \\bibliographystyle{{plain}}\\bibliography{{refs}}\n\\end{{document}}\n"
    )
}

/// 编号变了，也只要一遍：事先算好的跟真的一样。
#[test]
fn numbers_are_known_beforehand() {
    if !has("latexmk") || !has("pdflatex") {
        return;
    }
    for packages in ["amsmath,amsthm", "amsmath,amsthm,hyperref", "amsmath,amsthm,hyperref,cleveref"] {
        let dir = tempfile::tempdir().unwrap();
        let main = dir.path().join("my paper.tex");
        let refer = if packages.contains("cleveref") { "\\cref" } else { "\\ref" };
        let save = |first: &str, title: &str| {
            let text = format!(
                "\\documentclass{{article}}\\usepackage{{{packages}}}\\newtheorem{{thm}}{{Theorem}}[section]\n\
                \\begin{{document}}\\tableofcontents\n{refer}{{e1}} {refer}{{e2}} {refer}{{t1}} {refer}{{s2}}\n{title}\n\
                \\section{{One}}\\label{{s1}}\n{first}\\begin{{equation}}a\\label{{e1}}\\end{{equation}}\n\
                \\begin{{align}}a&\\label{{e2}}\\\\b&\\notag\\end{{align}}\n\
                \\section{{Two}}\\label{{s2}}\\begin{{thm}}\\label{{t1}}x\\end{{thm}}\n\
                \\subsection{{Sub}}\\label{{s3}}\\begin{{equation}}a\\label{{e3}}\\end{{equation}}\\end{{document}}\n"
            );
            std::fs::write(&main, text).unwrap();
        };
        save("", "");
        let mut session = session(&main, Engine::PdfLatex);
        assert_eq!(build(&mut session, Mode::Quick), [true]);
        assert!(used_latexmk(&main), "第一次要正常编译");
        let mut run = |first: &str, title: &str| {
            save(first, title);
            let results = build(&mut session, Mode::Quick);
            // 先给了一份，才算是等着的引擎排的
            results == [true] && !used_latexmk(&main)
        };
        assert!(run("\\begin{equation}n\\label{new}\\end{equation}\n", ""), "{packages}：加公式");
        assert!(aux(&main).contains("\\newlabel{e3}{{4}"));
        assert!(run("", ""), "{packages}：删掉");
        let section = "\\section{Zero}\\label{s0}";
        // hyperref 的书签在 \begin{document} 时就读了，改不了，所以要再来一遍；没有它就不用
        assert_eq!(run("", section), !packages.contains("hyperref"), "{packages}：加小节");
        assert!(aux(&main).contains("\\newlabel{t1}{{3.1}"));
        same_as_latexmk(&main, Engine::PdfLatex);
    }
}

fn check(engine: Engine, program: &str) {
    if !has("latexmk") || !has(program) {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    // 空格要能用
    let dir = dir.path().join("paper one");
    std::fs::create_dir_all(dir.join("ch")).unwrap();
    let write = |name: &str, text: &str| std::fs::write(dir.join(name), text).unwrap();
    let main = dir.join("my paper.tex");
    let main = main.as_path();
    let save = |pieces: &str| std::fs::write(main, text(pieces)).unwrap();
    write("macros.tex", "\\newcommand{\\word}{first}\n");
    write("ch/one.tex", "Chapter with \\word{} and \\cite{knuth} in \\ref{last}.\n");
    write("refs.bib", "@book{knuth, author={Donald Knuth}, title={The TeXbook}, year=1984, publisher={A}}\n");
    save("Hello.");
    let mut session = session(main, engine);
    assert_eq!(build(&mut session, Mode::Quick), [true]);
    assert!(used_latexmk(main));

    // 只改文字：一遍就好
    save("Hello again.\n\nMore words.");
    write("ch/one.tex", "Changed chapter with \\word{} and \\cite{knuth} in \\ref{last}.\n");
    assert_eq!(build(&mut session, Mode::Quick), [true]);
    assert!(!used_latexmk(main));
    assert!(dir.join("out/my paper.synctex.gz").is_file());

    // 算不出来的编号要补一次
    save("\\section{New}\\label{new} See \\ref{last}.\\begin{equation}\\label{odd}\\tag{x}y\\end{equation}");
    assert_eq!(build(&mut session, Mode::Quick), [false, true]);
    same_as_latexmk(main, engine);

    // 索引、新的文献由别的程序处理，要由 latexmk 补
    for piece in ["Word\\index{other}.", "Word \\nocite{*}."] {
        save("Word.");
        build(&mut session, Mode::Quick);
        save(piece);
        assert_eq!(build(&mut session, Mode::Quick), [false, true], "{piece}");
        assert!(used_latexmk(main), "{piece}");
    }

    // 导言区、导言区读的文件、参考文献变了，都要正常编译
    let normal = |session: &mut Session, why: &str| {
        assert_eq!(build(session, Mode::Quick), [true], "{why}");
        assert!(used_latexmk(main), "{why}");
    };
    write("out/my paper.aux", &(aux(main) + "\\relax\n"));
    normal(&mut session, ".aux 被别人改过");
    std::fs::write(main, text("x").replace("amsmath", "amssymb")).unwrap();
    normal(&mut session, "导言区");
    std::thread::sleep(Duration::from_millis(1100));
    write("refs.bib", "@book{knuth, author={D. Knuth}, title={The TeXbook}, year=1984, publisher={A}}\n");
    normal(&mut session, "参考文献");
    std::thread::sleep(Duration::from_millis(1100));
    write("macros.tex", "\\newcommand{\\word}{second}\n");
    normal(&mut session, "导言区读的文件");

    // 出错时说清楚在哪里，改好了又能用
    save("\\oops");
    let mut problems = vec![];
    let mut each = |output: quicktex::Output| problems.push((output.ok, output.last, output.problems));
    session.build(Mode::Quick, true, &Cancel::default(), &mut each).unwrap();
    let [(false, true, problems)] = &problems[..] else { panic!("{problems:?}") };
    let first = problems.iter().find(|p| p.level == Level::Error).unwrap();
    assert_eq!((first.file.as_deref(), first.line), (Some(main), Some(8)), "{first:?}");
    save("Fine.");
    build(&mut session, Mode::Quick);
    save("Fine again.");
    assert_eq!(build(&mut session, Mode::Quick), [true]);
    assert!(!used_latexmk(main));
    drop(session);
}

#[test]
fn lualatex() {
    check(Engine::LuaLatex, "lualatex");
}

#[test]
fn pdflatex() {
    check(Engine::PdfLatex, "pdflatex");
}

#[test]
fn xelatex() {
    check(Engine::XeLatex, "xelatex");
}

/// 长的文档：停在正在写的地方前面，结果、行号和 SyncTeX 都要和从头排的一样。
fn near(engine: Engine, program: &str) {
    if !has("latexmk") || !has(program) {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let main = dir.path().join("my paper.tex");
    std::fs::create_dir(dir.path().join("ch")).unwrap();
    let mut text = "\\documentclass{article}\n\\usepackage{amsmath}\n\\begin{document}\nSee \\ref{c}.\n\n".to_owned();
    for i in 0..700 {
        text += &format!("\\section{{S {i}}}\\label{{s{i}}}\nSome words $x^{{{i}}}$ and more, see \\ref{{s{i}}}.\n\n");
    }
    std::fs::write(&main, text + "\\include{ch/one}\n\nThe end.\n\\end{document}\n").unwrap();
    let chapter = |last: &str| {
        let lines: String = (0..20).map(|i| format!("Line {i}.\n\n")).collect();
        std::fs::write(dir.path().join("ch/one.tex"), lines + last + "\\section{C}\\label{c}\n").unwrap();
    };
    chapter("First.");
    let mut session = session(&main, engine);
    build(&mut session, Mode::Quick);
    for last in ["Second.", "Third.", "Fourth."] {
        chapter(last);
        assert_eq!(build(&mut session, Mode::Quick), [true], "{program} {last}");
        assert!(!used_latexmk(&main), "{program} {last}");
        session.settle();
    }
    assert!(session.is_near(), "{program}：停在后面的准备好了");
    // 开头引用的编号变了，前面排好的不能用；结果还是要对
    chapter("\\section{New}");
    assert!(!session.is_near(), "{program}");
    assert_eq!(build(&mut session, Mode::Quick), [true], "{program}：编号事先算好");
    session.settle();
    chapter("\\section{New} Last.");
    assert!(session.is_near(), "{program}");
    assert_eq!(build(&mut session, Mode::Quick), [true], "{program}");
    assert!(!used_latexmk(&main), "{program}");
    // 后面的分页都变了，再排一遍，也不用 latexmk。改在后面和开头，用的引擎不一样
    let text = std::fs::read_to_string(&main).unwrap();
    let more = |at: &str| text.replace(at, &format!("{at}{}", "Several more words. ".repeat(150)));
    for at in ["see \\ref{s680}.\n", "see \\ref{s1}.\n"] {
        std::fs::write(&main, more(at)).unwrap();
        assert_eq!(build(&mut session, Mode::Quick), [false, true], "{program} {at}");
        assert!(!used_latexmk(&main), "{program} {at}");
        session.settle();
    }
    let sync = |at: &Path| {
        let mut text = vec![];
        flate2::read::GzDecoder::new(std::fs::File::open(at).unwrap()).read_to_end(&mut text).unwrap();
        let text = String::from_utf8_lossy(&text).into_owned();
        let name = |tag: &str| {
            let line = text.lines().find(|l| l.starts_with(&format!("Input:{tag}:"))).unwrap();
            PathBuf::from(line.rsplit(':').next().unwrap()).file_name().unwrap().to_owned()
        };
        // latexmk 让 XeLaTeX 先做 XDV，那时位置从版心算起，差多少写在文件头里
        let offset = |axis: &str| {
            let line = text.lines().find_map(|l| l.strip_prefix(axis)?.strip_prefix(" Offset:"));
            line.map_or(0, |l| l.trim().parse::<i64>().unwrap())
        };
        let (left, top) = (offset("X"), offset("Y"));
        let places = text.lines().filter(|l| l.starts_with(['h', 'x', '('])).filter_map(|l| {
            let (tag, rest) = l[1..].split_once(',')?;
            let mut parts = rest.split(':');
            let (line, (x, y)) = (parts.next()?, parts.next()?.split_once(',')?);
            let y = y.parse::<i64>().map_or(y.to_owned(), |y| (y + top).to_string());
            Some((name(tag), line.to_owned(), x.parse::<i64>().unwrap() + left, y, parts.next().map(str::to_owned)))
        });
        places.collect::<Vec<_>>()
    };
    let made = dir.path().join("out/my paper.synctex.gz");
    let ours = sync(&made);
    same_as_latexmk(&main, engine);
    assert!(ours == sync(&made), "{program}：SyncTeX 一样");
}

#[test]
fn near_lualatex() {
    near(Engine::LuaLatex, "lualatex");
}

#[test]
fn near_pdflatex() {
    near(Engine::PdfLatex, "pdflatex");
}

#[test]
fn near_xelatex() {
    near(Engine::XeLatex, "xelatex");
}
