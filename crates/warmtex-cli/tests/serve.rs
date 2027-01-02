//! Talks to the program the way an editor does. The parts that typeset are skipped if TeX is not installed.

use std::collections::BTreeSet;
use std::io::{BufRead as _, BufReader, Write as _};
use std::path::Path;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{Receiver, channel};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

struct Editor {
    child: Child,
    input: Option<ChildStdin>,
    events: Receiver<Value>,
}

impl Editor {
    fn new() -> Self {
        let mut command = Command::new(env!("CARGO_BIN_EXE_warmtex"));
        let mut child = command.arg("serve").stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().unwrap();
        let (sender, events) = channel();
        let output = BufReader::new(child.stdout.take().unwrap());
        std::thread::spawn(move || {
            for line in output.lines() {
                let _ = sender.send(serde_json::from_str(&line.unwrap()).unwrap());
            }
        });
        let editor = Self { input: child.stdin.take(), child, events };
        assert_eq!(editor.next("ready")["version"], env!("CARGO_PKG_VERSION"));
        editor
    }

    fn say(&mut self, request: &Value) {
        writeln!(self.input.as_mut().unwrap(), "{request}").unwrap();
    }

    fn next(&self, event: &str) -> Value {
        self.until(event).pop().unwrap()
    }

    /// Everything up to this event; how long something takes is left out.
    fn until(&self, event: &str) -> Vec<Value> {
        let mut all = vec![];
        loop {
            let next = self.events.recv_timeout(Duration::from_secs(120));
            let next = next.unwrap_or_else(|e| panic!("{e} before {event:?}: {all:#?}"));
            if next["event"] == "waiting" {
                continue;
            }
            let found = next["event"] == event;
            all.push(next);
            if found {
                return all;
            }
        }
    }

    fn close(mut self) {
        drop(self.input.take());
        let begun = Instant::now();
        while self.child.try_wait().unwrap().is_none() {
            assert!(begun.elapsed() < Duration::from_secs(20), "still running");
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(self.child.wait().unwrap().success());
    }
}

impl Drop for Editor {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn has(program: &str) -> bool {
    Command::new(program).arg("--version").output().is_ok()
}

fn text(words: &str) -> String {
    format!("\\documentclass{{article}}\n\\begin{{document}}\n\\section{{One}}\n{words}\n\\end{{document}}\n")
}

/// The names of the events, and for a result which kind it is.
fn names(events: &[Value]) -> Vec<String> {
    let name = |event: &Value| {
        let live = if event["live"] == true { " live" } else { "" };
        format!("{}{live}", event["event"].as_str().unwrap())
    };
    events.iter().map(name).collect()
}

#[test]
fn survives_what_it_does_not_understand() {
    let dir = tempfile::tempdir().unwrap();
    let mut editor = Editor::new();
    for request in [json!({"oops": {}}), json!("saved"), json!({"saved": {}})] {
        editor.say(&request);
        assert_eq!(editor.next("failed")["why"], "request", "{request}");
    }
    editor.say(&json!({"settings": {"engine": "xelatex", "newer": 1}}));
    editor.say(&json!({"stop": {}}));
    let path = dir.path().join("part.tex");
    editor.say(&json!({"saved": {"path": path, "root": dir.path()}}));
    assert_eq!(editor.next("failed")["why"], "no_main");
    editor.next("idle");
    editor.say(&json!({"report": {}}));
    assert!(editor.next("report")["text"].as_str().unwrap().contains("Xe"));
    editor.close();
}

#[test]
fn builds_what_is_saved_and_what_is_typed() {
    if !has("latexmk") || !has("pdflatex") {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let main = dir.path().join("my paper.tex");
    let save = |words: &str| std::fs::write(&main, text(words)).unwrap();
    let place = |extra: Value| {
        let mut place = json!({"path": main, "root": dir.path()});
        place.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
        place
    };
    save("a");
    let mut editor = Editor::new();

    // Opening and typing don't start anything
    editor.say(&json!({"changed": place(json!({"text": text("b")}))}));
    let off = editor.next("off");
    assert_eq!((&off["why"], Path::new(off["main"].as_str().unwrap())), (&json!("not_built"), main.as_path()));
    editor.next("idle");
    assert!(!dir.path().join(".warmtex").exists() && !main.with_extension("pdf").exists());

    editor.say(&json!({"saved": place(json!({}))}));
    let result = editor.next("result");
    assert_eq!((&result["ok"], &result["last"], &result["why"]), (&json!(true), &json!(true), &json!("first")));
    assert_eq!(Path::new(result["pdf"].as_str().unwrap()), main.with_extension("pdf"));
    editor.next("idle");

    // While typing
    editor.say(&json!({"changed": place(json!({"text": text("Typed \\ref{no}.")}))}));
    let events = editor.until("idle");
    assert_eq!(names(&events), ["started live", "result live", "idle"]);
    let fault = events[1]["problems"].as_array().unwrap().iter().find(|one| one["line"] == 4);
    assert_eq!(fault.unwrap()["level"], "warning", "{events:#?}");
    editor.say(&json!({"changed": place(json!({"text": text("Half $x")}))}));
    let held = editor.next("held");
    assert_eq!((&held["line"], &held["open"]), (&json!(4), &json!("$")));
    editor.next("idle");

    // Saving builds without `latexmk`, and what was typed is forgotten
    save("Saved.");
    editor.say(&json!({"saved": place(json!({}))}));
    let events = editor.until("idle");
    assert_eq!(names(&events), ["started", "result", "idle"]);
    assert_eq!((&events[1]["why"], &events[1]["problems"]), (&Value::Null, &json!([])));
    editor.say(&json!({"saved": place(json!({"auto": true}))}));
    editor.say(&json!({"build": place(json!({"full": true}))}));
    let events = editor.until("idle");
    assert_eq!(names(&events), ["started", "result", "idle"], "an automatic save builds nothing");
    assert_eq!(events[1]["why"], "asked");

    // Going back to what is saved
    editor.say(&json!({"changed": place(json!({"text": text("Typed.")}))}));
    editor.next("idle");
    editor.say(&json!({"discarded": {"path": main}}));
    assert_eq!(names(&editor.until("idle")), ["started live", "result live", "idle"]);

    // Saving many times at once neither loses the last one nor builds all of them
    for n in 0..10 {
        save(&format!("Saved \\undefined{n}."));
        editor.say(&json!({"saved": place(json!({}))}));
    }
    save("Good.");
    editor.say(&json!({"saved": place(json!({}))}));
    let events = editor.until("idle");
    let mut results = events.iter().filter(|event| event["event"] == "result");
    assert!(results.clone().count() <= 5, "{events:#?}");
    assert_eq!(results.next_back().unwrap()["ok"], true);

    // Switched off, it is plain `latexmk`
    editor.say(&json!({"settings": {"standby": false}}));
    editor.say(&json!({"changed": place(json!({"text": text("Typed again.")}))}));
    save("Without.");
    std::thread::sleep(Duration::from_millis(600));
    editor.say(&json!({"saved": place(json!({}))}));
    let events = editor.until("idle");
    assert_eq!(names(&events), ["started", "result", "idle"]);
    assert!(events[1]["why"].is_string());
    editor.close();
    let left = std::fs::read_dir(dir.path().join(".warmtex")).unwrap().flatten();
    assert_eq!(left.filter(|entry| entry.path().is_dir()).count(), 0, "no engine is left");
}

#[test]
fn keeps_engines_for_two_documents() {
    if !has("latexmk") || !has("pdflatex") {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let mut editor = Editor::new();
    editor.say(&json!({"settings": {"out": "build"}}));
    // The documents engines are waiting for. Each may have a second one, for saving, if the machine is busy
    let waiting = || {
        let all = std::fs::read_dir(dir.path().join("build/.warmtex")).unwrap().flatten();
        let logs = all.filter_map(|entry| std::fs::read_dir(entry.path()).ok()).flatten().flatten();
        let logs = logs.map(|entry| entry.path()).filter(|path| path.extension().is_some_and(|end| end == "fls"));
        logs.map(|path| path.file_stem().unwrap().to_string_lossy().into_owned()).collect::<BTreeSet<_>>()
    };
    for name in ["a", "b", "c"] {
        let path = dir.path().join(name).with_extension("tex");
        std::fs::write(&path, text(name)).unwrap();
        editor.say(&json!({"saved": {"path": path}}));
        assert_eq!(editor.next("result")["ok"], true);
        editor.next("idle");
    }
    let begun = Instant::now();
    while waiting() != ["b".to_owned(), "c".to_owned()].into() {
        assert!(begun.elapsed() < Duration::from_secs(20), "{:?}", waiting());
        std::thread::sleep(Duration::from_millis(50));
    }
    editor.close();
    assert_eq!(waiting(), BTreeSet::new());
}
