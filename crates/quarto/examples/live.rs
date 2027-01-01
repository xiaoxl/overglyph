//! 看看一份文档边写边更新要多久：`live 替身程序 a.qmd 原来的字 新的字`。只在 `.quarto` 和 PDF 里留下东西。

use std::path::Path;
use std::time::Instant;

use host::process::Cancel;
use overglyph_quarto::engine::Typesetter;
use overglyph_quarto::{Live, Setup, Vars, run};

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let [program, file, old, new] = &args[..] else { panic!("live 替身程序 a.qmd 原来的字 新的字") };
    let (file, cache) = (Path::new(file), std::env::temp_dir().join("overglyph-live"));
    std::fs::create_dir_all(&cache).unwrap();
    let mut typesetter = Typesetter::new(Path::new(program), &cache).unwrap();
    let (vars, cancel) = (Vars::new(), Cancel::default());
    let setup = Setup { execute: true, vars: &vars, typesetter: Some(&mut typesetter) };
    let output = run(file, Some("pdf"), setup, &cancel).unwrap();
    println!("存盘：{} {:?}", output.ok, output.problems);
    typesetter.learn(&cancel);
    let text = std::fs::read_to_string(file).unwrap();
    for n in 1..4 {
        typesetter.settle();
        let text = text.replace(old, &format!("{new} {n}"));
        let begun = Instant::now();
        let live = typesetter.live(file, "pdf", &text, &file.with_extension("pdf"), &vars, &cancel);
        let what = if matches!(live, Live::Made { .. }) { "排好了".to_owned() } else { format!("{live:?}") };
        println!("{:.2} 秒 {what}", begun.elapsed().as_secs_f32());
    }
    println!("{}", overglyph_tex::quicktex::notes::all().join("\n"));
}
