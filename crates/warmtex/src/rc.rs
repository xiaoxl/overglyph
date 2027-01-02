//! Understands simple `latexmkrc` files.
//!
//! They are Perl programs, and only Perl can really run them. Most only choose the engine and the output folder,
//! though, and those we can read. Anything we don't know for sure makes the whole file unknown, and then `latexmk` has
//! to do every build.

use std::collections::BTreeMap;
use std::path::{Component, Path, PathBuf};

use crate::{Engine, Job, OUT, shell};

/// Variables that only matter for viewing, cleaning up or what `latexmk` says.
const HARMLESS: &[&str] = &[
    "always_view_file_via_temporary",
    "bibtex_silent_switch",
    "biber_silent_switch",
    "clean_ext",
    "clean_full_ext",
    "cleanup_includes_cusdep_generated",
    "cleanup_includes_generated",
    "cleanup_mode",
    "compiling_cmd",
    "do_cd",
    "dvi_previewer",
    "dvi_previewer_landscape",
    "emulate_aux",
    "failure_cmd",
    "force_mode",
    "makeindex_silent_switch",
    "max_repeat",
    "new_viewer_always",
    "pdf_previewer",
    "pdf_update_command",
    "pdf_update_method",
    "pdf_update_signal",
    "preview_continuous_mode",
    "preview_mode",
    "ps_previewer",
    "ps_previewer_landscape",
    "rc_report",
    "show_time",
    "silent",
    "sleep_time",
    "success_cmd",
    "view",
    "warning_cmd",
];
/// Variables that only matter when making DVI or PostScript files.
const OTHER_FORMATS: &[&str] = &["dvipdf", "dvips", "latex", "ps2pdf"];
/// Variables that must have one of these values.
const USUAL: &[(&str, &[&str])] = &[
    ("biber", &["biber %O %S"]),
    ("bibtex", &["bibtex %O %S"]),
    ("bibtex_use", &["1", "1.5", "2"]),
    ("dvi_mode", &["0"]),
    ("makeindex", &["makeindex %O -o %D %S"]),
    ("postscript_mode", &["0"]),
    ("recorder", &["1"]),
];
/// Options we use anyway, or that make no difference.
const OPTIONS: &[&str] = &[
    "%O",
    "%S",
    "-file-line-error",
    "-halt-on-error",
    "-interaction=batchmode",
    "-interaction=nonstopmode",
    "-interaction=scrollmode",
    "-recorder",
    "-synctex=1",
];
/// Options that let the document run any program.
const SHELL: &[&str] = &["-shell-escape", "-enable-write18"];
/// Environment variables that only matter to the programs `latexmk` starts.
const ENVIRONMENT: &[&str] = &[
    "BIBINPUTS",
    "BSTINPUTS",
    "FORCE_SOURCE_DATE",
    "INDEXSTYLE",
    "LUAINPUTS",
    "OPENTYPEFONTS",
    "OSFONTDIR",
    "SOURCE_DATE_EPOCH",
    "TEXFONTS",
    "TEXINPUTS",
    "TEXMFHOME",
    "TEXMF_OUTPUT_DIRECTORY",
    "TTFONTS",
    "TZ",
    "max_print_line",
    "openin_any",
    "openout_any",
];
const ENGINES: [Engine; 3] = [Engine::LuaLatex, Engine::XeLatex, Engine::PdfLatex];

/// A place in a settings file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Odd {
    /// The file.
    pub file: PathBuf,
    /// The line, counting from 1.
    pub line: usize,
}

/// What the `latexmkrc` files for a document say.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Settings {
    /// The engine they choose.
    pub engine: Option<Engine>,
    /// The output folder, relative to the main file's folder and separated by `/`. Set only if it is inside it.
    pub out: Option<String>,
    /// The files to build if none is named.
    pub mains: Vec<String>,
    /// The first thing we don't understand.
    pub odd: Option<Odd>,
    /// They choose a kind of output or an engine, even if we don't understand which.
    pub has_engine: bool,
    /// They choose an output folder, even if we don't understand which.
    pub has_out: bool,
    /// What the command for each of [`ENGINES`] starts. For those not as usual, with the place.
    commands: [Command; 3],
    /// The folder for the other files and where it is set. If it is another one, we can't do the build.
    aux: Option<(String, Odd)>,
    /// Environment variables they set.
    env: BTreeMap<String, String>,
}

/// How to start the programs for a document, apart from the options every document gets.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Start {
    /// The document may run any program.
    pub shell: bool,
    pub env: BTreeMap<String, String>,
}

impl Start {
    pub fn of(job: &Job) -> Self {
        let settings = Settings::of(&job.main);
        let command = job.engine.map(|engine| settings.command(engine));
        Self { shell: matches!(command, Some(Command::Other { shell: true, .. })), env: settings.env }
    }

    /// The value the programs get, no matter where it is set.
    pub fn var(&self, name: &str) -> Option<std::ffi::OsString> {
        self.env.get(name).map(Into::into).or_else(|| std::env::var_os(name))
    }
}

/// The value of an environment variable for programs that work on this main file.
pub(crate) fn var(main: &Path, name: &str) -> Option<std::ffi::OsString> {
    Start { shell: false, env: Settings::of(main).env }.var(name)
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
enum Command {
    #[default]
    Usual,
    /// This engine, set at this place. `shell`: with one of [`SHELL`].
    Other {
        engine: Engine,
        odd: Odd,
        shell: bool,
    },
    Odd(Odd),
}

impl Settings {
    /// Reads the settings that apply to this main file.
    pub fn of(main: &Path) -> Self {
        let mut all = Self::default();
        for file in files(main) {
            let Ok(text) = std::fs::read(&file) else { continue };
            all.read(&file, &String::from_utf8_lossy(&text));
        }
        all.finish()
    }

    fn finish(mut self) -> Self {
        // With `$pdflatex = 'lualatex …'`, choosing pdfLaTeX means LuaLaTeX
        // but it isn't started with the options written there
        if let Some(Command::Other { engine, shell: false, .. }) = self.engine.map(|engine| self.command(engine)) {
            self.engine = Some(*engine);
        }
        if let Some((_, odd)) = self.aux.take_if(|(aux, _)| self.out.as_ref() != Some(aux)) {
            self.odd.get_or_insert(odd);
        }
        self
    }

    /// The first thing that stops us from building with this engine ourselves. `None` if there is nothing.
    pub fn stops(&self, engine: Engine) -> Option<Odd> {
        match self.command(engine) {
            _ if self.odd.is_some() => self.odd.clone(),
            Command::Usual => None,
            // `latexmk` would run something else for this engine
            Command::Other { engine: to, odd, .. } => (*to != engine).then(|| odd.clone()),
            Command::Odd(odd) => Some(odd.clone()),
        }
    }

    fn command(&self, engine: Engine) -> &Command {
        &self.commands[ENGINES.iter().position(|one| *one == engine).unwrap_or(0)]
    }

    fn read(&mut self, file: &Path, text: &str) {
        for (line, statement) in statements(text) {
            let odd = || Odd { file: file.to_owned(), line };
            if self.statement(&statement, &odd).is_none() {
                self.odd.get_or_insert_with(odd);
                // Even then, say that it is about these
                self.has_engine |= statement.contains("$pdf_mode");
                self.has_out |= ["$out_dir", "$aux_dir"].iter().any(|name| statement.contains(name));
            }
        }
    }

    /// `None` if we don't understand it.
    fn statement(&mut self, text: &str, odd: &dyn Fn() -> Odd) -> Option<()> {
        if text == "1" || matches!(text, "use strict" | "use warnings" | "use utf8") {
            return Some(());
        }
        if let Some(rest) = text.strip_prefix("set_tex_cmds") {
            let options = values(rest)?.into_iter().next()?.meaning()?;
            for (engine, command) in ENGINES.iter().zip(&mut self.commands) {
                let whole = match options.contains("%C") {
                    true => options.replace("%C", engine.program()),
                    false => format!("{} {options}", engine.program()),
                };
                *command = Command::new(&whole, odd);
            }
            return Some(());
        }
        if let Some(rest) = text.strip_prefix("ensure_path") {
            let list = values(rest)?;
            let (name, places) = list.split_first()?;
            return self.ensure(name.meaning()?, places);
        }
        if let Some((name, rest)) = variable(text) {
            let (more, value) = match rest.trim_start().strip_prefix(".=") {
                Some(value) => (true, value),
                None => (false, rest.trim_start().strip_prefix('=')?),
            };
            let old = if more { self.var(name)? } else { String::new() };
            let value = old + &self.joined(value)?;
            self.env.insert(known(name)?, value);
            return Some(());
        }
        if let Some(rest) = text.strip_prefix("push") {
            let (name, list) = rest.trim_start().strip_prefix('@')?.split_once(',')?;
            return (name.trim() == "generated_exts" && values(list).is_some()).then_some(());
        }
        let text = text.strip_prefix("our ").unwrap_or(text).trim_start();
        let (name, value) = text.split_once('=')?;
        if let Some(name) = name.trim().strip_prefix('@') {
            let list = values(value)?;
            match name {
                "generated_exts" | "default_excluded_files" => {}
                "default_files" => self.mains = list.iter().filter_map(Value::meaning).map(str::to_owned).collect(),
                _ => return None,
            }
            return Some(());
        }
        let name = name.trim().strip_prefix('$')?;
        let (value, rest) = Value::read(value)?;
        if !rest.trim().is_empty() {
            return None;
        }
        if HARMLESS.contains(&name) || OTHER_FORMATS.contains(&name) {
            return Some(());
        }
        let value = value.meaning()?;
        if let Some(i) = ENGINES.iter().position(|engine| engine.program() == name) {
            self.commands[i] = Command::new(value, odd);
            return Some(());
        }
        match name {
            "pdf_mode" => {
                self.has_engine = true;
                self.engine = match value {
                    "1" => Some(Engine::PdfLatex),
                    "4" => Some(Engine::LuaLatex),
                    "5" => Some(Engine::XeLatex),
                    _ => None,
                };
                self.engine.map(drop)
            }
            "out_dir" | "aux_dir" => {
                self.has_out = true;
                let folder = inside(value)?;
                match name {
                    "out_dir" => self.out = Some(folder),
                    _ => self.aux = Some((folder, odd())),
                }
                Some(())
            }
            _ => USUAL.iter().any(|(usual, fine)| *usual == name && fine.contains(&value)).then_some(()),
        }
    }

    /// The value of an environment variable at this point; empty if it isn't set.
    fn var(&self, name: &str) -> Option<String> {
        match (self.env.get(name), std::env::var_os(name)) {
            (Some(value), _) => Some(value.clone()),
            (None, Some(value)) => value.into_string().ok(),
            (None, None) => Some(String::new()),
        }
    }

    /// `latexmk`'s `ensure_path`: puts these in front, unless they are already there.
    fn ensure(&mut self, name: &str, places: &[Value]) -> Option<()> {
        let name = known(name)?;
        let mut all = self.var(&name)?;
        let before: Vec<_> = all.split(SEPARATOR).map(str::to_owned).collect();
        for place in places {
            let place = place.meaning()?;
            if !place.is_empty() && !before.iter().any(|old| old == place) {
                all = format!("{place}{SEPARATOR}{all}");
            }
        }
        self.env.insert(name, all);
        Some(())
    }

    /// The value of `'a' . $ENV{'B'} . "c$ENV{D}"`.
    fn joined(&self, text: &str) -> Option<String> {
        const BETWEEN: &str = "$search_path_separator";
        let (mut all, mut rest) = (String::new(), text.trim());
        loop {
            if let Some((name, after)) = variable(rest) {
                all += &self.var(name)?;
                rest = after;
            } else if let Some(after) = rest.strip_prefix(BETWEEN) {
                all.push(SEPARATOR);
                rest = after;
            } else {
                let (value, after) = Value::read(rest)?;
                let quoted = rest.starts_with('"');
                let mut inner = value.text;
                while let Some(at) = inner.find(if quoted { &['\\', '$', '@'][..] } else { &['\\'][..] }) {
                    all += &inner[..at];
                    inner = &inner[at..];
                    if let Some((name, after)) = variable(inner) {
                        all += &self.var(name)?;
                        inner = after;
                    } else {
                        all.push(SEPARATOR);
                        inner = inner.strip_prefix(BETWEEN)?;
                    }
                }
                all += inner;
                rest = after;
            }
            rest = rest.trim_start();
            if rest.is_empty() {
                return Some(all);
            }
            rest = rest.strip_prefix('.')?.trim_start();
        }
    }

    /// Like [`of`](Self::of), for one text.
    #[cfg(test)]
    fn from_text(text: &str) -> Self {
        let mut all = Self::default();
        all.read(Path::new("latexmkrc"), text);
        all.finish()
    }
}

impl Command {
    fn new(text: &str, odd: &dyn Fn() -> Odd) -> Self {
        let mut words = text.split_whitespace();
        let engine = words.next().and_then(|name| ENGINES.into_iter().find(|engine| engine.program() == name));
        let words: Vec<_> = words.map(|word| word.trim_matches('"')).collect();
        let among = |list: &[&str], word: &str| list.contains(&word.replacen("--", "-", 1).as_str());
        let known = |word: &&str| among(OPTIONS, word) || among(SHELL, word);
        let shell = words.iter().any(|word| among(SHELL, word));
        // Without these two it wouldn't be given the output folder or the file
        match engine.filter(|_| words.iter().all(known) && words.contains(&"%O") && words.contains(&"%S")) {
            Some(engine) => Command::Other { engine, odd: odd(), shell },
            None => Command::Odd(odd()),
        }
    }
}

/// What stands between places in a variable like `TEXINPUTS`.
pub(crate) const SEPARATOR: char = if cfg!(windows) { ';' } else { ':' };

/// A variable we can pass on.
fn known(name: &str) -> Option<String> {
    ENVIRONMENT.contains(&name).then(|| name.to_owned())
}

/// `$ENV{NAME}` at the start, and the rest.
fn variable(text: &str) -> Option<(&str, &str)> {
    let (name, rest) = text.strip_prefix("$ENV")?.trim_start().strip_prefix('{')?.split_once('}')?;
    let name = name.trim();
    let bare = ['"', '\''].iter().find_map(|quote| name.strip_prefix(*quote)?.strip_suffix(*quote)).unwrap_or(name);
    bare.chars().all(|c| c.is_ascii_alphanumeric() || c == '_').then_some((bare, rest))
}

/// What stops us from building this document ourselves. The place is missing if it isn't about a settings file.
pub fn blocks(job: &Job) -> Option<Option<Odd>> {
    let engine = match job.engine {
        Some(engine) => engine,
        None => return Some(None),
    };
    let settings = Settings::of(&job.main);
    if let Some(odd) = settings.stops(engine) {
        return Some(Some(odd));
    }
    let set = match settings.command(engine) {
        Command::Other { odd, shell: true, .. } => Some(odd.clone()),
        _ => None,
    };
    // Searching everywhere below the main file also finds the copies our engines work with
    let all = Start::of(job).var("TEXINPUTS").unwrap_or_default();
    let all = all.to_string_lossy().split(SEPARATOR).any(|place| place == ".//");
    (all || shell::needs_latexmk(job)).then_some(set)
}

/// The folder that the results for this main file go in, relative to its folder.
pub fn out(main: &Path) -> String {
    Settings::of(main).out.unwrap_or_else(|| OUT.to_owned())
}

/// The settings files that `latexmk` reads, in its order: the user's own, then the one next to the main file.
pub fn files(main: &Path) -> Vec<PathBuf> {
    let home = ["HOME", "USERPROFILE"].into_iter().find_map(std::env::var_os).map(PathBuf::from);
    let config = std::env::var_os("XDG_CONFIG_HOME").map(PathBuf::from);
    let config = config.or_else(|| Some(home.as_ref()?.join(".config")));
    let user = [config.map(|config| config.join("latexmk/latexmkrc")), home.map(|home| home.join(".latexmkrc"))];
    let own = [".latexmkrc", "latexmkrc"].map(|name| main.with_file_name(name));
    let first = |mut places: Vec<PathBuf>| {
        places.retain(|place| place.is_file());
        places.into_iter().next()
    };
    [first(user.into_iter().flatten().collect()), first(own.into())].into_iter().flatten().collect()
}

/// A folder inside the main file's folder, without `.`.
fn inside(path: &str) -> Option<String> {
    let mut names = vec![];
    for part in Path::new(path).components() {
        match part {
            Component::Normal(name) => names.push(name.to_str()?),
            Component::CurDir => {}
            _ => return None,
        }
    }
    if names.is_empty() && !path.is_empty() {
        return Some(".".to_owned());
    }
    (!names.is_empty() && !path.contains('%')).then(|| names.join("/"))
}

/// Something written directly in the program.
struct Value<'a> {
    text: &'a str,
    /// Perl replaces some things in it.
    changes: bool,
}

impl<'a> Value<'a> {
    /// Reads one value and returns the rest.
    fn read(text: &'a str) -> Option<(Self, &'a str)> {
        let text = text.trim_start();
        let quote = text.chars().next()?;
        if quote == '\'' || quote == '"' {
            let end = end_of(text)?;
            let inner = &text[1..end];
            let changes = inner.contains(if quote == '"' { &['\\', '$', '@'][..] } else { &['\\'][..] });
            return Some((Value { text: inner, changes }, &text[end + 1..]));
        }
        let end = text.find(|c: char| !c.is_ascii_digit() && c != '.').unwrap_or(text.len());
        (end > 0).then(|| (Value { text: &text[..end], changes: false }, &text[end..]))
    }

    /// What it stands for, if that is exactly what is written.
    fn meaning(&self) -> Option<&'a str> {
        (!self.changes).then_some(self.text)
    }
}

/// Where the quoted text at the start ends.
fn end_of(text: &str) -> Option<usize> {
    let quote = text.chars().next()?;
    let mut escaped = false;
    for (i, c) in text.char_indices().skip(1) {
        match c {
            _ if escaped => escaped = false,
            '\\' => escaped = true,
            _ if c == quote => return Some(i),
            _ => {}
        }
    }
    None
}

/// `('a', "b")`, `'a', 'b'` or `qw(a b)`.
fn values(text: &str) -> Option<Vec<Value<'_>>> {
    let text = text.trim();
    if let Some(rest) = text.strip_prefix("qw") {
        let words = rest.trim_start().strip_prefix('(')?.strip_suffix(')')?;
        return Some(words.split_whitespace().map(|text| Value { text, changes: false }).collect());
    }
    let mut rest = match text.strip_prefix('(') {
        Some(inner) => inner.strip_suffix(')')?.trim(),
        None => text,
    };
    let mut all = vec![];
    while !rest.is_empty() {
        let (value, after) = Value::read(rest)?;
        all.push(value);
        let after = after.trim_start();
        rest = after.strip_prefix(',').or_else(|| after.is_empty().then_some(""))?.trim_start();
    }
    Some(all)
}

/// The statements and the lines they begin on, without comments.
fn statements(text: &str) -> Vec<(usize, String)> {
    let text = text.trim_start_matches('\u{feff}');
    let (mut all, mut now, mut first, mut line) = (vec![], String::new(), 1, 1);
    let mut at = 0;
    while let Some(c) = text[at..].chars().next() {
        let mut len = c.len_utf8();
        match c {
            '#' => len = text[at..].find('\n').unwrap_or(text.len() - at),
            ';' => all.push((first, std::mem::take(&mut now))),
            _ => {
                if matches!(c, '"' | '\'') {
                    // Without an end, it isn't what it looks like
                    len = end_of(&text[at..]).map_or(text.len() - at, |end| end + 1);
                }
                if now.trim().is_empty() {
                    first = line;
                }
                now += &text[at..at + len];
            }
        }
        line += text[at..at + len].matches('\n').count();
        at += len;
    }
    all.push((first, now));
    let all = all.into_iter().map(|(line, text)| (line, text.trim().to_owned()));
    all.filter(|(_, text)| !text.is_empty()).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn understands_simple_settings() {
        let all = Settings::from_text(
            "# LuaLaTeX; not \"pdf\n$pdf_mode = 4;   # 1 is pdflatex\nour $out_dir = './build/tex/';\n$aux_dir = \"build/tex\";\n\
             $lualatex = 'lualatex -synctex=1 --interaction=nonstopmode %O %S';\n@default_files = ('paper.tex', \"b\");\n\
             $pdf_previewer = \"start \\\"C:\\\\x; y\\\" %O %S\";\n$clean_ext = 'bbl #x';\npush @generated_exts, 'x', 'y';\n\
             $bibtex_use = 2;\n@generated_exts = qw(a b);\n$makeindex = 'makeindex %O -o %D %S';\n1;\n",
        );
        assert_eq!(all.odd, None);
        assert_eq!((all.engine, all.out.as_deref()), (Some(Engine::LuaLatex), Some("build/tex")));
        assert_eq!(all.mains, ["paper.tex", "b"]);
        assert!(ENGINES.iter().all(|engine| all.stops(*engine).is_none()));
        assert_eq!(Settings::from_text(" # nothing\n").stops(Engine::PdfLatex), None);
    }

    #[test]
    fn knows_commands_that_run_another_engine() {
        let all = Settings::from_text("$pdf_mode = 1;\n$pdflatex = 'xelatex -interaction=nonstopmode %O %S';");
        assert_eq!(all.engine, Some(Engine::XeLatex));
        assert!(all.stops(Engine::XeLatex).is_none() && all.stops(Engine::PdfLatex).is_some());
        let all = Settings::from_text("set_tex_cmds('-synctex=1 %O %S');\n$pdf_mode = 5;");
        assert!(ENGINES.iter().all(|engine| all.stops(*engine).is_none()));
        // Only matters with that engine
        let all = Settings::from_text("\n$pdflatex = 'pdflatex -8bit %O %S';\n$pdf_mode = 4;");
        assert_eq!(all.stops(Engine::LuaLatex), None);
        assert_eq!(all.stops(Engine::PdfLatex).unwrap().line, 2);
    }

    #[test]
    fn knows_when_programs_may_run() {
        let shell = |text: &str, engine| {
            let all = Settings::from_text(text);
            assert_eq!(all.odd, None);
            (all.stops(engine).is_none(), matches!(all.command(engine), Command::Other { shell: true, .. }))
        };
        let one = "$pdflatex = 'pdflatex --shell-escape -synctex=1 %O %S';";
        assert_eq!(shell(one, Engine::PdfLatex), (true, true));
        assert_eq!(shell(one, Engine::LuaLatex), (true, false));
        assert_eq!(shell("set_tex_cmds('-shell-escape %O %S');", Engine::LuaLatex), (true, true));
        // `latexmk -lualatex` wouldn't use this option
        let other = "$pdf_mode = 1; $pdflatex = 'lualatex -shell-escape %O %S';";
        assert_eq!(Settings::from_text(other).engine, Some(Engine::PdfLatex));
        assert_eq!(shell(other, Engine::PdfLatex), (false, true));
    }

    #[test]
    fn follows_environment_variables() {
        let s = SEPARATOR;
        let all = Settings::from_text(
            "$ENV{'TZ'} = 'a';\n$ENV{TZ} = \"b/$ENV{'TZ'}$search_path_separator\" . $ENV{\"TZ\"} . '$x';\n\
             $ENV{'TTFONTS'} .= 'c';\n$ENV{TTFONTS} .= 'd';\nensure_path('BSTINPUTS', './x//', 'y');\n\
             ensure_path( 'BSTINPUTS', 'y' );",
        );
        assert_eq!(all.odd, None);
        assert_eq!(all.env["TZ"], format!("b/a{s}a$x"));
        assert_eq!(all.env["TTFONTS"], "cd");
        assert_eq!(all.env["BSTINPUTS"], format!("y{s}./x//{s}"));
    }

    #[test]
    fn leaves_everything_else_to_latexmk() {
        for text in [
            "add_cus_dep('glo', 'gls', 0, 'run');",
            "sub run { system('x') }",
            "$ENV{'PATH'} = 'x';",
            "$ENV{'TEXINPUTS'} = $x;",
            "$ENV{'TEXINPUTS'} = \"a$x\";",
            "$ENV{'TEXINPUTS'} = 'a' if 1;",
            "ensure_path('PATH', 'x');",
            "$pdf_mode = 4 if $^O eq 'linux';",
            "if (1) { $pdf_mode = 4; }",
            "$pdf_mode = $x;",
            "$pdf_mode = 2;",
            "$out_dir = '../build';",
            "$out_dir = '/tmp/x';",
            "$out_dir = \"$ENV{HOME}/x\";",
            "$out_dir = '';",
            "$out_dir .= 'x';",
            "$pdflatex .= ' -shell-escape';",
            "$bibtex_use = 0;",
            "$biber = 'biber --quiet %O %S';",
            "$jobname = 'x';",
            "$silent = 1, $jobname = 'x';",
            "$out_dir = 'x",
            "=pod\n\n$x\n\n=cut",
        ] {
            let all = Settings::from_text(&format!("$silent = 1;\n{text}\n"));
            assert_eq!(all.odd.map(|odd| odd.line), Some(2), "{text}");
        }
        // Right next to the main file
        assert_eq!(Settings::from_text("$out_dir = './';").out.as_deref(), Some("."));
        let all = Settings::from_text("$pdf_mode = $x; $out_dir = \"$y\";");
        assert!(all.has_engine && all.has_out && all.engine.is_none() && all.out.is_none());
    }

    #[test]
    fn output_folders_must_be_the_same() {
        assert!(Settings::from_text("$aux_dir = 'aux';").odd.is_some());
        assert!(Settings::from_text("$aux_dir = 'a'; $out_dir = 'b';").odd.is_some());
        assert!(Settings::from_text("$aux_dir = 'b'; $out_dir = 'b';").odd.is_none());
    }

    #[test]
    fn later_files_win() {
        let mut all = Settings::from_text("$pdf_mode = 1; $out_dir = 'a';");
        all.read(Path::new("b"), "$pdf_mode = 5;");
        assert_eq!((all.engine, all.out.as_deref()), (Some(Engine::XeLatex), Some("a")));
    }
}
