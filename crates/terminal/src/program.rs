//! The local programs that can be used in the terminal: the consoles that [`consoles`] finds, and the shells. Missing ones
//! are not listed.

use std::env;
use std::path::PathBuf;

use consoles::places::{Places, program_in, runs, stem};
pub use consoles::program::{Kind, Program, Wanted, prepare};

use crate::environment::Environment;

fn shells(places: &Places) -> Vec<Program> {
    let shell = |name: &str, path, args: &[&str]| Program::new(Kind::Shell, name, path, args);
    if cfg!(windows) {
        let git = env::var_os("ProgramFiles").map(|folder| PathBuf::from(folder).join("Git/bin"));
        let found = [
            places.find("pwsh").map(|path| shell("PowerShell", path, &["-NoLogo"])),
            places.find("powershell").map(|path| shell("Windows PowerShell", path, &["-NoLogo"])),
            places.find("cmd").map(|path| shell("cmd", path, &[])),
            git.and_then(|git| program_in(&git, "bash")).map(|path| shell("Git Bash", path, &["--login", "-i"])),
        ];
        return found.into_iter().flatten().collect();
    }
    let own = env::var_os("SHELL").map(PathBuf::from).filter(|path| runs(path));
    let mut found: Vec<Program> = vec![];
    for path in own.into_iter().chain(["bash", "zsh", "fish"].into_iter().filter_map(|name| places.find(name))) {
        let name = stem(&path);
        if !found.iter().any(|other| other.name == name) {
            found.push(shell(&name, path, &[]));
        }
    }
    found
}

/// Programs that can be used in the terminal: R, Python, then the various shells, with common ones first. All of them
/// use `environment`.
pub fn find(environment: &Environment, wanted: &Wanted) -> Vec<Program> {
    let mut found = consoles::program::find(environment, wanted);
    for mut shell in shells(&Places::new()) {
        shell.env.clone_from(&environment.vars);
        found.push(shell);
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn there_is_a_shell() {
        assert!(find(&Environment::default(), &Wanted::default()).iter().any(|program| program.kind == Kind::Shell));
    }
}
