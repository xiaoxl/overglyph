//! Typesets an unsaved `.qmd` to PDF too.
//!
//! The conversion is still done by q2: it reads the document and project on disk as usual, and our filter replaces the
//! text with the editor's right after it has been read, using the recorded output for the code. It stops once there is
//! a `.tex`, which the standby engine typesets. The `.qmd` and PDF on disk are left alone, and the PDF is replaced only
//! once typesetting has really succeeded.
//!
//! Whether replacing the text is reliable is first tested with the version on disk: the `.tex` must be identical to the
//! letter with and without the replacement.

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};

use host::process::Cancel;
use overglyph_tex::log::{Level, Problem};
use overglyph_tex::quicktex::notes::note;
use overglyph_tex::quicktex::{Engine, Held, Session, Unsaved};
use overglyph_tex::synctex::{Origin, SyncTex};

use crate::cells::{self, Draft, Record};
use crate::parts::Parts;
use crate::{Failure, Hook, Order, Tool, Typesetter, Vars, engine, pdf, preferred, render};

/// Why unsaved content cannot be typeset now.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Later {
    /// Code or settings changed, so it can only update after a save.
    Save,
    /// There is no result from a saved version yet.
    First,
    /// This document cannot do it, for example because it only works with Quarto 1 or the engine cannot be used.
    Never,
}

/// How typesetting the unsaved content went.
#[derive(Debug)]
pub enum Live {
    /// Done; the PDF has been replaced with the new one.
    Made {
        /// The mapping to the text in the editor.
        sync: Option<SyncTex>,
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
        let (draft, old) = (Draft::new(input, text).ok_or(SAVE)?, Draft::new(input, &saved).ok_or(SAVE)?);
        if draft.settings != old.settings {
            return Err(SAVE);
        }
        if !pdf::uses_latex(text) || self.tool == Some(Tool::Quarto1) || preferred(vars) == Some(Tool::Quarto1) {
            return Err(NEVER);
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

        let id = (input.to_owned(), to.to_owned(), draft.settings.clone());
        if self.proven.as_ref().is_none_or(|(known, _)| *known != id) {
            // If the saved version uses different code, there is no output for it and nothing to compare with
            let same = !old.runs
                || Record::load(&engine::job(&tex, None).ok_or(NEVER)?.folder())
                    .zip(cells::key(input, &saved, to, vars))
                    .is_some_and(|(record, key)| record.fits(&key));
            if !same {
                return Err(SAVE);
            }
            let mut convert = |text: Option<&str>| self.convert(input, to, vars, record.as_ref(), text, cancel);
            let right = convert(None).map_err(|unmade| match unmade {
                Unmade::Cancelled => Stop::Cancelled,
                // The saved version already has errors
                Unmade::Unfinished(..) | Unmade::Stale => SAVE,
                Unmade::Unable => NEVER,
            })?;
            let ours = match convert(Some(&old.parts.text)) {
                Err(Unmade::Cancelled) => return Err(Stop::Cancelled),
                ours => ours.ok(),
            };
            let good = ours.is_some_and(|ours| ours.1 == right.1);
            if !good {
                note("while typing: replacing the text does not give the same LaTeX");
            }
            self.proven = Some((id, good));
        }
        if !self.proven.as_ref().is_some_and(|(_, good)| *good) {
            return Err(NEVER);
        }

        let (engine, now) = match self.convert(input, to, vars, record.as_ref(), Some(&draft.parts.text), cancel) {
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
        let job = engine::job(&tex, Some(engine)).ok_or(NEVER)?;
        let session = self.session.take().filter(|session| *session.job() == job);
        let mut session = session.unwrap_or_else(|| Session::resume(job.clone()));
        session.keep(self.keep);
        if session.is_new() {
            self.session = Some(session);
            return Err(Stop::Later(Later::First));
        }
        let result = session.build_unsaved(HashMap::from([(tex.clone(), now.clone())]), cancel);
        self.session = Some(session);
        let lines = || pdf::align(&draft.parts.text, &now);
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
        let sync = pdf::sync_texts(&pdf, &draft.parts, &tex, &lines);
        let problems = output.problems.into_iter().filter(|problem| problem.level == Level::Error);
        let problems = problems.map(|problem| {
            let here = problem.file.as_ref().is_some_and(|file| file.file_name() == tex.file_name());
            let found = problem.line.filter(|_| here).and_then(|line| place(&draft.parts, &lines, line));
            let (file, line) = found.map_or_else(|| (input.to_owned(), None), |(file, line)| (file, Some(line)));
            Problem { file: Some(file), line, ..problem }
        });
        let problems = problems.collect();
        self.written = Some((text.to_owned(), now.into_bytes()));
        Ok(Live::Made { sync, problems })
    }

    /// Has q2 produce the `.tex` without typesetting it or touching other files. `record` stands in for the code, and
    /// `text` for the text on disk.
    pub(crate) fn convert(
        &mut self,
        input: &Path,
        to: &str,
        vars: &Vars,
        record: Option<&Record>,
        text: Option<&str>,
        cancel: &Cancel,
    ) -> Result<(Engine, Vec<u8>), Unmade> {
        let unable = |_| Unmade::Unable;
        let tex = pdf::tex_file(input, to);
        // Quarto writes a `.tex` next to the document; if the user is keeping one there, put it back afterwards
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
        if let Some(text) = text {
            let file = out.join("unsaved.qmd");
            fs::write(&file, text).map_err(unable)?;
            hook.text = Some(file);
        }
        let name = out.file_name().ok_or(Unmade::Unable)?.to_string_lossy();
        hook.aside = Some(format!(".quarto/overglyph/{name}/aside"));
        self.capture = Some(None);
        let typesetter = &std::cell::RefCell::new(Some(&mut *self));
        let order = Order { input, to: Some(to), execute: false, sync: true, vars, typesetter, hook: Some(&hook) };
        let result = render(Tool::Q2, &order, cancel);
        let captured = self.capture.take().flatten();
        let _ = match kept {
            Some(old) => fs::write(&tex, old),
            None => fs::remove_file(&tex),
        };
        let _ = fs::remove_dir_all(out.join("aside"));
        match (result, captured) {
            (Err(Failure::Cancelled), _) => Err(Unmade::Cancelled),
            _ if cancel.cancelled() => Err(Unmade::Cancelled),
            (_, Some(captured)) => Ok(captured),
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

/// Why q2 did not produce it. Auto-save also saves half-written text, so errors in the version on disk count as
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
    fn finds_the_changed_line() {
        assert_eq!(changed_line("a\nb\nc\n", "a\nb $x\nc\n"), 2);
        assert_eq!(changed_line("a\nb\nc\n", "a\nb\nc\nd\n"), 4);
        assert_eq!(changed_line("a\nb\nc\n", "a\nc\n"), 2);
        assert_eq!(changed_line("", ""), 1);
    }
}
