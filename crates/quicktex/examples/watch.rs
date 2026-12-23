//! 不开编辑器，看着一份 LaTeX 文档，改了就编译，并说出用了多久：
//! `cargo run --release -p quicktex --example watch -- 引擎 主文件`。

use std::path::PathBuf;
use std::time::{Duration, Instant};

use host::process::Cancel;
use quicktex::{Engine, Job, Mode, Session};

fn main() {
    let mut args = std::env::args().skip(1);
    let (Some(engine), Some(main)) = (args.next(), args.next()) else {
        return eprintln!("用法：watch 引擎 主文件");
    };
    let engine = match engine.as_str() {
        "pdflatex" => Engine::PdfLatex,
        "xelatex" => Engine::XeLatex,
        _ => Engine::LuaLatex,
    };
    let main = std::path::absolute(PathBuf::from(main)).unwrap();
    let mut session = Session::new(Job { main: main.clone(), engine: Some(engine) });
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
                "出错了"
            } else if output.last {
                "完成"
            } else {
                "先给一份"
            };
            println!("{state} {:.2} 秒", start.elapsed().as_secs_f64());
        });
        if let Err(e) = result {
            return println!("没能编译：{e:?}");
        }
        while modified() == seen {
            std::thread::sleep(Duration::from_millis(20));
        }
        // 有的编辑器先清空再写，等它写完
        std::thread::sleep(Duration::from_millis(50));
    }
}
