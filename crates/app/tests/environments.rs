//! Creates real environments with various tools and checks that the terminal and Quarto both use them. This needs the
//! network and is slow, so it only runs when `OVERGLYPH_ENVIRONMENTS` lists which ones to try, for example
//! `uv,venv,conda`. It does not run without Quarto either.

use std::path::{Path, PathBuf};
use std::process::Command;

use host::process::Cancel;
use overglyph_terminal::environment::{Chosen, Environment, Sort};
use overglyph_terminal::program::{self, Kind, Program, Wanted};
use warmtex_quarto as quarto;

fn wanted(name: &str) -> bool {
    std::env::var("OVERGLYPH_ENVIRONMENTS").is_ok_and(|all| all.split(',').any(|other| other == name))
}

/// With output going to a pipe, Python on Windows can't print paths with Chinese characters, so `PYTHONUTF8` must be
/// set; in a terminal this problem does not exist.
fn call(folder: &Path, name: &str, args: &[&str]) {
    // On Windows `conda` may be a `.bat`
    let name = if cfg!(windows) && name == "conda" { "conda.bat" } else { name };
    let output = Command::new(name)
        .args(args)
        .env("PYTHONUTF8", "1")
        .current_dir(folder)
        .output()
        .unwrap_or_else(|e| panic!("{name}：{e}"));
    let text = [output.stdout, output.stderr].concat();
    assert!(output.status.success(), "{name} {args:?}\n{}", String::from_utf8_lossy(&text));
}

fn start(program: &Program, folder: &Path) {
    let mut command = Command::new(&program.path);
    command.args(&program.args).envs(&program.env).env("PYTHONUTF8", "1").current_dir(folder);
    let output = command.output().unwrap();
    let text = String::from_utf8_lossy(&[output.stdout, output.stderr].concat()).into_owned();
    assert!(output.status.success(), "{program:?}\n{text}");
}

struct Project {
    dir: tempfile::TempDir,
}

impl Project {
    fn new() -> Project {
        let project = Project { dir: tempfile::tempdir().unwrap() };
        std::fs::create_dir(project.folder()).unwrap();
        project
    }

    /// The name contains a space and Chinese characters.
    fn folder(&self) -> PathBuf {
        self.dir.path().join("论文 one")
    }

    fn find(&self, python: &str) -> Environment {
        let chosen = Chosen { python: python.into(), ..Chosen::default() };
        Environment::find(Some(&self.folder()), &chosen, &Wanted::default())
    }

    /// Renders a document in the folder `inside` and returns the web page.
    fn render(&self, found: &Environment, inside: &str, code: &str) -> (quarto::Output, String) {
        let folder = self.folder().join(inside);
        std::fs::create_dir_all(&folder).unwrap();
        let path = folder.join("a.qmd");
        std::fs::write(&path, format!("---\ntitle: T\nformat: html\n---\n\n{code}\n")).unwrap();
        let vars = found.for_quarto(&folder, &self.dir.path().join("data"));
        let output = quarto::run(
            &path,
            None,
            quarto::Setup { execute: true, vars: &vars, typesetter: None, copy: false },
            &Cancel::default(),
        )
        .unwrap();
        let page = std::fs::read_to_string(folder.join("a.html")).unwrap_or_default();
        (output, page)
    }

    fn check(&self, name: &str, found: &Environment, prefix: &Path, sort: Sort) {
        let python = found.python.as_ref().unwrap_or_else(|| panic!("{name}：没有找到"));
        assert_eq!(python.sort, sort, "{name}");
        // The one in the terminal
        let programs = program::find(found, &Wanted::default());
        let console = programs.into_iter().find(|program| program.kind == Kind::Python).unwrap();
        let console = Program { args: vec!["-c".into(), SAY.into()], ..console };
        let output =
            Command::new(&console.path).args(&console.args).envs(&console.env).env("PYTHONUTF8", "1").output().unwrap();
        self.same(name, &String::from_utf8_lossy(&output.stdout), prefix);
        // The one used when typing in the terminal
        for shell in program::find(found, &Wanted::default()).iter().filter(|program| program.kind == Kind::Shell) {
            assert_eq!(shell.env, found.vars, "{name}");
        }
        // The one in Quarto
        let (output, page) = self.render(found, "", &format!("```{{python}}\n{SAY}\n```"));
        assert!(output.ok && !output.no_jupyter, "{name}：{:?}", output.problems);
        self.same(name, &page, prefix);
        println!("{name}：{:?} 用的是 {}（{}）", output.tool, python.name, python.choice);
    }

    /// Compares only the last two levels; the system may write the temporary folder in a different way.
    fn same(&self, name: &str, text: &str, prefix: &Path) {
        let end = |path: &str| {
            let path = path.replace('\\', "/");
            let mut parts: Vec<_> = path.rsplit('/').take(2).map(str::to_owned).collect();
            parts.reverse();
            parts.join("/").to_lowercase()
        };
        let said = text.lines().find_map(|line| line.split_once("PREFIX[")?.1.split_once("]END")).map(|(path, _)| path);
        let said = said.unwrap_or_else(|| panic!("{name}：没有运行\n{}", &text[..text.len().min(800)]));
        assert_eq!(end(said), end(&prefix.display().to_string()), "{name}");
    }
}

/// The source must not contain the whole `PREFIX[…]END`, because the source comes first on the page.
const SAY: &str = "import sys; print('PREFIX' + '[' + sys.prefix + ']' + 'END')";

fn have_quarto() -> bool {
    ["q2", "quarto"].iter().any(|name| Command::new(name).arg("--version").output().is_ok())
}

#[test]
fn uv() {
    if !wanted("uv") || !have_quarto() {
        return;
    }
    let project = Project::new();
    let folder = project.folder();
    call(&folder, "uv", &["init", "--bare", "--name", "paper"]);
    call(&folder, "uv", &["add", "ipython"]);
    let found = project.find("");
    // A missing Jupyter must be recognized, with the text still rendered; once installed, the code runs
    let (output, _) = project.render(&found, "", &format!("```{{python}}\n{SAY}\n```"));
    assert!(output.no_jupyter && found.lacks_jupyter(), "{output:?}");
    let install = found.install_jupyter().unwrap();
    assert_eq!(install.args, ["add", "--dev", "jupyter"]);
    start(&install, &folder);
    assert!(!found.lacks_jupyter());
    assert!(std::fs::read_to_string(folder.join("pyproject.toml")).unwrap().contains("jupyter"));
    project.check("uv 项目", &found, &folder.join(".venv"), Sort::Venv);

    // Only `uv venv`, without `pyproject.toml`; there is no pip inside
    let project = Project::new();
    let folder = project.folder();
    call(&folder, "uv", &["venv"]);
    let found = project.find("");
    start(&found.install_jupyter().unwrap(), &folder);
    project.check("uv venv", &found, &folder.join(".venv"), Sort::Venv);
}

#[test]
fn venv() {
    if !wanted("venv") || !have_quarto() {
        return;
    }
    let project = Project::new();
    let folder = project.folder();
    let python = if cfg!(windows) { "python" } else { "python3" };
    call(&folder, python, &["-m", "venv", "venv"]);
    // Tools like Poetry put the environment outside the project, so it must be given by path
    let outside = project.dir.path().join("cache/paper-x1-py3");
    call(&folder, python, &["-m", "venv", outside.to_str().unwrap()]);
    let inside = project.find("");
    let mut own = inside.install_jupyter().unwrap();
    if own.args[0] != "-m" {
        // If uv is installed it would be used, but this is to test pip
        own = Program {
            path: inside.python.clone().unwrap().path,
            args: ["-m", "pip", "install", "jupyter"].map(String::from).into(),
            ..own
        };
    }
    start(&own, &folder);
    project.check("venv 和 pip", &inside, &folder.join("venv"), Sort::Venv);
    let found = project.find(outside.to_str().unwrap());
    start(&found.install_jupyter().unwrap(), &folder);
    project.check("项目外面的", &found, &outside, Sort::Venv);
}

#[test]
fn conda() {
    if !wanted("conda") || !have_quarto() {
        return;
    }
    let project = Project::new();
    let folder = project.folder();
    let name = "overglyph-try";
    call(
        &folder,
        "conda",
        &["create", "--yes", "--name", name, "python=3.12", "--channel", "conda-forge", "--override-channels"],
    );
    let found = project.find(&format!("conda:{name}"));
    let prefix = found.python.clone().unwrap().prefix;
    assert!(prefix.ends_with(format!("envs/{name}")), "{prefix:?}");
    let listed = overglyph_terminal::environment::choices(Some(&folder));
    assert!(listed.iter().any(|python| python.choice == format!("conda:{name}")), "{listed:?}");
    start(&found.install_jupyter().unwrap(), &folder);
    project.check("有名字的 conda", &found, &prefix, Sort::Conda);
    call(&folder, "conda", &["create", "--yes", "--prefix", ".conda", "--clone", name]);
    project.check("项目里的 conda", &project.find(""), &folder.join(".conda"), Sort::Conda);
    call(&folder, "conda", &["env", "remove", "--yes", "--name", name]);
}

#[test]
fn renv() {
    if !wanted("renv") || !have_quarto() {
        return;
    }
    let project = Project::new();
    let folder = project.folder();
    let start = Environment::find(Some(&folder), &Chosen::default(), &Wanted::default());
    let r = |code: &str| {
        let bin = start.r.clone().map(|bin| bin.join("Rscript")).unwrap_or_else(|| "Rscript".into());
        let output = Command::new(bin).args(["-e", code]).current_dir(&folder).output().unwrap();
        let text = String::from_utf8_lossy(&[output.stdout, output.stderr].concat()).into_owned();
        assert!(output.status.success(), "{text}");
        text
    };
    // Use the packages already installed on this computer, so nothing is downloaded again
    r(
        "options(renv.consent = TRUE); renv::init(bare = TRUE, restart = FALSE); renv::hydrate(c('knitr', 'rmarkdown', 'reticulate'))",
    );
    let found = project.find("");
    assert!(found.renv);
    let code = "```{r}\ncat(paste0('LIB', '[', .libPaths()[1], ']', 'END'))\n```";
    for inside in ["", "chapters/one"] {
        let (output, page) = project.render(&found, inside, code);
        assert!(output.ok, "{:?}", output.problems);
        let said = page.split_once("LIB[").and_then(|(_, rest)| rest.split_once("]END")).map(|(path, _)| path);
        assert!(said.is_some_and(|path| path.contains("renv/library")), "在 {inside:?} 里：{said:?}");
        println!("renv 在 {inside:?} 里：{:?} 用的是 {}", output.tool, said.unwrap());
    }
}
