//! Which Python and R a project uses. The terminal and Quarto both follow the result from here, so they never use
//! different ones.
//!
//! It only looks at files and runs no programs, so it is fine for folders that are not trusted.

use std::collections::HashMap;
use std::env;
use std::path::{Component, Path, PathBuf};

use crate::program::{Kind, Places, Program, Wanted, home, installed_r, named, program_in, stem, versions};

/// Environments found in project folders: uv, venv and Poetry use `.venv`, conda environments created by VS Code are
/// `.conda`, and there is pixi.
const INSIDE: [&str; 5] = [".venv", "venv", "env", ".conda", ".pixi/envs/default"];

/// Common conda installation folders.
const CONDA: [&str; 5] = ["miniforge3", "mambaforge", "miniconda3", "anaconda3", "micromamba"];

/// The prefix for a conda environment name in `.overglyph.toml`.
const CONDA_PREFIX: &str = "conda:";

/// What created the environment.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Sort {
    /// `python -m venv`, uv, Poetry, virtualenv.
    Venv,
    /// conda, mamba, pixi.
    Conda,
    /// Not an environment; installed directly on the computer.
    System,
}

/// A Python installation or environment.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Python {
    /// The name shown to the user.
    pub name: String,
    /// How it is written in `.overglyph.toml`.
    pub choice: String,
    /// Where `python` is.
    pub path: PathBuf,
    /// Its folder.
    pub prefix: PathBuf,
    /// Which kind it is.
    pub sort: Sort,
}

/// What the user chose for this project; empty means automatic.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Chosen {
    /// A folder, a program, or `conda:name`.
    pub python: String,
    /// An R version, installation folder or program.
    pub r: String,
}

/// The environment of a project.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Environment {
    /// The project folder.
    pub folder: Option<PathBuf>,
    /// Which Python to use.
    pub python: Option<Python>,
    /// The R the user chose, or one that is not on `PATH`: the folder containing `R`.
    pub r: Option<PathBuf>,
    /// The R console the user chose for this project, such as radian.
    r_console: Option<PathBuf>,
    /// The project manages its R packages with `renv`.
    pub renv: bool,
    /// Chosen by the user but not found.
    pub missing: Vec<String>,
    /// Environment variables to set when starting programs.
    pub vars: HashMap<String, String>,
}

/// The `python` inside a Python environment.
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

/// Written with `/`, since Windows backslashes have to be doubled in TOML.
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

    /// Folders to put at the front of `PATH`, the same as when activating this environment.
    fn folders(&self) -> Vec<PathBuf> {
        let bin = self.path.parent().map(Path::to_owned);
        if cfg!(windows) && self.sort != Sort::Venv {
            let parts: &[&str] = match self.sort {
                // conda packages load from these places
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

/// Only those in `environments.txt` and `envs` have a name; the others can only be given by path.
fn conda_name(prefix: &Path) -> Option<String> {
    let name = prefix.file_name()?.to_str()?;
    if prefix.parent().is_some_and(|parent| parent.ends_with("envs")) {
        return Some(name.to_owned());
    }
    // Only the installation that holds conda itself contains these
    let own = ["condabin", "envs"].iter().any(|part| prefix.join(part).is_dir());
    own.then(|| "base".to_owned())
}

pub(crate) fn folders_in(folder: &Path) -> Vec<PathBuf> {
    let entries = std::fs::read_dir(folder).into_iter().flatten().flatten();
    let mut found: Vec<_> = entries.map(|entry| entry.path()).collect();
    found.sort();
    found
}

/// Local conda environments.
fn conda(places: &Places) -> Vec<PathBuf> {
    let var = |name| env::var_os(name).map(PathBuf::from).filter(|path: &PathBuf| path.is_absolute());
    let own = home();
    // If several are installed, the one the user normally uses comes first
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

/// Environments in the project folder.
fn inside(folder: &Path) -> impl Iterator<Item = PathBuf> {
    let found = INSIDE.map(|name| folder.join(name)).into_iter();
    found.filter(|prefix| is_venv(prefix) || is_conda(prefix)).filter_map(|prefix| python_in(&prefix))
}

/// Environments that can be chosen for this project: the project's own, then conda's.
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

/// The environment the user picked in a folder dialog.
pub fn picked(prefix: &Path, folder: Option<&Path>) -> Option<Python> {
    python_in(prefix).map(|path| Python::at(path, folder))
}

/// The installed R versions, newest first.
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
    // Drop `./`, which makes it easier to display and compare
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

/// Pythons downloaded by uv, newest first. They are not on `PATH`.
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

/// The Python to use when none was chosen and the project has no environment. The second value is whether it was
/// already on `PATH`.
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

/// The Python on `PATH`.
fn in_path(places: &Places) -> Option<PathBuf> {
    let names = if cfg!(windows) { ["python", "py"] } else { ["python3", "python"] };
    names.into_iter().find_map(|name| places.find(name))
}

/// The computer's Python: first the one on `PATH`, then the usual installation places.
pub(crate) fn usual(places: &Places) -> Option<PathBuf> {
    in_path(places).or_else(|| installed(places).into_iter().next())
}

/// Pythons in the usual installation places, not those on `PATH`.
pub(crate) fn installed(places: &Places) -> Vec<PathBuf> {
    let own =
        env::var_os("LOCALAPPDATA").map(|folder| versions(&PathBuf::from(folder).join("Programs/Python"), "Python"));
    let installed = conda(places).into_iter().chain(own.into_iter().flatten()).chain(uv());
    installed.filter_map(|prefix| python_in(&prefix)).collect()
}

impl Environment {
    /// Which environment this project uses: first what the user chose, then the project's own, and finally `wanted` and
    /// what is on the computer.
    pub fn find(folder: Option<&Path>, chosen: &Chosen, wanted: &Wanted) -> Environment {
        Environment::find_in(&Places::new(), folder, chosen, wanted)
    }

    pub(crate) fn find_in(places: &Places, folder: Option<&Path>, chosen: &Chosen, wanted: &Wanted) -> Environment {
        let mut found = Environment { folder: folder.map(Path::to_owned), ..Environment::default() };
        found.renv = folder.is_some_and(|f| f.join("renv/activate.R").is_file() && f.join(".Rprofile").is_file());

        // Leave it alone if it can already be found; on Windows, Quarto may well be using another installed Python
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
            // arf, radian and q2 all look for R on `PATH`, and R on Windows is not there by default. If another one
            // would be found first, this one has to go before it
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
            // On Windows, Quarto 1 uses `py` by default and ignores `PATH`; reticulate is what R uses to run Python
            for name in ["QUARTO_PYTHON", "RETICULATE_PYTHON"] {
                self.vars.insert(name.into(), text(&python.path));
            }
            let mut mark = |name: &str, value: Option<String>| {
                // When started from a command line with another environment activated, that one must not remain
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
                // Places like `/usr/bin` have a Python too, which must not hide the one in the environment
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

    /// The project's Python environment is still this one: none was just created, and it was not deleted.
    pub fn still_right(&self) -> bool {
        let Some(folder) = &self.folder else { return true };
        let now = inside(folder).next();
        let own = self.python.as_ref().map(|python| &python.path);
        // If the user chose something else for the project, it doesn't matter whether the project has one
        now.is_none_or(|path| own == Some(&path)) && own.is_none_or(|path| path.is_file())
    }

    /// The R console chosen for the project.
    pub(crate) fn r_console(&self) -> Option<&Path> {
        self.r_console.as_deref()
    }

    /// Environment variables to set when starting Quarto. `from` is the folder in which it starts R, and `data` is a
    /// place where a small file can be put.
    ///
    /// R only reads the `.Rprofile` in the folder where it starts, so when started in a subfolder it has to be told
    /// where the project's file is, otherwise `renv` has no effect.
    pub fn for_quarto(&self, from: &Path, data: &Path) -> HashMap<String, String> {
        const PROFILE: &str = "local({\n  old <- setwd(Sys.getenv(\"OVERGLYPH_R_PROJECT\"))\n  on.exit(setwd(old))\n  source(\".Rprofile\")\n})\n";
        let mut vars = self.vars.clone();
        // Quarto 1 has Python write its own path to a pipe and reads it as UTF-8; Python on Windows doesn't write it
        // that way by default, so a path containing Chinese can't be recognized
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

    /// The project's environment has no Jupyter. This has to run Python once, so the folder must be trusted first. If
    /// it is not an environment there is no way to be sure, since Quarto may use another one.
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

    /// Installs Jupyter, which Quarto needs to run Python, into this environment, using the tool that created it.
    /// `None` if there is no environment; nothing is installed into the system.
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
            // conda itself is in `base`, which is often not on `PATH`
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
            // Projects managed by uv need it in `pyproject.toml`, otherwise the next `uv sync` would remove it again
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

        // The chosen one comes first; if it is not found, it must not be silently replaced by another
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
