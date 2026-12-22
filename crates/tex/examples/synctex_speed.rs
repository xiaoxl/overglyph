//! 量 SyncTeX 的读取和查询时间：`cargo run --release -p overglyph-tex --example synctex_speed -- 文件.pdf 文件.tex`

use std::path::PathBuf;
use std::time::Instant;

use overglyph_tex::synctex::{Spot, SyncTex};

fn main() {
    let mut args = std::env::args_os().skip(1).map(PathBuf::from);
    let (pdf, tex) = (args.next().expect("PDF"), args.next().expect("TeX"));
    let t = Instant::now();
    let sync = SyncTex::open(&pdf).expect("能读").expect("有 SyncTeX 数据");
    println!("读取 {:.0} 毫秒", t.elapsed().as_secs_f64() * 1e3);
    let total = std::fs::read_to_string(&tex).expect("能读").lines().count();
    let n = 1000;
    let mut found = 0;
    let t = Instant::now();
    for i in 0..n {
        let line = i * total / n + 1;
        found += sync.lines(&tex, line..=line + 20).len();
    }
    println!("正文 → PDF 每次 {:.1} 微秒，平均 {} 行", t.elapsed().as_secs_f64() * 1e6 / n as f64, found / n);
    let t = Instant::now();
    for i in 0..n {
        sync.within(Spot { page: i % 100, x: 100., y: 200., w: 300., h: 200. });
    }
    println!("PDF → 正文 每次 {:.1} 微秒", t.elapsed().as_secs_f64() * 1e6 / n as f64);
}
