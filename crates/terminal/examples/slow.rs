//! Measures how long opening a terminal takes and where the time goes: `cargo run --release -p overglyph-terminal
//! --example slow [folder]`

use std::path::PathBuf;
use std::sync::mpsc;
use std::time::{Duration, Instant};

use overglyph_terminal::environment::{self, Chosen, Environment};
use overglyph_terminal::program::{self, Wanted};
use overglyph_terminal::{Look, Note, Size, Start, Terminal};

fn time<T>(what: &str, run: impl FnOnce() -> T) -> T {
    let begun = Instant::now();
    let result = run();
    println!("{:>6.0} ms  {what}", begun.elapsed().as_secs_f64() * 1000.);
    result
}

fn main() {
    let folder = std::env::args_os().nth(1).map_or_else(|| std::env::current_dir().unwrap(), PathBuf::from);
    println!("{} folders in PATH", std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default()).count());
    let (chosen, wanted) = (Chosen::default(), Wanted::default());
    for _ in 0..2 {
        let environment = time("project environment", || Environment::find(Some(&folder), &chosen, &wanted));
        time("available programs", || program::find(&environment, &wanted));
        time("Python choices", || environment::choices(Some(&folder)));
        time("installed R", environment::r_versions);
    }
    let environment = Environment::find(Some(&folder), &chosen, &wanted);
    for found in program::find(&environment, &wanted) {
        for _ in 0..2 {
            println!("{} {}", found.name, found.path.display());
            let begun = Instant::now();
            let ready = time("preparation", || program::prepare(found.clone()));
            let (to, notes) = mpsc::channel();
            let look = Look { text: [0; 3], background: [255; 3] };
            let size = Size { lines: 24, columns: 80 };
            let start = Start { program: &ready, folder: &folder, size, look };
            let terminal = time("start", || {
                Terminal::start(start, move |note| {
                    let _ = to.send(note);
                })
            });
            let Ok(terminal) = terminal else { continue };
            // Two quiet seconds count as ready
            let (mut first, mut last) = (None, begun.elapsed());
            while let Ok(Note::Changed) = notes.recv_timeout(Duration::from_secs(if first.is_none() { 15 } else { 2 }))
            {
                let text: String = terminal.screen().lines.iter().flatten().map(|piece| piece.text.as_str()).collect();
                if !text.trim().is_empty() {
                    last = begun.elapsed();
                    first = first.or(Some(last));
                }
            }
            let first = first.unwrap_or_default().as_millis();
            println!("{first:>6} ms  first text seen (stable after {} ms)", last.as_millis());
        }
    }
}
