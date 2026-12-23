//! 不开编辑器，看着一份 LaTeX 文档，改了就编译，并说出用了多久：
//! `cargo run --release -p quicktex --example watch -- 引擎 主文件`。先要用 `latexmk -outdir=out` 编译过一次。

use std::path::PathBuf;
use std::time::{Duration, Instant};

use host::process::Cancel;
use quicktex::{Recipe, Standby};

fn main() {
    let mut args = std::env::args().skip(1);
    let (Some(engine), Some(main)) = (args.next(), args.next()) else {
        return eprintln!("用法：watch 引擎 主文件");
    };
    let main = std::path::absolute(PathBuf::from(main)).unwrap();
    let recipe = Recipe { engine, main: main.clone(), out: "out".to_owned() };
    let modified = || std::fs::metadata(&main).and_then(|m| m.modified()).ok();
    loop {
        let (seen, start) = (modified(), Instant::now());
        let standby = match Standby::prepare(&recipe, &Cancel::default()) {
            Ok(Some(standby)) => standby,
            Ok(None) => return println!("不能这样编译，请用 latexmk"),
            Err(e) => return println!("出错了：{e:?}"),
        };
        println!("准备好了，{:?}", start.elapsed());
        while modified() == seen {
            std::thread::sleep(Duration::from_millis(50));
        }
        // 有的编辑器先清空再写，等它写完
        std::thread::sleep(Duration::from_millis(50));
        let start = Instant::now();
        if !standby.fits(&recipe) {
            println!("导言区或参考文献变了，请用 latexmk");
            continue;
        }
        match standby.finish(&Cancel::default()) {
            Ok(Some(made)) if made.settled => println!("编译好了，{:?}", start.elapsed()),
            Ok(Some(_)) => println!("编译好了，{:?}，编号变了，还要再来一遍", start.elapsed()),
            Ok(None) => println!("出错了，请用 latexmk 看原因"),
            Err(e) => println!("出错了：{e:?}"),
        }
    }
}
