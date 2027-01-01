//! The local programs that can be used in the terminal. It only finds them and installs nothing; missing ones are not
//! listed.

use std::collections::HashMap;
use std::env;
use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};
use std::process::Command;

use host::process::{Cancel, output};

use crate::environment::Environment;

/// The kind of program in a terminal.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Kind {
    /// An R console.
    R,
    /// A Python console.
    Python,
    /// A shell.
    Shell,
}

/// A program that can run in the terminal.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Program {
    /// Which kind it is.
    pub kind: Kind,
    /// The name shown to the user.
    pub name: String,
    /// Where the program is.
    pub path: PathBuf,
    /// The arguments.
    pub args: Vec<String>,
    /// Additional environment variables to set.
    pub env: HashMap<String, String>,
}

/// Programs the user chose in the settings; empty means find one automatically.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Wanted {
    /// The R console.
    pub r: String,
    /// The Python to use when the project has no environment of its own.
    pub python: String,
}

impl Program {
    pub(crate) fn new(kind: Kind, name: &str, path: PathBuf, args: &[&str]) -> Program {
        let args = args.iter().map(|arg| (*arg).to_owned()).collect();
        Program { kind, name: name.to_owned(), path, args, env: HashMap::new() }
    }
}

/// Where to look.
pub(crate) struct Places {
    /// The folders on `PATH` and the usual installation places.
    pub(crate) folders: Vec<PathBuf>,
}

pub(crate) fn home() -> Option<PathBuf> {
    env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" }).map(PathBuf::from).filter(|home| home.is_absolute())
}

/// Subfolders of this folder with a matching name, newest version first.
pub(crate) fn versions(folder: &Path, prefix: &str) -> Vec<PathBuf> {
    let entries = std::fs::read_dir(folder).into_iter().flatten().flatten();
    let mut found: Vec<_> = entries
        .filter_map(|entry| {
            let name = entry.file_name().into_string().ok()?;
            let rest = name.strip_prefix(prefix)?;
            let numbers: Vec<u32> = rest.split(|c: char| !c.is_ascii_digit()).filter_map(|n| n.parse().ok()).collect();
            (!numbers.is_empty()).then(|| (numbers, entry.path()))
        })
        .collect();
    found.sort_by(|a, b| b.cmp(a));
    found.into_iter().map(|(_, path)| path).collect()
}

impl Places {
    pub(crate) fn new() -> Places {
        Places::of(host::tools::path().or_else(|| env::var_os("PATH")).unwrap_or_default())
    }

    /// Ignores what was recorded earlier; used when looking for tools. An activated environment only matters right now,
    /// so it is ignored too.
    pub(crate) fn plain() -> Places {
        let mut places = Places::of(env::var_os("PATH").unwrap_or_default());
        for active in ["VIRTUAL_ENV", "CONDA_PREFIX"].into_iter().filter_map(env::var_os) {
            places.folders.retain(|folder| !folder.starts_with(&active));
        }
        places
    }

    fn of(path: OsString) -> Places {
        let mut folders: Vec<_> = env::split_paths(&path).filter(|folder| folder.is_absolute()).collect();
        // Programs started from an icon often have a shorter `PATH` than on the command line
        folders.extend(home().into_iter().flat_map(|home| [home.join(".cargo/bin"), home.join(".local/bin")]));
        if cfg!(target_os = "macos") {
            folders.extend(["/opt/homebrew/bin", "/usr/local/bin"].map(PathBuf::from));
        }
        Places { folders }
    }

    pub(crate) fn find(&self, name: &str) -> Option<PathBuf> {
        self.folders.iter().find_map(|folder| program_in(folder, name))
    }
}

fn runs(path: &Path) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        path.metadata().is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
    }
    #[cfg(not(unix))]
    {
        path.is_file()
    }
}

/// The program with this name in the folder.
pub(crate) fn program_in(folder: &Path, name: &str) -> Option<PathBuf> {
    let endings: &[&str] = if cfg!(windows) { &[".exe", ".cmd", ".bat"] } else { &[""] };
    let path = endings.iter().map(|ending| folder.join(format!("{name}{ending}"))).find(|path| runs(path))?;
    (!is_store_link(&path)).then_some(path)
}

/// The `python.exe` that comes with Windows only opens the app store; if Python really was installed from the store,
/// its folder is next to it.
fn is_store_link(path: &Path) -> bool {
    let Some(folder) = path.parent().filter(|folder| cfg!(windows) && folder.ends_with("Microsoft/WindowsApps")) else {
        return false;
    };
    let python = path.file_stem().and_then(OsStr::to_str).is_some_and(|name| name.starts_with("python"));
    let mut entries = std::fs::read_dir(folder).into_iter().flatten().flatten();
    python && !entries.any(|entry| entry.file_name().to_string_lossy().starts_with("PythonSoftwareFoundation."))
}

/// The user may have written a path or just a name.
pub(crate) fn named(places: &Places, wanted: &str) -> Option<PathBuf> {
    let path = Path::new(wanted);
    if path.components().count() > 1 { runs(path).then(|| path.to_owned()) } else { places.find(wanted) }
}

pub(crate) fn stem(path: &Path) -> String {
    path.file_stem().unwrap_or_default().to_string_lossy().to_lowercase()
}

fn r_from(path: PathBuf) -> Program {
    match stem(&path).as_str() {
        "arf" => Program::new(Kind::R, "R (arf)", path, &[]),
        "radian" => Program::new(Kind::R, "R (radian)", path, &[]),
        // Otherwise it asks whether to save on every exit
        "r" | "rterm" => Program::new(Kind::R, "R", path, &["--no-save"]),
        _ => Program::new(Kind::R, "R", path, &[]),
    }
}

fn find_r(places: &Places, wanted: &str, environment: &Environment) -> Option<Program> {
    if let Some(path) = environment.r_console() {
        return Some(r_from(path.to_owned()));
    }
    let own = || environment.r.as_deref().and_then(|bin| program_in(bin, "R"));
    let path = if wanted.is_empty() {
        ["arf", "radian"].into_iter().find_map(|name| places.find(name)).or_else(own).or_else(|| places.find("R"))
    } else {
        named(places, wanted)
    };
    path.map(r_from)
}

/// R installations in the usual places, newest first. On Windows it is not on `PATH` by default; `/opt/R` is used by
/// rig and Posit.
pub(crate) fn installed_r() -> Vec<PathBuf> {
    let folder = |name, inside| env::var_os(name).map(|folder| PathBuf::from(folder).join(inside));
    let folders = [folder("ProgramFiles", "R"), folder("LOCALAPPDATA", "Programs/R")];
    let windows = folders.into_iter().flatten().flat_map(|folder| versions(&folder, "R-"));
    let found = windows.chain(versions(Path::new("/opt/R"), ""));
    found.filter(|home| program_in(&home.join("bin"), "R").is_some()).collect()
}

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
    let places = Places::new();
    let python = environment.python.as_ref().map(|own| Program::new(Kind::Python, "Python", own.path.clone(), &[]));
    let mut found: Vec<_> = [find_r(&places, &wanted.r, environment), python].into_iter().flatten().collect();
    found.extend(shells(&places));
    for program in &mut found {
        program.env.clone_from(&environment.vars);
    }
    found
}

/// Final preparation before starting: Python uses IPython if it is installed. This has to run Python once, so it is
/// only done when opening a terminal.
pub fn prepare(mut program: Program) -> Program {
    if program.kind != Kind::Python || !program.args.is_empty() {
        return program;
    }
    // Confirming every time is annoying, and closing the tab ends it anyway
    const QUIET: &str = "--no-confirm-exit";
    if stem(&program.path) == "ipython" {
        program.name = "IPython".into();
        program.args = vec![QUIET.into()];
        return program;
    }
    let mut ask = Command::new(&program.path);
    ask.args(["-c", "import importlib.util, sys; sys.exit(importlib.util.find_spec('IPython') is None)"]);
    ask.envs(&program.env);
    if output(ask, &[], &Cancel::default()).is_ok_and(|output| output.ok) {
        program.name = "IPython".into();
        program.args = ["-m", "IPython", QUIET].map(str::to_owned).into();
    }
    program
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    pub(crate) fn put(path: &Path) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, "").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
    }

    const END: &str = if cfg!(windows) { ".exe" } else { "" };

    #[test]
    fn prefers_arf() {
        let dir = tempfile::tempdir().unwrap();
        let bin = dir.path().join("bin");
        put(&bin.join(format!("R{END}")));
        let places = Places { folders: vec![bin.clone()] };
        let find = |wanted| find_r(&places, wanted, &Environment::default());
        assert_eq!(find("").unwrap().name, "R");
        put(&bin.join(format!("arf{END}")));
        assert_eq!(find("").unwrap().path, bin.join(format!("arf{END}")));
        assert_eq!(find("R").unwrap().name, "R");
        assert_eq!(find("nothing"), None);
    }

    #[test]
    fn newest_version_comes_first() {
        let dir = tempfile::tempdir().unwrap();
        for name in ["R-4.9.1", "R-4.10.0", "R-devel", "other"] {
            std::fs::create_dir(dir.path().join(name)).unwrap();
        }
        let found = versions(dir.path(), "R-");
        assert_eq!(found, ["R-4.10.0", "R-4.9.1"].map(|name| dir.path().join(name)));
    }

    #[test]
    fn there_is_a_shell() {
        assert!(find(&Environment::default(), &Wanted::default()).iter().any(|program| program.kind == Kind::Shell));
    }
}
