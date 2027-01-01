//! Measures how long reading and querying SyncTeX take: `cargo run --release -p overglyph-tex --example synctex_speed
//! -- file.pdf file.tex`

use std::path::PathBuf;
use std::time::Instant;

use overglyph_tex::synctex::{Spot, SyncTex};

fn main() {
    let mut args = std::env::args_os().skip(1).map(PathBuf::from);
    let (pdf, tex) = (args.next().expect("PDF"), args.next().expect("TeX"));
    let t = Instant::now();
    let sync = SyncTex::open(&pdf).expect("readable").expect("has SyncTeX data");
    println!("read in {:.0} ms", t.elapsed().as_secs_f64() * 1e3);
    let total = std::fs::read_to_string(&tex).expect("readable").lines().count();
    let n = 1000;
    let mut found = 0;
    let t = Instant::now();
    for i in 0..n {
        let line = i * total / n + 1;
        found += sync.lines(&tex, line..=line + 20).len();
    }
    println!(
        "source -> PDF: {:.1} us each, {} lines on average",
        t.elapsed().as_secs_f64() * 1e6 / n as f64,
        found / n
    );
    let t = Instant::now();
    for i in 0..n {
        sync.within(Spot { page: i % 100, x: 100., y: 200., w: 300., h: 200. });
    }
    println!("PDF -> source: {:.1} us each", t.elapsed().as_secs_f64() * 1e6 / n as f64);
}
