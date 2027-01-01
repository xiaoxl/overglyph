//! Measures the worst moment to save: typing has just used up the standby engine and the next one isn't ready yet.
//!
//! `rush [lualatex|xelatex|pdflatex] [busy threads] [rounds] [part] [spare]`; writes an invented paper in a temporary
//! folder and edits that part of its 30. Near the beginning only the engine stopped at the start is of use, as in short
//! documents. With busy threads, other work fills the processor.

use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use quicktex::{Engine, Job, Keep, Mode, Session, Unsaved, notes};
use runner::process::Cancel;

fn paper(words: &str, place: usize) -> String {
    let filler = "The quick brown fox jumps over the lazy dog while the editor waits for the next page. ".repeat(9);
    let mut text =
        "\\documentclass{article}\n\\usepackage{amsmath,amsthm,graphicx,booktabs,tikz}\n\\usepackage{hyperref}\n\
        \\usepackage{cleveref}\n\\newtheorem{theorem}{Theorem}[section]\n\\begin{document}\n\\tableofcontents\n"
            .to_owned();
    for n in 1..=30 {
        text += &format!("\\section{{Part {n}}}\\label{{s{n}}}\n\n{filler}\n\n");
        text += &format!("\\begin{{equation}}\\label{{e{n}}}\n  x^2 + {n} = 0\n\\end{{equation}}\n\n");
        text += &format!("\\begin{{theorem}}\nSee \\cref{{e{n}}} and \\cref{{s1}}.\n\\end{{theorem}}\n\n{filler}\n\n");
        if n == place {
            text += &format!("Typed here. {words}\n\n");
        }
    }
    text + "\\end{document}\n"
}

/// The memory of all programs started from here, in MB, shared memory counted for each.
fn memory(system: &mut sysinfo::System) -> u64 {
    use sysinfo::{ProcessRefreshKind, ProcessesToUpdate};
    system.refresh_processes_specifics(ProcessesToUpdate::All, true, ProcessRefreshKind::nothing().with_memory());
    let me = sysinfo::get_current_pid().unwrap();
    let ours = |process: &&sysinfo::Process| {
        let mut parent = process.parent();
        while let Some(pid) = parent {
            if pid == me {
                return process.thread_kind().is_none();
            }
            parent = system.process(pid).and_then(sysinfo::Process::parent);
        }
        false
    };
    system.processes().values().filter(ours).map(sysinfo::Process::memory).sum::<u64>() >> 20
}

fn save(session: &mut Session, main: &Path, text: &str) -> (f64, f64) {
    std::fs::write(main, text).unwrap();
    let _hurry = runner::urgency::hurry();
    let (begun, mut first) = (Instant::now(), None);
    let mut each = |output: quicktex::Output| {
        assert!(output.ok, "{:?}", output.problems);
        first.get_or_insert_with(|| begun.elapsed());
    };
    session.build(Mode::Quick, true, &Cancel::default(), &mut each).unwrap();
    (first.unwrap().as_secs_f64(), begun.elapsed().as_secs_f64())
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let engine = match args.first().map(String::as_str) {
        Some("xelatex") => Engine::XeLatex,
        Some("pdflatex") => Engine::PdfLatex,
        _ => Engine::LuaLatex,
    };
    let number = |at: usize, usual: usize| args.get(at).and_then(|n| n.parse().ok()).unwrap_or(usual);
    let (threads, rounds, place) = (number(1, 0), number(2, 5), number(3, 1));
    let paper = |words: &str| paper(words, place);
    let dir = tempfile::tempdir().unwrap();
    let main = dir.path().join("paper.tex");
    let mut session = Session::new(Job::new(main.clone(), Some(engine)));
    session.keep(Keep { busy: args.get(4).is_some_and(|word| word == "spare"), ..Keep::default() });
    save(&mut session, &main, &paper(""));
    session.settle();
    save(&mut session, &main, &paper("Warm."));
    session.settle();

    let stop = Arc::new(AtomicBool::new(false));
    for _ in 0..threads {
        let stop = stop.clone();
        std::thread::spawn(move || while !stop.load(Relaxed) {});
    }
    let most = Arc::new(Mutex::new(0));
    std::thread::spawn({
        let most = most.clone();
        move || {
            let mut system = sysinfo::System::new();
            loop {
                let now = memory(&mut system);
                let mut most = most.lock().unwrap();
                *most = now.max(*most);
                drop(most);
                std::thread::sleep(Duration::from_millis(200));
            }
        }
    });
    let mut times = vec![];
    for n in 0..rounds {
        let words = "More words. ".repeat(n + 1);
        runner::urgency::typed();
        let begun = Instant::now();
        let unsaved = [(main.clone(), paper(&words))].into();
        let typed = session.build_unsaved(unsaved, &Cancel::default()).unwrap();
        assert!(matches!(typed, Unsaved::Made(_)), "{typed:?}");
        let typing = begun.elapsed().as_secs_f64();
        runner::urgency::typed();
        std::thread::sleep(Duration::from_millis(300));
        let (first, last) = save(&mut session, &main, &paper(&format!("{words} Saved.")));
        println!("typing {typing:.2} s, save {first:.2} s, all done {last:.2} s");
        times.push(first);
        session.settle();
    }
    times.sort_by(f64::total_cmp);
    let waiting = memory(&mut sysinfo::System::new());
    println!(
        "save, median {:.2} s; memory waiting {waiting} MB, most {} MB",
        times[times.len() / 2],
        most.lock().unwrap()
    );
    stop.store(true, Relaxed);
    if std::env::var_os("NOTES").is_some() {
        println!("{}", notes::all().join("\n"));
    }
}
