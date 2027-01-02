//! Says what is installed and what stands in the way, in plain text.

use std::path::Path;
use std::process::{Command, ExitCode};

use quicktex::rc::{self, Settings};
use quicktex::{Engine, Job, target};
use runner::process::{self, Cancel};

const PROGRAMS: [&str; 7] = ["latexmk", "lualatex", "pdflatex", "xelatex", "bibtex", "biber", "makeindex"];

fn version(program: &str) -> Option<String> {
    let mut command = Command::new(program);
    command.arg("--version");
    let output = process::output(command, &[], &Cancel::default()).ok()?;
    let text = [output.out, output.err].concat();
    let text = String::from_utf8_lossy(&text);
    Some(
        text.lines()
            .map(str::trim)
            .find(|line| !line.is_empty())
            .filter(|line| line.contains(|c: char| c.is_ascii_digit()))
            .unwrap_or("found")
            .to_owned(),
    )
}

pub fn doctor(file: Option<&Path>) -> ExitCode {
    let mut found = vec![];
    for program in PROGRAMS {
        let version = version(program);
        println!("{program:<10} {}", version.as_deref().unwrap_or("not found"));
        found.extend(version.map(|_| program));
    }
    let any = found.contains(&"latexmk") && ["lualatex", "pdflatex", "xelatex"].iter().any(|one| found.contains(one));
    if !any {
        println!("\nlatexmk and at least one engine are needed. Is TeX in PATH?");
    }
    let Some(file) = file else { return if any { ExitCode::SUCCESS } else { ExitCode::FAILURE } };
    let file = std::path::absolute(file).unwrap_or_else(|_| file.to_owned());
    println!();
    let Some(main) = target::main_file(None, Some(&file), file.parent(), None) else {
        println!("No main file found for {}", file.display());
        return ExitCode::FAILURE;
    };
    println!("main file  {}", main.display());
    for file in rc::files(&main) {
        println!("settings   {}", file.display());
    }
    let engine = target::engine(&main, None, Engine::PdfLatex);
    match engine {
        Some(engine) => println!("engine     {}", engine.program()),
        None => println!("engine     chosen by latexmkrc"),
    }
    let out = Settings::of(&main).out.unwrap_or_else(|| ".".to_owned());
    let job = Job::new(main, engine).with_out(&out);
    println!("results    {}", job.folder().display());
    match rc::blocks(&job) {
        None => println!("fast       yes, after the first build"),
        Some(Some(odd)) => println!("fast       no, because of {}:{}", odd.file.display(), odd.line),
        Some(None) => println!("fast       no, only latexmk can build this"),
    }
    if any { ExitCode::SUCCESS } else { ExitCode::FAILURE }
}
