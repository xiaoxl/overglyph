//! Builds a document the way it normally happens, and reports how long each step took and why it wasn't accelerated.
//!
//! `probe main-file file-to-edit [lualatex|xelatex|pdflatex]`; adds text to the end of the file to edit, then changes
//! it back.

use std::path::{Path, PathBuf};
use std::time::Instant;

use quicktex::{Engine, Job, Mode, Session, notes};
use runner::process::Cancel;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let [main, part, rest @ ..] = &args[..] else { return eprintln!("probe <main file> <file to change> [engine]") };
    let engine = match rest.first().map(String::as_str) {
        Some("xelatex") => Engine::XeLatex,
        Some("pdflatex") => Engine::PdfLatex,
        _ => Engine::LuaLatex,
    };
    let full = |path: &str| std::path::absolute(path).unwrap();
    let (main, part): (PathBuf, PathBuf) = (full(main), full(part));
    let old = std::fs::read_to_string(&part).unwrap();
    let out = std::env::var("OUT_FOLDER").unwrap_or_else(|_| quicktex::OUT.to_owned());
    let mut session = Session::resume(Job::new(main, Some(engine)).with_out(&out));
    let save = |session: &mut Session, what: &str| {
        let begun = Instant::now();
        let mut each = |output: quicktex::Output| {
            let time = begun.elapsed().as_secs_f64();
            println!("{what}: {time:.2} s, ok {}, last {}, why {:?}", output.ok, output.last, output.why);
        };
        if let Err(e) = session.build(Mode::Quick, true, &Cancel::default(), &mut each) {
            println!("{what}: {e:?}");
        }
        session.settle();
    };
    save(&mut session, "first");
    let middle = old.lines().count() / 2;
    let add = |word: &str| {
        // Added after a blank line in the middle, as a paragraph of its own
        let at = old.lines().scan(0, |at, line| {
            *at += line.len() + 1;
            Some((*at, line.trim().is_empty()))
        });
        let at = at.skip(middle).find(|(_, empty)| *empty).map_or(old.len(), |(at, _)| at.min(old.len()));
        format!("{}{word}\n\n{}", &old[..at], &old[at..])
    };
    for n in 0..3 {
        let begun = Instant::now();
        let unsaved = [(part.clone(), add(&format!("Typed words number {n}.")))].into();
        let result = session.build_unsaved(unsaved, &Cancel::default());
        let result = format!("{result:?}");
        println!("typing: {:.2} s, {}", begun.elapsed().as_secs_f64(), result.chars().take(60).collect::<String>());
        session.settle();
    }
    for n in 0..2 {
        write(&part, &add(&format!("Saved words number {n}.")));
        save(&mut session, "save");
    }
    write(&part, &old);
    println!("{}", notes::all().join("\n"));
}

fn write(path: &Path, text: &str) {
    std::fs::write(path, text).unwrap();
}
