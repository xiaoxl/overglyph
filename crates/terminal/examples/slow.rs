//! 量一量打开终端要多久，慢在哪里：`cargo run --release -p overglyph-terminal --example slow [文件夹]`

use std::path::PathBuf;
use std::sync::mpsc;
use std::time::{Duration, Instant};

use overglyph_terminal::environment::{self, Chosen, Environment};
use overglyph_terminal::program::{self, Wanted};
use overglyph_terminal::{Look, Note, Size, Start, Terminal};

fn time<T>(what: &str, run: impl FnOnce() -> T) -> T {
    let begun = Instant::now();
    let result = run();
    println!("{:>6.0} 毫秒  {what}", begun.elapsed().as_secs_f64() * 1000.);
    result
}

fn main() {
    let folder = std::env::args_os().nth(1).map_or_else(|| std::env::current_dir().unwrap(), PathBuf::from);
    println!("PATH 里有 {} 个文件夹", std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default()).count());
    let (chosen, wanted) = (Chosen::default(), Wanted::default());
    for _ in 0..2 {
        let environment = time("项目的环境", || Environment::find(Some(&folder), &chosen, &wanted));
        time("能用的程序", || program::find(&environment, &wanted));
        time("可以选的 Python", || environment::choices(Some(&folder)));
        time("装着的 R", environment::r_versions);
    }
    let environment = Environment::find(Some(&folder), &chosen, &wanted);
    for found in program::find(&environment, &wanted) {
        for _ in 0..2 {
            println!("{} {}", found.name, found.path.display());
            let begun = Instant::now();
            let ready = time("启动以前的准备", || program::prepare(found.clone()));
            let (to, notes) = mpsc::channel();
            let look = Look { text: [0; 3], background: [255; 3] };
            let size = Size { lines: 24, columns: 80 };
            let start = Start { program: &ready, folder: &folder, size, look };
            let terminal = time("启动", || {
                Terminal::start(start, move |note| {
                    let _ = to.send(note);
                })
            });
            let Ok(terminal) = terminal else { continue };
            // 安静两秒就算好了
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
            println!("{first:>6} 毫秒  看见第一个字（{} 毫秒以后不再变）", last.as_millis());
        }
    }
}
