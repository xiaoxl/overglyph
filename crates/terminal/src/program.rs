//! 本机有哪些能在终端里用的程序。只找，不安装；没有的就不列出来。

use std::collections::HashMap;
use std::env;
use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};
use std::process::Command;

use host::process::{Cancel, output};

use crate::environment::Environment;

/// 终端里是哪一种程序。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Kind {
    /// R 的控制台。
    R,
    /// Python 的控制台。
    Python,
    /// 命令行。
    Shell,
}

/// 能在终端里运行的程序。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Program {
    /// 是哪一种。
    pub kind: Kind,
    /// 显示给用户的名字。
    pub name: String,
    /// 程序在哪里。
    pub path: PathBuf,
    /// 参数。
    pub args: Vec<String>,
    /// 要另外设置的环境变量。
    pub env: HashMap<String, String>,
}

/// 用户在设置里指定的程序；空的是自动找。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Wanted {
    /// R 的控制台。
    pub r: String,
    /// 项目没有自己的环境时用的 Python。
    pub python: String,
}

impl Program {
    pub(crate) fn new(kind: Kind, name: &str, path: PathBuf, args: &[&str]) -> Program {
        let args = args.iter().map(|arg| (*arg).to_owned()).collect();
        Program { kind, name: name.to_owned(), path, args, env: HashMap::new() }
    }
}

/// 去哪些地方找。
pub(crate) struct Places {
    /// `PATH` 里的，和常见的安装位置。
    pub(crate) folders: Vec<PathBuf>,
}

pub(crate) fn home() -> Option<PathBuf> {
    env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" }).map(PathBuf::from).filter(|home| home.is_absolute())
}

/// 这个文件夹里名字符合的子文件夹，新的版本在前。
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

    /// 不看以前记下的，找工具时用。激活了的环境只跟现在有关，也不看。
    pub(crate) fn plain() -> Places {
        let mut places = Places::of(env::var_os("PATH").unwrap_or_default());
        for active in ["VIRTUAL_ENV", "CONDA_PREFIX"].into_iter().filter_map(env::var_os) {
            places.folders.retain(|folder| !folder.starts_with(&active));
        }
        places
    }

    fn of(path: OsString) -> Places {
        let mut folders: Vec<_> = env::split_paths(&path).filter(|folder| folder.is_absolute()).collect();
        // 从图标启动的程序，`PATH` 常常比命令行里的少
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

/// 文件夹里叫这个名字的程序。
pub(crate) fn program_in(folder: &Path, name: &str) -> Option<PathBuf> {
    let endings: &[&str] = if cfg!(windows) { &[".exe", ".cmd", ".bat"] } else { &[""] };
    let path = endings.iter().map(|ending| folder.join(format!("{name}{ending}"))).find(|path| runs(path))?;
    (!is_store_link(&path)).then_some(path)
}

/// Windows 自带的 `python.exe` 只会打开应用商店；真的从商店装过 Python 时，旁边有它的文件夹。
fn is_store_link(path: &Path) -> bool {
    let Some(folder) = path.parent().filter(|folder| cfg!(windows) && folder.ends_with("Microsoft/WindowsApps")) else {
        return false;
    };
    let python = path.file_stem().and_then(OsStr::to_str).is_some_and(|name| name.starts_with("python"));
    let mut entries = std::fs::read_dir(folder).into_iter().flatten().flatten();
    python && !entries.any(|entry| entry.file_name().to_string_lossy().starts_with("PythonSoftwareFoundation."))
}

/// 用户写的可能是路径，也可能只是名字。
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
        // 不然每次退出都问要不要保存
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

/// 装在常见位置的 R，新的在前。Windows 上的默认不在 `PATH` 里；`/opt/R` 是 rig 和 Posit 用的。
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

/// 能在终端里用的程序：R、Python，然后是各种命令行，常用的在前。都用 `environment` 这一套。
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

/// 启动以前再准备一下：装了 IPython 的 Python 用 IPython。要运行一次 Python，所以打开终端时才做。
pub fn prepare(mut program: Program) -> Program {
    if program.kind != Kind::Python || !program.args.is_empty() {
        return program;
    }
    // 每次都确认太麻烦，关掉标签本来就会结束它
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
