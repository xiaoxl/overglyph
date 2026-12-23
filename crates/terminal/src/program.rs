//! 本机有哪些能在终端里用的程序。只找，不安装；没有的就不列出来。

use std::collections::HashMap;
use std::env;
use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::process::Command;

use host::process::{Cancel, output};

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
    /// Python 的控制台。
    pub python: String,
}

impl Program {
    fn new(kind: Kind, name: &str, path: PathBuf, args: &[&str]) -> Program {
        let args = args.iter().map(|arg| (*arg).to_owned()).collect();
        Program { kind, name: name.to_owned(), path, args, env: HashMap::new() }
    }
}

/// 去哪些地方找。
struct Places {
    /// `PATH` 里的，和常见的安装位置。
    folders: Vec<PathBuf>,
}

fn home() -> Option<PathBuf> {
    env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" }).map(PathBuf::from).filter(|home| home.is_absolute())
}

/// 这个文件夹里名字符合的子文件夹，新的版本在前。
fn versions(folder: &Path, prefix: &str) -> Vec<PathBuf> {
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
    fn new() -> Places {
        let path = env::var_os("PATH").unwrap_or_default();
        let mut folders: Vec<_> = env::split_paths(&path).filter(|folder| folder.is_absolute()).collect();
        // 从图标启动的程序，`PATH` 常常比命令行里的少
        folders.extend(home().into_iter().flat_map(|home| [home.join(".cargo/bin"), home.join(".local/bin")]));
        if cfg!(target_os = "macos") {
            folders.extend(["/opt/homebrew/bin", "/usr/local/bin"].map(PathBuf::from));
        }
        Places { folders }
    }

    fn find(&self, name: &str) -> Option<PathBuf> {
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
fn program_in(folder: &Path, name: &str) -> Option<PathBuf> {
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
fn named(places: &Places, wanted: &str) -> Option<PathBuf> {
    let path = Path::new(wanted);
    if path.components().count() > 1 { runs(path).then(|| path.to_owned()) } else { places.find(wanted) }
}

fn stem(path: &Path) -> String {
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

fn find_r(places: &Places, wanted: &str) -> Option<Program> {
    let installed = || if places.find("R").is_some() { None } else { installed_r() };
    let mut program = if wanted.is_empty() {
        let found = ["arf", "radian", "R"].into_iter().find_map(|name| places.find(name));
        r_from(found.or_else(installed)?)
    } else {
        r_from(named(places, wanted)?)
    };
    // arf 和 radian 自己到 `PATH` 里找 R
    if let Some(bin) = installed().as_deref().and_then(Path::parent) {
        let old = env::var_os("PATH").unwrap_or_default();
        set_path(&mut program, env::split_paths(&old).chain([bin.to_owned()]));
    }
    Some(program)
}

fn set_path(program: &mut Program, folders: impl Iterator<Item = PathBuf>) {
    if let Ok(path) = env::join_paths(folders) {
        program.env.insert("PATH".into(), path.to_string_lossy().into_owned());
    }
}

/// Windows 上的 R 默认不在 `PATH` 里。
fn installed_r() -> Option<PathBuf> {
    let program_files = env::var_os("ProgramFiles").map(|folder| PathBuf::from(folder).join("R"));
    let own = env::var_os("LOCALAPPDATA").map(|folder| PathBuf::from(folder).join("Programs/R"));
    let folders = [program_files, own].into_iter().flatten().flat_map(|folder| versions(&folder, "R-"));
    folders.map(|folder| folder.join("bin")).find_map(|bin| program_in(&bin, "R"))
}

/// 项目自己的 Python 环境。
fn own_python(folder: &Path) -> Option<PathBuf> {
    [".venv", "venv"].into_iter().find_map(|name| python_in(&folder.join(name)))
}

/// 一套 Python 里的 `python`。
fn python_in(prefix: &Path) -> Option<PathBuf> {
    [prefix.join("bin"), prefix.join("Scripts"), prefix.to_owned()].iter().find_map(|bin| program_in(bin, "python"))
}

/// 没有放进 `PATH` 的 Python。
fn installed_python() -> Option<PathBuf> {
    let home = home()?;
    let conda = ["miniforge3", "miniconda3", "anaconda3"];
    let mut folders: Vec<PathBuf> = conda.iter().map(|name| home.join(name)).collect();
    if let Some(all) = env::var_os("ProgramData").map(PathBuf::from) {
        folders.extend(conda.iter().map(|name| all.join(name)));
    }
    if let Some(own) = env::var_os("LOCALAPPDATA").map(PathBuf::from) {
        folders.extend(versions(&own.join("Programs/Python"), "Python"));
    }
    folders.iter().find_map(|prefix| python_in(prefix))
}

fn python_from(path: PathBuf) -> Program {
    let mut program = Program::new(Kind::Python, "Python", path, &[]);
    if let Some(prefix) = program.path.parent().filter(|prefix| cfg!(windows) && prefix.join("conda-meta").is_dir()) {
        // conda 的包要从这些地方加载，平时由 `conda activate` 设置
        let own = ["", "Library/mingw-w64/bin", "Library/usr/bin", "Library/bin", "Scripts"].map(|p| prefix.join(p));
        let old = env::var_os("PATH").unwrap_or_default();
        set_path(&mut program, own.into_iter().chain(env::split_paths(&old)));
    }
    program
}

fn find_python(places: &Places, folder: Option<&Path>, wanted: &str) -> Option<Program> {
    if !wanted.is_empty() {
        return named(places, wanted).map(python_from);
    }
    let active = ["VIRTUAL_ENV", "CONDA_PREFIX"].into_iter().filter_map(env::var_os).map(PathBuf::from);
    let found = folder.and_then(own_python).or_else(|| active.into_iter().find_map(|prefix| python_in(&prefix)));
    let names = if cfg!(windows) { ["python", "py"] } else { ["python3", "python"] };
    let found = found.or_else(|| names.into_iter().find_map(|name| places.find(name)));
    found.or_else(installed_python).map(python_from)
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

/// 本机能用的程序：R、Python，然后是各种命令行，常用的在前。`folder` 是项目，它自己的 Python 环境优先。
pub fn find(folder: Option<&Path>, wanted: &Wanted) -> Vec<Program> {
    let places = Places::new();
    let mut found: Vec<_> =
        [find_r(&places, &wanted.r), find_python(&places, folder, &wanted.python)].into_iter().flatten().collect();
    found.extend(shells(&places));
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
mod tests {
    use super::*;

    fn put(path: &Path) {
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
    fn prefers_arf_and_the_projects_own_python() {
        let dir = tempfile::tempdir().unwrap();
        let (bin, project) = (dir.path().join("bin"), dir.path().join("project"));
        for name in ["R", "python", "python3"] {
            put(&bin.join(format!("{name}{END}")));
        }
        let places = Places { folders: vec![bin.clone()] };
        assert_eq!(find_r(&places, "").unwrap().name, "R");
        put(&bin.join(format!("arf{END}")));
        assert_eq!(find_r(&places, "").unwrap().path, bin.join(format!("arf{END}")));
        assert_eq!(find_r(&places, "R").unwrap().name, "R");
        assert_eq!(find_r(&places, "nothing"), None);

        let own =
            project.join(".venv").join(if cfg!(windows) { "Scripts" } else { "bin" }).join(format!("python{END}"));
        put(&own);
        assert_eq!(find_python(&places, Some(&project), "").unwrap().path, own);
        let chosen = bin.join(format!("python{END}"));
        assert_eq!(find_python(&places, Some(&project), chosen.to_str().unwrap()).unwrap().path, chosen);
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
        assert!(find(None, &Wanted::default()).iter().any(|program| program.kind == Kind::Shell));
    }
}
