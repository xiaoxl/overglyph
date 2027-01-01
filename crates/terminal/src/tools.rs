//! 找到本机的工具，记下来给所有地方用，见 [`host::tools`]。

use std::env;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use host::process::{Cancel, output};
use host::tools::{Spot, Tool, Tools, is_tinytex};

use crate::environment;
use crate::program::{Places, home, installed_r, program_in, stem, versions};

/// 问版本时最多等这么久。
const PATIENCE: Duration = Duration::from_secs(15);

/// 还在的留着，不在了的和还没有的再找。只看文件，不运行程序。
pub fn refresh(old: &Tools) -> Tools {
    let mut places = None;
    let find = |tool: Tool| {
        // 以前自动找到 TinyTeX 的，再看看有没有 TeX Live
        let settled = |spot: &&Spot| spot.chosen || tool != Tool::Latexmk || !is_tinytex(&spot.path);
        if let Some(spot) = old.0.get(&tool).filter(|spot| spot.path.is_file()).filter(settled) {
            return Some((tool, spot.clone()));
        }
        let path = locate(places.get_or_insert_with(Places::plain), tool)?;
        Some((tool, Spot { path, ..Spot::default() }))
    };
    Tools(Tool::ALL.into_iter().filter_map(find).collect())
}

/// 全部重新找一遍，并且问它们的版本。用户自己指定的，只要还在就不换。
pub fn check(old: &Tools) -> Tools {
    let chosen = old.0.iter().filter(|(_, spot)| spot.chosen).map(|(tool, spot)| (*tool, spot.clone()));
    let mut tools = refresh(&Tools(chosen.collect()));
    std::thread::scope(|scope| {
        for (tool, spot) in &mut tools.0 {
            scope.spawn(|| spot.version = version(*tool, &spot.path));
        }
    });
    tools
}

/// 用户指定了一个文件或文件夹；里面没有这个工具时是 `None`。
pub fn choose(tool: Tool, path: &Path) -> Option<Spot> {
    let right = |path: &&Path| path.is_file() && stem(path).starts_with(&tool.name().to_lowercase());
    let inside = || {
        let bins = ["", "bin", "Scripts", "bin/x64", "bin/windows", "cmd"].map(|name| path.join(name));
        bins.iter().find_map(|bin| in_folder(bin, tool))
    };
    let path = Some(path).filter(right).map(Path::to_owned).or_else(inside)?;
    let version = version(tool, &path);
    Some(Spot { path, version, chosen: true })
}

fn in_folder(folder: &Path, tool: Tool) -> Option<PathBuf> {
    let found = program_in(folder, tool.name());
    found.or_else(|| program_in(folder, "python3").filter(|_| tool == Tool::Python))
}

fn locate(places: &Places, tool: Tool) -> Option<PathBuf> {
    match tool {
        Tool::Python => environment::usual(places),
        Tool::R => places.find("R").or_else(|| program_in(&installed_r().first()?.join("bin"), "R")),
        Tool::Latexmk => {
            // 装 Quarto 时常常会顺便装一份 TinyTeX，有完整的就不用它
            let path: Vec<_> = env::var_os("PATH").iter().flat_map(env::split_paths).collect();
            prefer_full(places.find(tool.name()), path.into_iter().chain(usual(tool)))
        }
        _ => places.find(tool.name()).or_else(|| usual(tool).iter().find_map(|folder| program_in(folder, tool.name()))),
    }
}

/// `first` 是 TinyTeX 时，换成 `folders` 里的别的 TeX；没有别的就用它。
fn prefer_full(first: Option<PathBuf>, folders: impl Iterator<Item = PathBuf>) -> Option<PathBuf> {
    if first.as_ref().is_some_and(|path| !is_tinytex(path)) {
        return first;
    }
    let all: Vec<_> = folders.filter_map(|folder| program_in(&folder, Tool::Latexmk.name())).collect();
    all.iter().find(|path| !is_tinytex(path)).cloned().or(first).or_else(|| all.into_iter().next())
}

/// 不在 `PATH` 里时，一般装在哪里。
fn usual(tool: Tool) -> Vec<PathBuf> {
    let var = |name: &str| env::var_os(name).map(PathBuf::from).filter(|path| path.is_absolute());
    let (programs, own, roaming) = (var("ProgramFiles"), var("LOCALAPPDATA"), var("APPDATA"));
    let under = |base: &Option<PathBuf>, inside: &str| base.as_ref().map(|base| base.join(inside));
    let known = match tool {
        Tool::Latexmk => {
            // TeX Live 每年一个文件夹；TinyTeX 只有一份
            let live = [PathBuf::from("C:/texlive"), "/usr/local/texlive".into()];
            let years = live.iter().flat_map(|live| versions(live, "")).map(|year| year.join("bin"));
            let tiny = [under(&roaming, "TinyTeX/bin"), home().map(|home| home.join(".TinyTeX/bin"))];
            let systems = years.chain(tiny.into_iter().flatten()).flat_map(|bin| environment::folders_in(&bin));
            let miktex = "MiKTeX/miktex/bin/x64";
            let rest = [under(&own, &format!("Programs/{miktex}")), under(&programs, miktex)];
            let rest = rest.into_iter().flatten().chain(["/Library/TeX/texbin".into()]);
            return systems.chain(rest).collect();
        }
        Tool::Quarto => vec![
            under(&own, "Programs/Quarto/bin"),
            under(&programs, "Quarto/bin"),
            Some("/opt/quarto/bin".into()),
            Some("/Applications/quarto/bin".into()),
        ],
        Tool::Git => vec![under(&programs, "Git/cmd"), under(&own, "Programs/Git/cmd")],
        Tool::Q2 | Tool::Python | Tool::R => vec![],
    };
    known.into_iter().flatten().collect()
}

/// 运行它，问是什么版本。
fn version(tool: Tool, path: &Path) -> String {
    // 用的是哪一套 TeX，引擎说得比 latexmk 清楚
    let engine = path.parent().filter(|_| tool == Tool::Latexmk).and_then(|folder| program_in(folder, "lualatex"));
    let mut ask = Command::new(engine.as_deref().unwrap_or(path));
    ask.arg("--version");
    let cancel = Cancel::default();
    let (done, wait) = std::sync::mpsc::channel::<()>();
    let said = std::thread::scope(|scope| {
        let cancel = &cancel;
        scope.spawn(move || {
            if wait.recv_timeout(PATIENCE) == Err(std::sync::mpsc::RecvTimeoutError::Timeout) {
                cancel.cancel();
            }
        });
        let said = output(ask, &[], cancel);
        drop(done);
        said
    });
    let Ok(said) = said else { return String::new() };
    let text = [said.out, said.err].concat();
    let text = String::from_utf8_lossy(&text);
    short(text.lines().find(|line| !line.trim().is_empty()).unwrap_or_default())
}

/// 只留版本，去掉前面的名字和后面的说明。
fn short(line: &str) -> String {
    // `This is LuaHBTeX, Version 1.24.0 (TeX Live 2026)`
    if let Some((_, live)) = line.split_once('(').filter(|_| line.starts_with("This is")) {
        return live.split(')').next().unwrap_or_default().chars().take(40).collect();
    }
    let word = line.split_whitespace().find(|word| word.starts_with(|c: char| c.is_ascii_digit()));
    word.unwrap_or(line.trim()).chars().take(40).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::program::tests::put;

    #[test]
    fn shortens_what_programs_say() {
        for (said, want) in [
            ("Python 3.13.18", "3.13.18"),
            ("R version 4.6.2 (2026-06-24) -- \"x\"", "4.6.2"),
            ("This is LuaHBTeX, Version 1.24.0 (TeX Live 2026/Debian)", "TeX Live 2026/Debian"),
            ("git version 2.50.1.windows.1", "2.50.1.windows.1"),
            ("1.9.36", "1.9.36"),
        ] {
            assert_eq!(short(said), want);
        }
    }

    #[test]
    fn prefers_tex_live_to_tinytex() {
        let dir = tempfile::tempdir().unwrap();
        let end = if cfg!(windows) { ".exe" } else { "" };
        let [tiny, live] = ["TinyTeX/bin", "texlive/2026/bin"].map(|folder| dir.path().join(folder));
        let latexmk = |folder: &Path| folder.join(format!("latexmk{end}"));
        put(&latexmk(&tiny));
        let find = |first: Option<&Path>| prefer_full(first.map(latexmk), [tiny.clone(), live.clone()].into_iter());
        assert_eq!(find(Some(&tiny)), Some(latexmk(&tiny)), "只有它");
        assert_eq!(find(None), Some(latexmk(&tiny)));
        put(&latexmk(&live));
        for first in [Some(&*tiny), Some(&*live), None] {
            assert_eq!(find(first), Some(latexmk(&live)));
        }
    }

    #[test]
    fn keeps_what_is_there_and_finds_the_rest() {
        let dir = tempfile::tempdir().unwrap();
        let end = if cfg!(windows) { ".exe" } else { "" };
        let git = dir.path().join(format!("Git/cmd/git{end}"));
        put(&git);
        let spot = Spot { path: git.clone(), version: "1".into(), chosen: false };
        let gone = Spot { path: dir.path().join("gone"), ..Spot::default() };
        let old = Tools([(Tool::Git, spot.clone()), (Tool::Quarto, gone.clone())].into());
        let new = refresh(&old);
        assert_eq!(new.0.get(&Tool::Git), Some(&spot));
        assert_ne!(new.0.get(&Tool::Quarto), Some(&gone));
        // 用户给的可以是文件，也可以是装它的文件夹
        assert_eq!(choose(Tool::Git, &dir.path().join("Git")).unwrap().path, git);
        assert_eq!(choose(Tool::Git, &git).unwrap().path, git);
        assert_eq!(choose(Tool::Quarto, &git), None);
    }
}
