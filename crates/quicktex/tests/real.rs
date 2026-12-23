//! 用本机的 TeX 真的排一遍，和正常编译的结果比较。没有装 TeX 时跳过。

use std::path::Path;
use std::process::Command;
use std::time::Duration;

use host::process::Cancel;
use quicktex::{Made, Recipe, Standby};

const ENGINES: [(&str, &str); 3] = [("lualatex", "-lualatex"), ("pdflatex", "-pdf"), ("xelatex", "-xelatex")];

fn has(program: &str) -> bool {
    let found = Command::new(program).arg("--version").output().is_ok();
    if !found {
        eprintln!("没有 {program}，跳过");
    }
    found
}

fn latexmk(main: &Path, flag: &str) {
    let mut command = Command::new("latexmk");
    command.args([flag, "-synctex=1", "-interaction=nonstopmode", "-outdir=out"]).arg(main.file_name().unwrap());
    let output = command.current_dir(main.parent().unwrap()).output().unwrap();
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stdout));
}

fn text(pieces: &str) -> String {
    format!(
        "\\documentclass{{article}}\n\\usepackage{{amsmath,hyperref,makeidx}}\\makeindex\n\\input{{macros}}\n\
        \\newenvironment{{twice}}{{\\begin{{quote}}}}{{\\end{{quote}}}}\n% \\begin{{document}}\n\\begin{{document}}\n\
        \\tableofcontents\n{pieces}\n\\section{{Last}}\\label{{last}}\\index{{word}}\n\\include{{ch/one}}\n\
        \\bibliographystyle{{plain}}\\bibliography{{refs}}\n\\end{{document}}\n"
    )
}

fn aux(main: &Path) -> String {
    std::fs::read_to_string(main.with_file_name("out").join("my paper.aux")).unwrap()
}

/// 和 `latexmk` 从头排的一样。
fn same_as_latexmk(main: &Path, flag: &str) {
    let ours = aux(main);
    std::fs::rename(main.with_file_name("out"), main.with_file_name("ours")).unwrap();
    std::fs::create_dir_all(main.with_file_name("out").join("ch")).unwrap();
    latexmk(main, flag);
    assert_eq!(aux(main), ours);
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
        latexmk(&main, "-pdf");
        let recipe = Recipe { engine: "pdflatex".to_owned(), main: main.clone(), out: "out".to_owned() };
        let run = |first: &str, title: &str| {
            let standby = Standby::prepare(&recipe, &Cancel::default()).unwrap().unwrap();
            save(first, title);
            assert!(standby.fits(&recipe));
            standby.finish(&Cancel::default()).unwrap().unwrap().settled
        };
        assert!(run("\\begin{equation}n\\label{new}\\end{equation}\n", ""), "{packages}：加公式");
        assert!(aux(&main).contains("\\newlabel{e3}{{4}"));
        assert!(run("", ""), "{packages}：删掉");
        let section = "\\section{Zero}\\label{s0}";
        // hyperref 的书签在 \begin{document} 时就读了，改不了，所以要再来一遍；没有它就不用
        assert_eq!(run("", section), !packages.contains("hyperref"), "{packages}：加小节");
        assert!(aux(&main).contains("\\newlabel{t1}{{3.1}"));
        assert!(run("", section), "{packages}：书签也对了");
        same_as_latexmk(&main, "-pdf");
    }
}

fn check(engine: &str, flag: &str) {
    if !has("latexmk") || !has(engine) {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    // 空格要能用
    let dir = dir.path().join("paper one");
    std::fs::create_dir_all(dir.join("ch")).unwrap();
    std::fs::create_dir_all(dir.join("out/ch")).unwrap();
    let write = |name: &str, text: &str| std::fs::write(dir.join(name), text).unwrap();
    let main = dir.join("my paper.tex");
    let main = main.as_path();
    let save = |pieces: &str| std::fs::write(main, text(pieces)).unwrap();
    write("macros.tex", "\\newcommand{\\word}{first}\n");
    write("ch/one.tex", "Chapter with \\word{} and \\cite{knuth} in \\ref{last}.\n");
    write("refs.bib", "@book{knuth, author={Donald Knuth}, title={The TeXbook}, year=1984, publisher={A}}\n");
    save("Hello.");
    let recipe = Recipe { engine: engine.to_owned(), main: main.to_owned(), out: "out".to_owned() };
    let cancel = Cancel::default();
    let prepare = || Standby::prepare(&recipe, &cancel).unwrap().expect("能准备好");
    let finish = |standby: Standby| -> Option<Made> { standby.finish(&cancel).unwrap() };
    assert!(Standby::prepare(&recipe, &cancel).unwrap().is_none(), "还没有正常编译过");
    latexmk(main, flag);

    // 只改文字：一遍就好
    let standby = prepare();
    save("Hello again.\n\nMore words.");
    write("ch/one.tex", "Changed chapter with \\word{} and \\cite{knuth} in \\ref{last}.\n");
    assert!(standby.fits(&recipe));
    let made = finish(standby).unwrap();
    assert!(made.settled && made.pdf.is_file() && made.log.is_file(), "{made:?}");
    assert!(made.pdf.with_extension("synctex.gz").is_file());

    // 不经过 latexmk，接着准备；算不出来的编号要说出来，再排一遍就对了
    let standby = prepare();
    save("\\section{New}\\label{new} See \\ref{last}.\\begin{equation}\\label{odd}\\tag{x}y\\end{equation}");
    assert!(!finish(standby).unwrap().settled);
    assert!(finish(prepare()).unwrap().settled);
    same_as_latexmk(main, flag);

    // 导言区、导言区读的文件、参考文献变了，都不能用
    let standby = prepare();
    std::fs::write(main, text("x").replace("amsmath", "amssymb")).unwrap();
    assert!(!standby.fits(&recipe));
    save("x");
    assert!(standby.fits(&recipe));
    // 它已经读过 .aux 了
    let numbers = aux(main);
    write("out/my paper.aux", "\\relax\n");
    assert!(!standby.fits(&recipe));
    write("out/my paper.aux", &numbers);
    assert!(standby.fits(&recipe));
    std::thread::sleep(Duration::from_millis(1100));
    write("refs.bib", "@book{knuth, author={D. Knuth}, title={The TeXbook}, year=1984, publisher={A}}\n");
    assert!(!standby.fits(&recipe));
    write("macros.tex", "\\newcommand{\\word}{second}\n");
    assert!(finish(standby).is_none());

    // 出错时不动上一次的结果
    latexmk(main, flag);
    let pdf = std::fs::read(dir.join("out/my paper.pdf")).unwrap();
    let standby = prepare();
    save("\\oops");
    assert!(finish(standby).is_none());
    assert_eq!(std::fs::read(dir.join("out/my paper.pdf")).unwrap(), pdf);
}

#[test]
fn lualatex() {
    check(ENGINES[0].0, ENGINES[0].1);
}

#[test]
fn pdflatex() {
    check(ENGINES[1].0, ENGINES[1].1);
}

#[test]
fn xelatex() {
    check(ENGINES[2].0, ENGINES[2].1);
}
