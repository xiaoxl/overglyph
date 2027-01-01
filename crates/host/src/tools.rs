//! Where external tools are. Once found they are remembered, and every program is started from here, so the same one is
//! used everywhere.
//!
//! This only remembers and uses them; finding them is done in `overglyph-terminal`. With nothing remembered, it is the
//! same as starting programs by name.

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::RwLock;

use serde_json::{Value, json};

/// The tools we need.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Tool {
    /// The Python used when the project has no environment of its own.
    Python,
    /// R itself, not a console such as arf or radian.
    R,
    /// `latexmk`, with the engines next to it.
    Latexmk,
    /// Quarto 2.
    Q2,
    /// Quarto 1.
    Quarto,
    /// Pandoc, which q2 needs for PDF and Word files.
    Pandoc,
    /// Git.
    Git,
}

impl Tool {
    /// All of them, in display order.
    pub const ALL: [Tool; 7] = [Tool::Latexmk, Tool::Q2, Tool::Quarto, Tool::Pandoc, Tool::Python, Tool::R, Tool::Git];

    /// What people call it.
    pub fn label(self) -> &'static str {
        match self {
            Tool::Python => "Python",
            Tool::R => "R",
            Tool::Latexmk => "LaTeX",
            Tool::Q2 => "Quarto 2 (q2)",
            Tool::Quarto => "Quarto 1",
            Tool::Pandoc => "Pandoc",
            Tool::Git => "Git",
        }
    }

    /// The name of the program, also used when recording it.
    pub fn name(self) -> &'static str {
        match self {
            Tool::Python => "python",
            Tool::R => "R",
            Tool::Latexmk => "latexmk",
            Tool::Q2 => "q2",
            Tool::Quarto => "quarto",
            Tool::Pandoc => "pandoc",
            Tool::Git => "git",
        }
    }
}

/// The key they are recorded under in the state file.
pub const STATE: &str = "tools";

/// One remembered tool.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Spot {
    /// Where the program is.
    pub path: PathBuf,
    /// The version it reports; empty if it has not been asked yet.
    pub version: String,
    /// Chosen by the user, so checking again does not replace it.
    pub chosen: bool,
}

/// Everything that is remembered.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Tools(pub BTreeMap<Tool, Spot>);

impl Tools {
    /// Reads from the state file; anything not understood counts as missing.
    pub fn from_json(value: &Value) -> Tools {
        let read = |tool: Tool| {
            let spot = value.get(tool.name())?;
            let path = PathBuf::from(spot.get("path")?.as_str()?);
            let version = spot.get("version").and_then(Value::as_str).unwrap_or_default().to_owned();
            let chosen = spot.get("chosen").and_then(Value::as_bool).unwrap_or(false);
            path.is_absolute().then_some((tool, Spot { path, version, chosen }))
        };
        Tools(Tool::ALL.into_iter().filter_map(read).collect())
    }

    /// The form written to the state file. Paths that are not UTF-8 are not recorded and are searched for again next
    /// time.
    pub fn to_json(&self) -> Value {
        let spots = self.0.iter().filter_map(|(tool, spot)| {
            let value = json!({ "path": spot.path.to_str()?, "version": spot.version, "chosen": spot.chosen });
            Some((tool.name().to_owned(), value))
        });
        Value::Object(spots.collect())
    }
}

/// The tools in use, and the `PATH` computed from them.
struct Known {
    tools: Tools,
    path: Option<OsString>,
}

static KNOWN: RwLock<Known> = RwLock::new(Known { tools: Tools(BTreeMap::new()), path: None });

/// Uses these from now on.
pub fn remember(tools: Tools) {
    let old = std::env::var_os("PATH").unwrap_or_default();
    let path = arrange(&tools, std::env::split_paths(&old).collect());
    *KNOWN.write().unwrap() = Known { tools, path };
}

/// Returns what is currently remembered.
pub fn known() -> Tools {
    KNOWN.read().unwrap().tools.clone()
}

/// Returns where the remembered tool is.
pub fn place(tool: Tool) -> Option<PathBuf> {
    KNOWN.read().unwrap().tools.0.get(&tool).map(|spot| spot.path.clone())
}

/// Returns the `PATH` to start programs with; `None` if it is the same as the original.
pub fn path() -> Option<OsString> {
    KNOWN.read().unwrap().path.clone()
}

/// Returns a command that starts a program by name, using the remembered one.
pub fn command(name: &str) -> Command {
    let mut command = Command::new(name);
    if let Some(path) = path() {
        command.env("PATH", path);
    }
    command
}

/// Leaves tools alone that are already found. Those not in `PATH` go last, so that they don't hide anything; only those
/// where `PATH` finds a different one first go to the front.
///
/// Python and R depend on the project, so the project's environment places them.
fn arrange(tools: &Tools, old: Vec<PathBuf>) -> Option<OsString> {
    let (mut front, mut back): (Vec<PathBuf>, Vec<PathBuf>) = Default::default();
    for (tool, spot) in &tools.0 {
        let Some(folder) = spot.path.parent().filter(|_| !matches!(tool, Tool::Python | Tool::R)) else { continue };
        // A TeX installation with only the engines would get in the way too
        let engine = |folder: &Path| *tool == Tool::Latexmk && holds(folder, "lualatex");
        let first = old.iter().find(|folder| holds(folder, tool.name()) || engine(folder));
        let list = match first {
            Some(first) if first == folder => continue,
            Some(_) => &mut front,
            None => &mut back,
        };
        if !list.iter().any(|other| other == folder) {
            list.push(folder.to_owned());
        }
    }
    if front.is_empty() && back.is_empty() {
        return None;
    }
    std::env::join_paths(front.into_iter().chain(old).chain(back)).ok()
}

/// Returns whether the program is part of TinyTeX, or a link to it.
pub fn is_tinytex(program: &Path) -> bool {
    let named = |path: &Path| {
        let names = path.components().filter_map(|part| part.as_os_str().to_str());
        names.into_iter().any(|name| name.trim_start_matches('.').eq_ignore_ascii_case("TinyTeX"))
    };
    named(program) || program.canonicalize().is_ok_and(|path| named(&path))
}

/// Returns whether the folder contains a program with this name.
fn holds(folder: &Path, name: &str) -> bool {
    let endings: &[&str] = if cfg!(windows) { &[".exe", ".cmd", ".bat"] } else { &[""] };
    endings.iter().any(|ending| folder.join(format!("{name}{ending}")).is_file())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn spot(path: PathBuf) -> Spot {
        Spot { path, ..Spot::default() }
    }

    #[test]
    fn puts_folders_where_they_matter() {
        let dir = tempfile::tempdir().unwrap();
        let end = if cfg!(windows) { ".exe" } else { "" };
        let put = |folder: &str, name: &str| {
            let path = dir.path().join(folder).join(format!("{name}{end}"));
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, "").unwrap();
            path
        };
        let (old, new) = (put("old", "quarto"), put("new", "quarto"));
        let (tex, python) = (put("tex", "latexmk"), put("py", "python"));
        let folder = |name: &str| dir.path().join(name);
        let arranged = |spots: Vec<(Tool, PathBuf)>| {
            let tools = Tools(spots.into_iter().map(|(tool, path)| (tool, spot(path))).collect());
            arrange(&tools, vec![folder("old")]).map(|path| std::env::split_paths(&path).collect::<Vec<_>>())
        };
        assert_eq!(arranged(vec![(Tool::Quarto, old), (Tool::Python, python)]), None);
        let both = arranged(vec![(Tool::Quarto, new), (Tool::Latexmk, tex)]);
        assert_eq!(both, Some(vec![folder("new"), folder("old"), folder("tex")]));
        put("old", "lualatex");
        let tex = arranged(vec![(Tool::Latexmk, folder("tex").join("latexmk"))]);
        assert_eq!(tex, Some(vec![folder("tex"), folder("old")]));
    }

    #[test]
    fn knows_tinytex() {
        for (path, tiny) in
            [("/home/a/.TinyTeX/bin/x/tlmgr", true), ("/a/TinyTeX/bin/t", true), ("/a/texlive/t", false)]
        {
            assert_eq!(is_tinytex(Path::new(path)), tiny, "{path}");
        }
    }

    #[test]
    fn is_remembered_as_it_was() {
        let path = std::env::temp_dir().join("git");
        let one = Spot { path, version: "2.50".into(), chosen: true };
        let tools = Tools([(Tool::Git, one)].into());
        assert_eq!(Tools::from_json(&tools.to_json()), tools);
        assert_eq!(Tools::from_json(&json!({"git": {"path": "relative"}, "R": 3})), Tools::default());
    }
}
