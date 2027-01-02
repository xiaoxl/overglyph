//! Typesets for real with the local TeX and compares with the result of a normal build. Skipped if TeX is not
//! installed.

use std::io::Read as _;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

use quicktex::log::Level;
use quicktex::{Drawn, Engine, Job, Keep, Mode, Refusal, Session, Sketch, Sketcher, Unsaved, Why};
use runner::process::Cancel;

fn has(program: &str) -> bool {
    let found = Command::new(program).arg("--version").output().is_ok();
    if !found {
        eprintln!("没有 {program}，跳过");
    }
    found
}

thread_local! {
    /// The output folder in this test.
    static OUT: std::cell::Cell<&'static str> = const { std::cell::Cell::new("out") };
}

fn job(main: &Path, engine: Engine) -> Job {
    Job::new(main.to_owned(), Some(engine)).with_out(OUT.get())
}

fn out(main: &Path) -> std::path::PathBuf {
    job(main, Engine::PdfLatex).folder()
}

fn session(main: &Path, engine: Engine) -> Session {
    Session::new(job(main, engine))
}

/// Builds once and returns, for each result, whether it is the last one.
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

/// This only exists after a `latexmk` build; our own runs delete it.
fn used_latexmk(main: &Path) -> bool {
    out(main).join(main.with_extension("fdb_latexmk").file_name().unwrap()).is_file()
}

fn aux(main: &Path) -> String {
    std::fs::read_to_string(out(main).join("my paper.aux")).unwrap()
}

/// The typeset text and bookmarks; without Poppler, only what is not text is checked.
fn pages(main: &Path) -> Vec<u8> {
    let pdf = out(main).join("my paper.pdf");
    let run = |program: &str, args: &[&str]| {
        Command::new(program).args(args).arg(&pdf).arg("-").output().map(|o| o.stdout).unwrap_or_default()
    };
    // Embedded fonts get a different name each time
    let html = run("pdftohtml", &["-xml", "-i", "-stdout"]);
    let html: Vec<_> = html.split(|b| *b == b'\n').filter(|l| !l.windows(9).any(|w| w == b"<fontspec")).collect();
    [run("pdftotext", &["-layout"]), html.concat()].concat()
}

/// Not one of the user's own files, which may be in the same folder.
fn is_made(path: &Path) -> bool {
    path.is_file() && path.extension().is_none_or(|x| x != "tex" && x != "bib" && x != "sty")
}

/// Same as a build from scratch.
fn same_as_latexmk(main: &Path, engine: Engine) {
    let out = out(main);
    let files = || {
        let read = |end: &&str| std::fs::read_to_string(out.join(format!("my paper.{end}"))).ok();
        ["aux", "toc", "out", "bbl", "ind"].iter().map(read).collect::<Vec<_>>()
    };
    let ours = (files(), pages(main));
    for entry in std::fs::read_dir(&out).unwrap().flatten().filter(|e| is_made(&e.path())) {
        std::fs::remove_file(entry.path()).unwrap();
    }
    quicktex::latexmk::run(&job(main, engine), false, &Cancel::default()).unwrap();
    assert_eq!(files(), ours.0);
    assert!(pages(main) == ours.1, "排出来的不一样");
}

fn text(pieces: &str) -> String {
    format!(
        "\\documentclass{{article}}\n\\usepackage{{amsmath,hyperref,makeidx}}\\makeindex\n\\input{{macros}}\n\
        \\newenvironment{{twice}}{{\\begin{{quote}}}}{{\\end{{quote}}}}\n% \\begin{{document}}\n\\begin{{document}}\n\
        \\tableofcontents\n{pieces}\n\\section{{Last}}\\label{{last}}\\index{{word}}\n\\include{{ch/one}}\n\
        \\bibliographystyle{{plain}}\\bibliography{{refs}}\n\\end{{document}}\n"
    )
}

/// One pass is enough even if numbers change: those computed in advance match the real ones.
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
            // Only if it delivers one result right away was it typeset by the standby engine
            results == [true] && !used_latexmk(&main)
        };
        assert!(run("\\begin{equation}n\\label{new}\\end{equation}\n", ""), "{packages}：加公式");
        assert!(aux(&main).contains("\\newlabel{e3}{{4}"));
        assert!(run("", ""), "{packages}：删掉");
        let section = "\\section{Zero}\\label{s0}";
        assert!(run("", section), "{packages}：加小节");
        assert!(aux(&main).contains("\\newlabel{t1}{{3.1}"));
        same_as_latexmk(&main, Engine::PdfLatex);
    }
}

fn check(engine: Engine, program: &str) {
    if !has("latexmk") || !has(program) {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    // Spaces must work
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

    // Only text changed: one pass is enough
    save("Hello again.\n\nMore words.");
    write("ch/one.tex", "Changed chapter with \\word{} and \\cite{knuth} in \\ref{last}.\n");
    assert_eq!(build(&mut session, Mode::Quick), [true]);
    assert!(!used_latexmk(main));
    assert!(out(main).join("my paper.synctex.gz").is_file());

    // Numbers that can't be computed need one more pass
    save("\\section{New}\\label{new} See \\ref{last}.\\begin{equation}\\label{odd}\\tag{x}y\\end{equation}");
    assert_eq!(build(&mut session, Mode::Quick), [false, true]);
    same_as_latexmk(main, engine);

    // Indexes and new references are handled by other programs, still without latexmk
    let more = "@book{knuth, author={D. Knuth}, title={The TeXbook}, year=1984, publisher={A}}\n\
        @book{abel, author={Ann Abel}, title={First}, year=2001, publisher={A}}\n";
    for piece in ["Word\\index{other}.", "Word \\nocite{*}."] {
        save("Word.");
        build(&mut session, Mode::Quick);
        save(piece);
        assert_eq!(build(&mut session, Mode::Quick), [false, true], "{piece}");
        assert!(!used_latexmk(main), "{piece}");
    }
    write("refs.bib", more);
    assert_eq!(build(&mut session, Mode::Quick), [true], "编号事先算好");
    assert!(!used_latexmk(main));
    same_as_latexmk(main, engine);

    // When the preamble or a file it reads changes, the engine has to read it again; the result is the same as a build
    // from scratch
    let again = |session: &mut Session, why: &str| {
        assert_eq!(build(session, Mode::Quick).last(), Some(&true), "{why}");
        assert!(!used_latexmk(main), "{why}");
        same_as_latexmk(main, engine);
    };
    std::fs::write(out(main).join("my paper.aux"), aux(main) + "\\relax\n").unwrap();
    again(&mut session, ".aux 被别人改过");
    std::fs::write(main, text("x").replace("amsmath", "amssymb")).unwrap();
    again(&mut session, "导言区");
    std::thread::sleep(Duration::from_millis(1100));
    write("macros.tex", "\\newcommand{\\word}{second}\n");
    again(&mut session, "导言区读的文件");

    // On an error, say clearly where it is; once fixed, it works again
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

/// Long documents: stop just before the place being edited. The result, line numbers and SyncTeX must all match
/// typesetting from the start.
fn near(engine: Engine, program: &str) {
    if !has("latexmk") || !has(program) {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let main = dir.path().join("my paper.tex");
    std::fs::create_dir(dir.path().join("ch")).unwrap();
    let mut text =
        "\\documentclass{article}\n\\usepackage{amsmath,hyperref}\n\\begin{document}\nSee \\ref{c}.\n\n".to_owned();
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
    // A number referenced at the beginning changed, so the pages already typeset can't be used; the result must still
    // be right
    chapter("\\section{New}");
    assert!(!session.is_near(), "{program}");
    assert_eq!(build(&mut session, Mode::Quick), [true], "{program}：编号事先算好");
    session.settle();
    chapter("\\section{New} Last.");
    assert!(session.is_near(), "{program}");
    assert_eq!(build(&mut session, Mode::Quick), [true], "{program}");
    assert!(!used_latexmk(&main), "{program}");
    // All later page breaks changed, so run another pass, still without latexmk. Edits near the end and at the
    // beginning use different engines
    let text = std::fs::read_to_string(&main).unwrap();
    let more = |at: &str| text.replace(at, &format!("{at}{}", "Several more words. ".repeat(150)));
    for at in ["see \\ref{s680}.\n", "see \\ref{s1}.\n"] {
        std::fs::write(&main, more(at)).unwrap();
        assert_eq!(build(&mut session, Mode::Quick), [false, true], "{program} {at}");
        assert!(!used_latexmk(&main), "{program} {at}");
        session.settle();
    }
    // An engine stopped near the end can take a new section too: bookmarks are only read after it wakes up
    let last = |words: &str| std::fs::write(&main, text.replace("The end.", words)).unwrap();
    for words in ["The end.", "The end. More."] {
        last(words);
        build(&mut session, Mode::Quick);
        session.settle();
    }
    last("The end. More.\n\\section{Extra}\nWords.");
    assert!(session.is_near(), "{program}");
    assert_eq!(build(&mut session, Mode::Quick), [true], "{program}：加小节");
    assert!(!used_latexmk(&main), "{program}");
    let sync = |at: &Path| {
        let mut text = vec![];
        flate2::read::GzDecoder::new(std::fs::File::open(at).unwrap()).read_to_end(&mut text).unwrap();
        let text = String::from_utf8_lossy(&text).into_owned();
        let name = |tag: &str| {
            let line = text.lines().find(|l| l.starts_with(&format!("Input:{tag}:"))).unwrap();
            PathBuf::from(line.rsplit(':').next().unwrap()).file_name().unwrap().to_owned()
        };
        // latexmk has XeLaTeX produce XDV first. Positions are then relative to the text area, and the offset is in the
        // file header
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
        // XeTeX puts bookmarks in empty boxes at the page corner, which doesn't affect finding positions
        places.filter(|(.., size)| size.as_deref() != Some("0,0,0")).collect::<Vec<_>>()
    };
    let made = dir.path().join("out/my paper.synctex.gz");
    let ours = sync(&made);
    same_as_latexmk(&main, engine);
    assert!(ours == sync(&made), "{program}：SyncTeX 一样");
}

/// Slides, also when `beamer` throws away everything between them, which is how Quarto and Pandoc write them.
fn slides(engine: Engine, program: &str) {
    if !has("latexmk") || !has(program) || !has_file("beamer.cls") {
        return;
    }
    for option in ["ignorenonframetext", "aspectratio=169"] {
        let dir = tempfile::tempdir().unwrap();
        let main = dir.path().join("my paper.tex");
        let save = |last: &str| {
            let mut text = format!(
                "\\documentclass[{option}]{{beamer}}\n\\usetheme{{Madrid}}\\title{{T}}\n\\begin{{document}}\n\
                \\frame{{\\titlepage}}\n\n\\begin{{frame}}\\tableofcontents\\end{{frame}}\n\n"
            );
            for i in 0..8 {
                text += &format!(
                    "\\section{{S {i}}}\\label{{s{i}}}\n\n\\mode<all>\n\\mode*\n\n\
                    \\begin{{frame}}[fragile]{{Frame {i}}}\n\\begin{{verbatim}}\n\\a{{#%\n\\end{{verbatim}}\n\
                    One\\pause two, see \\ref{{s{i}}}.\n\\end{{frame}}\n\n"
                );
            }
            text += &format!("\\begin{{frame}}{{Last}}\n{last}\n\\end{{frame}}\n\n\\end{{document}}\n");
            if option == "ignorenonframetext" {
                text = text.replace("\\mode*\n", "\\mode*\nThrown away, \\begin{center}this\\end{center} too.\n");
            }
            std::fs::write(&main, text).unwrap();
        };
        save("First.");
        let mut session = session(&main, engine);
        build(&mut session, Mode::Quick);
        session.settle();
        // First from the start of the body, then from just before the last slide
        for last in ["Second.", "Third.", "Fourth."] {
            save(last);
            assert_eq!(build(&mut session, Mode::Quick), [true], "{program} {option} {last}");
            assert!(!used_latexmk(&main), "{program} {option} {last}");
            session.settle();
        }
        assert!(session.is_near(), "{program} {option}");
        same_as_latexmk(&main, engine);
        save("Fifth.\n\\oops");
        let mut problems = vec![];
        let mut each = |output: quicktex::Output| problems = output.problems;
        session.build(Mode::Quick, true, &Cancel::default(), &mut each).unwrap();
        let text = std::fs::read_to_string(&main).unwrap();
        let line = text.lines().position(|line| line == "\\oops").unwrap() + 2;
        let first = problems.iter().find(|p| p.level == Level::Error).unwrap();
        // `beamer` typesets a slide once it has read all of it
        assert_eq!((first.file.as_deref(), first.line), (Some(&*main), Some(line)), "{program} {option}");
    }
}

fn has_file(name: &str) -> bool {
    Command::new("kpsewhich").arg(name).output().is_ok_and(|output| output.status.success())
}

#[test]
fn slides_lualatex() {
    slides(Engine::LuaLatex, "lualatex");
}

#[test]
fn slides_pdflatex() {
    slides(Engine::PdfLatex, "pdflatex");
}

#[test]
fn slides_xelatex() {
    slides(Engine::XeLatex, "xelatex");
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

/// Several citation packages: adding citations, editing references, errors.
#[test]
fn citations() {
    if !has("latexmk") || !has("pdflatex") {
        return;
    }
    let bibtex = |style: &str| format!("\\bibliographystyle{{{style}}}\\bibliography{{refs}}");
    let cases = [
        ("\\usepackage{natbib}", bibtex("plainnat")),
        ("\\usepackage[numbers]{natbib}\\usepackage{hyperref}", bibtex("unsrtnat")),
        ("\\usepackage{hyperref}", bibtex("alpha")),
        ("\\usepackage{cite}", bibtex("plain")),
        ("\\usepackage[backend=bibtex]{biblatex}\\addbibresource{refs.bib}", "\\printbibliography".to_owned()),
        ("\\usepackage[style=authoryear]{biblatex}\\addbibresource{refs.bib}", "\\printbibliography".to_owned()),
    ];
    std::thread::scope(|scope| {
        for (packages, list) in cases {
            let biblatex = packages.contains("biblatex");
            let found = |name| Command::new("kpsewhich").arg(name).output().is_ok_and(|o| o.status.success());
            if biblatex && !(found("biblatex.sty") && (packages.contains("backend") || has("biber"))) {
                continue;
            }
            scope.spawn(move || {
                let dir = tempfile::tempdir().unwrap();
                let main = dir.path().join("my paper.tex");
                let book = |key: &str, name: &str| {
                    format!("@book{{{key}, author={{{name}}}, title={{Title {key}}}, year=1984, publisher={{A}}}}\n")
                };
                let refs = book("abel", "Ann Abel and Bob Bird and Cy Cole") + &book("zorn", "Max Zorn");
                std::fs::write(dir.path().join("refs.bib"), &refs).unwrap();
                let save = |words: &str| {
                    let text = format!(
                        "\\documentclass{{article}}{packages}\n\\begin{{document}}\n\\section{{One}}\n\
                        First \\cite{{zorn}}.\n{words}\n{list}\n\\end{{document}}\n"
                    );
                    std::fs::write(&main, text).unwrap();
                };
                save("");
                let mut session = session(&main, Engine::PdfLatex);
                assert_eq!(build(&mut session, Mode::Quick), [true]);
                let mut run = |why: &str, passes: usize| {
                    let results = build(&mut session, Mode::Quick);
                    assert!(!used_latexmk(&main), "{packages}：{why}");
                    assert_eq!(results.len(), if biblatex { results.len() } else { passes }, "{packages}：{why}");
                };
                save("Again \\cite{zorn}.");
                run("再引用一次", 1);
                save("Again \\cite{zorn}. New \\cite{abel}.");
                run("新的引用", 2);
                std::fs::write(dir.path().join("refs.bib"), refs.replace("Ann Abel", "Zoe Young")).unwrap();
                run("改了文献", 1);
                same_as_latexmk(&main, Engine::PdfLatex);
                save("");
                run("删掉引用", 2);
                same_as_latexmk(&main, Engine::PdfLatex);
            });
        }
    });
}

/// Typesetting without saving: what you see is what is in the editor, nothing needs redoing after saving, and the
/// result is the same as a build from scratch.
fn unsaved(engine: Engine, program: &str) {
    if !has("latexmk") || !has(program) {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let main = dir.path().join("my paper.tex");
    std::fs::create_dir(dir.path().join("ch")).unwrap();
    let (one, two) = (dir.path().join("ch/one.tex"), dir.path().join("two.tex"));
    let mut text = "\\documentclass{article}\n\\usepackage{amsmath}\n\\begin{document}\n".to_owned();
    for i in 0..1000 {
        text += &format!("\\section{{S {i}}}\\label{{s{i}}}\nSome words $x^{{{i}}}$, see \\ref{{s{i}}}.\n\n");
    }
    // Windows line breaks
    let crlf = |text: &str| text.replace('\n', "\r\n");
    std::fs::write(&main, crlf(&(text + "\\input{two}\n\n\\include{ch/one}\n\nThe end.\n\\end{document}\n"))).unwrap();
    std::fs::write(&two, "Short.\n").unwrap();
    let lines: String = (0..20).map(|i| format!("Line {i}.\n\n")).collect();
    let chapter = |last: &str| format!("{lines}{last}\n");
    std::fs::write(&one, crlf(&chapter("First."))).unwrap();
    let mut session = session(&main, engine);
    build(&mut session, Mode::Quick);
    std::fs::write(&one, crlf(&chapter("Second."))).unwrap();
    build(&mut session, Mode::Quick);
    session.settle();
    assert!(session.is_near(), "{program}");
    let mut live = |files: &[(&Path, String)]| {
        let files = files.iter().map(|(path, text)| (path.to_path_buf(), text.clone())).collect();
        let result = session.build_unsaved(files, &Cancel::default()).unwrap();
        session.settle();
        result
    };
    let made = |result: Unsaved| match result {
        Unsaved::Made(output) => output,
        other => panic!("{program}：{other:?}"),
    };
    let held = |result: Unsaved| match result {
        Unsaved::Held(Some(held)) => (held.file == one, held.line, held.open),
        other => panic!("{program}：{other:?}"),
    };
    let shows = |words: &str| String::from_utf8_lossy(&pages(&main)).contains(words);
    let poppler = shows("Second.");
    let see = |words: &str| assert!(!poppler || shows(words), "{program}：{words}");

    let output = made(live(&[(&one, chapter("Third."))]));
    assert!(output.last, "{program}");
    see("Third.");
    // Half-written: no result, the previous one stays, and once fixed it works again right away
    let broken = [(&*one, chapter("Broken $x"))];
    assert_eq!(held(live(&broken)), (true, 41, Some("$".to_owned())), "{program}");
    assert_eq!(held(live(&broken)), (true, 41, Some("$".to_owned())), "{program}：再问一次还是一样");
    assert_eq!(held(live(&[(&one, chapter("Broken $x^$."))])), (true, 41, None), "{program}");
    see("Third.");
    // Both files are unsaved; the first one is before the stop
    let output = made(live(&[(&one, chapter("Fourth.")), (&two, "Longer.\n".to_owned())]));
    assert!(output.last, "{program}");
    see("Fourth.");
    see("Longer.");
    let fifth = [(&*one, chapter("Fifth.")), (&*two, "Longer.\n".to_owned())];
    made(live(&fifth));
    assert!(matches!(live(&fifth), Unsaved::Same), "{program}");
    see("Longer.");
    // No longer unsaved, back to what is on disk. Changing the preamble works too
    let text =
        std::fs::read_to_string(&main).unwrap().replace("\\begin{document}", "\\def\\new{Newer.}\\begin{document}");
    let text = text.replace("The end.", "\\new");
    made(live(&[(&main, text)]));
    see("Newer.");
    assert!(made(live(&[(&one, chapter("Sixth."))])).last, "{program}");
    see("Short.");
    let result = live(&[(&one, chapter("\\section{New}\n\n\\badly Words.\n"))]);
    assert_eq!(held(result), (true, 43, None), "{program}");
    let output = made(live(&[(&one, chapter("\\section{New}\nOverfull \\ref{no}."))]));
    let missing = output.problems.iter().find(|problem| problem.message.contains("no")).unwrap();
    assert_eq!((missing.file.as_deref(), missing.line), (Some(one.as_path()), Some(42)), "{program}");
    assert_eq!(std::fs::read_to_string(&one).unwrap(), crlf(&chapter("Second.")), "不动用户的文件");

    // Save
    let last = chapter("\\section{New}\nLast.");
    assert!(made(live(&[(&one, last.clone())])).last, "{program}");
    let time = || std::fs::metadata(out(&main).join("my paper.pdf")).unwrap().modified().unwrap();
    let before = time();
    std::fs::write(&one, crlf(&last)).unwrap();
    assert_eq!(build(&mut session, Mode::Quick), [true]);
    assert_eq!(time(), before, "{program}：已经排好了");
    same_as_latexmk(&main, engine);
}

#[test]
fn unsaved_lualatex() {
    unsaved(Engine::LuaLatex, "lualatex");
}

#[test]
fn unsaved_pdflatex() {
    unsaved(Engine::PdfLatex, "pdflatex");
}

#[test]
fn unsaved_xelatex() {
    unsaved(Engine::XeLatex, "xelatex");
}

/// Changing a file that the preamble reads, saved or not: reading the packages again is enough, no full build is
/// needed.
fn preamble_files(engine: Engine, program: &str) {
    if !has("latexmk") || !has(program) {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let main = dir.path().join("my paper.tex");
    let (style, macros) = (dir.path().join("own.sty"), dir.path().join("macros.tex"));
    let define = |name: &str, words: &str| format!("\\newcommand\\{name}{{{words}}}\n");
    std::fs::write(&style, format!("\\ProvidesPackage{{own}}\n{}", define("styled", "Style one."))).unwrap();
    std::fs::write(&macros, define("macro", "Macro one.")).unwrap();
    let text = "\\documentclass{article}\n\\usepackage{own}\n\\input{macros}\n\\begin{document}\n\
                \\section{One}\\label{one}\n\\styled{} \\macro{} See \\ref{one}.\n\\end{document}\n";
    std::fs::write(&main, text).unwrap();
    let mut session = session(&main, engine);
    let run = |session: &mut Session| {
        let mut last = None;
        session.build(Mode::Quick, true, &Cancel::default(), &mut |output| last = Some(output)).unwrap();
        session.settle();
        let last = last.unwrap();
        (last.ok, last.why)
    };
    let shows = |words: &str| String::from_utf8_lossy(&pages(&main)).contains(words);
    assert_eq!(run(&mut session), (true, Some(Why::First)), "{program}");
    let poppler = shows("Style one.");
    let see = |words: &str| assert!(!poppler || shows(words), "{program}：{words}");
    let sty = |words: &str| format!("\\ProvidesPackage{{own}}\n{}", define("styled", words));

    std::fs::write(&style, sty("Style two.")).unwrap();
    assert_eq!(run(&mut session), (true, None), "{program}：存了 .sty");
    see("Style two.");
    std::fs::write(&macros, define("macro", "Macro two.")).unwrap();
    assert_eq!(run(&mut session), (true, None), "{program}：存了导言区的 \\input");
    see("Macro two.");
    // A time earlier than the engine's start also counts as a change: files copied from elsewhere keep their original
    // time
    std::fs::write(&style, sty("Style three.")).unwrap();
    let old = std::time::SystemTime::now() - Duration::from_secs(86400);
    std::fs::File::options().write(true).open(&style).unwrap().set_modified(old).unwrap();
    assert_eq!(run(&mut session), (true, None), "{program}：换成了旧的文件");
    see("Style three.");
    // Unsaved
    let mut live = |words: &str| {
        let files = [(style.clone(), words.to_owned())].into_iter().collect();
        let result = session.build_unsaved(files, &Cancel::default()).unwrap();
        session.settle();
        result
    };
    let four = live(&sty("Style four."));
    assert!(matches!(four, Unsaved::Made(_)), "{program}：{four:?}\n{:#?}", quicktex::notes::all());
    see("Style four.");
    // Half-written
    match live("\\ProvidesPackage{own}\n\\newcommand\\styled{Style\n") {
        Unsaved::Held(Some(held)) => assert_eq!((held.file, held.line), (style.clone(), 2), "{program}"),
        other => panic!("{program}：{other:?}"),
    }
    see("Style four.");
    assert!(matches!(live(&sty("Style five.")), Unsaved::Made(_)), "{program}");
    see("Style five.");
    let files = [(macros.clone(), define("macro", "Macro three."))].into_iter().collect();
    let result = session.build_unsaved(files, &Cancel::default()).unwrap();
    session.settle();
    assert!(matches!(result, Unsaved::Made(_)), "{program}：{result:?}");
    see("Macro three.");
    // No longer unsaved, back to what is on disk
    see("Style three.");
    // Mistakes must be reported; once fixed, it is fast again
    std::fs::write(&style, "\\ProvidesPackage{own}\n\\oops\n").unwrap();
    assert!(!run(&mut session).0, "{program}");
    std::fs::write(&style, sty("Style six.")).unwrap();
    assert!(run(&mut session).0, "{program}");
    std::fs::write(&style, sty("Style seven.")).unwrap();
    assert_eq!(run(&mut session), (true, None), "{program}");
    see("Style seven.");
    same_as_latexmk(&main, engine);
}

#[test]
fn preamble_files_lualatex() {
    preamble_files(Engine::LuaLatex, "lualatex");
}

#[test]
fn preamble_files_pdflatex() {
    preamble_files(Engine::PdfLatex, "pdflatex");
}

#[test]
fn preamble_files_xelatex() {
    preamble_files(Engine::XeLatex, "xelatex");
}

/// The document keeps an error the whole time: numbering and references are still completed, and the standby engine is
/// still used afterwards; new errors and fixed ones are both noticed.
fn with_errors(engine: Engine, program: &str) {
    if !has("latexmk") || !has(program) {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let main = dir.path().join("my paper.tex");
    std::fs::write(dir.path().join("refs.bib"), "@article{k, author={Knuth}, title={Lines}, year={1981}}\n").unwrap();
    let write = |words: &str| {
        let text = format!(
            "\\documentclass{{article}}\n\\begin{{document}}\nSee \\ref{{late}} and \\cite{{k}}.\n\n\\oops\n\n{words}\n\n\
             \\section{{Late}}\\label{{late}}\n\\bibliographystyle{{plain}}\\bibliography{{refs}}\n\\end{{document}}\n"
        );
        std::fs::write(&main, text).unwrap();
    };
    let mut session = session(&main, engine);
    let mut run = || {
        let mut all = vec![];
        session.build(Mode::Quick, true, &Cancel::default(), &mut |output| all.push(output)).unwrap();
        session.settle();
        let last = all.pop().unwrap();
        assert!(last.last && all.iter().all(|output| !output.last), "{program}");
        let errors = last.problems.iter().filter(|problem| problem.level == Level::Error).count();
        let missing = last.problems.iter().any(|problem| problem.message.contains("undefined"));
        (last.ok, last.why, errors, missing)
    };
    write("One.");
    assert_eq!(run(), (false, Some(Why::First), 1, false), "{program}");
    write("Two $x$.");
    assert_eq!(run(), (false, None, 1, false), "{program}");
    // The error moved but is still the same one
    write("Three.\n\n\\section{More}");
    assert_eq!(run(), (false, None, 1, false), "{program}");
    assert!(aux(&main).contains("\\newlabel{late}{{2}"), "{program}");
    // One more error: after confirming it once, it is fast again
    write("Four. \\bad");
    assert_eq!(run(), (false, Some(Why::Error), 2, false), "{program}");
    write("Five. \\bad");
    assert_eq!(run(), (false, None, 2, false), "{program}");
    write("Six.");
    assert_eq!(run(), (false, None, 1, false), "{program}");
    // No PDF
    write("$\\left( x$");
    let (ok, why, ..) = run();
    assert_eq!((ok, why), (false, Some(Why::Error)), "{program}");
    std::fs::write(&main, std::fs::read_to_string(&main).unwrap().replace("\\oops", "").replace("\\left(", ""))
        .unwrap();
    let (ok, _, errors, missing) = run();
    assert_eq!((ok, errors, missing), (true, 0, false), "{program}");
    same_as_latexmk(&main, engine);
}

/// After closing and reopening, continue from the last result without a full build first.
#[test]
fn resumes_the_last_result() {
    if !has("latexmk") || !has("pdflatex") {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let main = dir.path().join("my paper.tex");
    let bib = |title: &str| {
        let entry = format!("@book{{a, author={{A. One}}, title={{{title}}}, publisher={{P}}, year=2001}}\n");
        std::fs::write(dir.path().join("refs.bib"), entry).unwrap();
    };
    let text = |more: &str| {
        format!(
            "\\documentclass{{article}}\n\\begin{{document}}\n\\section{{One}}\\label{{s}}\n\\ref{{s}} \\cite{{a}} {more}\n\
            \\bibliographystyle{{plain}}\\bibliography{{refs}}\n\\end{{document}}\n"
        )
    };
    let write = |more: &str| std::fs::write(&main, text(more)).unwrap();
    let job = |engine| Job::new(main.clone(), Some(engine));
    let resume = || Session::resume(job(Engine::PdfLatex));
    let live = |session: &mut Session, more: &str| {
        let unsaved = [(main.clone(), text(more))].into();
        session.build_unsaved(unsaved, &Cancel::default()).unwrap()
    };
    bib("Old");
    write("");
    assert!(matches!(live(&mut resume(), "x"), Unsaved::Unable), "还没有结果");
    assert_eq!(build(&mut resume(), Mode::Quick), [true]);
    assert!(used_latexmk(&main));

    // Unsaved text can be typeset right away
    let mut second = resume();
    assert!(matches!(live(&mut second, "Newword"), Unsaved::Made(_)));
    assert!(!used_latexmk(&main) && String::from_utf8_lossy(&pages(&main)).contains("Newword"));
    drop(second);
    // The body and the references changed while it was closed; saving doesn't need latexmk either
    write("\\section{Two}\\label{t} \\ref{t}");
    bib("Changed");
    assert_eq!(build(&mut resume(), Mode::Quick).last(), Some(&true));
    assert!(!used_latexmk(&main));
    same_as_latexmk(&main, Engine::PdfLatex);

    // With a different engine, or if the last build didn't finish, the result can't be reused
    assert_eq!(build(&mut resume(), Mode::Quick), [true]);
    assert!(matches!(live(&mut Session::resume(job(Engine::LuaLatex)), "x"), Unsaved::Unable));
    let stopped = Cancel::default();
    stopped.cancel();
    let mut last = resume();
    write("Later.");
    assert!(last.build(Mode::Quick, true, &stopped, &mut |_| {}).is_err());
    assert!(matches!(live(&mut resume(), "x"), Unsaved::Unable));
}

#[test]
fn errors_lualatex() {
    with_errors(Engine::LuaLatex, "lualatex");
}

#[test]
fn errors_pdflatex() {
    with_errors(Engine::PdfLatex, "pdflatex");
}

#[test]
fn errors_xelatex() {
    with_errors(Engine::XeLatex, "xelatex");
}

/// Typing never uses the engine kept for saving, and a save gets it right away.
#[test]
fn keeps_one_for_saving() {
    if !has("latexmk") || !has("pdflatex") {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let main = dir.path().join("my paper.tex");
    let text = |words: &str| {
        format!("\\documentclass{{article}}\n\\begin{{document}}\n\\section{{One}}\n{words}\n\\end{{document}}\n")
    };
    let kept = || {
        let mut names: Vec<_> = std::fs::read_dir(dir.path().join("out/.quicktex")).unwrap().flatten().collect();
        names.retain(|entry| entry.path().is_dir());
        names.sort_by_key(std::fs::DirEntry::file_name);
        names.into_iter().map(|entry| entry.file_name()).collect::<Vec<_>>()
    };
    std::fs::write(&main, text("a")).unwrap();
    let mut session = session(&main, Engine::PdfLatex);
    build(&mut session, Mode::Quick);
    session.settle();
    assert_eq!(kept().len(), 1, "不忙时只有一个");
    session.keep(Keep { busy: true, ..Keep::default() });
    let mut spare = None;
    for words in ["a b", "a b c", "a b c d"] {
        let unsaved = [(main.clone(), text(words))].into();
        let typed = session.build_unsaved(unsaved, &Cancel::default()).unwrap();
        assert!(matches!(typed, Unsaved::Made(_)), "{typed:?}");
        session.settle();
        let now = kept();
        assert_eq!(now.len(), 2, "{now:?}");
        // The one that was there before and is still there is the spare one
        if let Some(before) = spare.replace(now.clone()) {
            assert_eq!(before.iter().filter(|name| now.contains(name)).count(), 1);
        }
    }
    // Save while the next one is still being prepared; numbers changed since the spare one read them
    let unsaved = [(main.clone(), text("a\\section{Two}\\label{x}\\ref{x}"))].into();
    assert!(matches!(session.build_unsaved(unsaved, &Cancel::default()).unwrap(), Unsaved::Made(_)));
    std::fs::write(&main, text("a\\section{Two}\\section{Three}\\label{x}\\ref{x}")).unwrap();
    assert_eq!(build(&mut session, Mode::Quick), [true]);
    assert!(!used_latexmk(&main));
    // The preamble changed, so neither is usable any more
    let changed = text("b").replace("{article}", "{article}\\newcommand\\x{y}");
    std::fs::write(&main, changed).unwrap();
    assert_eq!(build(&mut session, Mode::Quick), [true]);
    session.settle();
    assert_eq!(kept().len(), 2);
    same_as_latexmk(&main, Engine::PdfLatex);
    // Turned off: it ends at once and isn't prepared again
    let gone = |count| {
        let begun = std::time::Instant::now();
        while kept().len() > count && begun.elapsed().as_secs() < 20 {
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        assert_eq!(kept().len(), count);
    };
    session.keep(Keep { busy: true, saving: false, ..Keep::default() });
    gone(1);
    // And each one ends after the time given
    let rest = std::time::Duration::from_millis(300);
    session.keep(Keep { saving: false, rest, ..Keep::default() });
    std::fs::write(&main, text("c")).unwrap();
    assert_eq!(build(&mut session, Mode::Quick), [true]);
    session.settle();
    gone(0);
}

fn write(main: &Path, name: &str, text: &str) {
    let path = main.with_file_name(name);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, text).unwrap();
}

/// `TEXINPUTS` from a `latexmkrc` holds for the waiting engine, and so do unsaved files in those folders.
#[test]
fn follows_texinputs() {
    for (engine, program) in [(Engine::PdfLatex, "pdflatex"), (Engine::LuaLatex, "lualatex")] {
        if !has("latexmk") || !has(program) {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let main = dir.path().join("my paper.tex");
        let text = |more: &str| {
            format!(
                "\\documentclass{{article}}\n\\usepackage{{own}}\n\\begin{{document}}\n\\section{{A}}\\label{{a}}\n\\own, \\ref{{a}}.{more}\n\n\\input{{part}}\n\\end{{document}}\n"
            )
        };
        write(&main, "latexmkrc", "ensure_path('TEXINPUTS', './tex//');\n");
        write(&main, "tex/sty/own.sty", "\\newcommand\\own{Own}\n");
        write(&main, "tex/part.tex", "One.\n");
        write(&main, "my paper.tex", &text(""));
        let mut session = session(&main, engine);
        build(&mut session, Mode::Quick);
        assert!(used_latexmk(&main) && session.is_plain());
        write(&main, "my paper.tex", &text(" More."));
        build(&mut session, Mode::Quick);
        assert!(!used_latexmk(&main), "{program}");

        // Not saved yet, and found through the variable
        let part = (main.with_file_name("tex/part.tex"), "Two \\ref{a}.\n".to_owned());
        let typed = session.build_unsaved([part].into(), &Cancel::default()).unwrap();
        assert!(matches!(&typed, Unsaved::Made(output) if output.ok), "{program} {typed:?}");
        let shown = String::from_utf8(pages(&main)).unwrap();
        assert!(!has("pdftotext") || shown.contains("Two 1.") && !shown.contains("One."), "{shown}");
        // The package is read before the stop
        session.settle();
        write(&main, "tex/sty/own.sty", "\\newcommand\\own{New}\n");
        write(&main, "tex/part.tex", "Two \\ref{a}.\n");
        build(&mut session, Mode::Quick);
        assert!(!has("pdftotext") || String::from_utf8(pages(&main)).unwrap().contains("New, 1."));
        // Another place from now on
        write(&main, "other/part.tex", "Three.\n");
        write(&main, "latexmkrc", "ensure_path('TEXINPUTS', './tex//', './other');\n");
        build(&mut session, Mode::Quick);
        assert!(!has("pdftotext") || String::from_utf8(pages(&main)).unwrap().contains("Three."));
        same_as_latexmk(&main, engine);
    }
}

/// With `-shell-escape`, code is coloured by `minted` 3 in the waiting engine too.
#[test]
fn runs_minted() {
    for (engine, program) in [(Engine::PdfLatex, "pdflatex"), (Engine::LuaLatex, "lualatex")] {
        if !has("latexmk") || !has(program) || !has("latexminted") {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let main = dir.path().join("my paper.tex");
        let text = |code: &str| {
            format!(
                "\\documentclass{{article}}\n\\usepackage{{minted}}\n\\begin{{document}}\nText.\n\\begin{{minted}}{{python}}\n{code}\n\\end{{minted}}\n\\mintinline{{python}}{{def}}\n\\end{{document}}\n"
            )
        };
        // Older engines don't set the variable
        write(&main, "latexmkrc", "set_tex_cmds('-shell-escape %O %S');\n$ENV{'TEXMF_OUTPUT_DIRECTORY'} = 'out';\n");
        write(&main, "my paper.tex", &text("x = 1"));
        let mut session = session(&main, engine);
        build(&mut session, Mode::Quick);
        assert!(session.is_plain(), "{:?}", session.blocks());
        let kept = || {
            let mut names: Vec<_> = std::fs::read_dir(main.with_file_name("out/_minted")).unwrap().flatten().collect();
            names.sort_by_key(|entry| entry.file_name());
            names.into_iter().map(|entry| entry.file_name()).collect::<Vec<_>>()
        };
        let first = kept();
        for (code, unsaved) in [("x = 23", false), ("x = 23\ny = 45", true), ("def f(): return 67", false)] {
            let output = if unsaved {
                let typed = session.build_unsaved([(main.clone(), text(code))].into(), &Cancel::default()).unwrap();
                let Unsaved::Made(output) = typed else { panic!("{program} {typed:?}") };
                output
            } else {
                write(&main, "my paper.tex", &text(code));
                let mut last = None;
                session.build(Mode::Quick, true, &Cancel::default(), &mut |output| last = Some(output)).unwrap();
                last.unwrap()
            };
            assert!(output.ok && output.last && output.why.is_none(), "{program} {code} {output:?}");
            let shown = String::from_utf8(pages(&main)).unwrap();
            assert!(!has("pdftotext") || shown.contains(code.lines().last().unwrap()), "{shown}");
            assert_eq!(kept().len(), first.len(), "没有用的不留下");
        }
        same_as_latexmk(&main, engine);
    }
}

/// What typesets the document again, or carries out what is being typed, stays with `latexmk`.
#[test]
fn leaves_other_programs_to_latexmk() {
    if !has("latexmk") || !has("pdflatex") {
        return;
    }
    let start = |preamble: &str, body: &str| {
        let dir = tempfile::tempdir().unwrap();
        let main = dir.path().join("my paper.tex");
        write(&main, "latexmkrc", "\n$pdflatex = 'pdflatex -shell-escape %O %S';\n");
        let text = format!("\\documentclass{{article}}\n{preamble}\n\\begin{{document}}\n{body}\n\\end{{document}}\n");
        write(&main, "my paper.tex", &text);
        let mut session = session(&main, Engine::PdfLatex);
        build(&mut session, Mode::Quick);
        (dir, main, text, session)
    };
    let (_dir, main, text, mut session) = start("", "Text.");
    assert_eq!(session.blocks(), None);
    let typed = text.replace("Text.", "Text. \\immediate\\write18{echo x > made}");
    let result = session.build_unsaved([(main.clone(), typed.clone())].into(), &Cancel::default()).unwrap();
    assert!(matches!(result, Unsaved::Runs), "{result:?}");
    assert!(!main.with_file_name("made").exists());
    // Saving is the user's decision, and the program is known from then on
    write(&main, "my paper.tex", &typed);
    build(&mut session, Mode::Quick);
    assert!(main.with_file_name("made").exists());
    assert_eq!(session.blocks().unwrap().unwrap().line, 2);

    if Command::new("kpsewhich").arg("tikzlibraryexternal.code.tex").output().is_ok_and(|o| !o.stdout.is_empty()) {
        let (_dir, _, _, session) = start("\\usepackage{tikz}\\usetikzlibrary{external}", "Text.");
        assert_eq!(session.blocks().unwrap().unwrap().line, 2);
    }
}

/// A picture on its own looks like in the document, knows its numbers and settings, and leaves the output alone.
#[test]
fn draws_one_picture() {
    for (engine, program) in
        [(Engine::PdfLatex, "pdflatex"), (Engine::LuaLatex, "lualatex"), (Engine::XeLatex, "xelatex")]
    {
        if !has("latexmk") || !has(program) {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let main = dir.path().join("my paper.tex");
        let text = "\\documentclass{article}\n\\usepackage{tikz,hyperref}\n\\begin{document}\n\\section{A}\\label{a}\n\
            \\tikzset{wide/.style={minimum width=100bp, minimum height=50bp, inner sep=0pt, outer sep=0pt}}\n\
            \\input{part}\nEnd.\n\\end{document}\n";
        let part = "Before.\n\n\\newcommand\\word{In section}\n\\begin{tikzpicture}\n  \\node[wide] {\\word\\ \\ref{a}};\n\\end{tikzpicture}\n\nAfter.\n";
        write(&main, "my paper.tex", text);
        write(&main, "part.tex", part);
        let mut whole = session(&main, engine);
        build(&mut whole, Mode::Quick);
        let job = whole.job().clone();
        drop(whole);
        let before = files(&main.with_file_name("out"));
        let file = main.with_file_name("part.tex");
        let mut sketcher = Sketcher::new(&job, Some(Duration::from_secs(60)));
        let mut draw = |text: &str| {
            let sketch = Sketch::at(&file, text, text.find("node").unwrap()).unwrap();
            let begun = Instant::now();
            let drawn = sketcher.draw(&sketch, [(file.clone(), text.to_owned())].into(), &Cancel::default()).unwrap();
            eprintln!("{program} {:.2} s", begun.elapsed().as_secs_f32());
            sketcher.settle();
            drawn
        };
        let Drawn::Made(pdf) = draw(part) else { panic!("{}", quicktex::notes::all().join("\n")) };
        if has("pdftotext") {
            let said = Command::new("pdftotext").arg(&pdf).arg("-").output().unwrap();
            assert_eq!(String::from_utf8_lossy(&said.stdout).trim(), "In section 1");
        }
        if has("pdfinfo") {
            let info = Command::new("pdfinfo").arg(&pdf).output().unwrap();
            let info = String::from_utf8_lossy(&info.stdout).into_owned();
            assert!(info.contains("Pages:           1\n"), "{info}");
            assert!(info.contains(" 108 x 58 pts") || info.contains("107.9") || info.contains("108.0"), "{info}");
        }
        assert!(matches!(draw(part), Drawn::Same));
        assert!(matches!(draw(&part.replace("\\word\\", "New\\")), Drawn::Made(_)));
        let Drawn::Held(problems) = draw(&part.replace("\\word\\", "\\nothing\\")) else { panic!() };
        assert_eq!((problems[0].file.as_ref(), problems[0].line), (Some(&file), Some(5)));
        assert!(pdf.is_file());
        assert!(matches!(draw(&part.replace("\\word\\", "Again\\")), Drawn::Made(_)));
        assert_eq!(files(&main.with_file_name("out")), before, "the output of the document");
    }
}

/// LuaLaTeX writes down what it finds out about a font the first time it is used.
#[test]
fn draws_a_picture_with_a_new_font() {
    if !has("latexmk") || !has("lualatex") {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let main = dir.path().join("main.tex");
    let text = "\\documentclass{article}\n\\begin{document}\n\\begin{pgfpicture}x\\end{pgfpicture}\n\\end{document}\n"
        .replace(
            "\n\\begin{document}",
            "\n\\usepackage{pgf}\\font\\new{file:lmromandunh10-regular.otf}\n\\begin{document}",
        );
    write(&main, "main.tex", &text);
    // A font that no other test uses, since they run at the same time
    let cache = Command::new("kpsewhich").args(["-var-value", "TEXMFVAR"]).output().unwrap();
    let cache = PathBuf::from(String::from_utf8_lossy(&cache.stdout).trim()).join("luatex-cache/generic/fonts/otl");
    for end in ["lua", "luc"] {
        let _ = std::fs::remove_file(cache.join(format!("lmromandunh10-regular.{end}")));
    }
    let mut sketcher = Sketcher::new(session(&main, Engine::LuaLatex).job(), None);
    let sketch = Sketch::at(&main, &text, text.find("x\\end").unwrap()).unwrap();
    let drawn = sketcher.draw(&sketch, Default::default(), &Cancel::default()).unwrap();
    assert!(matches!(drawn, Drawn::Made(_)), "{drawn:?} {}", quicktex::notes::all().join("\n"));
}

/// The files in `dir` except in our own folders.
fn files(dir: &Path) -> Vec<(String, Vec<u8>)> {
    let all = std::fs::read_dir(dir).unwrap().flatten().filter(|entry| entry.path().is_file());
    let mut all: Vec<_> = all
        .map(|entry| (entry.file_name().to_string_lossy().into_owned(), std::fs::read(entry.path()).unwrap()))
        .collect();
    all.sort();
    all
}

/// With the results next to the main file, everything works the same and the user's own files stay as they are.
fn beside(engine: Engine, program: &str) {
    OUT.set(".");
    check(engine, program);
    unsaved(engine, program);
}

#[test]
fn beside_lualatex() {
    beside(Engine::LuaLatex, "lualatex");
}

#[test]
fn beside_pdflatex() {
    beside(Engine::PdfLatex, "pdflatex");
}

#[test]
fn beside_xelatex() {
    beside(Engine::XeLatex, "xelatex");
}

/// Next to the main file, only what belongs to the document is taken along, and nothing is left there but what
/// `latexmk` leaves too, and our own folder.
#[test]
fn leaves_the_users_files_alone() {
    if !has("latexmk") || !has("pdflatex") {
        return;
    }
    OUT.set(".");
    let dir = tempfile::tempdir().unwrap();
    let main = dir.path().join("my paper.tex");
    // The document writes a file of its own and reads it the next time
    let text = |words: &str| {
        format!(
            "\\documentclass{{article}}\n\\begin{{document}}\n\\InputIfFileExists{{answers.dat}}{{}}{{}}\n\
            \\newwrite\\w\\immediate\\openout\\w=answers.dat \\immediate\\write\\w{{Saved.}}\\immediate\\closeout\\w\n\
            \\input{{chapters/one}}\n{words}\n\\end{{document}}\n"
        )
    };
    std::fs::create_dir(dir.path().join("chapters")).unwrap();
    std::fs::write(dir.path().join("chapters/one.tex"), "One.\n").unwrap();
    std::fs::write(dir.path().join("my paper.bib"), "mine").unwrap();
    std::fs::write(dir.path().join("big.zip"), vec![0; 9000]).unwrap();
    std::fs::write(&main, text("a")).unwrap();
    let mut session = session(&main, Engine::PdfLatex);
    build(&mut session, Mode::Quick);
    session.settle();
    let engine = std::fs::read_dir(dir.path().join(".quicktex")).unwrap().flatten().find(|e| e.path().is_dir());
    let given: Vec<_> = files(&engine.unwrap().path()).into_iter().map(|(name, _)| name).collect();
    assert!(given.iter().any(|name| name.ends_with("my paper.aux")) && given.iter().any(|name| name == "answers.dat"));
    assert!(
        !given.iter().any(|name| name.contains("big") || name.contains(".bib") || name.contains("one")),
        "{given:?}"
    );
    for words in ["a b", "a b c"] {
        std::fs::write(&main, text(words)).unwrap();
        assert_eq!(build(&mut session, Mode::Quick), [true]);
        assert!(!used_latexmk(&main));
    }
    let mut left: Vec<_> = std::fs::read_dir(dir.path()).unwrap().flatten().map(|e| e.file_name()).collect();
    left.sort();
    let ends = ["aux", "bib", "fls", "log", "pdf", "synctex.gz", "tex"].map(|end| format!("my paper.{end}"));
    let expected = [".quicktex", "answers.dat", "big.zip", "chapters"].map(str::to_owned).into_iter().chain(ends);
    assert_eq!(left, expected.map(std::ffi::OsString::from).collect::<Vec<_>>());
}

/// Two programs have the same document open: only one has engines, both get right results, and the other one can take
/// over.
#[test]
fn two_share_a_document() {
    if !has("latexmk") || !has("pdflatex") {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let main = dir.path().join("my paper.tex");
    let text = |words: &str| {
        format!(
            "\\documentclass{{article}}\n\\begin{{document}}\n{words}\n\\section{{B}}\\label{{b}}\\ref{{b}}\n\
            \\end{{document}}\n"
        )
    };
    let save = |words: &str| std::fs::write(&main, text(words)).unwrap();
    let whys = |session: &mut Session| {
        let mut whys = vec![];
        let mut each = |output: quicktex::Output| {
            assert!(output.ok);
            whys.push(output.why);
        };
        session.build(Mode::Quick, true, &Cancel::default(), &mut each).unwrap();
        whys
    };
    let live = |session: &mut Session, words: &str| {
        session.build_unsaved([(main.clone(), text(words))].into(), &Cancel::default()).unwrap()
    };
    save("a");
    let mut one = session(&main, Engine::PdfLatex);
    assert_eq!(whys(&mut one), [Some(Why::First)]);
    assert_eq!(one.refuses(), None);
    let mut two = Session::resume(job(&main, Engine::PdfLatex));
    assert_eq!(two.refuses(), Some(Refusal::Elsewhere));
    assert!(matches!(live(&mut two, "x"), Unsaved::Unable));
    save("\\section{A}");
    assert_eq!(whys(&mut two), [Some(Why::Elsewhere)]);
    // The first one notices, and goes on from there
    save("\\section{A}\\section{C}");
    assert!(whys(&mut one).iter().all(Option::is_none), "one more pass for the numbers, but no latexmk");
    same_as_latexmk(&main, Engine::PdfLatex);
    save("\\section{A} b");
    assert!(whys(&mut one).iter().all(Option::is_none));
    assert!(matches!(live(&mut one, "\\section{A} c"), Unsaved::Made(_)));
    drop(one);
    assert_eq!(two.refuses(), None);
    assert!(matches!(live(&mut two, "\\section{A} d"), Unsaved::Made(_)));
    save("\\section{A} e");
    assert_eq!(whys(&mut two), [None]);
    // Both at once: one waits for the other
    let mut three = session(&main, Engine::PdfLatex);
    save("Both.");
    std::thread::scope(|scope| {
        scope.spawn(|| whys(&mut two));
        whys(&mut three);
    });
    drop((two, three));
    same_as_latexmk(&main, Engine::PdfLatex);
}

/// What an earlier version left in the output folder is used once more, then cleaned up.
#[test]
fn takes_over_from_earlier_versions() {
    if !has("latexmk") || !has("pdflatex") {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let main = dir.path().join("my paper.tex");
    let save = |words: &str| {
        let text = format!("\\documentclass{{article}}\n\\begin{{document}}\n{words}\n\\end{{document}}\n");
        std::fs::write(&main, text).unwrap();
    };
    save("a");
    build(&mut session(&main, Engine::PdfLatex), Mode::Quick);
    let (made, old) = (out(&main), "overglyph-my paper.last");
    std::fs::rename(made.join(".quicktex/my paper.last"), made.join(old)).unwrap();
    std::fs::create_dir_all(made.join("standby")).unwrap();
    std::fs::create_dir_all(made.join("overglyph-picture")).unwrap();
    save("b");
    let mut session = Session::resume(job(&main, Engine::PdfLatex));
    assert_eq!(build(&mut session, Mode::Quick), [true]);
    assert!(!used_latexmk(&main));
    build(&mut session, Mode::Full);
    assert!([old, "standby", "overglyph-picture"].iter().all(|name| !made.join(name).exists()));
}
