//! Runs the installed `latexmk`.

use std::collections::HashSet;
use std::io;
use std::path::{Component, Path, PathBuf};

use host::process::{self, Cancel};
use host::tools;

use crate::log::{self, Level, Problem};
use crate::{Engine, Job, Output};

/// Could not build.
#[derive(Debug)]
pub enum Failure {
    /// `latexmk` is not installed.
    NoLatexmk,
    /// MiKTeX's `latexmk` needs Perl.
    NoPerl,
    /// Cancelled.
    Cancelled,
    /// Any other reason.
    Io(io::Error),
}

/// Does a full build, until finished.
///
/// `again`: the last one had errors. `latexmk` only looks at modification times to the second, so if the fix comes
/// right away and the length is the same, it thinks nothing changed. This forces it to typeset again.
pub fn run(job: &Job, again: bool, cancel: &Cancel) -> Result<Output, Failure> {
    let main = job.main.as_path();
    let (Some(dir), Some(name)) = (main.parent(), main.file_name()) else {
        return Err(Failure::Io(io::ErrorKind::InvalidInput.into()));
    };
    let mut command = tools::command("latexmk");
    command.args(job.engine.map(|engine| match engine {
        Engine::LuaLatex => "-lualatex",
        Engine::XeLatex => "-xelatex",
        Engine::PdfLatex => "-pdf",
    }));
    if again {
        command.arg("-g");
    }
    // If the project itself says where things go, follow that
    let own = settings(main).lines().any(|l| ["$out_dir", "$aux_dir"].iter().any(|v| l.trim_start().starts_with(v)));
    if !own {
        make_folders(main, &dir.join(&job.out)).map_err(Failure::Io)?;
        command.arg(format!("-outdir={}", job.out));
    }
    command
        .args(["-synctex=1", "-interaction=nonstopmode", "-file-line-error", "-pvc-", "-pv-"])
        // A file name starting with - must not be taken for an option
        .arg(Path::new(".").join(name))
        .current_dir(dir)
        // By default the log wraps at 79 columns, which cuts paths and messages apart
        .env("max_print_line", "2000");
    let console = process::run_paced(command, cancel).map_err(|e| match e {
        process::Failure::NotFound => Failure::NoLatexmk,
        process::Failure::Cancelled => Failure::Cancelled,
        process::Failure::Io(e) => Failure::Io(e),
    })?;
    let (ok, console) = (console.0, String::from_utf8_lossy(&console.1).into_owned());
    if console.contains("script engine") && console.contains("perl") {
        return Err(Failure::NoPerl);
    }

    let existing = |path: PathBuf| Some(path).filter(|p| p.is_file());
    let named = |before: &str, after: &[char]| {
        let from = console.rfind(before)? + before.len();
        let name = console[from..].lines().next()?.split(after).next()?;
        existing(crate::tidy(dir, name))
    };
    // On Windows LuaLaTeX only writes `main.pdf` in the log and doesn't say it is in `out`; an old PDF next to the main
    // file would be mistaken for it. So look first in the place we chose ourselves
    let pdf = existing(dir.join(&job.out).join(name).with_extension("pdf"))
        .filter(|_| !own)
        .or_else(|| named("All targets (", &[')', ',']))
        .or_else(|| named("Log file says output to '", &['\'']))
        .or_else(|| existing(main.with_extension("pdf")));
    let log = named("Getting log file '", &['\''])
        .or_else(|| existing(pdf.as_ref()?.with_extension("log")))
        .or_else(|| existing(main.with_extension("log")));
    let text = log.as_ref().and_then(|log| std::fs::read(log).ok()).unwrap_or_default();
    let mut problems = log::parse(&String::from_utf8_lossy(&text), main);
    if !ok && !problems.iter().any(|p| p.level == Level::Error) {
        // The log doesn't show the reason, for example when the bibliography program failed or TeX couldn't start
        let message = reason(&console);
        problems.insert(0, Problem { level: Level::Error, message, file: None, line: None });
    }
    Ok(Output { ok, last: true, pdf, log, problems, why: None })
}

/// The `latexmk` settings next to the main file; empty if there are none.
pub fn settings(main: &Path) -> String {
    let read = |name: &&str| std::fs::read(main.with_file_name(name)).ok();
    let texts = [".latexmkrc", "latexmkrc"].iter().filter_map(read);
    texts.map(|text| String::from_utf8_lossy(&text).into_owned()).collect::<Vec<_>>().join("\n")
}

/// `latexmk` has no settings of its own. If it does, we don't know what it will do, so it has to do the build.
pub(crate) fn is_plain(job: &Job) -> bool {
    job.engine.is_some() && setting_files(&job.main).is_empty()
}

/// The `latexmk` settings that apply: those next to the main file and the user's own.
pub fn setting_files(main: &Path) -> Vec<PathBuf> {
    let home = ["HOME", "USERPROFILE"].iter().filter_map(std::env::var_os).map(PathBuf::from);
    let config = std::env::var_os("XDG_CONFIG_HOME").map(PathBuf::from);
    let places = home
        .flat_map(|home| [home.join(".latexmkrc"), home.join(".config/latexmk/latexmkrc")])
        .chain(config.map(|config| config.join("latexmk/latexmkrc")));
    let own = [".latexmkrc", "latexmkrc"].map(|name| main.with_file_name(name));
    let full = |place: &PathBuf| std::fs::read(place).is_ok_and(|text| !text.trim_ascii().is_empty());
    own.into_iter().chain(places).filter(full).collect()
}

/// The sources `main` reads, including itself; follows `\input` and `\include` level by level.
pub fn sources(main: &Path) -> HashSet<PathBuf> {
    let mut seen = HashSet::new();
    walk(main, |_, _| Ok(()), &mut seen).ok();
    seen
}

/// `\include{ch/one}` writes `out/ch/one.aux`, but neither TeX nor `latexmk` creates `out/ch`, so create it first.
fn make_folders(main: &Path, out: &Path) -> io::Result<()> {
    std::fs::create_dir_all(out)?;
    let make = |command: &str, path: &Path| match path.parent() {
        Some(folder)
            if command == "include"
                && folder.components().all(|c| matches!(c, Component::Normal(_) | Component::CurDir)) =>
        {
            std::fs::create_dir_all(out.join(folder))
        }
        _ => Ok(()),
    };
    walk(main, make, &mut HashSet::new())
}

/// Starting from the main file, reports every `\input` and `\include` to `each`; files already read go in `seen`.
fn walk(
    main: &Path,
    mut each: impl FnMut(&str, &Path) -> io::Result<()>,
    seen: &mut HashSet<PathBuf>,
) -> io::Result<()> {
    let dir = main.parent().unwrap_or(Path::new(""));
    let mut next = vec![main.to_owned()];
    while let Some(file) = next.pop() {
        if !seen.insert(file.clone()) {
            continue;
        }
        // If it can't be read, TeX reports that itself during the build
        let Ok(text) = std::fs::read(&file) else { continue };
        for (command, name) in inputs(&String::from_utf8_lossy(&text)) {
            let path = Path::new(&name);
            each(command, path)?;
            let path = crate::tidy(dir, &name);
            next.push(if path.extension().is_some_and(|x| x == "tex") {
                path
            } else {
                let mut name = path.into_os_string();
                name.push(".tex");
                name.into()
            });
        }
    }
    Ok(())
}

/// The `\include{…}` and `\input{…}` in the text, ignoring comments.
fn inputs(text: &str) -> impl Iterator<Item = (&str, String)> {
    text.lines().flat_map(|line| {
        let end = line.match_indices('%').find(|(i, _)| !line[..*i].ends_with('\\')).map_or(line.len(), |(i, _)| i);
        line[..end].split('\\').filter_map(|part| {
            let (command, rest) = part.split_once('{')?;
            let command = command.trim_end();
            let name = rest.split_once('}')?.0.trim().trim_matches('"');
            (matches!(command, "include" | "input") && !name.is_empty()).then(|| (command, name.to_owned()))
        })
    })
}

/// Finds what the failed step said in `latexmk`'s output.
fn reason(console: &str) -> String {
    let summary = console.rsplit_once("Collected error summary").map_or(console, |(_, rest)| rest);
    let failed = summary.lines().skip(1).find_map(|line| line.trim().split_once(':')).map(|(rule, _)| rule);
    let said = failed.and_then(|rule| {
        let step = &console[console.rfind(&format!("applying rule '{rule}'"))?..];
        // From after the command line until latexmk itself speaks again
        let (_, said) = step.split_once("\nRunning '")?.1.split_once('\n')?;
        said.split("\nLatexmk:").next()
    });
    let last = |text: &str| {
        let lines: Vec<_> = text.lines().filter(|l| !l.trim_matches(['-', ' ', '\r']).is_empty()).collect();
        lines[lines.len().saturating_sub(6)..].join("\n")
    };
    said.map(last).filter(|said| !said.is_empty()).unwrap_or_else(|| last(console))
}

#[cfg(test)]
mod tests {
    use super::{inputs, reason};

    #[test]
    fn finds_included_files() {
        let text = "\\include{ch/one} % \\include{no}\n50\\% \\input {b.tex}\\includegraphics{x}\\include{\n";
        let found: Vec<_> = inputs(text).collect();
        assert_eq!(found, [("include", "ch/one".to_owned()), ("input", "b.tex".to_owned())]);
    }

    #[test]
    fn tells_why_a_step_failed() {
        let console = "Latexmk: applying rule 'lualatex'...\n------------\nRunning 'lualatex \"main.tex\"'\n------------\n\
            Unable to read locale data. Exiting now.\nLatexmk: No log file was found.\n\
            Collected error summary (may duplicate other messages):\n  lualatex: gave a non-zero error code\n";
        assert_eq!(reason(console), "Unable to read locale data. Exiting now.");
        assert_eq!(reason("one\n\ntwo\n"), "one\ntwo", "看不懂时给最后几行");
    }
}
