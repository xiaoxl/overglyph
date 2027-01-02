//! Typesets an unsaved `.qmd` to PDF too.
//!
//! The conversion is still done by Quarto: it reads the document and project on disk as usual, and our filter replaces the
//! text with the editor's right after it has been read, using the recorded output for the code. It stops once there is
//! a `.tex`, which the standby engine typesets. The `.qmd` and PDF on disk are left alone, and the PDF is replaced only
//! once typesetting has really succeeded.
//!
//! Whether replacing the text is reliable is first tested with the version on disk: the `.tex` must be identical to the
//! letter with and without the replacement.
//!
//! With Quarto 1 this only works for documents without code.

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Instant;

use foliosync::synctex::{Origin, SyncTex};
use host::process::Cancel;
use overglyph_tex::log::{Level, Problem};
use overglyph_tex::quicktex::notes::note;
use overglyph_tex::quicktex::{Engine, Held, Session, Unsaved};

use crate::cells::{self, Draft, Record};
use crate::{Failure, Hook, Order, Tool, Typesetter, Vars, engine, pdf, prefer, preferred, project, render};
use foliosync::quarto::Map;
use foliosync::quarto::parts::Parts;

/// Why unsaved content cannot be typeset now.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Later {
    /// Code or settings changed, or there is code and only Quarto 1, so it can only update after a save.
    Save,
    /// There is no result from a saved version yet.
    First,
    /// This document cannot do it, for example because the engine cannot be used.
    Never,
}

/// How typesetting the unsaved content went.
#[derive(Debug)]
pub enum Live {
    /// Done; the PDF has been replaced with the new one.
    Made {
        /// The mapping to the text in the editor.
        sync: Option<SyncTex>,
        /// What the mapping is made from, in place of `sync` if it is going to be used elsewhere.
        map: Option<Map>,
        /// Problems from typesetting, with lines converted to `.qmd` lines where they could be found.
        problems: Vec<Problem>,
    },
    /// Same as last time.
    Same,
    /// Half-written; the previous version is kept.
    Held(Option<Held>),
    /// Not possible now.
    Later(Later),
    /// Cancelled.
    Cancelled,
}

enum Stop {
    Later(Later),
    Cancelled,
}

/// A new number each time.
fn next() -> usize {
    static NEXT: AtomicUsize = AtomicUsize::new(0);
    NEXT.fetch_add(1, Ordering::Relaxed)
}

/// The formats that may have given this `.tex`, the likely ones first: those named in the document or its project.
fn formats(input: &Path, text: &str, tex: &[u8]) -> Vec<String> {
    let config = project(input).and_then(|(_, config)| fs::read_to_string(config).ok()).unwrap_or_default();
    let head = text.split("\n---").next().unwrap_or_default();
    let words = head.lines().chain(config.lines()).flat_map(|line| line.split(|c: char| c.is_whitespace() || c == ':'));
    let mut all: Vec<String> = vec![];
    for word in words.map(|word| word.trim_matches(['"', '\''])).chain(["pdf", "beamer"]) {
        if pdf::is_pdf(word) && !all.iter().any(|known| known == word) {
            all.push(word.to_owned());
        }
    }
    let head = String::from_utf8_lossy(&tex[..tex.len().min(4000)]);
    let slides = head.contains("{beamer}");
    // Extensions can use any class, so this only sorts
    all.sort_by_key(|name| name.ends_with("beamer") != slides);
    all
}

/// No `.tex` was produced.
pub(crate) enum Unmade {
    /// Half-written and cannot be parsed. Includes the line if it is known.
    Unfinished(String, Option<usize>),
    /// The code does not match the record.
    Stale,
    Cancelled,
    Unable,
}

impl Typesetter {
    /// Typesets `text`, the document as it is in the editor, into `made`.
    pub fn live(&mut self, input: &Path, to: &str, text: &str, made: &Path, vars: &Vars, cancel: &Cancel) -> Live {
        let live = self.pass_live(input, to, text, made, vars, cancel).unwrap_or_else(|stop| match stop {
            Stop::Later(why) => Live::Later(why),
            Stop::Cancelled => Live::Cancelled,
        });
        let said = match &live {
            Live::Made { .. } => "made".to_owned(),
            other => format!("{other:?}"),
        };
        note(format!("while typing: {said}, {}", input.display()));
        live
    }

    /// The same for one that is [`outside`](Self::outside). Quarto was started by others, so the format isn't known: it is
    /// the one that gives the `.tex` they got. The mapping comes as `map`.
    pub fn live_outside(&mut self, input: &Path, text: &str, made: &Path, cancel: &Cancel) -> Live {
        let Some(outside) = &self.outside else { return Live::Later(Later::Never) };
        let mut vars = Vars::from([("PATH".to_owned(), outside.path.to_string_lossy().into_owned())]);
        prefer(&mut vars, Some(Tool::Quarto1));
        let formats = match (&outside.to, &outside.real) {
            (Some(to), _) => vec![to.clone()],
            (None, Some((_, tex))) => formats(input, text, tex),
            (None, None) => return Live::Later(Later::First),
        };
        for to in formats {
            let live = self.live(input, &to, text, made, &vars, cancel);
            let good = self.proven.as_ref().is_some_and(|((_, known, ..), good)| *good && *known == to);
            if let Some(outside) = self.outside.as_mut().filter(|_| good) {
                outside.to = Some(to);
            }
            if good || !matches!(live, Live::Later(Later::Never)) {
                return live;
            }
        }
        Live::Later(Later::Never)
    }

    fn pass_live(
        &mut self,
        input: &Path,
        to: &str,
        text: &str,
        made: &Path,
        vars: &Vars,
        cancel: &Cancel,
    ) -> Result<Live, Stop> {
        const SAVE: Stop = Stop::Later(Later::Save);
        const NEVER: Stop = Stop::Later(Later::Never);
        if self.written.as_ref().is_some_and(|(last, _)| last == text) {
            return Ok(Live::Same);
        }
        let saved = fs::read_to_string(input).map_err(|_| SAVE)?;
        let tool = preferred(vars).or(self.tool).unwrap_or(Tool::Q2);
        let draft = Draft::new(input, text, tool).ok_or(SAVE)?;
        let old = Draft::new(input, &saved, tool).ok_or(SAVE)?;
        if draft.settings != old.settings {
            return Err(SAVE);
        }
        if !pdf::uses_latex(text) {
            return Err(NEVER);
        }
        if tool == Tool::Quarto1 {
            if draft.runs || old.runs {
                return Err(SAVE);
            }
            // Pandoc would print it as it is, and the PDF would jump around while a formula is being written
            if let Some(line) = open_formula(&draft.parts.text) {
                let (file, line) = draft.parts.origin(line as u32).map_or((0, line), |(p, l)| (p as usize, l as usize));
                let file = draft.parts.file(file).unwrap_or(input).to_owned();
                return Ok(Live::Held(Some(Held { file, line, open: Some("$".into()), message: String::new() })));
            }
        }
        let tex = pdf::tex_file(input, to);
        let record = draft.runs.then(|| {
            let record = Record::load(&engine::job(&tex, None)?.folder())?;
            record.fits(&cells::key(input, text, to, vars)?).then_some(record)
        });
        // There is code but no output for it
        let record = record.map(|record| record.ok_or(SAVE)).transpose()?;
        if let Some(record) = &record {
            let out = engine::job(&tex, None).ok_or(NEVER)?.folder();
            record.restore(&out, input.parent().unwrap_or(Path::new(""))).map_err(|_| SAVE)?;
        }

        let id = (input.to_owned(), to.to_owned(), draft.settings.clone(), tool);
        if self.proven.as_ref().is_none_or(|(known, _)| *known != id) {
            // If the saved version uses different code, there is no output for it and nothing to compare with
            let same = !old.runs
                || Record::load(&engine::job(&tex, None).ok_or(NEVER)?.folder())
                    .zip(cells::key(input, &saved, to, vars))
                    .is_some_and(|(record, key)| record.fits(&key));
            if !same {
                return Err(SAVE);
            }
            let unknown = preferred(vars).or(self.tool).is_none();
            let mut convert = |text: Option<&str>| self.convert(tool, input, to, vars, record.as_ref(), text, cancel);
            let right = convert(None).map_err(|unmade| match unmade {
                Unmade::Cancelled => Stop::Cancelled,
                // The saved version already has errors
                Unmade::Unfinished(..) | Unmade::Stale => SAVE,
                // Saving will show whether the other Quarto can do it
                Unmade::Unable if unknown => Stop::Later(Later::First),
                Unmade::Unable => NEVER,
            })?;
            let ours = match convert(Some(&old.parts.text)) {
                Err(Unmade::Cancelled) => return Err(Stop::Cancelled),
                ours => ours.ok(),
            };
            // What others got counts too, if it was made from the same text
            let real = self.outside.as_ref().map(|outside| outside.real.as_ref().filter(|(text, _)| *text == saved));
            let real = match real {
                Some(None) => return Err(SAVE),
                Some(Some((_, real))) => *real == right.1,
                None => true,
            };
            let good = real && ours.is_some_and(|ours| ours.1 == right.1);
            if !good {
                note("while typing: replacing the text does not give the same LaTeX");
            }
            self.proven = Some((id, good));
        }
        if !self.proven.as_ref().is_some_and(|(_, good)| *good) {
            return Err(NEVER);
        }

        let (engine, now) = match self.convert(tool, input, to, vars, record.as_ref(), Some(&draft.parts.text), cancel)
        {
            Ok(captured) => captured,
            Err(Unmade::Cancelled) => return Err(Stop::Cancelled),
            Err(Unmade::Stale) => return Err(SAVE),
            Err(Unmade::Unable) => return Err(NEVER),
            Err(Unmade::Unfinished(message, line)) => {
                let before = self.written.as_ref().map_or(&saved, |(text, _)| text);
                let line = line.unwrap_or_else(|| changed_line(before, text));
                return Ok(Live::Held(Some(Held { file: input.to_owned(), line, open: None, message })));
            }
        };
        let now = String::from_utf8(now).map_err(|_| NEVER)?;
        let now = match &record {
            Some(record) => record.complete(&now).ok_or(SAVE)?,
            None => now,
        };
        let job = self.job(&tex, engine).ok_or(NEVER)?;
        let session = self.session.take().filter(|session| *session.job() == job);
        let mut session = session.unwrap_or_else(|| Session::resume(job.clone()));
        session.keep(self.keep);
        if session.is_new() {
            self.session = Some(session);
            return Err(Stop::Later(Later::First));
        }
        let result = session.build_unsaved(HashMap::from([(tex.clone(), now.clone())]), cancel);
        self.session = Some(session);
        let lines = || foliosync::quarto::align(&draft.parts.text, &now);
        let output = match result {
            Ok(Unsaved::Made(output)) => output,
            Ok(Unsaved::Same) => return Ok(Live::Same),
            Ok(Unsaved::Held(held)) => {
                let held = held.and_then(|held| {
                    let (file, line) = place(&draft.parts, &lines(), held.line)?;
                    Some(Held { file, line, ..held })
                });
                return Ok(Live::Held(held));
            }
            Ok(Unsaved::Unable | Unsaved::Runs) => return Err(NEVER),
            Err(_) => return Err(Stop::Cancelled),
        };
        let pdf = output.pdf.ok_or(NEVER)?;
        engine::place(&pdf, made).map_err(|_| NEVER)?;
        let lines = lines();
        let (sync, map) = match &self.outside {
            Some(_) => (None, Some(Map::of(&draft.parts, &lines))),
            None => (foliosync::quarto::sync_texts(&pdf, &draft.parts, &tex, &lines), None),
        };
        let problems = output.problems.into_iter().filter(|problem| problem.level == Level::Error);
        let problems = problems.map(|problem| {
            let here = problem.file.as_ref().is_some_and(|file| file.file_name() == tex.file_name());
            let found = problem.line.filter(|_| here).and_then(|line| place(&draft.parts, &lines, line));
            let (file, line) = found.map_or_else(|| (input.to_owned(), None), |(file, line)| (file, Some(line)));
            Problem { file: Some(file), line, ..problem }
        });
        let problems = problems.collect();
        self.written = Some((text.to_owned(), now.into_bytes()));
        Ok(Live::Made { sync, map, problems })
    }

    /// Has Quarto produce the `.tex` without typesetting it or touching other files. `record` stands in for the code, and
    /// `text` for the text on disk.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn convert(
        &mut self,
        tool: Tool,
        input: &Path,
        to: &str,
        vars: &Vars,
        record: Option<&Record>,
        text: Option<&str>,
        cancel: &Cancel,
    ) -> Result<(Engine, Vec<u8>), Unmade> {
        let unable = |_| Unmade::Unable;
        let tex = pdf::tex_file(input, to);
        // Quarto writes a `.tex` next to the document; if the user is keeping one there, put it back afterwards. But
        // not if it has been written again since
        let kept = tex.exists().then(|| fs::read(&tex)).transpose().map_err(unable)?;
        if kept.is_some() && !pdf::generated(&tex) {
            return Err(Unmade::Unable);
        }
        let out = engine::job(&tex, None).ok_or(Unmade::Unable)?.folder();
        let mut hook = match record {
            Some(record) => Hook::fill(&out, record),
            None => Hook::new(&out, "text", "unused.json"),
        }
        .map_err(unable)?;
        if tool == Tool::Quarto1 {
            fs::write(&hook.filter, cells::TEXT_FILTER).map_err(unable)?;
        }
        if let Some(text) = text {
            let file = out.join("unsaved.qmd");
            fs::write(&file, text).map_err(unable)?;
            hook.text = Some(file);
        }
        let name = out.file_name().ok_or(Unmade::Unable)?.to_string_lossy();
        hook.aside = Some(format!(".quarto/overglyph/{name}/aside"));
        let extras = input.with_extension("");
        let extras =
            extras.with_file_name(format!("{}_files", extras.file_name().unwrap_or_default().to_string_lossy()));
        let had = extras.exists();
        self.capture = Some(None);
        self.written_at = (tex.clone(), None);
        let typesetter = &std::cell::RefCell::new(Some(&mut *self));
        let order = Order { input, to: Some(to), execute: false, sync: true, vars, typesetter, hook: Some(&hook) };
        // It doesn't get to clean up, because it is stopped once the `.tex` is there
        let temp = std::env::temp_dir().join(format!("overglyph-{}-{}", std::process::id(), next()));
        fs::create_dir_all(&temp).map_err(unable)?;
        let mut vars = vars.clone();
        for name in ["TMPDIR", "TEMP", "TMP"] {
            vars.insert(name.to_owned(), temp.to_string_lossy().into_owned());
        }
        let order = Order { vars: &vars, ..order };
        let begun = Instant::now();
        let result = render(tool, &order, cancel);
        let captured = self.capture.take().flatten();
        let _ = fs::remove_dir_all(&temp);
        let (time, done) = (begun.elapsed().as_secs_f32(), captured.is_some());
        note(format!("while typing: {tool:?} converted to {to}, {done}, {time:.2} s"));
        let now = fs::metadata(&tex).and_then(|about| about.modified()).ok();
        if self.written_at.1.is_none_or(|ours| Some(ours) == now)
            && !(cancel.cancelled() && self.written_at.1.is_none())
        {
            let _ = match kept {
                Some(old) => fs::write(&tex, old),
                None => fs::remove_file(&tex),
            };
        }
        let _ = fs::remove_dir_all(out.join("aside"));
        if !had && !cancel.cancelled() {
            // Quarto leaves empty folders behind if it can't finish
            let _ = fs::remove_dir(extras.join("mediabag")).and_then(|()| fs::remove_dir(&extras));
        }
        match (result, captured) {
            _ if cancel.cancelled() => Err(Unmade::Cancelled),
            (_, Some(captured)) => Ok(captured),
            (Err(Failure::Cancelled), None) => Err(Unmade::Cancelled),
            (Ok((output, console)), None) => Err(unmade(&output.problems, &console)),
            (Err(_), None) => Err(Unmade::Unable),
        }
    }

    /// The document has now really been typeset after a save. If the same text was typeset unsaved with a different
    /// result, that method is not used again.
    pub(crate) fn compare(&mut self, text: &str) {
        let Some((_, tex)) = &self.last else { return };
        if let Some((before, ours)) = self.written.take()
            && before == text
            && ours != *tex
            && let Some((_, good)) = &mut self.proven
        {
            note("while typing: the saved document gives other LaTeX");
            *good = false;
        }
    }
}

/// Why Quarto did not produce it. Auto-save also saves half-written text, so errors in the version on disk count as
/// unfinished too.
fn unmade(problems: &[Problem], console: &str) -> Unmade {
    if let Some((_, message)) = console.split_once("overglyph: unfinished: ") {
        return Unmade::Unfinished(message.lines().next().unwrap_or_default().trim().to_owned(), None);
    }
    if console.contains("overglyph: stale") {
        return Unmade::Stale;
    }
    let missing = ["Pandoc Version Too Old", "Pandoc Not Found"].iter().any(|text| console.contains(text));
    match problems.iter().find(|problem| problem.level == Level::Error).filter(|_| !missing) {
        Some(problem) => Unmade::Unfinished(problem.message.clone(), problem.line),
        None => Unmade::Unable,
    }
}

/// The line (from 1) of a `$` that starts a formula without an end, by Pandoc's rules: a formula ends within its
/// paragraph, and `$5` is money.
fn open_formula(text: &str) -> Option<usize> {
    let (mut open, mut fence): (Option<(usize, usize)>, usize) = (None, 0);
    for (number, line) in text.lines().enumerate() {
        let ticks = line.trim_start().bytes().take_while(|b| *b == b'`').count();
        if fence > 0 || ticks >= 3 {
            fence = match fence {
                0 => ticks,
                _ if ticks >= fence => 0,
                _ => fence,
            };
            continue;
        }
        if line.trim().is_empty() {
            if open.is_some() {
                break;
            }
            continue;
        }
        let bytes = line.as_bytes();
        let space = |at: Option<&u8>| at.is_none_or(u8::is_ascii_whitespace);
        let digit = |at: Option<&u8>| at.is_some_and(u8::is_ascii_digit);
        let (mut at, mut code) = (0, false);
        while at < bytes.len() {
            let here = at;
            at += 1;
            match bytes[here] {
                b'\\' => at += 1,
                b'`' if open.is_none() => code = !code,
                b'$' if !code => {
                    let double = bytes.get(at) == Some(&b'$');
                    at += usize::from(double);
                    let before = here.checked_sub(1).and_then(|at| bytes.get(at));
                    match open {
                        Some((_, 2)) if double => open = None,
                        Some((_, 1)) if !double && !space(before) && !digit(bytes.get(at)) => open = None,
                        Some(_) => {}
                        None if double => open = Some((number + 1, 2)),
                        None if !space(bytes.get(at)) && !digit(bytes.get(at)) => open = Some((number + 1, 1)),
                        None => {}
                    }
                }
                _ => {}
            }
        }
    }
    open.map(|(line, _)| line)
}

/// Returns which file and line this line of the `.tex` came from.
fn place(parts: &Parts, lines: &[Origin], line: usize) -> Option<(PathBuf, usize)> {
    let origin = lines.get(line)?;
    let (part, line) = parts.origin(origin.lines.first().copied().or(origin.near)?)?;
    Some((parts.file(part as usize)?.to_owned(), line as usize))
}

/// Returns the last changed line, counted from 1. Whatever cannot be parsed is most likely there.
fn changed_line(old: &str, new: &str) -> usize {
    let count = new.lines().count().max(1);
    let same = new.lines().rev().zip(old.lines().rev()).take_while(|(new, old)| new == old).count();
    let first = new.lines().zip(old.lines()).take_while(|(new, old)| new == old).count() + 1;
    (count - same.min(count)).max(first).clamp(1, count)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn guesses_the_format() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("_quarto.yml"), "project:\n  type: default\nformat:\n  acm-pdf: default\n").unwrap();
        let text = "---\ntitle: A pdf\nformat:\n  beamer: default\n  \"x-beamer\": default\n---\nthe-pdf\n";
        let of =
            |class: &str| formats(&dir.path().join("a.qmd"), text, format!("\\documentclass{{{class}}}").as_bytes());
        assert_eq!(of("article"), ["pdf", "acm-pdf", "beamer", "x-beamer"]);
        assert_eq!(of("beamer"), ["beamer", "x-beamer", "pdf", "acm-pdf"]);
    }

    #[test]
    fn finds_formulas_without_an_end() {
        let fine = "It is $5, or \\$x, `$x`, $x^2$, $3$ and $x$.\n\n$$\na^2\n$$ {#eq-a}\n\n```\n$y\n```\n$a\nb$\n";
        assert_eq!(open_formula(fine), None);
        assert_eq!(open_formula(&format!("{fine}\nIs $x^2 so.\n\nMore $y$.\n")), Some(13));
        assert_eq!(open_formula("a\n\n$$\nx^2\n\nb\n"), Some(3));
    }

    #[test]
    fn finds_the_changed_line() {
        assert_eq!(changed_line("a\nb\nc\n", "a\nb $x\nc\n"), 2);
        assert_eq!(changed_line("a\nb\nc\n", "a\nb\nc\nd\n"), 4);
        assert_eq!(changed_line("a\nb\nc\n", "a\nc\n"), 2);
        assert_eq!(changed_line("", ""), 1);
    }
}
