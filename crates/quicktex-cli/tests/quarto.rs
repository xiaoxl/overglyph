//! The stand-ins Quarto starts in place of the engines. Plays the part of Quarto and of the editor.
#![cfg(unix)]

use std::io::{BufRead as _, BufReader, Write as _};
use std::os::unix::net::UnixListener;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use std::sync::atomic::AtomicUsize;
use std::sync::atomic::Ordering::Relaxed;
use std::sync::mpsc::channel;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use serde_json::{Value, json};

const QUICKTEX: &str = env!("CARGO_BIN_EXE_quicktex");

fn has(program: &str) -> bool {
    Command::new(program).arg("--version").output().is_ok()
}

fn stand_ins(cache: &Path) -> PathBuf {
    let output = Command::new(QUICKTEX).arg("stand-ins").arg(cache).output().unwrap();
    assert!(output.status.success());
    PathBuf::from(String::from_utf8(output.stdout).unwrap().trim_end())
}

/// Starts `pdflatex` the way Quarto does, in a terminal of the editor.
fn start(folder: &Path, stand_ins: &Path, pipe: &Path, quarto: bool, args: &[&str]) -> Child {
    start_as("pdflatex", folder, stand_ins, pipe, quarto, args)
}

fn start_as(name: &str, folder: &Path, stand_ins: &Path, pipe: &Path, quarto: bool, args: &[&str]) -> Child {
    let path = std::env::split_paths(&std::env::var_os("PATH").unwrap()).collect::<Vec<_>>();
    let path = std::env::join_paths([stand_ins.to_owned()].into_iter().chain(path)).unwrap();
    let mut command = Command::new(stand_ins.join(name));
    command.args(args).current_dir(folder).env("PATH", path).stdout(Stdio::piped());
    command.env("QUICKTEX_STAND_IN", format!("{}|{}", pipe.display(), stand_ins.display()));
    command.env_remove("QUARTO_SHARE_PATH").env_remove("QUARTO_BIN_PATH");
    if quarto {
        command.env("QUARTO_SHARE_PATH", "/x").env("QUARTO_DOCUMENT_PATH", folder).env("QUARTO_DOCUMENT_FILE", "a.qmd");
    }
    command.spawn().unwrap()
}

fn first_line(output: &Output) -> String {
    String::from_utf8_lossy(&output.stdout).lines().next().unwrap_or_default().to_owned()
}

#[test]
fn others_get_the_real_engine() {
    if !has("pdflatex") {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let ours = stand_ins(&dir.path().join("cache"));
    assert_eq!(ours, stand_ins(&dir.path().join("cache")));
    let pipe = dir.path().join("pipe");
    let real = first_line(&Command::new("pdflatex").arg("--version").output().unwrap());
    // Nobody listens
    for quarto in [true, false] {
        let output = start(dir.path(), &ours, &pipe, quarto, &["--version"]).wait_with_output().unwrap();
        assert_eq!(first_line(&output), real);
    }
    // Quarto only asks whether it is there; everybody else gets the real one
    if has("tlmgr") {
        let real = first_line(&Command::new("tlmgr").arg("--version").output().unwrap());
        for (quarto, says) in [(true, "tlmgr"), (false, &*real)] {
            let child = start_as("tlmgr", dir.path(), &ours, &pipe, quarto, &["--version"]);
            let output = child.wait_with_output().unwrap();
            assert!(output.status.success());
            assert_eq!(first_line(&output), says);
        }
    }
    // The editor is there, but the user started it
    let listener = UnixListener::bind(&pipe).unwrap();
    listener.set_nonblocking(true).unwrap();
    let output = start(dir.path(), &ours, &pipe, false, &["--version"]).wait_with_output().unwrap();
    assert_eq!(first_line(&output), real);
    assert!(listener.accept().is_err(), "not asked");
    // The editor says no
    listener.set_nonblocking(false).unwrap();
    let child = start(dir.path(), &ours, &pipe, true, &["--version"]);
    let mut stream = listener.accept().unwrap().0;
    BufReader::new(&stream).read_line(&mut String::new()).unwrap();
    writeln!(stream, "no").unwrap();
    assert_eq!(first_line(&child.wait_with_output().unwrap()), real);
}

#[test]
fn quarto_uses_what_stands_by() {
    if !has("latexmk") || !has("pdflatex") {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    // The stand-in reports the real place
    let folder = dir.path().canonicalize().unwrap();
    let ours = stand_ins(&folder.join("cache"));
    let pipe = folder.join("pipe");
    let listener = UnixListener::bind(&pipe).unwrap();
    let mut serve = Command::new(QUICKTEX);
    let mut serve = serve.arg("serve").stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().unwrap();
    let mut events = BufReader::new(serve.stdout.take().unwrap()).lines();
    let mut render = |words: &str, passes: usize| {
        let tex = format!("\\documentclass{{article}}\n\\begin{{document}}\n{words}\n\\end{{document}}\n");
        std::fs::write(folder.join("a.qmd"), format!("---\ntitle: One\n---\n\n\n{words}\n")).unwrap();
        std::fs::write(folder.join("a.tex"), tex).unwrap();
        let mut answers = vec![];
        for id in 0..passes {
            let args = ["-interaction=batchmode", "-halt-on-error", "a.tex"];
            let child = start(&folder, &ours, &pipe, true, &args);
            let mut stream = listener.accept().unwrap().0;
            let mut line = String::new();
            BufReader::new(&stream).read_line(&mut line).unwrap();
            let mut wanted: Value = serde_json::from_str(&line).unwrap();
            wanted["id"] = json!(id);
            writeln!(serve.stdin.as_ref().unwrap(), "{}", json!({ "typeset": wanted })).unwrap();
            let answer = events.by_ref().map(|line| serde_json::from_str::<Value>(&line.unwrap()).unwrap());
            let answer = answer.into_iter().find(|event| event["event"] == "typeset").unwrap();
            writeln!(stream, "{}", if answer["done"] == true { "done" } else { "no" }).unwrap();
            answers.push((answer, child.wait_with_output().unwrap().status.success()));
        }
        answers
    };

    let all = render("First words.", 2);
    for (i, (answer, ok)) in all.iter().enumerate() {
        assert_eq!((answer["id"].as_u64(), answer["done"] == true, *ok), (Some(i as u64), true, true), "{answer}");
        assert_eq!(answer["again"], i == 1);
    }
    let answer = &all[0].0;
    assert_eq!((&answer["document"], &answer["why"]), (&json!(folder.join("a.qmd")), &json!("first")));
    let pdf = PathBuf::from(answer["pdf"].as_str().unwrap());
    assert!(std::fs::read(folder.join("a.pdf")).unwrap() == std::fs::read(&pdf).unwrap());
    assert!(pdf.with_extension("synctex.gz").is_file() && !folder.join("a.synctex.gz").exists());
    let lines: Value = serde_json::from_slice(&std::fs::read(pdf.with_extension("lines.json")).unwrap()).unwrap();
    assert_eq!(lines["files"], json!([folder.join("a.qmd")]));
    assert_eq!(lines["exact"].as_array().unwrap()[..3], [json!(3), json!(0), json!(6)]);

    let (answer, ok) = render("Other words.", 1).pop().unwrap();
    assert!(ok && answer["done"] == true && answer["why"].is_null(), "the one that stands by did it: {answer}");
    // Quarto has to see what the real engine says about an error
    let (answer, ok) = render("\\oops", 1).pop().unwrap();
    assert!(!ok && answer["done"] == false, "{answer}");
    assert!(std::fs::read_to_string(folder.join("a.log")).unwrap().contains("Undefined control sequence"));
    let (answer, ok) = render("Fine again.", 1).pop().unwrap();
    assert!(ok && answer["done"] == true, "{answer}");

    drop(serve.stdin.take());
    assert!(serve.wait().unwrap().success());
}

/// Renders with the real Quarto 1, and answers its stand-ins as the editor would.
#[test]
fn what_is_typed_is_typeset_between_renders() {
    if !has("quarto") || !has("latexmk") || !has("pdflatex") {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let folder = dir.path().canonicalize().unwrap();
    let cache = folder.join("cache");
    let ours = stand_ins(&cache);
    let pipe = folder.join("pipe");
    let listener = UnixListener::bind(&pipe).unwrap();
    let mut serve = Command::new(QUICKTEX);
    let mut serve = serve.arg("serve").stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().unwrap();
    let input = Arc::new(Mutex::new(serve.stdin.take()));
    let say = |message: &Value| writeln!(input.lock().unwrap().as_mut().unwrap(), "{message}").unwrap();
    let (answer, answers) = channel();
    let (event, events) = channel();
    let output = BufReader::new(serve.stdout.take().unwrap());
    thread::spawn(move || {
        for line in output.lines().map_while(Result::ok) {
            let value: Value = serde_json::from_str(&line).unwrap();
            let to = if value["event"] == "typeset" { &answer } else { &event };
            let _ = to.send(value);
        }
    });
    let other = input.clone();
    let refused = Arc::new(AtomicUsize::new(0));
    let no = refused.clone();
    thread::spawn(move || {
        for (id, stream) in listener.incoming().map_while(Result::ok).enumerate() {
            let mut line = String::new();
            BufReader::new(&stream).read_line(&mut line).unwrap();
            let mut wanted: Value = serde_json::from_str(&line).unwrap();
            wanted["id"] = json!(id);
            let Some(input) = &mut *other.lock().unwrap() else { return };
            writeln!(input, "{}", json!({ "typeset": wanted })).unwrap();
            let done = answers.recv().unwrap()["done"] == true;
            no.fetch_add(usize::from(!done), Relaxed);
            writeln!(&stream, "{}", if done { "done" } else { "no" }).unwrap();
        }
    });
    let next = |name: &str| {
        loop {
            let event = events.recv_timeout(Duration::from_secs(60)).unwrap();
            if event["event"] == name {
                return event;
            }
            if event["event"] == "off" {
                say(&json!({"report": {}}));
                let report = events.iter().find(|event| event["event"] == "report").unwrap();
                panic!("{event}, not {name}\n{}", report["text"].as_str().unwrap());
            }
            assert!(event["event"] != "failed", "{event}, not {name}");
        }
    };

    let file = folder.join("my talk.qmd");
    // Both formats use the same `.tex`, and options of one must not get lost
    let doc = |words: &str| {
        format!(
            "---\ntitle: One\nformat:\n  beamer: default\n  pdf:\n    toc: true\n    pdf-engine: pdflatex\n---\n\n\
             ## Part {{#sec-a}}\n\nSee @sec-a.\n\n{words}\n"
        )
    };
    let render = |words: &str| {
        std::fs::write(&file, doc(words)).unwrap();
        let path = std::env::split_paths(&std::env::var_os("PATH").unwrap()).collect::<Vec<_>>();
        let path = std::env::join_paths([ours.clone()].into_iter().chain(path)).unwrap();
        let mut quarto = Command::new("quarto");
        quarto.args(["render", "my talk.qmd", "--to", "pdf", "-M", "latex-tinytex:false"]).current_dir(&folder);
        quarto.env("PATH", path).env("QUICKTEX_STAND_IN", format!("{}|{}", pipe.display(), ours.display()));
        let output = quarto.output().unwrap();
        assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    };
    let typed = |words: &str| say(&json!({"changed": {"path": file, "root": folder, "text": doc(words)}}));
    say(&json!({"settings": {"cache": cache}}));

    render("Saved.");
    let result = std::fs::read(folder.join("my-talk.pdf")).unwrap();
    typed("Typed.");
    let made = next("result");
    assert_eq!((&made["main"], &made["live"], &made["ok"]), (&json!(file), &json!(true), &json!(true)), "{made}");
    let pdf = PathBuf::from(made["pdf"].as_str().unwrap());
    let lines =
        || -> Value { serde_json::from_slice(&std::fs::read(pdf.with_extension("lines.json")).unwrap()).unwrap() };
    assert_eq!(lines()["files"], json!([file]));
    assert!(std::fs::read(&pdf).unwrap() != result, "ours is new");
    assert!(std::fs::read(folder.join("my-talk.pdf")).unwrap() == result, "Quarto's is left alone");
    assert!(!folder.join("my-talk.tex").exists() && !folder.join("my talk_files").exists());
    next("idle");

    typed("Half $x");
    assert_eq!(next("held")["line"], 14);
    next("idle");
    // Saving means that Quarto may come, so typing has to wait for it
    say(&json!({"saved": {"path": file, "root": folder, "auto": true}}));
    typed("Typed $x$ once more.");
    render("Half $x$");
    assert_eq!(next("result")["ok"], true);
    next("idle");

    // Rendering while what was typed is being converted
    for (i, wait) in [100, 400, 700, 1000].into_iter().enumerate() {
        typed(&format!("Typed again {i}."));
        next("started");
        thread::sleep(Duration::from_millis(wait));
        refused.store(0, Relaxed);
        say(&json!({"saved": {"path": file, "root": folder, "auto": true}}));
        render(&format!("Typed again {i}."));
        assert_eq!(refused.load(Relaxed), 0, "after {wait} ms");
        say(&json!({"stop": {}}));
        thread::sleep(Duration::from_millis(500));
        while events.try_recv().is_ok() {}
        assert!(!folder.join("my-talk.tex").exists(), "after {wait} ms");
    }

    *input.lock().unwrap() = None;
    assert!(serve.wait().unwrap().success());
}
