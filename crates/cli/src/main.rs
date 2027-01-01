//! Overglyph on the command line. For now it shows the tools, the same way as the settings page does.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use host::tools::{self, STATE, Tool, Tools};
use i18n::{Lang, Msg, fill, t};
use overglyph_core::config;
use overglyph_core::settings::{FILE, Interface, Quarto, Settings};
use overglyph_terminal::environment::{Chosen, Environment};
use overglyph_terminal::program::{self, Kind, Wanted};
use overglyph_terminal::tools as finder;
use serde_json::{Value, json};

/// Everything there is to show.
struct Report {
    known: Tools,
    installed: BTreeMap<Tool, Vec<PathBuf>>,
    versions: BTreeMap<PathBuf, String>,
    quarto: Quarto,
    /// What the folder uses: the name and where it is.
    folder: PathBuf,
    used: Vec<(String, PathBuf)>,
    missing: Vec<String>,
}

fn main() -> ExitCode {
    // What the app recorded; this only reads it
    let dirs = host::dirs::app_dirs();
    let read = |path: Option<PathBuf>| path.and_then(|path| std::fs::read_to_string(path).ok()).unwrap_or_default();
    let settings = Settings::default().read(&read(dirs.as_ref().map(|dirs| dirs.config.join(FILE)))).0;
    i18n::set_lang(match settings.language {
        Interface::Zh => Lang::Zh,
        Interface::En => Lang::En,
        Interface::Auto => sys_locale::get_locale().map_or(Lang::Zh, |l| Lang::from_code(&l)),
    });
    let args: Vec<String> = std::env::args().skip(1).collect();
    let as_json = args.iter().any(|arg| arg == "--json");
    let words: Vec<_> = args.iter().map(String::as_str).filter(|arg| *arg != "--json").collect();
    let folder = match *words {
        ["tools"] => PathBuf::from("."),
        ["tools", folder] if !folder.starts_with('-') => PathBuf::from(folder),
        [] | ["help" | "-h" | "--help"] => {
            println!("{}", t(Msg::CliHelp));
            return ExitCode::SUCCESS;
        }
        _ => {
            eprintln!("{}", t(Msg::CliHelp));
            return ExitCode::FAILURE;
        }
    };
    let Some(folder) = std::path::absolute(&folder).ok().filter(|folder| folder.is_dir()) else {
        eprintln!("{}", fill(t(Msg::CliNoFolder), &[("name", &folder.display())]));
        return ExitCode::FAILURE;
    };
    let state: Value =
        serde_json::from_str(&read(dirs.map(|dirs| dirs.data.join(host::dirs::STATE)))).unwrap_or_default();
    let report = look(Tools::from_json(&state[STATE]), &settings, folder);
    if as_json {
        println!("{:#}", to_json(&report))
    } else {
        print!("{}", to_text(&report))
    }
    ExitCode::SUCCESS
}

fn look(known: Tools, settings: &Settings, folder: PathBuf) -> Report {
    let known = finder::refresh(&known);
    tools::remember(known.clone());
    let mut installed = finder::installed();
    for (tool, spot) in &known.0 {
        // The user may have pointed at one anywhere
        let list = installed.entry(*tool).or_default();
        if !list.contains(&spot.path) {
            list.insert(0, spot.path.clone());
        }
    }
    let versions = finder::versions_of(&installed);
    let own = config::read(&folder).unwrap_or_default();
    let wanted = Wanted { r: settings.r.clone(), python: settings.python.clone() };
    let environment = Environment::find(Some(&folder), &Chosen { python: own.python, r: own.r }, &wanted);
    let programs = program::find(&environment, &wanted).into_iter().filter(|program| program.kind != Kind::Shell);
    let used = programs.map(|program| (program.name, program.path)).collect();
    Report { known, installed, versions, quarto: settings.quarto, folder, used, missing: environment.missing }
}

impl Report {
    fn uses(&self, tool: Tool, path: &Path) -> bool {
        self.known.0.get(&tool).is_some_and(|spot| spot.path == path)
    }

    fn version(&self, path: &Path) -> &str {
        self.versions.get(path).map_or("", String::as_str)
    }
}

fn to_text(report: &Report) -> String {
    let mut text = String::new();
    for tool in Tool::ALL {
        text += &format!("{}\n", tool.label());
        let paths = report.installed.get(&tool).map_or(&[][..], Vec::as_slice);
        for path in paths {
            let mark = if report.uses(tool, path) { '*' } else { ' ' };
            text += &format!("  {mark} {:<24} {}\n", report.version(path), path.display());
        }
        if paths.is_empty() {
            text += &format!("    {}\n", t(Msg::ToolsMissing));
        }
    }
    let quarto = match report.quarto {
        Quarto::Auto => Msg::ChoiceQuartoAuto,
        Quarto::Q2 => Msg::ChoiceQuartoQ2,
        Quarto::Quarto1 => Msg::ChoiceQuartoQuarto1,
    };
    text += &format!("\n{}{}\n", t(Msg::CliQuarto), t(quarto));
    text += &format!("{}\n", fill(t(Msg::CliFolder), &[("name", &report.folder.display())]));
    for (name, path) in &report.used {
        text += &format!("    {name:<24} {}\n", path.display());
    }
    for kind in ["Python", "R"] {
        if !report.used.iter().any(|(name, _)| name.starts_with(kind)) {
            text += &format!("    {kind:<24} {}\n", t(Msg::ToolsMissing));
        }
    }
    for name in &report.missing {
        text += &format!("    {}\n", fill(t(Msg::EnvironmentLost), &[("name", name)]));
    }
    text += &format!("\n{}\n", t(Msg::CliNote));
    text
}

fn to_json(report: &Report) -> Value {
    let tools = report.installed.iter().map(|(tool, paths)| {
        let one =
            |path: &PathBuf| json!({ "path": path, "version": report.version(path), "used": report.uses(*tool, path) });
        (tool.name().to_owned(), paths.iter().map(one).collect())
    });
    let used = report.used.iter().map(|(name, path)| json!({ "name": name, "path": path }));
    let quarto = match report.quarto {
        Quarto::Auto => "auto",
        Quarto::Q2 => "q2",
        Quarto::Quarto1 => "quarto1",
    };
    json!({
        "tools": Value::Object(tools.collect()),
        "quarto": quarto,
        "folder": report.folder,
        "used": used.collect::<Vec<_>>(),
        "missing": report.missing,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shows_what_is_there_and_what_is_not() {
        let dir = tempfile::tempdir().unwrap();
        let (python, git) = (dir.path().join("python"), dir.path().join("git"));
        let report = Report {
            known: Tools([(Tool::Python, tools::Spot { path: python.clone(), ..Default::default() })].into()),
            installed: [(Tool::Python, vec![git.clone(), python.clone()])].into(),
            versions: [(python.clone(), "3.14".to_owned())].into(),
            quarto: Quarto::Q2,
            folder: dir.path().to_owned(),
            used: vec![("Python (.venv)".into(), python.clone())],
            missing: vec![],
        };
        let text = to_text(&report);
        assert!(text.contains(&format!("  * {:<24} {}\n", "3.14", python.display())), "{text}");
        assert!(text.contains(&format!("    {:<24} {}\n", "", git.display())), "{text}");
        assert!(text.contains(&format!("    {:<24} {}\n", "R", t(Msg::ToolsMissing))), "{text}");
        let all = to_json(&report);
        assert_eq!((&all["tools"]["python"][1]["used"], &all["quarto"]), (&json!(true), &json!("q2")));
    }
}
