//! Measures how long it takes to update a document while typing: `live STAND_IN a.qmd OLD_TEXT NEW_TEXT`, with
//! Quarto 1 if the environment has `QUARTO1`. Leaves things
//! only in `.quarto` and the PDF.

use std::path::Path;
use std::time::Instant;

use host::process::Cancel;
use overglyph_quarto::engine::Typesetter;
use overglyph_quarto::{Live, Setup, Tool, Vars, prefer, run};

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let [program, file, old, new] = &args[..] else { panic!("live <stand-in program> <a.qmd> <old text> <new text>") };
    let (file, cache) = (Path::new(file), std::env::temp_dir().join("overglyph-live"));
    std::fs::create_dir_all(&cache).unwrap();
    let mut typesetter = Typesetter::new(Path::new(program), &cache).unwrap();
    let (mut vars, cancel) = (Vars::new(), Cancel::default());
    prefer(&mut vars, std::env::var_os("QUARTO1").map(|_| Tool::Quarto1));
    let setup = Setup { execute: true, vars: &vars, typesetter: Some(&mut typesetter) };
    let output = run(file, Some("pdf"), setup, &cancel).unwrap();
    println!("saved: {} {:?}", output.ok, output.problems);
    typesetter.learn(&cancel);
    let text = std::fs::read_to_string(file).unwrap();
    for n in 1..4 {
        typesetter.settle();
        let text = text.replace(old, &format!("{new} {n}"));
        let begun = Instant::now();
        let live = typesetter.live(file, "pdf", &text, &file.with_extension("pdf"), &vars, &cancel);
        let what = if matches!(live, Live::Made { .. }) { "typeset".to_owned() } else { format!("{live:?}") };
        println!("{:.2} s {what}", begun.elapsed().as_secs_f32());
    }
    println!("{}", overglyph_tex::quicktex::notes::all().join("\n"));
}
