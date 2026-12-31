//! 用本机的 TeX 真的排一遍，和正常编译的结果比较。没有装 TeX 时跳过。

use std::io::Read as _;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use host::process::Cancel;
use quicktex::log::Level;
use quicktex::{Engine, Job, Mode, Session, Unsaved, Why};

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

/// 排出来的文字和书签；没有装 Poppler 就只看文字以外的。
fn pages(main: &Path) -> Vec<u8> {
    let pdf = main.with_file_name("out").join("my paper.pdf");
    let run = |program: &str, args: &[&str]| {
        Command::new(program).args(args).arg(&pdf).arg("-").output().map(|o| o.stdout).unwrap_or_default()
    };
    // 嵌入的字体每次的名字不一样
    let html = run("pdftohtml", &["-xml", "-i", "-stdout"]);
    let html: Vec<_> = html.split(|b| *b == b'\n').filter(|l| !l.windows(9).any(|w| w == b"<fontspec")).collect();
    [run("pdftotext", &["-layout"]), html.concat()].concat()
}

/// 和从头编译的一样。
fn same_as_latexmk(main: &Path, engine: Engine) {
    let out = main.with_file_name("out");
    let files = || {
        let read = |end: &&str| std::fs::read_to_string(out.join(format!("my paper.{end}"))).ok();
        ["aux", "toc", "out", "bbl", "ind"].iter().map(read).collect::<Vec<_>>()
    };
    let ours = (files(), pages(main));
    for entry in std::fs::read_dir(&out).unwrap().flatten().filter(|e| e.path().is_file()) {
        std::fs::remove_file(entry.path()).unwrap();
    }
    quicktex::latexmk::run(&Job { main: main.to_owned(), engine: Some(engine) }, false, &Cancel::default()).unwrap();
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

    // 索引、新的文献由别的程序处理，也不用 latexmk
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

    // 导言区、导言区读的文件变了，引擎要重新读一遍，结果和从头编译的一样
    let again = |session: &mut Session, why: &str| {
        assert_eq!(build(session, Mode::Quick).last(), Some(&true), "{why}");
        assert!(!used_latexmk(main), "{why}");
        same_as_latexmk(main, engine);
    };
    write("out/my paper.aux", &(aux(main) + "\\relax\n"));
    again(&mut session, ".aux 被别人改过");
    std::fs::write(main, text("x").replace("amsmath", "amssymb")).unwrap();
    again(&mut session, "导言区");
    std::thread::sleep(Duration::from_millis(1100));
    write("macros.tex", "\\newcommand{\\word}{second}\n");
    again(&mut session, "导言区读的文件");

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
    // 停在后面的也能加小节：书签等到唤醒以后才读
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
        // XeTeX 的书签放在页角的空盒子里，不影响找位置
        places.filter(|(.., size)| size.as_deref() != Some("0,0,0")).collect::<Vec<_>>()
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

/// 几种引用文献的宏包：加引用、改文献、出错。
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

/// 没有存盘就排：看到的是编辑器里的，存盘以后不用再来，结果和从头编译的一样。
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
    // Windows 上的换行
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
    // 写到一半：没有结果，以前的还在，改好了马上又能用
    let broken = [(&*one, chapter("Broken $x"))];
    assert_eq!(held(live(&broken)), (true, 41, Some("$".to_owned())), "{program}");
    assert_eq!(held(live(&broken)), (true, 41, Some("$".to_owned())), "{program}：再问一次还是一样");
    assert_eq!(held(live(&[(&one, chapter("Broken $x^$."))])), (true, 41, None), "{program}");
    see("Third.");
    // 两个文件都没有存；前面那个在停的地方以前
    let output = made(live(&[(&one, chapter("Fourth.")), (&two, "Longer.\n".to_owned())]));
    assert!(output.last, "{program}");
    see("Fourth.");
    see("Longer.");
    let fifth = [(&*one, chapter("Fifth.")), (&*two, "Longer.\n".to_owned())];
    made(live(&fifth));
    assert!(matches!(live(&fifth), Unsaved::Same), "{program}");
    see("Longer.");
    // 不存了，回到磁盘上的。导言区改了也行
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

    // 存盘
    let last = chapter("\\section{New}\nLast.");
    assert!(made(live(&[(&one, last.clone())])).last, "{program}");
    let time = || std::fs::metadata(dir.path().join("out/my paper.pdf")).unwrap().modified().unwrap();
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

/// 改了导言区读的文件，存没存盘都一样：重新读一遍宏包就行，不用完整地编译。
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
    // 时间比引擎启动早也算改了：从别处拷来的文件带着原来的时间
    std::fs::write(&style, sty("Style three.")).unwrap();
    let old = std::time::SystemTime::now() - Duration::from_secs(86400);
    std::fs::File::options().write(true).open(&style).unwrap().set_modified(old).unwrap();
    assert_eq!(run(&mut session), (true, None), "{program}：换成了旧的文件");
    see("Style three.");
    // 没存盘的
    let mut live = |words: &str| {
        let files = [(style.clone(), words.to_owned())].into_iter().collect();
        let result = session.build_unsaved(files, &Cancel::default()).unwrap();
        session.settle();
        result
    };
    let four = live(&sty("Style four."));
    assert!(matches!(four, Unsaved::Made(_)), "{program}：{four:?}\n{:#?}", quicktex::notes::all());
    see("Style four.");
    // 写到一半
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
    // 不存了，回到磁盘上的
    see("Style three.");
    // 写错了要说出来，改好了又快了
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

/// 文档里一直留着错误：编号和参考文献照样做完，以后也用等着的引擎；新的错误、改好了的都看得出来。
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
    // 错误的位置变了，还是同一个
    write("Three.\n\n\\section{More}");
    assert_eq!(run(), (false, None, 1, false), "{program}");
    assert!(aux(&main).contains("\\newlabel{late}{{2}"), "{program}");
    // 多了一个，确认过一次就又快了
    write("Four. \\bad");
    assert_eq!(run(), (false, Some(Why::Error), 2, false), "{program}");
    write("Five. \\bad");
    assert_eq!(run(), (false, None, 2, false), "{program}");
    write("Six.");
    assert_eq!(run(), (false, None, 1, false), "{program}");
    // 没有 PDF 的
    write("$\\left( x$");
    let (ok, why, ..) = run();
    assert_eq!((ok, why), (false, Some(Why::Error)), "{program}");
    std::fs::write(&main, std::fs::read_to_string(&main).unwrap().replace("\\oops", "").replace("\\left(", ""))
        .unwrap();
    let (ok, _, errors, missing) = run();
    assert_eq!((ok, errors, missing), (true, 0, false), "{program}");
    same_as_latexmk(&main, engine);
}

/// 关掉再打开，接着上次的结果用，不用先完整地编译。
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
    let job = |engine| Job { main: main.clone(), engine: Some(engine) };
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

    // 没存盘的马上能排
    let mut second = resume();
    assert!(matches!(live(&mut second, "Newword"), Unsaved::Made(_)));
    assert!(!used_latexmk(&main) && String::from_utf8_lossy(&pages(&main)).contains("Newword"));
    drop(second);
    // 关着的时候改了正文和参考文献，存盘也不用 latexmk
    write("\\section{Two}\\label{t} \\ref{t}");
    bib("Changed");
    assert_eq!(build(&mut resume(), Mode::Quick).last(), Some(&true));
    assert!(!used_latexmk(&main));
    same_as_latexmk(&main, Engine::PdfLatex);

    // 换了引擎、上次没有编译完，都不能接着用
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
