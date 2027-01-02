//! Tries the stand-in for `jupyter`, with a made-up one and with the installed q2.

use std::fs;
use std::path::Path;
use std::process::{Command, Output};
use std::time::Instant;

use quicktex_quarto::{Setup, Tool, Vars, jupyter, run};
use runner::process::Cancel;

const PROGRAM: &str = env!("CARGO_BIN_EXE_quarto-tex-stand-in");

/// Notes each call in `calls`.
fn install(root: &Path, says: &str, code: i32) {
    let (bin, calls) = (root.join("bin"), root.join("calls"));
    fs::create_dir_all(&bin).unwrap();
    if cfg!(windows) {
        let script = format!("@echo off\r\necho x>>\"{}\"\r\necho {says} %*\r\nexit /b {code}\r\n", calls.display());
        fs::write(bin.join("jupyter.bat"), script).unwrap();
        return;
    }
    let file = bin.join("jupyter");
    fs::write(&file, format!("#!/bin/sh\necho x >> '{}'\necho {says} \"$@\"\nexit {code}\n", calls.display())).unwrap();
    assert!(Command::new("chmod").arg("+x").arg(file).status().unwrap().success());
}

#[test]
fn asks_again_only_after_a_change() {
    let dir = tempfile::tempdir().unwrap();
    let (root, cache) = (dir.path().join("my python"), dir.path().join("cache"));
    let usual = std::env::var_os("PATH").unwrap();
    let path = std::env::join_paths([root.join("bin")].into_iter().chain(std::env::split_paths(&usual))).unwrap();
    let ask = |arg: &str| -> Output {
        // Find it the way q2 does, through `PATH`
        let mut command = Command::new("unused");
        command.env("PATH", &path);
        jupyter::remember(&mut command, Path::new(PROGRAM), &cache).unwrap();
        let envs: Vec<_> = command.get_envs().map(|(name, to)| (name.to_owned(), to.unwrap().to_owned())).collect();
        let all = envs.iter().find(|(name, _)| name == "PATH").unwrap().1.clone();
        let name = format!("jupyter{}", std::env::consts::EXE_SUFFIX);
        let first = std::env::split_paths(&all).map(|folder| folder.join(&name)).find(|file| file.exists()).unwrap();
        assert!(first.starts_with(&cache), "{first:?}");
        Command::new(first).arg(arg).envs(envs).output().unwrap()
    };
    let said = |output: &Output| String::from_utf8_lossy(&output.stdout).trim().to_owned();
    let calls = || fs::read_to_string(root.join("calls")).unwrap().lines().count();
    install(&root, "one", 0);
    for _ in 0..3 {
        let output = ask("--version");
        assert_eq!((said(&output), output.status.code()), ("one --version".to_owned(), Some(0)));
    }
    assert_eq!(calls(), 1);
    // Anything else always goes to the real one
    assert_eq!(said(&ask("--paths")), "one --paths");
    assert_eq!(calls(), 2);
    // Something was installed
    fs::create_dir_all(root.join("lib/python3.12/site-packages/new")).unwrap();
    fs::create_dir_all(root.join("Lib/site-packages/new")).unwrap();
    ask("--version");
    ask("--version");
    assert_eq!(calls(), 3);
    // Failures aren't remembered
    install(&root, "three", 3);
    for _ in 0..2 {
        assert_eq!(ask("--version").status.code(), Some(3));
    }
    assert_eq!(calls(), 5);
}

#[test]
fn q2_makes_the_same_page_sooner() {
    let ran =
        |program: &str, args: &[&str]| Command::new(program).args(args).output().is_ok_and(|o| o.status.success());
    if !ran("q2", &["--version"]) || !ran("jupyter", &["--version"]) || !ran("python", &["-c", "import ipykernel"]) {
        eprintln!("没有 q2 或 jupyter，跳过");
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("a b.qmd");
    fs::write(&file, "---\ntitle: T\n---\n\n```{python}\nprint(6 * 7)\n```\n").unwrap();
    let render = || {
        let begun = Instant::now();
        let setup = Setup { execute: true, vars: &Vars::new(), typesetter: None };
        let output = run(&file, Some("html"), setup, &Cancel::default()).unwrap();
        assert!(output.ok && output.tool == Tool::Q2, "{:?}", output.problems);
        let time = begun.elapsed();
        eprintln!("{:.2} s", time.as_secs_f32());
        (fs::read_to_string(output.result.unwrap()).unwrap(), time)
    };
    let (before, usual) = render();
    assert!(before.contains("42"));
    jupyter::enable(Path::new(PROGRAM), &dir.path().join("cache"));
    render();
    let (after, sooner) = render();
    assert!(before == after, "the page is different");
    eprintln!("{usual:?} → {sooner:?}");
    let kept = fs::read_dir(dir.path().join("cache")).unwrap().flatten().flat_map(|f| fs::read_dir(f.path()).unwrap());
    assert_eq!(kept.flatten().filter(|f| f.path().extension().is_some_and(|end| end == "txt")).count(), 1);
}
