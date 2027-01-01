//! Completion: commands, environments, labels, citations and file names.
//!
//! Only looks at the text and never runs TeX; [`Index`] collects the labels and citations of the whole project.

use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, LazyLock};
use std::time::SystemTime;

use ignore::WalkBuilder;
use regex::Regex;

use crate::language::Language;

/// The most entries listed in the menu.
const LIMIT: usize = 100;
/// The most files looked at in one project.
const MAX_FILES: usize = 20_000;

const COMMANDS: &str = include_str!("latex.txt");
const ENVIRONMENTS: &[&str] = &[
    "abstract",
    "align",
    "align*",
    "aligned",
    "array",
    "axis",
    "bmatrix",
    "cases",
    "center",
    "columns",
    "corollary",
    "definition",
    "description",
    "document",
    "enumerate",
    "equation",
    "equation*",
    "example",
    "figure",
    "figure*",
    "flushleft",
    "flushright",
    "frame",
    "gather",
    "gather*",
    "itemize",
    "lemma",
    "longtable",
    "lstlisting",
    "matrix",
    "minipage",
    "minted",
    "multline",
    "multline*",
    "pmatrix",
    "proof",
    "proposition",
    "quote",
    "remark",
    "split",
    "subequations",
    "subfigure",
    "table",
    "table*",
    "tabular",
    "tabularx",
    "thebibliography",
    "theorem",
    "tikzpicture",
    "verbatim",
    "vmatrix",
];
const PACKAGES: &[&str] = &[
    "algorithm2e",
    "amsfonts",
    "amsmath",
    "amssymb",
    "amsthm",
    "array",
    "babel",
    "biblatex",
    "bm",
    "booktabs",
    "caption",
    "cleveref",
    "csquotes",
    "ctex",
    "enumitem",
    "etoolbox",
    "fancyhdr",
    "float",
    "fontspec",
    "geometry",
    "graphicx",
    "hyperref",
    "listings",
    "longtable",
    "luatexja-fontspec",
    "mathrsfs",
    "mathtools",
    "microtype",
    "minted",
    "multicol",
    "multirow",
    "natbib",
    "pgfplots",
    "physics",
    "setspace",
    "siunitx",
    "subcaption",
    "tabularx",
    "tcolorbox",
    "thmtools",
    "tikz",
    "titlesec",
    "todonotes",
    "unicode-math",
    "url",
    "xcolor",
    "xeCJK",
];
const CLASSES: &[&str] = &[
    "amsart",
    "article",
    "beamer",
    "book",
    "ctexart",
    "ctexbeamer",
    "ctexbook",
    "ctexrep",
    "letter",
    "memoir",
    "report",
    "scrartcl",
    "scrbook",
    "scrreprt",
    "standalone",
];
const IMAGES: &[&str] = &["pdf", "png", "jpg", "jpeg", "eps", "svg"];

/// The names defined in a file; the second item is a description.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Symbols {
    /// Labels that can be referenced.
    pub labels: Vec<(String, String)>,
    /// Citations.
    pub citations: Vec<(String, String)>,
    /// User-defined commands and their number of arguments.
    pub commands: Vec<(String, usize)>,
    /// User-defined environments.
    pub environments: Vec<String>,
}

fn regex(text: &str) -> Regex {
    Regex::new(text).expect("fixed expression")
}

impl Symbols {
    /// Reads those in a text.
    pub fn read(text: &str, language: Language) -> Symbols {
        let mut found = Symbols::default();
        match language {
            Language::Latex => found.read_tex(text),
            Language::Markdown | Language::Quarto => found.read_quarto(text),
            _ => {}
        }
        found
    }

    fn read_tex(&mut self, text: &str) {
        static LABEL: LazyLock<Regex> =
            LazyLock::new(|| regex(r"\\label\s*\{([^{}]+)\}|\\bibitem(?:\[[^\]]*\])?\{([^{}]+)\}"));
        for line in text.lines() {
            let line = uncommented(line);
            for found in LABEL.captures_iter(line) {
                match (found.get(1), found.get(2)) {
                    (Some(label), _) => {
                        let (before, after) =
                            (&line[..found.get(0).unwrap().start()], &line[found.get(0).unwrap().end()..]);
                        let near = if before.trim().is_empty() { after } else { before };
                        self.labels.push((label.as_str().to_owned(), inner(near)));
                    }
                    (_, Some(key)) => self.citations.push((key.as_str().to_owned(), String::new())),
                    _ => {}
                }
            }
        }
        self.read_macros(text);
    }

    fn read_macros(&mut self, text: &str) {
        static MACRO: LazyLock<Regex> = LazyLock::new(|| {
            regex(
                r"(?m)^\s*\\(?:(?:re|provide)?newcommand|renewcommand|providecommand|NewDocumentCommand)\*?\s*\{?\\([A-Za-z@]+)\}?\s*(?:\[(\d)\])?",
            )
        });
        static OTHER: LazyLock<Regex> = LazyLock::new(|| {
            regex(
                r"(?m)^\s*\\(?:def\s*\\([A-Za-z@]+)|DeclareMathOperator\*?\s*\{?\\([A-Za-z@]+)|(?:newtheorem|newenvironment|newtcbtheorem)\*?\s*(?:\[[^\]]*\])?\{([^{}]+)\})",
            )
        });
        for found in MACRO.captures_iter(text) {
            let args = found.get(2).and_then(|n| n.as_str().parse().ok()).unwrap_or(0);
            self.commands.push((found[1].to_owned(), args));
        }
        for found in OTHER.captures_iter(text) {
            if let Some(name) = found.get(1).or(found.get(2)) {
                self.commands.push((name.as_str().to_owned(), 0));
            } else {
                self.environments.push(found[3].to_owned());
            }
        }
    }

    fn read_quarto(&mut self, text: &str) {
        static LABEL: LazyLock<Regex> = LazyLock::new(|| {
            regex(
                r"\{[^{}]*#((?:fig|tbl|eq|sec|lst|thm|lem|cor|prp|cnj|def|exm|exr|sol|rem)-[\w:.-]+)|^#\|\s*label:\s*([\w:.-]+)",
            )
        });
        for line in text.lines() {
            for found in LABEL.captures_iter(line) {
                let label = found.get(1).or(found.get(2)).unwrap().as_str().to_owned();
                let near = line[..found.get(0).unwrap().start()].trim_start_matches(['#', '$', ' ']);
                self.labels.push((label, short(near)));
            }
        }
        self.read_macros(text);
    }

    fn add(&mut self, other: &Symbols) {
        self.labels.extend_from_slice(&other.labels);
        self.citations.extend_from_slice(&other.citations);
        self.commands.extend_from_slice(&other.commands);
        self.environments.extend_from_slice(&other.environments);
    }
}

/// The part before `%`; `\%` doesn't count.
fn uncommented(line: &str) -> &str {
    let mut escaped = false;
    for (i, c) in line.char_indices() {
        match c {
            '%' if !escaped => return &line[..i],
            '\\' => escaped = !escaped,
            _ => escaped = false,
        }
    }
    line
}

/// The title in `\section{title}`.
fn inner(text: &str) -> String {
    let text = text.trim();
    let title = text.strip_suffix('}').and_then(|text| Some(text.strip_prefix('\\')?.split_once('{')?.1));
    short(title.unwrap_or(text))
}

fn short(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ").chars().take(60).collect()
}

/// The entries in a `.bib`: the key, and "author year title".
fn bib_entries(text: &str) -> Vec<(String, String)> {
    static ENTRY: LazyLock<Regex> = LazyLock::new(|| regex(r"(?m)^\s*@(\w+)\s*[{(]\s*([^\s,{}]+)\s*,"));
    static FIELD: LazyLock<Regex> = LazyLock::new(|| {
        regex(
            r#"(?ims)^\s*(author|editor|year|date|title)\s*=\s*(?:\{((?:[^{}]|\{(?:[^{}]|\{[^{}]*\})*\})*)\}|"([^"]*)"|(\d+))"#,
        )
    });
    let entries: Vec<_> = ENTRY.captures_iter(text).collect();
    let mut found = vec![];
    for (i, entry) in entries.iter().enumerate() {
        if ["string", "comment", "preamble"].iter().any(|kind| entry[1].eq_ignore_ascii_case(kind)) {
            continue;
        }
        let end = entries.get(i + 1).map_or(text.len(), |next| next.get(0).unwrap().start());
        let mut fields: HashMap<String, String> = HashMap::new();
        for field in FIELD.captures_iter(&text[entry.get(0).unwrap().end()..end]) {
            let value = field.get(2).or(field.get(3)).or(field.get(4)).unwrap().as_str().replace(['{', '}'], "");
            fields.entry(field[1].to_ascii_lowercase()).or_insert(value);
        }
        let mut get = |names: [&str; 2]| names.iter().find_map(|name| fields.remove(*name)).unwrap_or_default();
        let author = get(["author", "editor"]);
        let first = author.split(" and ").next().unwrap_or_default().split(',').next().unwrap_or_default().trim();
        let first = if author.contains(" and ") { format!("{first} et al.") } else { first.to_owned() };
        let year: String = get(["year", "date"]).chars().take(4).collect();
        let title = get(["title", "title"]);
        let detail = [first, year, title].into_iter().filter(|x| !x.is_empty()).collect::<Vec<_>>().join(" ");
        found.push((entry[2].to_owned(), detail.split_whitespace().collect::<Vec<_>>().join(" ")));
    }
    found
}

/// The names and files of the whole project. Changes create a new one, so whoever is using the old one is not affected.
#[derive(Clone, Default)]
pub struct Index {
    files: HashMap<PathBuf, (SystemTime, u64, Arc<Symbols>)>,
    /// Files that can be inserted: documents, pictures and bibliographies.
    paths: Vec<PathBuf>,
}

impl Index {
    /// Scans `root` again; unchanged files are not read again.
    pub fn refresh(&self, root: &Path) -> Index {
        let mut new = Index::default();
        for entry in WalkBuilder::new(root).require_git(false).build().filter_map(Result::ok).take(MAX_FILES) {
            let path = entry.path();
            let language = Language::of(path);
            let extension = path.extension().unwrap_or_default().to_string_lossy().to_ascii_lowercase();
            let reads =
                matches!(language, Language::Latex | Language::Quarto | Language::Markdown) || extension == "bib";
            if !reads && !IMAGES.contains(&&*extension) {
                continue;
            }
            let Ok(meta) = entry.metadata() else { continue };
            if !meta.is_file() {
                continue;
            }
            new.paths.push(path.to_owned());
            let (time, len) = (meta.modified().unwrap_or(SystemTime::UNIX_EPOCH), meta.len());
            if !reads || len > 20 << 20 {
                continue;
            }
            let old =
                self.files.get(path).filter(|(t, l, _)| (*t, *l) == (time, len)).map(|(.., symbols)| symbols.clone());
            let symbols = old.or_else(|| {
                let bytes = std::fs::read(path).ok()?;
                let text = String::from_utf8_lossy(&bytes);
                Some(Arc::new(if extension == "bib" {
                    Symbols { citations: bib_entries(&text), ..Symbols::default() }
                } else {
                    Symbols::read(&text, language)
                }))
            });
            if let Some(symbols) = symbols {
                new.files.insert(path.to_owned(), (time, len, symbols));
            }
        }
        new.paths.sort();
        new
    }
}

/// The file being written.
pub struct Document<'a> {
    /// The whole content.
    pub text: &'a str,
    /// The byte offset of the cursor.
    pub cursor: usize,
    /// The format.
    pub language: Language,
    /// Where it is on disk.
    pub path: Option<&'a Path>,
    /// What relative paths in LaTeX start from: the folder of the main file.
    pub base: Option<&'a Path>,
    /// Every folder in which LaTeX looks for files, in that order.
    pub folders: &'a [PathBuf],
    /// One level of indentation.
    pub unit: &'a str,
    /// What the LaTeX labels refer to, for example "Equation (2.4)".
    pub numbers: &'a HashMap<String, String>,
}

/// An entry in the menu.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Suggestion {
    /// The name shown.
    pub label: String,
    /// The description after it.
    pub detail: String,
    /// Which bytes to replace.
    pub replace: Range<usize>,
    /// What to replace them with; the cursor stops after it.
    pub insert: String,
    /// What else to insert after the cursor.
    pub after: String,
}

enum Want {
    Command,
    Begin,
    End,
    Label,
    Citation,
    /// Quarto's `@`: both labels and citations work.
    At,
    File(&'static [&'static str]),
    Name(&'static [&'static str]),
}

/// What is being written before the cursor, and where the part already written starts.
fn want(line: &str, language: Language) -> Option<(Want, usize)> {
    static COMMAND: LazyLock<Regex> = LazyLock::new(|| regex(r"\\[A-Za-z@]*$"));
    static ARGUMENT: LazyLock<Regex> = LazyLock::new(|| regex(r"\\([A-Za-z]+)\*?\s*(?:\[[^\]]*\]\s*)*\{([^{}]*)$"));
    static AT: LazyLock<Regex> = LazyLock::new(|| regex(r"(?:^|[\s\[(;,-])@([\w:./-]*)$"));
    static LINK: LazyLock<Regex> = LazyLock::new(|| regex(r"!?\[[^\]]*\]\(([^()\s]*)$"));
    let tex = language == Language::Latex;
    let markdown = matches!(language, Language::Quarto | Language::Markdown);
    if !tex && !markdown || tex && uncommented(line).len() < line.len() {
        return None;
    }
    if let Some(found) = COMMAND.find(line) {
        // `\\` is a line break
        let slashes = line[..found.start()].bytes().rev().take_while(|b| *b == b'\\').count();
        return (slashes % 2 == 0).then_some((Want::Command, found.start()));
    }
    if markdown {
        if let Some(found) = AT.captures(line) {
            return Some((Want::At, found.get(1).unwrap().start()));
        }
        if let Some(found) = LINK.captures(line) {
            return Some((
                Want::File(&["md", "qmd", "png", "jpg", "jpeg", "svg", "pdf"]),
                found.get(1).unwrap().start(),
            ));
        }
    }
    let found = ARGUMENT.captures(line)?;
    let argument = found.get(2).unwrap();
    // In `\cite{a,b` the last one is being written
    let last = argument.start() + argument.as_str().rfind(',').map_or(0, |i| i + 1);
    let last = last + line[last..].len() - line[last..].trim_start().len();
    let name = &found[1];
    let lower = name.to_ascii_lowercase();
    Some(match name {
        "begin" => (Want::Begin, argument.start()),
        "end" => (Want::End, argument.start()),
        "input" | "include" | "subfile" => (Want::File(&["tex"]), argument.start()),
        "includegraphics" => (Want::File(IMAGES), argument.start()),
        "addbibresource" | "bibliography" => (Want::File(&["bib"]), last),
        "usepackage" | "RequirePackage" => (Want::Name(PACKAGES), last),
        "documentclass" => (Want::Name(CLASSES), argument.start()),
        _ if lower.contains("cite") => (Want::Citation, last),
        _ if lower.ends_with("ref") && lower != "href" => (Want::Label, last),
        _ => return None,
    })
}

/// Whether the text before the cursor on this line is worth looking up completions for; fast.
pub fn worth_asking(line: &str, language: Language) -> bool {
    want(line, language).is_some()
}

/// What can be completed at the cursor, best matches first.
pub fn complete(document: &Document, index: &Index) -> Vec<Suggestion> {
    let Document { text, cursor, language, path, base, folders, unit, numbers } = *document;
    let line_start = text[..cursor].rfind('\n').map_or(0, |i| i + 1);
    let Some((want, start)) = want(&text[line_start..cursor], language) else { return vec![] };
    let start = line_start + start;
    let (typed, rest) = (&text[start..cursor], &text[cursor..]);
    let mut known = Symbols::read(text, language);
    for (_, (.., symbols)) in index.files.iter().filter(|(file, _)| path != Some(file)) {
        known.add(symbols);
    }

    let mut found: Vec<Suggestion> = vec![];
    let mut add = |label: String, detail: String, insert: String, after: String, replace: Range<usize>| {
        found.push(Suggestion { label, detail, replace, insert, after });
    };
    // A name in braces: add the closing brace when it is missing
    let close = if rest.starts_with(['}', ',']) { "" } else { "}" };
    match want {
        Want::Command => {
            let builtin = COMMANDS.lines().filter(|line| !line.starts_with('#')).map(|line| {
                let mut parts = line.splitn(3, ' ');
                let (name, args) = (parts.next().unwrap_or_default(), parts.next().unwrap_or_default());
                (name.to_owned(), args.parse().unwrap_or(0), parts.next().unwrap_or_default().to_owned())
            });
            let own = known.commands.into_iter().map(|(name, args)| (name, args, String::new()));
            for (name, args, detail) in own.chain(builtin) {
                let braces = args > 0 && !rest.starts_with(['{', '[']);
                let open = if braces { "{" } else { "" };
                let after = if braces { format!("}}{}", "{}".repeat(args - 1)) } else { String::new() };
                add(format!("\\{name}"), detail, format!("\\{name}{open}"), after, start..cursor);
            }
        }
        Want::Begin => {
            let indent: String = text[line_start..].chars().take_while(|c| matches!(c, ' ' | '\t')).collect();
            let end = cursor + usize::from(rest.starts_with('}'));
            for name in known.environments.into_iter().chain(ENVIRONMENTS.iter().map(|&name| name.to_owned())) {
                let closing = format!("\\end{{{name}}}");
                let opened = text.matches(&format!("\\begin{{{name}}}")).count();
                // There is already an extra \end further down, so only the name is being changed
                if text.matches(&closing).count() > opened
                    || !text[end..].lines().next().unwrap_or("").trim().is_empty()
                {
                    add(name.clone(), String::new(), name, close.to_owned(), start..cursor);
                    continue;
                }
                let insert = format!("{name}}}\n{indent}{}", body(&name, unit));
                add(name, String::new(), insert, format!("\n{indent}{closing}"), start..end);
            }
        }
        Want::End => {
            if let Some(name) = open_environment(&text[..line_start + (start - line_start)]) {
                add(name.clone(), String::new(), name, close.to_owned(), start..cursor);
            }
        }
        Want::Label => {
            for (name, near) in known.labels {
                let number = numbers.get(&name).map_or("", String::as_str);
                let near = if number.is_empty() { &near } else { content(&near, text) };
                let parts: Vec<_> = [number, near].into_iter().filter(|part| !part.is_empty()).collect();
                let detail = parts.join(" · ");
                add(name.clone(), detail, name, close.to_owned(), start..cursor);
            }
        }
        Want::Citation => {
            for (name, detail) in known.citations {
                add(name.clone(), detail, name, close.to_owned(), start..cursor);
            }
        }
        Want::At => {
            for (name, detail) in known.labels.into_iter().chain(known.citations) {
                add(name.clone(), detail, name, String::new(), start..cursor);
            }
        }
        Want::Name(names) => {
            for name in names {
                add((*name).to_owned(), String::new(), (*name).to_owned(), close.to_owned(), start..cursor);
            }
        }
        Want::File(extensions) => {
            let from = if language == Language::Latex { base } else { None }.or(path.and_then(Path::parent));
            let close = if language == Language::Latex {
                close
            } else if rest.starts_with(')') {
                ""
            } else {
                ")"
            };
            let fits = |file: &&PathBuf| {
                file.extension().is_some_and(|x| extensions.iter().any(|other| x.eq_ignore_ascii_case(other)))
            };
            for file in index.paths.iter().filter(fits).filter(|file| path != Some(file)) {
                let Some(from) = from else { break };
                // With a folder typed, the user is going there step by step
                let short = Some(file).filter(|_| language == Language::Latex && !typed.contains('/'));
                let short = short.and_then(|file| found_as(file, folders, &index.paths));
                let name = short.unwrap_or_else(|| relative(from, file));
                // By convention `\input` leaves out .tex
                let name = name.strip_suffix(".tex").map(str::to_owned).unwrap_or(name);
                add(name.clone(), String::new(), name, close.to_owned(), start..cursor);
            }
        }
    }
    rank(found, typed)
}

/// What the text near a label says apart from the names of environments and commands.
fn content<'a>(near: &'a str, text: &str) -> &'a str {
    let rest = near.strip_prefix("\\begin{").and_then(|rest| Some(rest.split_once('}')?.1));
    let rest = rest.or(near.strip_prefix("\\item")).unwrap_or(near).trim();
    let rest = rest.strip_prefix('[').and_then(|rest| rest.strip_suffix(']')).unwrap_or(rest);
    if text.contains(&format!("\\begin{{{rest}}}")) { "" } else { rest }
}

/// The start of the first line in an environment.
fn body(name: &str, unit: &str) -> String {
    match name {
        "document" => String::new(),
        "itemize" | "enumerate" => format!("{unit}\\item "),
        _ => unit.to_owned(),
    }
}

/// What to add before and after the cursor when `\begin{name}` has just been written; `unit` is one level of
/// indentation. `None` when there is already an `\end`.
pub fn close_environment(text: &str, cursor: usize, language: Language, unit: &str) -> Option<(String, String)> {
    static OPENED: LazyLock<Regex> = LazyLock::new(|| regex(r"\\begin\s*\{([^{}\n]+)\}$"));
    if !matches!(language, Language::Latex | Language::Markdown | Language::Quarto) {
        return None;
    }
    let (before, after) = text.split_at_checked(cursor)?;
    let line = &before[before.rfind('\n').map_or(0, |i| i + 1)..];
    if uncommented(line) != line || !after.lines().next().unwrap_or("").trim().is_empty() {
        return None;
    }
    let name = OPENED.captures(line)?.get(1)?.as_str();
    let closing = format!("\\end{{{name}}}");
    if text.matches(&closing).count() >= text.matches(&format!("\\begin{{{name}}}")).count() {
        return None;
    }
    let indent = &line[..line.len() - line.trim_start().len()];
    Some((format!("\n{indent}{}", body(name, unit)), format!("\n{indent}{closing}")))
}

/// The innermost environment that has no `\end` yet.
fn open_environment(before: &str) -> Option<String> {
    static MARK: LazyLock<Regex> = LazyLock::new(|| regex(r"\\(begin|end)\s*\{([^{}\n]*)\}"));
    let mut open: Vec<&str> = vec![];
    for line in before.lines() {
        for found in MARK.captures_iter(uncommented(line)) {
            let name = found.get(2).unwrap().as_str();
            if &found[1] == "begin" {
                open.push(name);
            } else if let Some(i) = open.iter().rposition(|other| *other == name) {
                open.truncate(i);
            }
        }
    }
    open.last().map(|&name| name.to_owned())
}

/// Those with the same start come first, then those containing it in the name or description.
fn rank(found: Vec<Suggestion>, typed: &str) -> Vec<Suggestion> {
    let lower = typed.to_lowercase();
    let command = typed.starts_with('\\');
    let score = |s: &Suggestion| {
        let label = s.label.to_lowercase();
        Some(match () {
            () if s.label == typed => 0,
            () if s.label.starts_with(typed) => 1,
            () if label.starts_with(&lower) => 2,
            // There are many commands, so match only the start
            () if command => return None,
            () if label.contains(&lower) => 3,
            () if s.detail.to_lowercase().contains(&lower) => 4,
            () => return None,
        })
    };
    let mut seen = HashSet::new();
    let mut found: Vec<_> =
        found.into_iter().filter_map(|s| Some((score(&s)?, s))).filter(|(_, s)| seen.insert(s.label.clone())).collect();
    found.sort_by_key(|(score, s)| (*score, if command && !typed.is_empty() { s.label.len() } else { 0 }));
    // Already complete, so don't get in the way of Enter
    if let [(0, only)] = &found[..]
        && only.insert == typed
    {
        return vec![];
    }
    found.into_iter().map(|(_, s)| s).take(LIMIT).collect()
}

/// The shortest name by which LaTeX finds `file` when it looks in `folders` one after the other. `paths` are all files.
fn found_as(file: &Path, folders: &[PathBuf], paths: &[PathBuf]) -> Option<String> {
    let first = |name: &Path| {
        let all = folders.iter().map(|folder| folder.join(name));
        all.into_iter().find(|path| paths.binary_search(path).is_ok())
    };
    let names = folders.iter().filter_map(|folder| file.strip_prefix(folder).ok());
    let names = names.filter(|name| first(name).as_deref() == Some(file));
    names.min_by_key(|name| name.components().count()).map(|name| relative(Path::new(""), name))
}

/// The relative path from the folder `from` to `to`, separated by `/`.
pub(crate) fn relative(from: &Path, to: &Path) -> String {
    let (a, b): (Vec<_>, Vec<_>) = (from.components().collect(), to.components().collect());
    let same = a.iter().zip(&b).take_while(|(a, b)| a == b).count();
    let up = a[same..].iter().map(|_| "..".to_owned());
    let down = b[same..].iter().map(|part: &Component| part.as_os_str().to_string_lossy().into_owned());
    up.chain(down).collect::<Vec<_>>().join("/")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn closes_environments() {
        let close = |text: &str| {
            let at = text.find('|').unwrap();
            let text = text.replace('|', "");
            let (a, b) = close_environment(&text, at, Language::Latex, "  ")?;
            Some(format!("{}{a}|{b}{}", &text[..at], &text[at..]))
        };
        assert_eq!(close("x\n  \\begin{foo}|\ny").unwrap(), "x\n  \\begin{foo}\n    |\n  \\end{foo}\ny");
        assert_eq!(close("\\begin{document}|").unwrap(), "\\begin{document}\n|\n\\end{document}");
        assert_eq!(close("\\begin{itemize}|").unwrap(), "\\begin{itemize}\n  \\item |\n\\end{itemize}");
        assert!(close("\\begin{a}\\end{a}\n\\begin{a}|").is_some());
        for no in ["\\begin{a}|\n\\end{a}", "% \\begin{a}|", "\\begin{}|", "\\begin{a}| x", "\\end{a}|", "中}|"] {
            assert_eq!(close(no), None, "{no}");
        }
    }

    /// `|` is the cursor. Returns the text after completion and all names.
    fn run(text: &str, language: Language, index: &Index) -> (String, Vec<String>) {
        let cursor = text.find('|').unwrap();
        let text = text.replacen('|', "", 1);
        let document = Document {
            unit: "  ",
            numbers: &HashMap::new(),
            text: &text,
            cursor,
            language,
            path: Some(Path::new("/p/ch/a.tex")),
            base: Some(Path::new("/p")),
            folders: &[],
        };
        let found = complete(&document, index);
        let done = found.first().map_or(String::new(), |s| {
            format!("{}{}|{}{}", &text[..s.replace.start], s.insert, s.after, &text[s.replace.end..])
        });
        (done, found.into_iter().map(|s| s.label).collect())
    }

    fn tex(text: &str) -> (String, Vec<String>) {
        run(text, Language::Latex, &Index::default())
    }

    #[test]
    fn completes_commands() {
        assert_eq!(tex(r"\fra|").0, r"\frac{|}{}");
        assert_eq!(tex(r"\alp|").0, r"\alpha|");
        assert_eq!(tex(r"\sectio|{x}").0, r"\section|{x}");
        assert_eq!(tex(r"\in|").1[0], r"\in", "写完整的在最前");
        assert!(tex(r"\maketitle|").1.is_empty(), "不挡住回车");
        assert!(tex(r"a\\|").1.is_empty() && tex(r"% \alp|").1.is_empty() && tex("alp|").1.is_empty());
        assert_eq!(tex("\\newcommand{\\myset}[2]{x}\n\\mys|").0, "\\newcommand{\\myset}[2]{x}\n\\myset{|}{}");
        assert_eq!(tex("\\DeclareMathOperator{\\Var}{Var}\n\\Va|").1[0], "\\Var");
    }

    #[test]
    fn completes_environments() {
        assert_eq!(tex("  \\begin{itemi|}").0, "  \\begin{itemize}\n    \\item |\n  \\end{itemize}");
        assert_eq!(tex("\\begin{equ|").0, "\\begin{equation}\n  |\n\\end{equation}");
        assert_eq!(tex("\\begin{proo|}\nx\n\\end{proof}").0, "\\begin{proof|}\nx\n\\end{proof}");
        assert_eq!(tex("\\begin{a}\\begin{b}\\end{b}\n\\end{|}").1, ["a"]);
        assert_eq!(tex("\\newtheorem{thm}{Theorem}\n\\begin{th|}").1[0], "thm");
    }

    #[test]
    fn completes_names_from_the_project() {
        let dir = tempfile::tempdir().unwrap();
        let file = |name: &str, text: &str| {
            let path = dir.path().join(name);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, text).unwrap();
        };
        file("ch/one.tex", "\\section{开头}\\label{sec:one}\n% \\label{no}\n");
        file("图/a.png", "");
        for name in ["tex/deep/two.tex", "tex/deep/same.tex", "tex/same.tex"] {
            file(name, "");
        }
        file(
            "refs.bib",
            "@string{x = 1}\n@article{knuth84,\n author = {Knuth, Donald and Other, A},\n title = \"Literate {P}rogramming\",\n year = 1984\n}\n@book{b, title={{X} y}}",
        );
        let index = Index::default().refresh(dir.path());
        let path = dir.path().join("main.tex");
        let numbers = HashMap::from([("sec:one".to_owned(), "第 2 节".to_owned())]);
        let folders = ["tex/deep", "tex", ""].map(|name| dir.path().join(name));
        let ask = |text: &str, language| {
            let document = Document {
                text,
                cursor: text.len(),
                language,
                path: Some(&path),
                base: Some(dir.path()),
                folders: &folders,
                unit: "  ",
                numbers: &numbers,
            };
            complete(&document, &index)
        };
        let label = &ask("\\label{eq:x} \\cref{eq:x, se", Language::Latex)[0];
        assert_eq!((&*label.label, &*label.detail, &*label.after), ("sec:one", "第 2 节 · 开头", "}"));
        let near = |text| content(text, "\\begin{equation}");
        assert_eq!(
            ["equation", "\\begin{thm}[Error bound]", "\\item", "\\item a", "x"].map(near),
            ["", "Error bound", "", "a", "x"]
        );
        let cite = &ask("\\citep[p. 1]{b,literate", Language::Latex)[0];
        assert_eq!((&*cite.label, &*cite.detail), ("knuth84", "Knuth et al. 1984 Literate Programming"));
        // Found through `TEXINPUTS`, except for one that another file with the same name hides
        let mut inputs: Vec<_> = ask("\\input{", Language::Latex).into_iter().map(|s| s.label).collect();
        inputs.sort();
        assert_eq!(inputs, ["ch/one", "same", "tex/same", "two"]);
        assert_eq!(ask("\\input{tex/deep/t", Language::Latex)[0].label, "tex/deep/two");
        let names = |text, language| ask(text, language).into_iter().map(|s| s.label).collect::<Vec<_>>();
        assert_eq!(names("\\input{on", Language::Latex), ["ch/one"]);
        assert_eq!(names("\\includegraphics[width=1cm]{", Language::Latex), ["图/a.png"]);
        assert_eq!(names("![x](", Language::Quarto), ["图/a.png"]);
        assert_eq!(names("$$x$$ {#eq-y}\n见 @eq", Language::Quarto), ["eq-y"]);
        assert_eq!(names("[@knu", Language::Quarto), ["knuth84"]);
        assert!(names("a@knu", Language::Quarto).is_empty(), "邮箱不是引用");
        assert_eq!(relative(Path::new("/p/a"), Path::new("/p/b/c.png")), "../b/c.png");
    }
}
