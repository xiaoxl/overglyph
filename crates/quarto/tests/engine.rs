//! Tries the stand-in with the installed Quarto and LuaLaTeX. Skipped if they aren't installed.

use std::fs;
use std::path::Path;
use std::time::Instant;

use host::process::Cancel;
use overglyph_quarto::engine::Typesetter;
use overglyph_quarto::{Output, Setup, Tool, Vars, prefer, run};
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

/// The text in the PDF; empty without `pdftotext`.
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
    // Same as what Quarto makes itself
    assert_eq!(ours, text(&render(&file, None).result.unwrap()));
    let left: Vec<_> = fs::read_dir(file.parent().unwrap()).unwrap().map(|e| e.unwrap().file_name()).collect();
    assert_eq!(left.len(), 3, "只多了 PDF 和 .quarto：{left:?}");

    // On errors the real engine takes over and reports them as usual
    write("Bad.\n\n```{=latex}\n\\undefinedcommand\n```");
    let (output, plain) = (render(&file, Some(&mut typesetter)), render(&file, None));
    assert_eq!((output.ok, plain.ok), (false, false));
    assert_eq!(output.problems, plain.problems);
    write("Good again.");
    assert!(render(&file, Some(&mut typesetter)).ok);
}

fn runs(program: &str, args: &[&str]) -> bool {
    let found = std::process::Command::new(program).args(args).output().is_ok_and(|said| said.status.success());
    if !found {
        eprintln!("没有 {program} {args:?}，跳过");
    }
    found
}

/// Documents with code: editing the text doesn't run the code again, and the result is the same as if it had run;
/// editing the code runs it again.
fn code_runs_once(lang: &str, [figure, hidden, table, output, shown]: [&str; 5]) {
    let dir = tempfile::tempdir().unwrap();
    let cache = dir.path().join("cache");
    let mut typesetter = Typesetter::new(Path::new(env!("CARGO_BIN_EXE_quarto-tex-stand-in")), &cache).unwrap();
    // q2 itself doesn't support names with spaces
    let file = dir.path().join("doc/cells.qmd");
    fs::create_dir_all(file.parent().unwrap()).unwrap();
    let write = |words: &str, output: &str| {
        let cell = |options: &str, code: &str| format!("```{{{lang}}}\n{options}{code}\n```\n\n");
        let text = [
            "---\ntitle: T\nformat:\n  pdf:\n    documentclass: article\n---\n\n".to_owned(),
            format!("{words}\n\nSee @fig-a. Inline `{{{lang}}} 40 + 2` value.\n\n"),
            cell("#| label: fig-a\n#| fig-cap: \"A *figure*\"\n#| echo: false\n", figure),
            cell("#| include: false\n", hidden),
            cell("#| label: tbl-b\n#| tbl-cap: \"A table\"\n", table),
            format!("::: {{.callout-note}}\n{}:::\n\n", cell("#| output: asis\n", output)),
            cell("#| eval: false\n", shown),
            format!("```{lang}\nonly_shown()\n```\n\nEnd, {words}.\n"),
        ];
        fs::write(&file, text.concat()).unwrap();
    };
    let run = |typesetter: Option<&mut Typesetter>| {
        let begun = Instant::now();
        let setup = Setup { execute: true, vars: &Vars::new(), typesetter };
        let output = run(&file, Some("pdf"), setup, &Cancel::default()).unwrap();
        eprintln!("{lang} {:.2} 秒，沿用 {}", begun.elapsed().as_secs_f32(), output.reused);
        assert!(output.ok, "{:?}", output.problems);
        output
    };
    write("First words", output);
    // Let Quarto install missing packages first; the run that installs them leaves no record
    run(None);
    assert!(!run(Some(&mut typesetter)).reused);
    let begun = Instant::now();
    typesetter.learn(&Cancel::default());
    eprintln!("记下来 {:.2} 秒", begun.elapsed().as_secs_f32());
    typesetter.settle();

    write("Other *words* and a list:\n\n- one\n- two\n\n| a | b |\n|---|---|\n| 1 | 2 |\n\nThen", output);
    fs::remove_dir_all(dir.path().join("doc/cells_files")).ok();
    let ours = run(Some(&mut typesetter));
    assert!(ours.sync.is_some());
    if ours.tool == Tool::Quarto1 {
        // It can't put the output back, so it runs the code each time, and unsaved text has to wait
        let found = text(ours.result.as_ref().unwrap());
        assert!(!ours.reused && (found.is_empty() || found.contains("42") && found.contains("Other words")), "{found}");
        let unsaved = fs::read_to_string(&file).unwrap().replace("Other *words*", "Unsaved *words*");
        let pdf = file.with_extension("pdf");
        let live = typesetter.live(&file, "pdf", &unsaved, &pdf, &Vars::new(), &Cancel::default());
        assert!(matches!(live, overglyph_quarto::Live::Later(overglyph_quarto::Later::Save)), "{live:?}");
        return;
    }
    assert!(ours.reused, "改文字不用运行代码");
    let ours = text(&ours.result.unwrap());
    assert!(ours.contains("42") || ours.is_empty(), "{ours}");
    assert_eq!(ours, text(&run(None).result.unwrap()), "和真正运行的一样");

    // Unsaved text uses these outputs too
    let unsaved = fs::read_to_string(&file).unwrap().replace("Other *words*", "Unsaved *words*");
    let pdf = file.with_extension("pdf");
    let begun = Instant::now();
    let live = typesetter.live(&file, "pdf", &unsaved, &pdf, &Vars::new(), &Cancel::default());
    eprintln!("{lang} 没存盘 {:.2} 秒", begun.elapsed().as_secs_f32());
    assert!(matches!(live, overglyph_quarto::Live::Made { .. }), "{live:?} {}", notes());
    let found = text(&pdf);
    assert!(found.is_empty() || found.contains("Unsaved words") && found.contains("42"), "{found}");
    let live =
        typesetter.live(&file, "pdf", &unsaved.replace("40 + 2", "40 + 3"), &pdf, &Vars::new(), &Cancel::default());
    assert!(matches!(live, overglyph_quarto::Live::Later(overglyph_quarto::Later::Save)), "代码改了");

    // The code was changed
    let changed = output.replace("bold", "other");
    write("Other words", &changed);
    assert!(!run(Some(&mut typesetter)).reused);
    typesetter.learn(&Cancel::default());
    write("Third words", &changed);
    assert!(run(Some(&mut typesetter)).reused);
    // When the user clicks, the code is always really run
    typesetter.full = true;
    assert!(!run(Some(&mut typesetter)).reused);
}

#[test]
fn r_code_runs_once() {
    if (has("q2") || has("quarto"))
        && has("lualatex")
        && runs("Rscript", &["-e", "stopifnot(requireNamespace('rmarkdown'))"])
    {
        code_runs_once(
            "r",
            [
                "Sys.sleep(1); plot(1:3)",
                "x <- 5; invisible(knitr::knit_meta_add(list(rmarkdown::latex_dependency('multirow'))))",
                "knitr::kable(head(cars, 2))",
                "cat('**bold** $x^2$', x)",
                "never()",
            ],
        );
    }
}

#[test]
fn python_code_runs_once() {
    if has("q2") && has("lualatex") && runs("python3", &["-c", "import ipykernel, matplotlib"]) {
        code_runs_once(
            "python",
            [
                "import matplotlib.pyplot as plt\nplt.plot([1, 2]); plt.show()",
                "x = 5",
                "from IPython.display import Markdown\nMarkdown('| a | b |\\n|---|---|\\n| 1 | *2* |')",
                "print('**bold** $x^2$', x)",
                "never()",
            ],
        );
    }
}

/// The installed TeX is used even when Quarto's own TinyTeX is there.
#[cfg(target_os = "linux")]
#[test]
fn quarto_uses_tex_live() {
    use std::os::unix::fs::PermissionsExt;
    if !has("lualatex") || !(has("q2") || has("quarto")) {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let bin = dir.path().join(".TinyTeX/bin").join(format!("{}-linux", std::env::consts::ARCH));
    fs::create_dir_all(&bin).unwrap();
    for name in ["tlmgr", "lualatex", "xelatex", "pdflatex", "kpsewhich"] {
        fs::write(bin.join(name), format!("#!/bin/sh\necho {name} >> {}/used\nexit 7\n", dir.path().display()))
            .unwrap();
        fs::set_permissions(bin.join(name), fs::Permissions::from_mode(0o755)).unwrap();
    }
    let file = dir.path().join("a.qmd");
    let vars = Vars::from([("HOME".into(), dir.path().display().to_string())]);
    let render = |settings: &str| {
        fs::write(&file, format!("---\ntitle: T\n{settings}format: pdf\n---\n\nHello.\n")).unwrap();
        let setup = Setup { execute: true, vars: &vars, typesetter: None };
        run(&file, Some("pdf"), setup, &Cancel::default()).unwrap()
    };
    let output = render("");
    assert!(output.ok, "{:?} {:?}", output.tool, output.problems);
    assert!(!dir.path().join("used").exists());
    // If the user has set it themselves, respect that
    assert!(!render("latex-tinytex: true\n").ok);
    assert!(dir.path().join("used").exists());
}

/// Unsaved text is typeset too: the document on disk is left alone, and so is the PDF while something is half-written.
#[test]
fn unsaved_text_is_typeset() {
    if has("q2") && has("lualatex") {
        write_unsaved(Tool::Q2);
    }
}

#[test]
fn quarto_1_typesets_unsaved_text() {
    if has("quarto") && has("lualatex") {
        write_unsaved(Tool::Quarto1);
    }
}

fn write_unsaved(tool: Tool) {
    use overglyph_quarto::{Later, Live};
    let dir = tempfile::tempdir().unwrap();
    let mut typesetter =
        Typesetter::new(Path::new(env!("CARGO_BIN_EXE_quarto-tex-stand-in")), &dir.path().join("cache")).unwrap();
    fs::create_dir_all(dir.path().join("doc/sub")).unwrap();
    let doc = dir.path().join("doc");
    // If opened through a link, Quarto sees a different path
    #[cfg(unix)]
    let doc = {
        std::os::unix::fs::symlink(&doc, dir.path().join("link")).unwrap();
        dir.path().join("link")
    };
    let folder = doc.join("sub");
    fs::write(dir.path().join("doc/_quarto.yml"), "project:\n  type: default\nnumber-sections: true\n").unwrap();
    fs::write(folder.join("_part.qmd"), "An *included* part, see @eq-a.\n").unwrap();
    let file = folder.join("a.qmd");
    let doc = |title: &str, words: &str| {
        format!(
            "---\ntitle: \"{title}\"\nformat: pdf\n---\n\n# One {{#sec-one}}\n\nFirst paragraph.\n\n$$\na^2\n$$ {{#eq-a}}\n\n\
             {{{{< include _part.qmd >}}}}\n\n::: {{.callout-note}}\nInside.\n:::\n\n{words} See @sec-one.\n"
        )
    };
    let saved = doc("Old", "Before.");
    fs::write(&file, &saved).unwrap();
    let (mut vars, cancel) = (Vars::new(), Cancel::default());
    prefer(&mut vars, Some(tool));
    let save = |typesetter: &mut Typesetter| {
        let setup = Setup { execute: true, vars: &vars, typesetter: Some(typesetter) };
        let output = run(&file, Some("pdf"), setup, &cancel).unwrap();
        assert!(output.ok, "{:?}", output.problems);
        typesetter.learn(&cancel);
        typesetter.settle();
        output.result.unwrap()
    };
    let pdf = folder.join("a.pdf");
    let live = |typesetter: &mut Typesetter, text: &str| {
        let begun = Instant::now();
        let live = typesetter.live(&file, "pdf", text, &pdf, &vars, &cancel);
        eprintln!("没存盘 {:.2} 秒", begun.elapsed().as_secs_f32());
        typesetter.settle();
        live
    };
    assert!(matches!(live(&mut typesetter, &saved), Live::Later(Later::First)), "还没有存过");
    assert_eq!(save(&mut typesetter).canonicalize().unwrap(), pdf.canonicalize().unwrap());

    let new = doc("New *title*", "Written just now.");
    let Live::Made { sync, problems, .. } = live(&mut typesetter, &new) else { panic!("{}", notes()) };
    assert_eq!(problems, []);
    let found = text(&pdf);
    assert!(found.is_empty() || found.contains("Written just now") && found.contains("New title"), "{found}");
    let line = new.lines().position(|line| line.contains("just now")).unwrap() + 1;
    let sync = sync.unwrap();
    assert!(!sync.lines(&file, line..=line).is_empty());
    assert!(!sync.lines(&folder.join("_part.qmd"), 1..=1).is_empty());
    assert_eq!(fs::read_to_string(&file).unwrap(), saved);
    assert!(!folder.join("a.tex").exists());
    assert!(matches!(live(&mut typesetter, &new), Live::Same));

    // Half-written
    let before = fs::read(&pdf).unwrap();
    let half = doc("New *title*", "Written $x^2 now.");
    let Live::Held(Some(held)) = live(&mut typesetter, &half) else { panic!("{}", notes()) };
    assert_eq!((held.line, held.file), (line, file.clone()));
    assert_eq!(fs::read(&pdf).unwrap(), before);
    // Auto-save has saved it as well; finishing it is enough
    fs::write(&file, &half).unwrap();
    let Live::Held(Some(held)) = live(&mut typesetter, &half) else { panic!("{}", notes()) };
    assert_eq!(held.line, line);
    fs::write(&file, &new).unwrap();
    // A setting that can't be swapped in
    let settings = new.replace("format: pdf", "format: pdf\ntoc: true");
    assert!(matches!(live(&mut typesetter, &settings), Live::Later(Later::Save)));
    assert!(matches!(live(&mut typesetter, &doc("New", "Again.")), Live::Made { .. }));
    if tool == Tool::Quarto1 {
        let code = doc("New", "Again.") + "\n```{python}\n1 + 1\n```\n";
        assert!(matches!(live(&mut typesetter, &code), Live::Later(Later::Save)), "一代跑代码要等存盘");
    }

    // After saving it is the same as when unsaved, and typing can go on
    fs::write(&file, doc("New", "Again.")).unwrap();
    save(&mut typesetter);
    assert!(matches!(live(&mut typesetter, &doc("New", "More.")), Live::Made { .. }), "{}", notes());
}

fn notes() -> String {
    overglyph_tex::quicktex::notes::all().join("\n")
}
