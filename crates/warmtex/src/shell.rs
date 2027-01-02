//! Documents that run other programs while typesetting (`-shell-escape`).
//!
//! Running a program again is usually harmless. Two kinds are not: those that typeset the document itself once more, as
//! they know nothing about our engine or about unsaved text and would keep a wrong picture for good; and those that
//! carry out what is in the document, which may be half-written.

use std::path::Path;

use crate::Job;

/// Programs that only convert the piece they are given.
const HARMLESS: &[&str] = &[
    "biber",
    "bibtex",
    "epstopdf",
    "extractbb",
    "inkscape",
    "kpsewhich",
    "latexminted",
    "makeindex",
    "repstopdf",
    "rsvg-convert",
    "texindy",
];
/// Packages of the two kinds above. What they run is not in the log when nothing has changed since the last time.
const PACKAGES: &[&str] = &[
    "asymptote.sty",
    "asypictureb.sty",
    "auto-pst-pdf.sty",
    "bashful.sty",
    "dot2texi.sty",
    "gnuplottex.sty",
    "iexec.sty",
    "pst-pdf.sty",
    "robust-externalize.sty",
    "runcode.sty",
    "tikzlibraryexternal.code.tex",
];
/// Ways to run something directly.
const DIRECT: &[&str] =
    &["write18", "ShellEscape", "os.execute", "os.spawn", "io.popen", "\\input|", "\\input{|", "\\input\"|"];

/// The log of the last build, if it was allowed to run any program.
fn log(job: &Job) -> Option<Vec<u8>> {
    let log = std::fs::read(job.folder().join(job.main.with_extension("log").file_name()?)).ok()?;
    let head = String::from_utf8_lossy(&log[..log.len().min(2000)]);
    let all = |line: &str| matches!(line.trim(), "\\write18 enabled." | "system commands enabled.");
    head.lines().take(6).any(all).then_some(log)
}

/// The document may run any program.
pub(crate) fn is_open(job: &Job) -> bool {
    log(job).is_some()
}

/// Going by the last build, only `latexmk` should typeset this document.
pub(crate) fn needs_latexmk(job: &Job) -> bool {
    let Some(log) = log(job) else { return false };
    if let Some(program) = unknown(&String::from_utf8_lossy(&log)) {
        crate::notes::note(format!("the document runs {program}, which needs latexmk"));
        return true;
    }
    let record = job.main.with_extension("fls");
    let record = record.file_name().and_then(|name| std::fs::read(job.folder().join(name)).ok()).unwrap_or_default();
    let record = String::from_utf8_lossy(&record);
    let mut read = record.lines().filter_map(|line| Path::new(line.strip_prefix("INPUT ")?).file_name()?.to_str());
    read.any(|name| PACKAGES.contains(&name))
}

/// A program in the log that isn't known to be harmless.
fn unknown(log: &str) -> Option<String> {
    log.match_indices("runsystem(").find_map(|(at, start)| {
        let line = log[at + start.len()..].lines().next()?;
        let name =
            line.split([' ', ')', '|', ';', '&', '<', '>']).find(|word| !word.is_empty())?.trim_matches(['"', '\'']);
        let name = name.rsplit(['/', '\\']).next()?.to_ascii_lowercase();
        let name = name.strip_suffix(".exe").unwrap_or(&name);
        // Several commands in one
        let more = line.split(")...").next()?.contains(['|', ';', '&', '`']);
        let fine = line.contains("...disabled") || HARMLESS.contains(&name) && !more;
        (!fine).then(|| name.to_owned())
    })
}

/// The text runs programs directly, so typesetting it unfinished could do anything.
pub(crate) fn runs_directly(text: &str) -> bool {
    DIRECT.iter().any(|sign| text.contains(sign))
}

#[cfg(test)]
mod tests {
    use super::unknown;

    #[test]
    fn knows_harmless_programs() {
        for (line, name) in [
            ("runsystem(latexminted config --timestamp 1 A)...executed.", None),
            ("(x runsystem(\"C:\\a\\Inkscape.exe\" -z \"a.svg\")...executed.", None),
            ("runsystem(rm x)...disabled (restricted).", None),
            ("runsystem(pdflatex -jobname \"a-figure0\" \"\\input{a}\")...executed.", Some("pdflatex")),
            ("runsystem(kpsewhich a; rm b)...executed.", Some("kpsewhich")),
        ] {
            assert_eq!(unknown(&format!("one\n{line}\ntwo")).as_deref(), name, "{line}");
        }
    }
}
