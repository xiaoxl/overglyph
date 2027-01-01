//! 没存盘的 `.qmd` 也排成 PDF。
//!
//! 仍然由 q2 转换：它照常读磁盘上的文档和项目，我们的过滤器在它刚读完时把文字换成编辑器里的，
//! 代码的输出用记下来的。得到 `.tex` 就停下，由等着的引擎来排。磁盘上的 `.qmd` 和 PDF 都不动，
//! 直到真的排好了才换掉 PDF。
//!
//! 换文字的办法是不是可靠，第一次先拿磁盘上的样子试：换和不换，得到的 `.tex` 要一字不差。

use std::collections::HashMap;
use std::fs;
use std::path::Path;

use host::process::Cancel;
use overglyph_tex::log::{Level, Problem};
use overglyph_tex::quicktex::notes::note;
use overglyph_tex::quicktex::{Engine, Held, Session, Unsaved};
use overglyph_tex::synctex::{Origin, SyncTex};

use crate::cells::{self, Draft, Record};
use crate::{Failure, Hook, Order, Tool, Typesetter, Vars, engine, pdf, render};

/// 为什么现在排不了没存盘的。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Later {
    /// 代码或设置改了，要存盘以后才能更新。
    Save,
    /// 还没有存盘以后排好的结果。
    First,
    /// 这份文档不行，例如只能用 Quarto 1，或者引擎用不了。
    Never,
}

/// 没存盘的排得怎么样。
#[derive(Debug)]
pub enum Live {
    /// 排好了，PDF 已经换成新的。
    Made {
        /// 和编辑器里的样子的对应关系。
        sync: Option<SyncTex>,
        /// 排版时的问题，能找到行的换成了 `.qmd` 的行。
        problems: Vec<Problem>,
    },
    /// 和上次一样。
    Same,
    /// 写到一半，留着上一份。
    Held(Option<Held>),
    /// 现在不行。
    Later(Later),
    /// 被取消了。
    Cancelled,
}

enum Stop {
    Later(Later),
    Cancelled,
}

/// 没有得到 `.tex`。
pub(crate) enum Unmade {
    /// 写到一半，读不懂。知道在哪一行就写上。
    Unfinished(String, Option<usize>),
    /// 代码和记录的对不上。
    Stale,
    Cancelled,
    Unable,
}

impl Typesetter {
    /// 把编辑器里的样子 `text` 排成 `made`。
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
        if !pdf::uses_latex(text) || self.tool == Some(Tool::Quarto1) {
            return Err(NEVER);
        }
        let tex = pdf::tex_file(input, to);
        let record = draft.runs.then(|| {
            let record = Record::load(&engine::job(&tex, None)?.folder())?;
            record.fits(&cells::key(input, text, to, vars)?).then_some(record)
        });
        // 有代码，但是没有它的输出
        let record = record.map(|record| record.ok_or(SAVE)).transpose()?;
        if let Some(record) = &record {
            let out = engine::job(&tex, None).ok_or(NEVER)?.folder();
            record.restore(&out, input.parent().unwrap_or(Path::new(""))).map_err(|_| SAVE)?;
        }

        let id = (input.to_owned(), to.to_owned(), draft.settings.clone());
        if self.proven.as_ref().is_none_or(|(known, _)| *known != id) {
            // 存盘的样子用的代码不一样时，没有它的输出，没法比
            let same = !old.runs
                || Record::load(&engine::job(&tex, None).ok_or(NEVER)?.folder())
                    .zip(cells::key(input, &saved, to, vars))
                    .is_some_and(|(record, key)| record.fits(&key));
            if !same {
                return Err(SAVE);
            }
            let mut convert = |text| self.convert(input, to, vars, record.as_ref(), text, cancel);
            let right = convert(None).map_err(|unmade| match unmade {
                Unmade::Cancelled => Stop::Cancelled,
                // 存盘的样子就有错
                Unmade::Unfinished(..) | Unmade::Stale => SAVE,
                Unmade::Unable => NEVER,
            })?;
            let ours = match convert(Some(&old.text)) {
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

        let (engine, now) = match self.convert(input, to, vars, record.as_ref(), Some(&draft.text), cancel) {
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
        if session.is_new() {
            self.session = Some(session);
            return Err(Stop::Later(Later::First));
        }
        let result = session.build_unsaved(HashMap::from([(tex.clone(), now.clone())]), cancel);
        self.session = Some(session);
        let lines = || pdf::align(text, &now);
        let output = match result {
            Ok(Unsaved::Made(output)) => output,
            Ok(Unsaved::Same) => return Ok(Live::Same),
            Ok(Unsaved::Held(held)) => {
                let held = held.and_then(|held| {
                    let line = place(&lines(), held.line)?;
                    Some(Held { file: input.to_owned(), line, ..held })
                });
                return Ok(Live::Held(held));
            }
            Ok(Unsaved::Unable) => return Err(NEVER),
            Err(_) => return Err(Stop::Cancelled),
        };
        let pdf = output.pdf.ok_or(NEVER)?;
        engine::place(&pdf, made).map_err(|_| NEVER)?;
        let lines = lines();
        let sync = pdf::sync_texts(&pdf, input, &tex, &lines);
        let problems = output.problems.into_iter().filter(|problem| problem.level == Level::Error);
        let problems = problems.map(|problem| {
            let here = problem.file.as_ref().is_some_and(|file| file.file_name() == tex.file_name());
            let line = problem.line.filter(|_| here).and_then(|line| place(&lines, line));
            Problem { file: Some(input.to_owned()), line, ..problem }
        });
        let problems = problems.collect();
        self.written = Some((text.to_owned(), now.into_bytes()));
        Ok(Live::Made { sync, problems })
    }

    /// 让 q2 做出 `.tex`，不排，也不动别的文件。`record` 代替代码，`text` 代替磁盘上的文字。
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
        // Quarto 会在文档旁边写 `.tex`；用户要留着的那一份，做完放回去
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

    /// 存盘以后真的排过了。没存盘时排过同样的文字，结果却不一样，以后就不再用那个办法。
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

/// q2 为什么没有做出来。自动保存会把写到一半的也存盘，所以磁盘上的有错也算没写完。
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

/// `.tex` 的这一行来自 `.qmd` 的哪一行。
fn place(lines: &[Origin], line: usize) -> Option<usize> {
    let origin = lines.get(line)?;
    origin.lines.first().copied().or(origin.near).map(|line| line as usize)
}

/// 改的最后一行，从 1 开始。读不懂的多半就在那里。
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
