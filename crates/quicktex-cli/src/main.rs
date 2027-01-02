//! `quicktex` for editors. `quicktex serve` builds while an editor tells it what the user does, see [`serve`];
//! `quicktex doctor` says whether a document can be built fast, and why not.
//! Under the name of an engine it stands in for that engine, see [`quarto`].

mod doctor;
mod message;
mod quarto;
mod serve;

use std::io::{BufReader, stdin, stdout};
use std::path::Path;
use std::process::ExitCode;

const USAGE: &str = "\
quicktex serve             build for an editor: one JSON message per line on standard input and output
quicktex doctor [FILE]     show which TeX programs are found, and what keeps FILE from being built fast
quicktex stand-ins FOLDER  for an editor: prepare the folder that lets Quarto build fast, and say where it is
quicktex --version";

fn main() -> ExitCode {
    if let Some(code) = quarto::stand_in() {
        std::process::exit(code);
    }
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    match (args.first().and_then(|arg| arg.to_str()), args.get(1), args.len()) {
        (Some("serve"), None, _) => serve::serve(BufReader::new(stdin()), stdout()),
        (Some("doctor"), file, 1 | 2) => return doctor::doctor(file.map(Path::new)),
        (Some("stand-ins"), Some(folder), 2) => match quarto::arrange(Path::new(folder)) {
            Ok(folder) => println!("{}", folder.display()),
            Err(e) => {
                eprintln!("{e}");
                return ExitCode::FAILURE;
            }
        },
        (Some("--version" | "-V"), None, _) => println!("quicktex {}", env!("CARGO_PKG_VERSION")),
        (Some("--help" | "-h"), None, _) => println!("{USAGE}"),
        _ => {
            eprintln!("{USAGE}");
            return ExitCode::from(2);
        }
    }
    ExitCode::SUCCESS
}
