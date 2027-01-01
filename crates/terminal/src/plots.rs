//! Plots drawn in the console: a small script added at startup makes R and Python save plots as files, which are picked
//! up here.

use std::collections::BTreeMap;
use std::io;
use std::path::PathBuf;

use tempfile::TempDir;

use crate::program::{Kind, Program};

/// A plot. Receiving the same `number` again means it was updated.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Plot {
    /// Which plot of the console it is.
    pub number: u32,
    /// The PNG data.
    pub png: Vec<u8>,
}

/// The temporary folder for a console's plots, deleted when no longer needed.
pub struct Plots {
    folder: TempDir,
}

impl Plots {
    /// Makes this console save its plots for us; shells have no plots.
    pub fn attach(program: &mut Program) -> io::Result<Option<Plots>> {
        let (var, own, name, script) = match program.kind {
            Kind::Shell => return Ok(None),
            Kind::R => ("R_PROFILE_USER", "OVERGLYPH_R_PROFILE", "start.R", include_str!("plots/start.R")),
            Kind::Python => ("PYTHONSTARTUP", "OVERGLYPH_PYTHONSTARTUP", "start.py", include_str!("plots/start.py")),
        };
        let folder = tempfile::Builder::new().prefix("overglyph-").tempdir()?;
        let path = folder.path().join(name);
        std::fs::write(&path, script)?;
        let slashes = |path: PathBuf| path.to_string_lossy().replace('\\', "/");
        // Our script goes on to run the user's own startup file
        let before = program.env.insert(var.into(), slashes(path)).or_else(|| std::env::var(var).ok());
        program.env.insert(own.into(), before.unwrap_or_default());
        program.env.insert("OVERGLYPH_PLOTS".into(), slashes(folder.path().to_owned()));
        Ok(Some(Plots { folder }))
    }

    /// The folder for the plots.
    pub fn folder(&self) -> PathBuf {
        self.folder.path().to_owned()
    }
}

/// Takes the new plots, in order; if one was updated several times, only the last version is returned.
pub fn take(folder: &std::path::Path) -> Vec<Plot> {
    let mut found: BTreeMap<u32, Vec<(u32, PathBuf)>> = BTreeMap::new();
    for entry in std::fs::read_dir(folder).into_iter().flatten().flatten() {
        let path = entry.path();
        if path.extension().is_none_or(|extension| extension != "png") {
            continue;
        }
        let name = path.file_stem().unwrap_or_default().to_string_lossy().into_owned();
        let numbers = name.split_once('-').and_then(|(plot, time)| Some((plot.parse().ok()?, time.parse().ok()?)));
        if let Some((number, time)) = numbers {
            found.entry(number).or_default().push((time, path));
        }
    }
    let plots = found.into_iter().filter_map(|(number, mut times)| {
        times.sort();
        let png = times.last().and_then(|(_, path)| std::fs::read(path).ok());
        for (_, path) in times {
            let _ = std::fs::remove_file(path);
        }
        Some(Plot { number, png: png? })
    });
    plots.collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn takes_the_latest_of_each_plot() {
        let dir = tempfile::tempdir().unwrap();
        for name in ["000002-000001.png", "000001-000002.png", "000001-000010.png", "000003-000001.tmp", "start.R"] {
            std::fs::write(dir.path().join(name), name).unwrap();
        }
        let plot = |number, name: &str| Plot { number, png: name.into() };
        assert_eq!(take(dir.path()), [plot(1, "000001-000010.png"), plot(2, "000002-000001.png")]);
        assert_eq!(take(dir.path()), []);
        assert!(dir.path().join("start.R").is_file(), "别的文件不动");
    }

    #[test]
    fn keeps_the_users_own_startup_file() {
        let mut program = Program::new(Kind::Python, "Python", "python".into(), &[]);
        program.env.insert("PYTHONSTARTUP".into(), "mine.py".into());
        let plots = Plots::attach(&mut program).unwrap().unwrap();
        assert_eq!(program.env["OVERGLYPH_PYTHONSTARTUP"], "mine.py");
        assert!(std::path::Path::new(&program.env["PYTHONSTARTUP"]).is_file());
        let folder = plots.folder();
        drop(plots);
        assert!(!folder.exists());
        let mut shell = Program::new(Kind::Shell, "sh", "sh".into(), &[]);
        assert!(Plots::attach(&mut shell).unwrap().is_none());
        assert!(shell.env.is_empty());
    }
}
