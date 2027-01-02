//! Finds the local tools and records them for use everywhere, see [`host::tools`].

use std::collections::{BTreeMap, HashSet};
use std::env;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use consoles::environment;
use consoles::places::{Places, home, installed_r, program_in, stem, versions};
use host::process::{Cancel, output};
use host::tools::{Spot, Tool, Tools, is_tinytex};

/// The longest to wait when asking for a version.
const PATIENCE: Duration = Duration::from_secs(15);

/// Makes the consoles and environments come from the recorded tools too. Call it once, before looking for any.
pub fn use_everywhere() {
    consoles::places::look_in(consoles::places::Remembered {
        path: host::tools::path,
        python: || host::tools::place(Tool::Python),
        r: || host::tools::place(Tool::R),
    });
}

/// Keeps the tools that still exist and looks again for those that are gone or were never found. It only looks at files
/// and runs no programs.
pub fn refresh(old: &Tools) -> Tools {
    let mut places = None;
    let find = |tool: Tool| {
        // If TinyTeX was found automatically before, check again whether there is a TeX Live
        let settled = |spot: &&Spot| spot.chosen || tool != Tool::Latexmk || !is_tinytex(&spot.path);
        if let Some(spot) = old.0.get(&tool).filter(|spot| spot.path.is_file()).filter(settled) {
            return Some((tool, spot.clone()));
        }
        let path = locate(places.get_or_insert_with(Places::plain), tool)?;
        Some((tool, Spot { path, ..Spot::default() }))
    };
    Tools(Tool::ALL.into_iter().filter_map(find).collect())
}

/// Looks for everything again and asks for the versions. What the user chose is not replaced as long as it still
/// exists.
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

/// The most installations of one tool to list.
const MANY: usize = 12;

/// Every installation of each tool, as far as `PATH` and the usual places go; doesn't search the disk and runs no
/// programs.
pub fn installed(known: &Tools) -> BTreeMap<Tool, Vec<PathBuf>> {
    let places = Places::plain();
    let all = |tool: Tool| {
        let listed = places.folders.iter().filter_map(|folder| in_folder(folder, tool));
        let rest: Vec<_> = match tool {
            Tool::Python => environment::installed(&places),
            Tool::R => installed_r().iter().filter_map(|home| program_in(&home.join("bin"), "R")).collect(),
            _ => usual(tool).iter().filter_map(|folder| program_in(folder, tool.name())).collect(),
        };
        // The same one is often reachable in several ways; the one in use stays
        let used = known.0.get(&tool).map(|spot| spot.path.clone()).filter(|path| path.is_file());
        let mut seen = HashSet::new();
        let new = used.into_iter().chain(listed).chain(rest).filter(|path| seen.insert(whole(tool, path)));
        (tool, new.take(MANY).collect())
    };
    Tool::ALL.into_iter().map(all).collect()
}

/// What tells one installation from another. R and Git for Windows come with the same program in several folders.
fn whole(tool: Tool, path: &Path) -> PathBuf {
    let real = path.canonicalize().unwrap_or_else(|_| path.to_owned());
    if !matches!(tool, Tool::R | Tool::Git) {
        return real;
    }
    let inner = ["bin", "x64", "i386", "cmd", "usr", "mingw64", "ucrt64", "clangarm64"];
    let inside = |folder: &&Path| {
        let name = folder.file_name().and_then(|name| name.to_str());
        name.is_some_and(|name| inner.iter().any(|inner| name.eq_ignore_ascii_case(inner)))
    };
    let folder = real.parent().and_then(|folder| folder.ancestors().find(|folder| !inside(folder)));
    folder.map_or_else(|| real.clone(), Path::to_owned)
}

/// Asks all of them for their versions, each at the same time.
pub fn versions_of(installed: &BTreeMap<Tool, Vec<PathBuf>>) -> BTreeMap<PathBuf, String> {
    let all: Vec<_> = installed.iter().flat_map(|(tool, paths)| paths.iter().map(|path| (*tool, path))).collect();
    std::thread::scope(|scope| {
        let asked: Vec<_> =
            all.into_iter().map(|(tool, path)| (path.clone(), scope.spawn(move || version(tool, path)))).collect();
        asked.into_iter().map(|(path, said)| (path, said.join().unwrap_or_default())).collect()
    })
}

/// Goes back to finding this tool automatically.
pub fn forget(old: &Tools, tool: Tool) -> Tools {
    let mut tools = old.clone();
    tools.0.remove(&tool);
    refresh(&tools)
}

/// The user chose a file or folder; `None` if it doesn't contain this tool.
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
            // Installing Quarto often installs a TinyTeX along with it; don't use that if there is a full TeX
            let path: Vec<_> = env::var_os("PATH").iter().flat_map(env::split_paths).collect();
            prefer_full(places.find(tool.name()), path.into_iter().chain(usual(tool)))
        }
        _ => places.find(tool.name()).or_else(|| usual(tool).iter().find_map(|folder| program_in(folder, tool.name()))),
    }
}

/// If `first` is TinyTeX, replaces it with another TeX from `folders`; if there is no other, uses it.
fn prefer_full(first: Option<PathBuf>, folders: impl Iterator<Item = PathBuf>) -> Option<PathBuf> {
    if first.as_ref().is_some_and(|path| !is_tinytex(path)) {
        return first;
    }
    let all: Vec<_> = folders.filter_map(|folder| program_in(&folder, Tool::Latexmk.name())).collect();
    all.iter().find(|path| !is_tinytex(path)).cloned().or(first).or_else(|| all.into_iter().next())
}

/// Where it is usually installed when not on `PATH`.
fn usual(tool: Tool) -> Vec<PathBuf> {
    let var = |name: &str| env::var_os(name).map(PathBuf::from).filter(|path| path.is_absolute());
    let (programs, own, roaming) = (var("ProgramFiles"), var("LOCALAPPDATA"), var("APPDATA"));
    let under = |base: &Option<PathBuf>, inside: &str| base.as_ref().map(|base| base.join(inside));
    let known = match tool {
        Tool::Latexmk => {
            // TeX Live has one folder per year; there is only one TinyTeX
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
        Tool::Pandoc => vec![under(&own, "Pandoc"), under(&programs, "Pandoc")],
        Tool::Git => vec![under(&programs, "Git/cmd"), under(&own, "Programs/Git/cmd")],
        Tool::Q2 | Tool::Python | Tool::R => vec![],
    };
    known.into_iter().flatten().collect()
}

/// Runs it to ask for its version.
fn version(tool: Tool, path: &Path) -> String {
    // The engine says more clearly than latexmk which TeX is in use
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

/// Keeps only the version, without the name before it and the notes after it.
fn short(line: &str) -> String {
    // `This is LuaHBTeX, Version 1.24.0 (TeX Live 2026)`
    if let Some((_, live)) = line.split_once('(').filter(|_| line.starts_with("This is")) {
        return live.split(')').next().unwrap_or_default().chars().take(40).collect();
    }
    let mut words = line.split_whitespace().filter(|word| word.starts_with(|c: char| c.is_ascii_digit()));
    let word = words.clone().find(|word| word.contains('.')).or_else(|| words.next());
    word.unwrap_or(line.trim()).chars().take(40).collect()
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

    #[test]
    fn shortens_what_programs_say() {
        for (said, want) in [
            ("Python 3.13.18", "3.13.18"),
            ("R version 4.6.2 (2026-06-24) -- \"x\"", "4.6.2"),
            ("This is LuaHBTeX, Version 1.24.0 (TeX Live 2026/Debian)", "TeX Live 2026/Debian"),
            ("git version 2.50.1.windows.1", "2.50.1.windows.1"),
            ("q2 (quarto 2) 2.0.56", "2.0.56"),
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
        // The user may give either the file or the folder where it is installed
        assert_eq!(choose(Tool::Git, &dir.path().join("Git")).unwrap().path, git);
        assert_eq!(choose(Tool::Git, &git).unwrap().path, git);
        assert_eq!(choose(Tool::Quarto, &git), None);
        let chosen = Tools([(Tool::Git, Spot { chosen: true, ..spot })].into());
        assert!(forget(&chosen, Tool::Git).0.get(&Tool::Git).is_none_or(|spot| !spot.chosen && spot.path != git));
    }

    #[test]
    fn lists_each_installation_once() {
        let all = installed(&Tools::default());
        for (tool, paths) in &all {
            let real: HashSet<_> = paths.iter().map(|path| path.canonicalize().unwrap()).collect();
            assert_eq!(real.len(), paths.len(), "{tool:?} {paths:?}");
        }
        let whole = |tool, path: &str| super::whole(tool, Path::new(path));
        assert_eq!(whole(Tool::Git, "/a/Git/cmd/git.exe"), whole(Tool::Git, "/a/Git/ucrt64/bin/git.exe"));
        assert_eq!(whole(Tool::R, "/a/R-4.6.2/bin/x64/R.exe"), whole(Tool::R, "/a/R-4.6.2/bin/R.exe"));
        assert_ne!(whole(Tool::R, "/a/R-4.6.2/bin/R.exe"), whole(Tool::R, "/a/R-4.5.0/bin/R.exe"));
        let git = &all[&Tool::Git];
        let one = BTreeMap::from([(Tool::Git, git.clone())]);
        assert_eq!(versions_of(&one).len(), git.len());
    }
}
