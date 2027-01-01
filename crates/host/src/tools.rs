//! 外部工具在哪里：找到以后记下来，启动所有程序时都从这里取，所以各处用的是同一个。
//!
//! 这里只管记住和使用；怎么找在 `overglyph-terminal`。什么都没有记时，和直接按名字启动一样。

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::RwLock;

use serde_json::{Value, json};

/// 要用的工具。
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Tool {
    /// 项目没有自己的环境时用的 Python。
    Python,
    /// R，不是 arf、radian 这样的控制台。
    R,
    /// `latexmk`，旁边就是各种引擎。
    Latexmk,
    /// Quarto 2。
    Q2,
    /// Quarto 1。
    Quarto,
    /// Git。
    Git,
}

impl Tool {
    /// 全部，按显示的顺序。
    pub const ALL: [Tool; 6] = [Tool::Python, Tool::R, Tool::Latexmk, Tool::Q2, Tool::Quarto, Tool::Git];

    /// 程序的名字，也是记下来时用的。
    pub fn name(self) -> &'static str {
        match self {
            Tool::Python => "python",
            Tool::R => "R",
            Tool::Latexmk => "latexmk",
            Tool::Q2 => "q2",
            Tool::Quarto => "quarto",
            Tool::Git => "git",
        }
    }
}

/// 记下的一个。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Spot {
    /// 程序在哪里。
    pub path: PathBuf,
    /// 它自己说的版本；还没有问过时是空的。
    pub version: String,
    /// 用户自己指定的，重新检查时不换掉。
    pub chosen: bool,
}

/// 记下的全部。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Tools(pub BTreeMap<Tool, Spot>);

impl Tools {
    /// 从状态文件里读；看不懂的当成没有。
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

    /// 写进状态文件的样子。不是 UTF-8 的路径不记，下次再找。
    pub fn to_json(&self) -> Value {
        let spots = self.0.iter().filter_map(|(tool, spot)| {
            let value = json!({ "path": spot.path.to_str()?, "version": spot.version, "chosen": spot.chosen });
            Some((tool.name().to_owned(), value))
        });
        Value::Object(spots.collect())
    }
}

/// 现在用的，和按它算好的 `PATH`。
struct Known {
    tools: Tools,
    path: Option<OsString>,
}

static KNOWN: RwLock<Known> = RwLock::new(Known { tools: Tools(BTreeMap::new()), path: None });

/// 以后都用这些。
pub fn remember(tools: Tools) {
    let old = std::env::var_os("PATH").unwrap_or_default();
    let path = arrange(&tools, std::env::split_paths(&old).collect());
    *KNOWN.write().unwrap() = Known { tools, path };
}

/// 现在记着的。
pub fn known() -> Tools {
    KNOWN.read().unwrap().tools.clone()
}

/// 记下的这个工具在哪里。
pub fn place(tool: Tool) -> Option<PathBuf> {
    KNOWN.read().unwrap().tools.0.get(&tool).map(|spot| spot.path.clone())
}

/// 启动程序时该用的 `PATH`；和本来的一样时是 `None`。
pub fn path() -> Option<OsString> {
    KNOWN.read().unwrap().path.clone()
}

/// 按名字启动一个程序，用的是记下的那一个。
pub fn command(name: &str) -> Command {
    let mut command = Command::new(name);
    if let Some(path) = path() {
        command.env("PATH", path);
    }
    command
}

/// 本来就能找到的不动；`PATH` 里没有的放在最后，不挡住别的；`PATH` 里先找到另一个的才放到前面。
///
/// Python 和 R 跟项目有关，由项目的环境来放。
fn arrange(tools: &Tools, old: Vec<PathBuf>) -> Option<OsString> {
    let (mut front, mut back): (Vec<PathBuf>, Vec<PathBuf>) = Default::default();
    for (tool, spot) in &tools.0 {
        let Some(folder) = spot.path.parent().filter(|_| !matches!(tool, Tool::Python | Tool::R)) else { continue };
        // 只装了引擎的那一套 TeX 也会挡在前面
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

/// 这个程序是 TinyTeX 里的，也可能是指向它的链接。
pub fn is_tinytex(program: &Path) -> bool {
    let named = |path: &Path| {
        let names = path.components().filter_map(|part| part.as_os_str().to_str());
        names.into_iter().any(|name| name.trim_start_matches('.').eq_ignore_ascii_case("TinyTeX"))
    };
    named(program) || program.canonicalize().is_ok_and(|path| named(&path))
}

/// 文件夹里有这个名字的程序。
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
