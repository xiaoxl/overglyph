//! Watches a LaTeX document without opening the editor, builds it whenever it changes, and reports how long that took:
//! `cargo run --release -p quicktex --example watch -- engine main-file`.

use std::path::PathBuf;
use std::time::{Duration, Instant};

use quicktex::{Engine, Job, Mode, Session};
use runner::process::Cancel;

fn main() {
    let mut args = std::env::args().skip(1);
    let (Some(engine), Some(main)) = (args.next(), args.next()) else {
        return eprintln!("usage: watch <engine> <main file>");
    };
    let engine = match engine.as_str() {
        "pdflatex" => Engine::PdfLatex,
        "xelatex" => Engine::XeLatex,
        _ => Engine::LuaLatex,
    };
    let main = std::path::absolute(PathBuf::from(main)).unwrap();
    let mut session = Session::new(Job::new(main.clone(), Some(engine)));
    let modified = || {
        let time = |entry: std::io::Result<std::fs::DirEntry>| {
            let path = entry.ok()?.path();
            path.extension().filter(|x| *x == "tex" || *x == "bib")?;
            path.metadata().ok()?.modified().ok()
        };
        std::fs::read_dir(main.parent().unwrap()).unwrap().filter_map(time).max()
    };
    loop {
        let (seen, start) = (modified(), Instant::now());
        let result = session.build(Mode::Quick, true, &Cancel::default(), &mut |output| {
            let state = if !output.ok {
                "failed"
            } else if output.last {
                "done"
            } else {
                "early result"
            };
            println!("{state} {:.2} s", start.elapsed().as_secs_f64());
        });
        if let Err(e) = result {
            return println!("could not build: {e:?}");
        }
        while modified() == seen {
            std::thread::sleep(Duration::from_millis(20));
        }
        // Some editors truncate the file before writing; wait until it is written
        std::thread::sleep(Duration::from_millis(50));
    }
}
