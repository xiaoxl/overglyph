//! 项目用哪一套 Python 和 R。终端和 Quarto 都按这里的结果来，所以不会各用各的。
//!
//! 只看文件，不运行任何程序，没有信任的文件夹也可以看。

use std::collections::HashMap;
use std::env;
use std::path::{Component, Path, PathBuf};

use crate::program::{Kind, Places, Program, Wanted, home, installed_r, named, program_in, stem, versions};

/// 项目文件夹里会有的环境：uv、venv、Poetry 用 `.venv`，VS Code 建的 conda 环境是 `.conda`，还有 pixi。
const INSIDE: [&str; 5] = [".venv", "venv", "env", ".conda", ".pixi/envs/default"];

/// conda 常见的安装文件夹。
const CONDA: [&str; 5] = ["miniforge3", "mambaforge", "miniconda3", "anaconda3", "micromamba"];

/// 在 `.overglyph.toml` 里写 conda 环境的名字时，前面加这个。
const CONDA_PREFIX: &str = "conda:";

/// 用什么建的环境。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Sort {
    /// `python -m venv`、uv、Poetry、virtualenv。
    Venv,
    /// conda、mamba、pixi。
    Conda,
    /// 不是环境，直接装在电脑上的。
    System,
}

/// 一套 Python。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Python {
    /// 显示给用户的名字。
    pub name: String,
    /// 写在 `.overglyph.toml` 里的样子。
    pub choice: String,
    /// `python` 在哪里。
    pub path: PathBuf,
    /// 它的文件夹。
    pub prefix: PathBuf,
    /// 是哪一种。
    pub sort: Sort,
}

/// 用户为这个项目指定的；空的是自动。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Chosen {
    /// 文件夹、程序，或者 `conda:名字`。
    pub python: String,
    /// R 的版本、安装文件夹或程序。
    pub r: String,
}

/// 一个项目的环境。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Environment {
    /// 项目文件夹。
    pub folder: Option<PathBuf>,
    /// 用哪一套 Python。
    pub python: Option<Python>,
    /// 用户指定的 R，或者没有放进 `PATH` 的 R：`R` 所在的文件夹。
    pub r: Option<PathBuf>,
    /// 用户给这个项目指定的 R 控制台，例如 radian。
    r_console: Option<PathBuf>,
    /// 项目用 `renv` 管理 R 的包。
    pub renv: bool,
    /// 用户指定了，可是找不到。
    pub missing: Vec<String>,
    /// 启动程序时要设置的环境变量。
    pub vars: HashMap<String, String>,
}

/// 一套 Python 里的 `python`。
fn python_in(prefix: &Path) -> Option<PathBuf> {
    let folders = [prefix.join("bin"), prefix.join("Scripts"), prefix.to_owned()];
    folders.iter().find_map(|bin| program_in(bin, "python").or_else(|| program_in(bin, "python3")))
}

fn is_venv(prefix: &Path) -> bool {
    prefix.join("pyvenv.cfg").is_file()
}

fn is_conda(prefix: &Path) -> bool {
    prefix.join("conda-meta").is_dir()
}

/// 用 `/` 写，Windows 的反斜杠在 TOML 里要写两遍。
fn slashes(path: &Path) -> String {
    let text = path.display().to_string();
    if cfg!(windows) { text.replace('\\', "/") } else { text }
}

impl Python {
    fn at(path: PathBuf, folder: Option<&Path>) -> Python {
        let bin = path.parent().unwrap_or(Path::new("")).to_owned();
        let above = bin.parent().filter(|_| bin.ends_with("bin") || bin.ends_with("Scripts")).map(Path::to_owned);
        let prefix = above.unwrap_or(bin);
        let sort = match () {
            () if is_venv(&prefix) => Sort::Venv,
            () if is_conda(&prefix) => Sort::Conda,
            () => Sort::System,
        };
        let inside = folder.and_then(|folder| prefix.strip_prefix(folder).ok()).filter(|p| !p.as_os_str().is_empty());
        let (name, choice) = match (inside, sort) {
            (Some(inside), Sort::Venv | Sort::Conda) => (slashes(inside), slashes(inside)),
            (_, Sort::Conda) => match conda_name(&prefix) {
                Some(name) => (format!("{name} (conda)"), format!("{CONDA_PREFIX}{name}")),
                None => (slashes(&prefix), slashes(&prefix)),
            },
            (_, Sort::Venv) => (slashes(&prefix), slashes(&prefix)),
            (_, Sort::System) => ("Python".to_owned(), slashes(&path)),
        };
        Python { name, choice, path, prefix, sort }
    }

    /// 要放在 `PATH` 前面的文件夹，和激活这个环境时一样。
    fn folders(&self) -> Vec<PathBuf> {
        let bin = self.path.parent().map(Path::to_owned);
        if cfg!(windows) && self.sort != Sort::Venv {
            let parts: &[&str] = match self.sort {
                // conda 的包要从这些地方加载
                Sort::Conda => &["", "Library/mingw-w64/bin", "Library/usr/bin", "Library/bin", "Scripts"],
                _ => &["", "Scripts"],
            };
            return parts
                .iter()
                .map(|part| if part.is_empty() { self.prefix.clone() } else { self.prefix.join(part) })
                .collect();
        }
        bin.into_iter().collect()
    }
}

/// `environments.txt` 和 `envs` 里的才有名字，别的只能用路径。
fn conda_name(prefix: &Path) -> Option<String> {
    let name = prefix.file_name()?.to_str()?;
    if prefix.parent().is_some_and(|parent| parent.ends_with("envs")) {
        return Some(name.to_owned());
    }
    // 只有装 conda 的那一套里面有它自己
    let own = ["condabin", "envs"].iter().any(|part| prefix.join(part).is_dir());
    own.then(|| "base".to_owned())
}

pub(crate) fn folders_in(folder: &Path) -> Vec<PathBuf> {
    let entries = std::fs::read_dir(folder).into_iter().flatten().flatten();
    let mut found: Vec<_> = entries.map(|entry| entry.path()).collect();
    found.sort();
    found
}

/// 本机的 conda 环境。
fn conda(places: &Places) -> Vec<PathBuf> {
    let var = |name| env::var_os(name).map(PathBuf::from).filter(|path: &PathBuf| path.is_absolute());
    let own = home();
    // 装了几套时，用户平时用的那一套在前
    let programs = [places.find("conda"), var("CONDA_EXE")];
    let mut bases: Vec<PathBuf> =
        programs.into_iter().flatten().filter_map(|path| Some(path.parent()?.parent()?.to_owned())).collect();
    bases.extend(["CONDA_ROOT", "CONDA", "MAMBA_ROOT_PREFIX"].into_iter().filter_map(var));
    let above = [own.clone(), var("ProgramData"), var("LOCALAPPDATA"), Some("/opt".into())];
    bases.extend(above.iter().flatten().flat_map(|above| CONDA.map(|name| above.join(name))));
    bases.push("/opt/conda".into());
    let settings = own.map(|home| home.join(".conda"));
    bases.extend(settings.clone());

    let mut all: Vec<PathBuf> = vec![];
    for base in bases {
        let envs = folders_in(&base.join("envs"));
        all.push(base);
        all.extend(envs);
    }
    let list = settings.and_then(|folder| std::fs::read_to_string(folder.join("environments.txt")).ok());
    all.extend(list.iter().flat_map(|text| text.lines()).map(|line| PathBuf::from(line.trim())));
    let mut found: Vec<PathBuf> = vec![];
    for prefix in all {
        if prefix.is_absolute() && is_conda(&prefix) && python_in(&prefix).is_some() && !found.contains(&prefix) {
            found.push(prefix);
        }
    }
    found
}

/// 项目文件夹里的环境。
fn inside(folder: &Path) -> impl Iterator<Item = PathBuf> {
    let found = INSIDE.map(|name| folder.join(name)).into_iter();
    found.filter(|prefix| is_venv(prefix) || is_conda(prefix)).filter_map(|prefix| python_in(&prefix))
}

/// 能给这个项目选的环境：项目里的，然后是 conda 的。
pub fn choices(folder: Option<&Path>) -> Vec<Python> {
    let own = folder.into_iter().flat_map(inside);
    let conda = conda(&Places::new());
    let mut found: Vec<Python> = vec![];
    for path in own.chain(conda.iter().filter_map(|prefix| python_in(prefix))) {
        let python = Python::at(path, folder);
        if !found.iter().any(|other| other.choice == python.choice) {
            found.push(python);
        }
    }
    found
}

/// 用户在文件夹对话框里选的环境。
pub fn picked(prefix: &Path, folder: Option<&Path>) -> Option<Python> {
    python_in(prefix).map(|path| Python::at(path, folder))
}

/// 装着的 R 有哪些版本，新的在前。
pub fn r_versions() -> Vec<String> {
    installed_r().iter().filter_map(|home| version(home)).collect()
}

fn version(home: &Path) -> Option<String> {
    let name = home.file_name()?.to_str()?;
    Some(name.strip_prefix("R-").unwrap_or(name).to_owned())
}

fn from_folder(folder: Option<&Path>, text: &str) -> PathBuf {
    let path = match (text.strip_prefix("~/"), home()) {
        (Some(rest), Some(home)) => home.join(rest),
        _ => PathBuf::from(text),
    };
    // 不留下 `./`，显示和比较都方便
    let path: PathBuf = path.components().filter(|part| *part != Component::CurDir).collect();
    folder.map_or(path.clone(), |folder| folder.join(path))
}

fn chosen_python(places: &Places, folder: Option<&Path>, wanted: &str) -> Option<PathBuf> {
    if let Some(name) = wanted.strip_prefix(CONDA_PREFIX) {
        let all = conda(places);
        return all.iter().find(|prefix| conda_name(prefix).as_deref() == Some(name.trim())).and_then(|p| python_in(p));
    }
    let path = from_folder(folder, wanted);
    if path.is_dir() { python_in(&path) } else { program_at(&path).or_else(|| named(places, wanted)) }
}

fn program_at(path: &Path) -> Option<PathBuf> {
    let name = path.file_name()?.to_str()?;
    let name = if cfg!(windows) { name.strip_suffix(".exe").unwrap_or(name) } else { name };
    program_in(path.parent()?, name)
}

/// uv 下载的 Python，新的在前。它们不在 `PATH` 里。
fn uv() -> Vec<PathBuf> {
    let var = |name| env::var_os(name).map(PathBuf::from).filter(|path: &PathBuf| path.is_absolute());
    let data = if cfg!(windows) {
        var("APPDATA")
    } else {
        var("XDG_DATA_HOME").or_else(|| home().map(|home| home.join(".local/share")))
    };
    let folder = var("UV_PYTHON_INSTALL_DIR").or_else(|| data.map(|data| data.join("uv/python")));
    folder.map(|folder| versions(&folder, "cpython-")).unwrap_or_default()
}

/// 没有指定，项目里也没有环境时用的 Python。第二个是它本来就在 `PATH` 里。
fn usual_python(places: &Places, wanted: &str) -> Option<(PathBuf, bool)> {
    if !wanted.is_empty() {
        return chosen_python(places, None, wanted).map(|path| (path, false));
    }
    let active = ["VIRTUAL_ENV", "CONDA_PREFIX"].into_iter().filter_map(env::var_os).map(PathBuf::from);
    if let Some(path) = active.into_iter().find_map(|prefix| python_in(&prefix)) {
        return Some((path, false));
    }
    let first = in_path(places);
    let path = host::tools::place(host::tools::Tool::Python).filter(|path| path.is_file()).or_else(|| usual(places))?;
    let plain = first.as_ref() == Some(&path);
    Some((path, plain))
}

/// `PATH` 里的 Python。
fn in_path(places: &Places) -> Option<PathBuf> {
    let names = if cfg!(windows) { ["python", "py"] } else { ["python3", "python"] };
    names.into_iter().find_map(|name| places.find(name))
}

/// 电脑上的 Python：先是 `PATH` 里的，然后是常见的安装位置。
pub(crate) fn usual(places: &Places) -> Option<PathBuf> {
    if let Some(path) = in_path(places) {
        return Some(path);
    }
    let own =
        env::var_os("LOCALAPPDATA").map(|folder| versions(&PathBuf::from(folder).join("Programs/Python"), "Python"));
    let installed = conda(places).into_iter().chain(own.into_iter().flatten()).chain(uv());
    installed.into_iter().find_map(|prefix| python_in(&prefix))
}

impl Environment {
    /// 这个项目用哪一套：先看用户指定的，再看项目里的，最后是 `wanted` 和电脑上的。
    pub fn find(folder: Option<&Path>, chosen: &Chosen, wanted: &Wanted) -> Environment {
        Environment::find_in(&Places::new(), folder, chosen, wanted)
    }

    pub(crate) fn find_in(places: &Places, folder: Option<&Path>, chosen: &Chosen, wanted: &Wanted) -> Environment {
        let mut found = Environment { folder: folder.map(Path::to_owned), ..Environment::default() };
        found.renv = folder.is_some_and(|f| f.join("renv/activate.R").is_file() && f.join(".Rprofile").is_file());

        // 本来就能找到的不用动它，Windows 上的 Quarto 可能正好用的是另一个装好的 Python
        let mut plain = false;
        let python = if !chosen.python.is_empty() {
            let python = chosen_python(places, folder, &chosen.python);
            if python.is_none() {
                found.missing.push(chosen.python.clone());
            }
            python
        } else if let Some(path) = folder.and_then(|folder| inside(folder).next()) {
            Some(path)
        } else {
            let usual = usual_python(places, &wanted.python);
            plain = usual.as_ref().is_some_and(|(_, plain)| *plain);
            usual.map(|(path, _)| path)
        };
        found.python = python.map(|path| Python::at(path, folder));

        let asked = !chosen.r.is_empty();
        if asked {
            let homes = installed_r();
            let path = from_folder(folder, &chosen.r);
            let known = homes.iter().find(|home| version(home).as_deref() == Some(&chosen.r));
            let home = known.or(Some(&path).filter(|path| path.is_dir()));
            let r = home.map_or_else(
                || program_at(&path).or_else(|| named(places, &chosen.r)),
                |home| {
                    [home.join("bin"), home.clone(), home.join("Scripts")].iter().find_map(|bin| program_in(bin, "R"))
                },
            );
            match r {
                Some(path) if matches!(stem(&path).as_str(), "r" | "rterm") => {
                    found.r = path.parent().map(Path::to_owned)
                }
                Some(path) => found.r_console = Some(path),
                None => found.missing.push(chosen.r.clone()),
            }
        }
        let mut asked = found.r.is_some();
        if !asked {
            let first = places.find("R");
            let known =
                host::tools::place(host::tools::Tool::R).filter(|path| path.is_file() && first.as_ref() != Some(path));
            // arf、radian 和 q2 都到 `PATH` 里找 R，Windows 上的 R 默认不在里面。先找到的是另一个时，要放到它前面
            asked = known.is_some() && first.is_some();
            let bin = known.and_then(|path| path.parent().map(Path::to_owned));
            found.r = bin.or_else(|| installed_r().first().filter(|_| first.is_none()).map(|home| home.join("bin")));
        }
        found.set_vars(plain, asked);
        found
    }

    fn set_vars(&mut self, plain: bool, asked: bool) {
        let text = |path: &Path| path.to_string_lossy().into_owned();
        let mut front = vec![];
        if let Some(python) = self.python.as_ref().filter(|_| !plain) {
            front = python.folders();
            // Quarto 1 在 Windows 上默认用 `py`，不看 `PATH`；reticulate 是 R 里运行 Python 时用的
            for name in ["QUARTO_PYTHON", "RETICULATE_PYTHON"] {
                self.vars.insert(name.into(), text(&python.path));
            }
            let mut mark = |name: &str, value: Option<String>| {
                // 从激活了别的环境的命令行里启动时，不能留着那一个
                if let Some(value) = value.or_else(|| env::var_os(name).map(|_| String::new())) {
                    self.vars.insert(name.into(), value);
                }
            };
            let own = |sort: Sort| (python.sort == sort).then(|| text(&python.prefix));
            mark("VIRTUAL_ENV", own(Sort::Venv));
            mark("CONDA_PREFIX", own(Sort::Conda));
            mark("CONDA_DEFAULT_ENV", own(Sort::Conda).map(|path| conda_name(&python.prefix).unwrap_or(path)));
        }
        let mut back = vec![];
        if let Some(bin) = &self.r {
            self.vars.insert("QUARTO_R".into(), text(bin));
            if !asked {
                back.push(bin.clone());
            } else if ["python", "python3"].iter().any(|name| program_in(bin, name).is_some()) {
                // `/usr/bin` 这样的地方也有 Python，不能挡住环境里的
                front.push(bin.clone());
            } else {
                front.insert(0, bin.clone());
            }
        }
        let tools = host::tools::path();
        if !front.is_empty() || !back.is_empty() || tools.is_some() {
            let old = tools.or_else(|| env::var_os("PATH")).unwrap_or_default();
            let all = front.into_iter().chain(env::split_paths(&old)).chain(back);
            if let Ok(path) = env::join_paths(all) {
                self.vars.insert("PATH".into(), path.to_string_lossy().into_owned());
            }
        }
    }

    /// 项目里的 Python 环境还是这一个：没有刚建好的，也没有删掉。
    pub fn still_right(&self) -> bool {
        let Some(folder) = &self.folder else { return true };
        let now = inside(folder).next();
        let own = self.python.as_ref().map(|python| &python.path);
        // 用户给项目指定了别的时，项目里有没有都一样
        now.is_none_or(|path| own == Some(&path)) && own.is_none_or(|path| path.is_file())
    }

    /// 给项目指定的 R 控制台。
    pub(crate) fn r_console(&self) -> Option<&Path> {
        self.r_console.as_deref()
    }

    /// 启动 Quarto 时要设置的环境变量。`from` 是它启动 R 的文件夹，`data` 是可以放一个小文件的地方。
    ///
    /// R 只读启动的那个文件夹里的 `.Rprofile`，所以在子文件夹里启动时，要告诉它项目的在哪里，不然 `renv` 不起作用。
    pub fn for_quarto(&self, from: &Path, data: &Path) -> HashMap<String, String> {
        const PROFILE: &str = "local({\n  old <- setwd(Sys.getenv(\"OVERGLYPH_R_PROJECT\"))\n  on.exit(setwd(old))\n  source(\".Rprofile\")\n})\n";
        let mut vars = self.vars.clone();
        // Quarto 1 让 Python 把自己的路径写到管道里，按 UTF-8 读；Windows 上的 Python 默认不这样写，路径里有中文就认不出来
        if env::var_os("PYTHONIOENCODING").is_none() {
            vars.insert("PYTHONIOENCODING".into(), "utf-8".into());
        }
        let Some(folder) = self.folder.as_ref().filter(|folder| self.renv && from != **folder) else { return vars };
        let path = data.join("project.Rprofile");
        let ready = std::fs::read_to_string(&path).is_ok_and(|text| text == PROFILE)
            || std::fs::create_dir_all(data)
                .and_then(|()| host::files::write_atomic(&path, PROFILE.as_bytes()))
                .is_ok();
        if ready && !from.join(".Rprofile").is_file() {
            vars.insert("R_PROFILE_USER".into(), slashes(&path));
            vars.insert("OVERGLYPH_R_PROJECT".into(), slashes(folder));
        }
        vars
    }

    /// 项目的环境里没有 Jupyter。要运行一次 Python，所以文件夹要先信任。用的不是环境时说不准，Quarto 可能用别的。
    pub fn lacks_jupyter(&self) -> bool {
        let Some(python) = self.python.as_ref().filter(|python| python.sort != Sort::System) else { return false };
        let mut ask = std::process::Command::new(&python.path);
        ask.args([
            "-c",
            "import importlib.util, sys; sys.exit(3 if importlib.util.find_spec('ipykernel') is None else 0)",
        ]);
        ask.envs(&self.vars);
        host::process::output(ask, &[], &host::process::Cancel::default()).is_ok_and(|output| !output.ok)
    }

    /// 把 Quarto 运行 Python 要的 Jupyter 装进这个环境，用建这个环境的那个工具。没有环境时是 `None`，不往系统里装。
    pub fn install_jupyter(&self) -> Option<Program> {
        self.install_jupyter_with(&Places::new())
    }

    fn install_jupyter_with(&self, places: &Places) -> Option<Program> {
        let python = self.python.as_ref().filter(|python| python.sort != Sort::System)?;
        let (path, prefix) = (python.path.display().to_string(), python.prefix.display().to_string());
        let program = |path: PathBuf, args: &[&str]| {
            let mut program = Program::new(Kind::Shell, "Jupyter", path, args);
            program.env = self.vars.clone();
            Some(program)
        };
        let pixi = python.prefix.components().any(|part| part.as_os_str() == ".pixi");
        if let Some(tool) = places.find("pixi").filter(|_| pixi) {
            return program(tool, &["add", "jupyter"]);
        }
        if python.sort == Sort::Conda {
            // conda 自己在 `base` 里，常常没有放进 `PATH`
            let bases = conda(places);
            let inside = |name: &str| {
                bases
                    .iter()
                    .flat_map(|base| ["Scripts", "bin", "condabin"].map(|bin| base.join(bin)))
                    .find_map(|bin| program_in(&bin, name))
            };
            let tool = ["conda", "mamba", "micromamba"]
                .into_iter()
                .find_map(|name| places.find(name).or_else(|| inside(name)));
            if let Some(tool) = tool {
                return program(tool, &["install", "--yes", "--prefix", &prefix, "jupyter"]);
            }
        }
        if let Some(uv) = places.find("uv") {
            // uv 管着的项目要写进 `pyproject.toml`，不然下次 `uv sync` 又会删掉
            let folder = self.folder.as_ref().filter(|folder| folder.join("uv.lock").is_file());
            if folder.is_some_and(|folder| python.prefix == folder.join(".venv")) {
                return program(uv, &["add", "--dev", "jupyter"]);
            }
            return program(uv, &["pip", "install", "--python", &path, "jupyter"]);
        }
        program(python.path.clone(), &["-m", "pip", "install", "jupyter"])
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::program::tests::put;

    const END: &str = if cfg!(windows) { ".exe" } else { "" };

    fn bin(prefix: &Path) -> PathBuf {
        prefix.join(if cfg!(windows) { "Scripts" } else { "bin" })
    }

    fn venv(prefix: &Path) -> PathBuf {
        let python = bin(prefix).join(format!("python{END}"));
        put(&python);
        std::fs::write(prefix.join("pyvenv.cfg"), "").unwrap();
        python
    }

    fn conda_env(prefix: &Path) -> PathBuf {
        let python = if cfg!(windows) { prefix.join("python.exe") } else { prefix.join("bin/python") };
        put(&python);
        std::fs::create_dir_all(prefix.join("conda-meta")).unwrap();
        python
    }

    fn chosen(python: &str) -> Chosen {
        Chosen { python: python.into(), ..Chosen::default() }
    }

    #[test]
    fn the_project_comes_before_the_usual_one() {
        let dir = tempfile::tempdir().unwrap();
        let (project, usual) = (dir.path().join("project"), dir.path().join("usual").join(format!("python{END}")));
        put(&usual);
        let places = Places { folders: vec![usual.parent().unwrap().to_owned()] };
        let find = |chosen: &Chosen, wanted: &str| {
            let wanted = Wanted { python: wanted.into(), ..Wanted::default() };
            Environment::find_in(&places, Some(&project), chosen, &wanted)
        };
        std::fs::create_dir_all(&project).unwrap();
        let set = find(&Chosen::default(), usual.to_str().unwrap());
        assert_eq!(set.python.unwrap().path, usual);
        assert_eq!(set.vars["QUARTO_PYTHON"], usual.to_str().unwrap(), "用户指定的也要告诉 Quarto");

        let own = venv(&project.join(".venv"));
        let found = find(&Chosen::default(), usual.to_str().unwrap());
        assert_eq!(found.vars["QUARTO_PYTHON"], own.to_str().unwrap());
        assert_eq!(found.vars["VIRTUAL_ENV"], project.join(".venv").to_str().unwrap());
        assert_eq!(env::split_paths(&found.vars["PATH"]).next().unwrap(), bin(&project.join(".venv")));
        let python = found.python.unwrap();
        assert_eq!((&*python.name, &*python.choice, python.sort), (".venv", ".venv", Sort::Venv));

        // 指定的在最前；找不到时不能悄悄换成别的
        let other = venv(&project.join("envs/two"));
        assert_eq!(find(&chosen("./envs/two"), "").python.unwrap().path, other);
        assert_eq!(find(&chosen(other.to_str().unwrap()), "").python.unwrap().path, other);
        let lost = find(&chosen("conda:没有"), "");
        assert_eq!((lost.python, lost.missing), (None, vec!["conda:没有".to_owned()]));
    }

    #[test]
    fn knows_conda_environments() {
        let dir = tempfile::tempdir().unwrap();
        let base = dir.path().join("miniforge3");
        let python = conda_env(&base.join("envs/stats"));
        conda_env(&base);
        let tool = base.join("condabin").join(if cfg!(windows) { "conda.bat" } else { "conda" });
        put(&tool);
        let places = Places { folders: vec![base.join("condabin")] };
        let find = |name| Environment::find_in(&places, None, &chosen(name), &Wanted::default());
        let found = find("conda:stats");
        let own = found.python.clone().unwrap();
        assert_eq!((own.path, &*own.name, &*own.choice), (python, "stats (conda)", "conda:stats"));
        assert_eq!(found.vars["CONDA_DEFAULT_ENV"], "stats");
        assert_eq!(find("conda:base").python.unwrap().prefix, base);
        let install = found.install_jupyter_with(&places).unwrap();
        assert_eq!(install.path, tool);
        assert_eq!(install.args[..3], ["install", "--yes", "--prefix"]);
    }

    #[test]
    fn installs_with_the_tool_that_made_it() {
        let dir = tempfile::tempdir().unwrap();
        let (project, tools) = (dir.path().join("project"), dir.path().join("tools"));
        let python = venv(&project.join(".venv"));
        std::fs::create_dir_all(&tools).unwrap();
        let places = Places { folders: vec![tools.clone()] };
        let args = || {
            let found = Environment::find_in(&places, Some(&project), &Chosen::default(), &Wanted::default());
            found.install_jupyter_with(&places).unwrap().args
        };
        assert_eq!(args(), ["-m", "pip", "install", "jupyter"]);
        put(&tools.join(format!("uv{END}")));
        assert_eq!(args(), ["pip", "install", "--python", python.to_str().unwrap(), "jupyter"]);
        std::fs::write(project.join("uv.lock"), "").unwrap();
        assert_eq!(args(), ["add", "--dev", "jupyter"]);
    }

    #[test]
    fn renv_also_works_below_the_project() {
        let dir = tempfile::tempdir().unwrap();
        let (project, data) = (dir.path().join("project"), dir.path().join("data"));
        std::fs::create_dir_all(project.join("renv")).unwrap();
        std::fs::create_dir_all(project.join("sub")).unwrap();
        std::fs::write(project.join("renv/activate.R"), "").unwrap();
        std::fs::write(project.join(".Rprofile"), "").unwrap();
        let places = Places { folders: vec![] };
        let found = Environment::find_in(&places, Some(&project), &Chosen::default(), &Wanted::default());
        assert!(found.renv);
        assert!(!found.for_quarto(&project, &data).contains_key("R_PROFILE_USER"), "R 自己会读");
        let vars = found.for_quarto(&project.join("sub"), &data);
        assert!(Path::new(&vars["R_PROFILE_USER"]).is_file());
        assert_eq!(vars["OVERGLYPH_R_PROJECT"], slashes(&project));
    }

    #[test]
    fn a_chosen_r_goes_first() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join("R-4.1.0");
        put(&home.join("bin").join(format!("R{END}")));
        put(&dir.path().join(format!("tools/radian{END}")));
        let places = Places { folders: vec![dir.path().join("tools")] };
        let find = |r: &str| {
            let chosen = Chosen { r: r.into(), ..Chosen::default() };
            Environment::find_in(&places, None, &chosen, &Wanted::default())
        };
        let found = find(home.to_str().unwrap());
        assert_eq!(env::split_paths(&found.vars["PATH"]).next().unwrap(), home.join("bin"));
        assert_eq!(found.vars["QUARTO_R"], home.join("bin").to_str().unwrap());
        assert!(find("radian").r_console().is_some());
        assert_eq!(find("9.9.9").missing, ["9.9.9"]);
    }
}
