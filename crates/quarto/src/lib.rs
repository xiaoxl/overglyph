//! Renders with the installed Quarto: q2 first, then Quarto 1 if q2 doesn't support the document.

mod cells;
mod draft;
pub mod engine;
pub mod jupyter;
pub mod pdf;
pub mod preview;

use std::cell::RefCell;
use std::collections::HashMap;
use std::io;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, SystemTime};

use cells::Record;
pub use draft::{Later, Live};
use engine::Typesetter;
use foliosync::quarto::project;
use foliosync::synctex::SyncTex;
use host::process::{self, Cancel};
use host::tools;
use overglyph_tex::log::{Level, Problem};
use overglyph_tex::quicktex::notes::note;
use serde_json::Value;

/// Formats the result may have, looked for in this order.
const FORMATS: [&str; 6] = ["html", "pdf", "docx", "pptx", "epub", "typ"];

/// Which Quarto was used.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tool {
    /// Quarto 2.
    Q2,
    /// Quarto 1.
    Quarto1,
}

/// The result of a render.
#[derive(Debug)]
pub struct Output {
    /// Whether it succeeded.
    pub ok: bool,
    /// Which one was used.
    pub tool: Tool,
    /// The generated file.
    pub result: Option<PathBuf>,
    /// Errors and warnings.
    pub problems: Vec<Problem>,
    /// The mapping between the PDF and the `.qmd`.
    pub sync: Option<SyncTex>,
    /// The document's Python was not run, because the Python in use has no Jupyter.
    pub no_jupyter: bool,
    /// No code was run; the previous output was used.
    pub reused: bool,
}

/// How to run.
pub struct Setup<'a> {
    /// Run the code in the document.
    pub execute: bool,
    /// Extra environment variables.
    pub vars: &'a Vars,
    /// Typesets the PDF with a standby engine; without one, Quarto typesets it itself.
    pub typesetter: Option<&'a mut Typesetter>,
}

/// Could not render.
#[derive(Debug)]
pub enum Failure {
    /// Neither is installed.
    NoQuarto,
    /// Cancelled.
    Cancelled,
    /// Rendering the PDF would overwrite this hand-written `.tex`, so it was not done.
    Overwrites(PathBuf),
    /// Any other reason.
    Io(io::Error),
}

/// The program said Jupyter is missing.
pub fn needs_jupyter(console: &str) -> bool {
    [
        "Engine 'jupyter' is registered but its runtime is not available",
        "Jupyter is not available in this Python",
        // Quarto 1 says this on Windows when it did find Python, just without Jupyter in it
        "Unable to locate an installed version of Python 3",
    ]
    .iter()
    .any(|text| console.contains(text))
}

/// Extra environment variables for starting Quarto, so that it uses the project's Python and R.
pub type Vars = HashMap<String, String>;

/// Which Quarto to use travels with the environment variables, since everything that starts Quarto has those.
const PREFERRED: &str = "OVERGLYPH_QUARTO";

/// Only uses this one from now on; if `None`, q2, and Quarto 1 for what q2 can't do.
pub fn prefer(vars: &mut Vars, tool: Option<Tool>) {
    match tool {
        Some(tool) => vars.insert(PREFERRED.into(), programs(tool)[0].into()),
        None => vars.remove(PREFERRED),
    };
}

/// The only one to use, if the user settled on one.
pub fn preferred(vars: &Vars) -> Option<Tool> {
    let name = vars.get(PREFERRED)?;
    [Tool::Q2, Tool::Quarto1].into_iter().find(|tool| programs(*tool)[0] == name)
}

/// Code was just run, and the output hasn't been recorded yet.
pub(crate) struct Pending {
    input: PathBuf,
    /// The source at that time.
    text: String,
    to: String,
    vars: Vars,
    key: Value,
    /// The `.tex` produced by running the code.
    tex: Vec<u8>,
}

/// Renders a file or a whole project folder. `to` is the requested format.
pub fn run(input: &Path, to: Option<&str>, setup: Setup, cancel: &Cancel) -> Result<Output, Failure> {
    let Setup { execute, vars, mut typesetter } = setup;
    let Some(to) = to.filter(|to| pdf::is_pdf(to) && input.is_file()) else {
        let typesetter = &RefCell::new(None);
        return attempt(&Order { input, to, execute, sync: false, vars, typesetter, hook: None }, cancel);
    };
    let text = std::fs::read_to_string(input).unwrap_or_default();
    let out = engine::job(&pdf::tex_file(input, to), None).map(|job| job.folder());
    let key = out.filter(|_| execute).zip(cells::key(input, &text, to, vars));
    let (Some((out, key)), Some(typesetter)) = (key, typesetter.as_deref_mut()) else {
        return make(input, to, execute, vars, typesetter, None, cancel);
    };
    typesetter.pending = None;
    let folder = input.parent().unwrap_or(Path::new(""));
    let record = Record::load(&out).filter(|record| !typesetter.full && record.fits(&key));
    if let Some(record) = record.filter(|record| record.restore(&out, folder).is_ok()) {
        let hook = Hook::fill(&out, &record).ok();
        typesetter.record = Some(record);
        let output = make(input, to, false, vars, Some(typesetter), hook.as_ref(), cancel);
        typesetter.record = None;
        // Our filter reported a mismatch, or couldn't tell how to complete the preamble
        let wrong = |output: &Output| {
            typesetter.broken || !output.ok && output.problems.iter().any(|p| p.message.contains("overglyph: "))
        };
        match output {
            Ok(output) if !wrong(&output) && output.tool == Tool::Q2 => return Ok(Output { reused: true, ..output }),
            Err(e) => return Err(e),
            Ok(_) => {}
        }
    }
    Record::forget(&out);
    let hook = Hook::dump(&out, "dump").ok();
    let output = make(input, to, true, vars, Some(typesetter), hook.as_ref(), cancel)?;
    if let Some((_, tex)) =
        typesetter.last.take().filter(|_| output.ok && output.tool == Tool::Q2 && out.join(AFTER).is_file())
    {
        let (input, to, vars, mut key) = (input.to_owned(), to.to_owned(), vars.clone(), key);
        cells::after_run(&mut key, &input);
        typesetter.pending = Some(Pending { input, text, to, vars, key, tex });
    }
    Ok(output)
}

/// The code in this document has been run before, so rendering it now doesn't need to run it again.
pub fn remembers(input: &Path, text: &str, to: &str, vars: &Vars) -> bool {
    let known = || {
        let record = Record::load(&engine::job(&pdf::tex_file(input, to), None)?.folder())?;
        Some(record.fits(&cells::key(input, text, to, vars)?))
    };
    known().unwrap_or(false)
}

impl Typesetter {
    /// When a package is missing, q2 refuses to install it automatically because what it sees is not the TinyTeX
    /// folder. Running once more without the stand-in lets it install the package. If that fails, the same problem is
    /// not retried.
    fn should_install(&mut self, ok: bool, problems: &[Problem]) -> bool {
        let refused = |p: &&Problem| p.message.contains("automatic installation disabled");
        let missing = problems.iter().find(refused).filter(|_| !ok).map(|p| p.message.clone());
        let new = missing.is_some() && missing != self.missing;
        if ok || missing.is_some() {
            self.missing = missing;
        }
        // A filled-in document can't complete the preamble by itself; the code must be run again
        let filling = self.record.is_some();
        self.broken |= new && filling;
        if new && filling {
            self.missing = None;
        }
        new && !filling
    }

    /// If code was just run, records the output so that it needn't run next time. The user already has the result, so
    /// this can take its time.
    pub fn learn(&mut self, cancel: &Cancel) {
        if let Some(pending) = self.pending.take() {
            let mut step = "the document without its code";
            if self.learn_from(pending, &mut step, cancel).is_none() {
                note(format!("the code output cannot be reused: {step}"));
            }
        }
    }

    fn learn_from(&mut self, pending: Pending, step: &mut &str, cancel: &Cancel) -> Option<()> {
        let Pending { input, text, to, vars, key, tex } = pending;
        let out = engine::job(&pdf::tex_file(&input, &to), None)?.folder();
        let same = || std::fs::read_to_string(&input).is_ok_and(|now| now == text);
        let stop = Hook::dump(&out, "stop").ok()?;
        // It stops once the file is written, so it always fails
        make(&input, &to, false, &vars, None, Some(&stop), cancel).ok().filter(|_| same())?;
        let read = |name: &str| std::fs::read_to_string(out.join(name)).ok();
        *step = "matching the code with its output";
        let mut record = Record::new(key, &read(BEFORE)?, &read(AFTER)?, input.parent()?)?;
        if record.is_empty() {
            return None;
        }
        *step = "filling the output back in";
        let filled = self.convert(Tool::Q2, &input, &to, &vars, Some(&record), None, cancel).ok().filter(|_| same())?.1;
        *step = "the LaTeX is not the same";
        record.check(std::str::from_utf8(&tex).ok()?, std::str::from_utf8(&filled).ok()?)?;
        record.save(&out, input.parent()?).ok()
    }
}

/// Makes the PDF, and the mapping along with it.
fn make(
    input: &Path,
    to: &str,
    execute: bool,
    vars: &Vars,
    mut typesetter: Option<&mut Typesetter>,
    hook: Option<&Hook>,
    cancel: &Cancel,
) -> Result<Output, Failure> {
    let tex = pdf::tex_file(input, to);
    if let Some(typesetter) = &mut typesetter {
        typesetter.tex.clone_from(&tex);
    }
    let typesetter = &RefCell::new(typesetter);
    let before = tex.exists();
    // Quarto overwrites a `.tex` of the same name next to it, then deletes it
    if before && !pdf::generated(&tex) {
        return Err(Failure::Overwrites(tex));
    }
    let text = std::fs::read_to_string(input).unwrap_or_default();
    let sync = pdf::uses_latex(&text);
    let order = Order { input, to: Some(to), execute, sync, vars, typesetter, hook };
    let mut output = attempt(&order, cancel);
    if let Ok(made) = &output
        && typesetter.borrow_mut().as_mut().is_some_and(|typesetter| typesetter.should_install(made.ok, &made.problems))
    {
        output = attempt(&Order { typesetter: &RefCell::new(None), ..order }, cancel);
    }
    if let Some(made) = output.as_ref().ok().filter(|output| output.ok)
        && let Some(typesetter) = typesetter.borrow_mut().as_mut()
    {
        typesetter.tool = Some(made.tool);
        typesetter.compare(&text);
    }
    let output = output.map(|output| {
        let sync = if output.ok { foliosync::quarto::sync(input, &tex) } else { None };
        Output { sync, ..output }
    });
    // These two are only kept for the sake of the mapping
    let config = project(input).and_then(|(_, config)| std::fs::read_to_string(config).ok());
    let kept = [Some(text), config].into_iter().flatten().any(|text| text.contains("keep-tex: true"));
    if !before && !kept {
        let _ = std::fs::remove_file(&tex);
    }
    let _ = std::fs::remove_file(tex.with_extension("synctex.gz"));
    output
}

const BEFORE: &str = "before.json";
const AFTER: &str = "after.json";

/// Runs our filter inside Quarto.
struct Hook {
    filter: PathBuf,
    mode: &'static str,
    from: PathBuf,
    to: PathBuf,
    /// Replace the text with that of this file.
    text: Option<PathBuf>,
    /// Put the typeset output here and leave the PDF next to the document alone. Relative to the document's folder.
    aside: Option<String>,
}

impl Hook {
    fn new(out: &Path, mode: &'static str, to: &str) -> io::Result<Self> {
        std::fs::create_dir_all(out)?;
        let filter = out.join("fill.lua");
        std::fs::write(&filter, cells::FILTER)?;
        Ok(Self { filter, mode, from: out.join("filling.json"), to: out.join(to), text: None, aside: None })
    }

    /// Exports the structure. `stop`: stop after exporting, which means no code was run.
    fn dump(out: &Path, mode: &'static str) -> io::Result<Self> {
        let hook = Self::new(out, mode, if mode == "stop" { BEFORE } else { AFTER })?;
        match std::fs::remove_file(&hook.to) {
            Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e),
            _ => Ok(hook),
        }
    }

    fn fill(out: &Path, record: &Record) -> io::Result<Self> {
        let hook = Self::new(out, "fill", AFTER)?;
        std::fs::write(&hook.from, record.for_filter())?;
        Ok(hook)
    }

    fn add(&self, command: &mut Command) {
        let filter = serde_json::json!([{"path": self.filter.to_string_lossy().replace('\\', "/"), "at": "pre-ast"}]);
        command.args(["-M", &format!("filters:{filter}")]);
        command.env("OVERGLYPH_CELLS", self.mode);
        command.env("OVERGLYPH_FROM", &self.from).env("OVERGLYPH_TO", &self.to);
        match &self.text {
            Some(text) => command.env("OVERGLYPH_TEXT", text),
            None => command.env_remove("OVERGLYPH_TEXT"),
        };
    }

    fn put_aside(&self, command: &mut Command) {
        if let Some(aside) = &self.aside {
            command.args(["-M", &format!("latex-output-dir:{aside}")]);
        }
    }
}

/// What to render, and how.
struct Order<'a> {
    input: &'a Path,
    to: Option<&'a str>,
    execute: bool,
    /// Keep SyncTeX and the intermediate `.tex`.
    sync: bool,
    vars: &'a Vars,
    typesetter: &'a RefCell<Option<&'a mut Typesetter>>,
    hook: Option<&'a Hook>,
}

fn attempt(order: &Order, cancel: &Cancel) -> Result<Output, Failure> {
    let only = preferred(order.vars);
    if only == Some(Tool::Quarto1) {
        return render(Tool::Quarto1, order, cancel).map(|(output, _)| output);
    }
    match render(Tool::Q2, order, cancel) {
        // Python or R isn't installed: at least render the text, then say the code was not run
        Ok((output, console)) if order.execute && !output.ok && console.contains("runtime is not available") => {
            let mut second = attempt(&Order { execute: false, hook: None, ..*order }, cancel)?;
            let why = output.problems.into_iter().filter(|p| p.level == Level::Error);
            second.no_jupyter = output.no_jupyter;
            second.problems.extend(why.map(|p| Problem { level: Level::Warning, ..p }));
            Ok(second)
        }
        // All of these happen before any code runs, so starting over with the other one won't run the code twice
        Ok((output, console)) if only.is_none() && !output.ok && unsupported(&console) => {
            match render(Tool::Quarto1, order, cancel) {
                Ok((second, _)) if second.ok => Ok(second),
                Err(Failure::Cancelled) => Err(Failure::Cancelled),
                // q2's messages give the location, which is more useful
                _ => Ok(output),
            }
        }
        Ok((output, _)) => Ok(output),
        Err(Failure::NoQuarto) if only.is_none() => render(Tool::Quarto1, order, cancel).map(|(output, _)| output),
        Err(e) => Err(e),
    }
}

/// q2 doesn't support this document yet, or something it needs is missing.
fn unsupported(console: &str) -> bool {
    ["Parse error", "Pandoc Version Too Old", "Pandoc Not Found", "Unsupported"].iter().any(|t| console.contains(t))
}

/// Whether to let Quarto use TinyTeX. Both generations prefer the TinyTeX they installed themselves, whatever is in
/// `PATH`; if another TeX is installed, it should be the same one used for LaTeX builds. If the document or project
/// says which to use, leave that alone.
fn prefers_tinytex(input: &Path) -> bool {
    let engine = || engine::find("lualatex", &tools::path().or_else(|| std::env::var_os("PATH"))?);
    let Some(tex) = tools::place(tools::Tool::Latexmk).or_else(engine) else { return true };
    let config = project(input).map(|(_, config)| config);
    let mut texts = [Some(input.to_owned()), config].into_iter().flatten().map(std::fs::read_to_string);
    tools::is_tinytex(&tex) || texts.any(|text| text.is_ok_and(|text| text.contains("latex-tinytex:")))
}

/// What the program is called; if an earlier name isn't found, the next is tried.
fn programs(tool: Tool) -> &'static [&'static str] {
    match tool {
        Tool::Q2 => &["q2"],
        Tool::Quarto1 if cfg!(windows) => &["quarto", "quarto.cmd"],
        Tool::Quarto1 => &["quarto"],
    }
}

fn io_failure(e: process::Failure) -> Failure {
    match e {
        process::Failure::NotFound => Failure::NoQuarto,
        process::Failure::Cancelled => Failure::Cancelled,
        process::Failure::Io(e) => Failure::Io(e),
    }
}

fn render(tool: Tool, order: &Order, cancel: &Cancel) -> Result<(Output, String), Failure> {
    let &Order { input, to, execute, sync, vars, typesetter, hook } = order;
    let folder = if input.is_dir() { input } else { input.parent().unwrap_or(Path::new("")) };
    let started = SystemTime::now();
    let mut result = Err(process::Failure::NotFound);
    for program in programs(tool) {
        let mut command = tools::command(program);
        command.arg("render").current_dir(folder).envs(vars).env("NO_COLOR", "1");
        if tool == Tool::Quarto1 {
            command.env(engine::TLMGR, "1");
        }
        if let Some(name) = input.file_name().filter(|_| !input.is_dir()) {
            // A file name starting with - must not be taken for an option
            command.arg(Path::new(".").join(name));
        }
        if !execute {
            command.arg("--no-execute");
        } else if tool == Tool::Q2 {
            jupyter::apply(&mut command);
        }
        if let Some(to) = to {
            command.args(["--to", to]);
        }
        // Quarto 1 starts R even when no code is run, and it can't tell which parts are code, so there it can only
        // replace the text
        if let Some(hook) = hook {
            if tool == Tool::Q2 || hook.text.is_some() {
                hook.add(&mut command);
            }
            hook.put_aside(&mut command);
        }
        if let Some(to) = to
            && pdf::is_pdf(to)
            && !prefers_tinytex(input)
        {
            command.args(["-M", "latex-tinytex:false"]);
        }
        if sync {
            command.args(["-M", "keep-tex:true"]);
            // Added after the document's own; for q2 it must come after `--`
            match tool {
                Tool::Q2 => command.args(["--", "--pdf-engine-opt", "-synctex=1"]),
                Tool::Quarto1 => command.arg("--pdf-engine-opt=-synctex=1"),
            };
        }
        result = match typesetter.borrow_mut().as_deref_mut().filter(|_| sync) {
            Some(typesetter) => typesetter.serve(command, cancel, process::run),
            None => process::run(command, cancel),
        };
        if !matches!(result, Err(process::Failure::NotFound)) {
            break;
        }
    }
    let (ok, console) = result.map_err(io_failure)?;
    let console = plain(&String::from_utf8_lossy(&console));
    let mut problems = parse(&console, folder);
    if !ok && !problems.iter().any(|p| p.level == Level::Error) {
        // Quarto 1 errors are followed by a long stack trace
        let lines: Vec<_> = console
            .lines()
            .map(str::trim_end)
            .filter(|l| !l.is_empty() && !l.trim_start().starts_with("at "))
            .collect();
        let message = lines[lines.len().saturating_sub(6)..].join("\n");
        problems.insert(0, Problem { level: Level::Error, message, file: None, line: None });
    }
    let result = if ok { find_result(input, to, folder, &console, started) } else { None };
    let no_jupyter = !ok && needs_jupyter(&console);
    if no_jupyter || !ok && console.contains("runtime is not available") {
        jupyter::forget();
    }
    Ok((Output { ok, tool, result, problems, sync: None, no_jupyter, reused: false }, console))
}

/// Strips terminal colors.
fn plain(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars();
    while let Some(c) = chars.next() {
        match c {
            '\u{1b}' => {
                chars.by_ref().find(char::is_ascii_alphabetic);
            }
            '\r' => {}
            c => out.push(c),
        }
    }
    out
}

/// Where the generated file is. Quarto 1 says so; q2 only names the output folder, and only in projects.
fn find_result(input: &Path, to: Option<&str>, folder: &Path, console: &str, started: SystemTime) -> Option<PathBuf> {
    let said = console.lines().rev().find_map(|l| l.trim().strip_prefix("Output created: "));
    if let Some(path) = said.map(|name| overglyph_tex::tidy(folder, name)).filter(|path| path.is_file()) {
        return Some(path);
    }
    let root =
        console.lines().find_map(|l| l.strip_prefix("Rendering project: ")?.rsplit_once(" (").map(|(root, _)| root));
    let site = console.lines().find_map(|l| {
        let (_, to) = l.strip_prefix("Rendered ")?.split_once(" files to ")?;
        Some(to.split(" — ").next().unwrap_or(to).trim())
    });
    let base = match (root, site) {
        (Some(root), Some(to)) if !input.is_dir() => {
            let (root, input) = (Path::new(root).canonicalize().ok()?, input.canonicalize().ok()?);
            Path::new(to).join(input.strip_prefix(root).ok()?)
        }
        (_, Some(to)) => Path::new(to).join("index.html"),
        _ if input.is_dir() => return None,
        _ => input.to_owned(),
    };
    // Other formats may be left over next to it; file system times may only be accurate to the second
    let fresh = |path: &PathBuf| {
        let time = path.metadata().and_then(|m| m.modified()).ok();
        time.is_some_and(|time| time + Duration::from_secs(2) >= started)
    };
    let wanted = to.filter(|to| pdf::is_pdf(to)).map(|_| "pdf");
    wanted.iter().chain(&FORMATS).map(|format| base.with_extension(format)).find(fresh)
}

/// Finds problems in the output: the message is on a line starting with `Error` or `Warning`, and the location follows
/// in `╭─[ file:line:column ]`.
fn parse(console: &str, folder: &Path) -> Vec<Problem> {
    let mut found: Vec<Problem> = vec![];
    let mut open = false;
    for line in console.lines() {
        // Errors from the first scan have some text in front of them
        let start = ["Error", "ERROR", "Warning", "WARN"].iter().filter_map(|w| line.find(w)).min();
        let start = start.filter(|&i| i == 0 || line[..i].starts_with("warning: "));
        if let Some(i) = start {
            let level = if line[i..].starts_with(['E']) { Level::Error } else { Level::Warning };
            let message = line[i..].split_once(": ").map_or(&line[i..], |(_, message)| message).to_owned();
            found.push(Problem { level, message, file: None, line: None });
            open = true;
            continue;
        }
        let Some(last) = found.last_mut().filter(|_| open) else { continue };
        if let Some((_, place)) = line.split_once("─[ ") {
            let place = place.trim_end_matches([' ', ']']);
            let mut parts = place.rsplitn(3, ':');
            let (_, number, path) = (parts.next(), parts.next(), parts.next());
            last.line = number.and_then(|n| n.parse().ok());
            last.file = path.map(|path| overglyph_tex::tidy(folder, path));
        } else if let Some((_, why)) = line.split_once("╰─") {
            last.message = format!("{}: {}", last.message, why.trim_start_matches('─').trim());
        } else if line.starts_with("───") || line.trim().is_empty() {
            open = line.starts_with("───") && open;
        } else if last.file.is_none() && !line.starts_with([' ', 'ℹ']) {
            last.message.push('\n');
            last.message.push_str(line);
        }
    }
    // A LaTeX warning can span several lines; q2 treats each line as its own warning, the later ones all starting with
    // `(package)`
    let mut joined: Vec<Problem> = vec![];
    for problem in found {
        let rest = problem.message.strip_prefix("LaTeX warning\n(").and_then(|text| text.split_once(')'));
        match (rest, joined.last_mut()) {
            (Some((_, rest)), Some(last)) if last.message.starts_with("LaTeX warning\n") => {
                last.message.push(' ');
                last.message.push_str(rest.trim());
            }
            _ => joined.push(problem),
        }
    }
    // The same error is reported twice
    let mut seen: Vec<Problem> = vec![];
    for problem in joined {
        if !seen.contains(&problem) {
            seen.push(problem);
        }
    }
    seen.sort_by_key(|p| p.level != Level::Error);
    seen
}

#[cfg(test)]
mod tests {
    use super::*;

    const Q2_ERROR: &str = "Rendering single file: /d/a.qmd
warning: profile-pass skipped /d/a.qmd: Error: Parse error
   ╭─[ /d/a.qmd:7:13 ]
   │
 7 │ \\newcommand{\\E}
   │             ┬
   │             ╰── unexpected character or token here
───╯

Error: Parse error
   ╭─[ /d/a.qmd:7:13 ]
   │
   │             ╰── unexpected character or token here
───╯
Warning [Q-5-53]: `_quarto.yml` does not declare a Quarto version
Without it, more.

Error [Q-20-2]: Pandoc Version Too Old
pandoc reported 3.1

1 error
";

    #[test]
    fn joins_long_latex_warnings() {
        let one = |line: &str| format!("Warning: LaTeX warning\n{line}\nℹ Set it.\n\n");
        let console = ["Package a Warning: Unknown", "(a)      slot", "(a)   number", "Package b Warning: x"].map(one);
        let found: Vec<_> = parse(&console.concat(), Path::new("/d")).into_iter().map(|p| p.message).collect();
        assert_eq!(
            found,
            ["LaTeX warning\nPackage a Warning: Unknown slot number", "LaTeX warning\nPackage b Warning: x"]
        );
    }

    #[test]
    fn reads_problems() {
        let problems = parse(Q2_ERROR, Path::new("/d"));
        let error = |message: &str, line: Option<usize>| Problem {
            level: Level::Error,
            message: message.to_owned(),
            file: line.map(|_| PathBuf::from("/d/a.qmd")),
            line,
        };
        assert_eq!(problems.len(), 3, "{problems:#?}");
        assert_eq!(problems[0], error("Parse error: unexpected character or token here", Some(7)));
        assert_eq!(problems[1], error("Pandoc Version Too Old\npandoc reported 3.1", None));
        assert_eq!(problems[2].level, Level::Warning);
        assert!(unsupported(Q2_ERROR));
        assert_eq!(plain("\u{1b}[1mmeta\u{1b}[22m\r\n"), "meta\n");
    }

    fn has(program: &str) -> bool {
        let found = std::process::Command::new(program).arg("--version").output().is_ok();
        if !found {
            eprintln!("没有 {program}，跳过");
        }
        found
    }

    #[test]
    fn renders_with_the_local_quarto() {
        if !has("q2") {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let file = |name: &str, text: &str| {
            let path = dir.path().join(name);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, text).unwrap();
            path
        };
        let render = |path: &Path| {
            run(path, None, Setup { execute: false, vars: &Vars::new(), typesetter: None }, &Cancel::default()).unwrap()
        };
        let one = file("a b.qmd", "---\ntitle: T\n---\n\n正文\n");
        let output = render(&one);
        assert_eq!((output.ok, output.tool, output.result), (true, Tool::Q2, Some(one.with_extension("html"))));

        file("p/_quarto.yml", "project:\n  type: website\n  output-dir: out\n");
        file("p/index.qmd", "x\n");
        let page = file("p/docs/b.qmd", "y\n");
        assert!(render(&page).result.unwrap().ends_with("p/out/docs/b.html"));
        assert!(render(&dir.path().join("p")).result.unwrap().ends_with("p/out/index.html"));

        // Syntax q2 doesn't support
        let strict = file("m.qmd", "a\n\n\\newcommand{\\R}{\\mathbb{R}}\n\nb\n");
        let output = render(&strict);
        if has("quarto") {
            assert_eq!(
                (output.ok, output.tool, output.result),
                (true, Tool::Quarto1, Some(strict.with_extension("html")))
            );
        } else {
            assert_eq!((output.ok, output.problems[0].line), (false, Some(3)));
        }
        // The user can settle on one
        let with = |path: &Path, tool: Tool| {
            let mut vars = Vars::new();
            prefer(&mut vars, Some(tool));
            run(path, None, Setup { execute: false, vars: &vars, typesetter: None }, &Cancel::default())
        };
        let output = with(&strict, Tool::Q2).unwrap();
        assert_eq!((output.ok, output.tool), (false, Tool::Q2));
        match with(&one, Tool::Quarto1) {
            Ok(output) => assert_eq!((output.ok, output.tool), (true, Tool::Quarto1)),
            Err(e) => assert!(matches!(e, Failure::NoQuarto) && !has("quarto"), "{e:?}"),
        }
    }

    #[test]
    fn makes_a_pdf_that_knows_its_source() {
        if !has("q2") || !has("lualatex") {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let render = |path: &Path| {
            run(path, Some("pdf"), Setup { execute: false, vars: &Vars::new(), typesetter: None }, &Cancel::default())
        };
        let check = |folder: &Path| {
            let one = folder.join("a b.qmd");
            std::fs::write(&one, "---\ntitle: T\n---\n\n## One\n\nFirst words.\n\n$$\nx^2\n$$ {#eq-a}\n\nSee @eq-a.\n")
                .unwrap();
            let output = render(&one).unwrap();
            assert!(output.ok, "{:?}", output.problems);
            assert!(output.result.as_ref().is_some_and(|path| path.ends_with("a b.pdf")), "{:?}", output.result);
            let sync = output.sync.expect("没有对应关系");
            // Page numbers are attributed to some line as well
            let lines = [5, 7, 10, 13].map(|line| {
                let mut spots = sync.lines(&one, line..=line);
                spots.retain(|spot| spot.y < 600.);
                spots
            });
            assert!(lines.iter().all(|spots| spots.len() == 1), "{lines:?}");
            assert!(lines.windows(2).all(|w| w[0][0].y < w[1][0].y), "{lines:?}");
            let spot = lines[1][0];
            assert_eq!(sync.at(spot.page, spot.x, spot.y), Some((one.as_path(), 7)));
            assert!(!folder.join("a-b.tex").exists() && !folder.join("a-b.synctex.gz").exists());
        };
        check(dir.path());
        // In a project the result goes in a different folder
        let project = dir.path().join("p");
        std::fs::create_dir(&project).unwrap();
        std::fs::write(project.join("_quarto.yml"), "project:\n  output-dir: out\n").unwrap();
        check(&project);
        assert!(project.join("out/a b.pdf").is_file());

        // A hand-written `.tex` must not be lost
        let tex = dir.path().join("a-b.tex");
        std::fs::write(&tex, "mine").unwrap();
        assert!(matches!(render(&dir.path().join("a b.qmd")), Err(Failure::Overwrites(path)) if path == tex));
        assert_eq!(std::fs::read_to_string(&tex).unwrap(), "mine");
    }
}
