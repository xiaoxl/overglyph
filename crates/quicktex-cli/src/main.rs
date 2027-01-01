//! `quicktex` for editors. `quicktex serve` builds while an editor tells it what the user does, see [`serve`];
//! `quicktex doctor` says whether a document can be built fast, and why not.

mod doctor;
mod message;
mod serve;

use std::io::{BufReader, stdin, stdout};
use std::path::Path;
use std::process::ExitCode;

const USAGE: &str = "\
quicktex serve             build for an editor: one JSON message per line on standard input and output
quicktex doctor [FILE]     show which TeX programs are found, and what keeps FILE from being built fast
quicktex --version";

fn main() -> ExitCode {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    match (args.first().and_then(|arg| arg.to_str()), args.get(1), args.len()) {
        (Some("serve"), None, _) => serve::serve(BufReader::new(stdin()), stdout()),
        (Some("doctor"), file, 1 | 2) => return doctor::doctor(file.map(Path::new)),
        (Some("--version" | "-V"), None, _) => println!("quicktex {}", env!("CARGO_PKG_VERSION")),
        (Some("--help" | "-h"), None, _) => println!("{USAGE}"),
        _ => {
            eprintln!("{USAGE}");
            return ExitCode::from(2);
        }
    }
    ExitCode::SUCCESS
}
