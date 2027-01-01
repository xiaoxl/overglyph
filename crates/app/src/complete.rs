//! Connects completion to the editor.

use std::cell::RefCell;
use std::collections::HashMap;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;

use gpui_kit::component::input::{CompletionProvider, Position, Rope, RopeExt as _};
use gpui_kit::{App, AppContext as _, Task, Window};
use lsp_types::{CompletionContext, CompletionItem, CompletionResponse, CompletionTextEdit, Range, TextEdit};
use overglyph_core::complete::{Document, Index, Suggestion, complete, worth_asking};
use overglyph_core::language::Language;

use crate::session::Session;

/// Shared by all tabs of a window: which names and files the project has.
#[derive(Default)]
pub struct Library {
    /// Labels, references and files.
    pub index: Arc<Index>,
    /// The folder of the main LaTeX file.
    pub base: Option<PathBuf>,
    /// Every folder in which LaTeX looks for the files it is told to read.
    pub folders: Arc<Vec<PathBuf>>,
    /// What each LaTeX label refers to, e.g. "Equation (2.4)".
    pub numbers: Arc<HashMap<String, String>>,
}

/// The tab's current format and location; both can change after a rename.
#[derive(Default)]
pub struct Place {
    /// The format.
    pub language: Language,
    /// The location on disk.
    pub path: Option<PathBuf>,
}

/// Completion for one editor.
pub struct Completer {
    /// The project of the window it is in.
    pub library: Rc<RefCell<Library>>,
    /// The file being written.
    pub place: Rc<RefCell<Place>>,
}

impl CompletionProvider for Completer {
    fn completions(
        &self,
        text: &Rope,
        offset: usize,
        _: CompletionContext,
        _: &mut Window,
        cx: &mut App,
    ) -> Task<anyhow::Result<CompletionResponse>> {
        let (index, base, folders, numbers) = {
            let library = self.library.borrow();
            (library.index.clone(), library.base.clone(), library.folders.clone(), library.numbers.clone())
        };
        let (language, path) = {
            let place = self.place.borrow();
            (place.language, place.path.clone())
        };
        let row = text.offset_to_position(offset).line;
        let line = text.slice(text.position_to_offset(&Position::new(row, 0))..offset).to_string();
        if !worth_asking(&line, language) {
            return Task::ready(Ok(CompletionResponse::Array(vec![])));
        }
        let rope = text.clone();
        let unit = " ".repeat(cx.global::<Session>().settings().tab_width);
        cx.background_spawn(async move {
            let text = rope.to_string();
            let (path, base) = (path.as_deref(), base.as_deref());
            let (unit, numbers) = (&*unit, &*numbers);
            let document =
                Document { text: &text, cursor: offset, language, path, base, folders: &folders, unit, numbers };
            let found = complete(&document, &index);
            Ok(CompletionResponse::Array(found.into_iter().map(|s| item(s, &rope)).collect()))
        })
    }

    fn is_completion_trigger(&self, _: usize, new_text: &str, _: &mut App) -> bool {
        // No completion when a large piece of text is pasted.
        let mut chars = new_text.chars();
        let typed = |c: char| c.is_alphanumeric() || "\\{@,:-_./(* ".contains(c);
        match (chars.next(), chars.next()) {
            // When an opening bracket is typed, the editor inserts the closing one along with it.
            (Some('{'), Some('}')) | (Some('('), Some(')')) => chars.next().is_none(),
            (Some(c), None) => typed(c),
            _ => false,
        }
    }
}

fn item(s: Suggestion, rope: &Rope) -> CompletionItem {
    let at = |offset| rope.offset_to_position(offset);
    let end = at(s.replace.end);
    let after = (!s.after.is_empty()).then(|| vec![TextEdit::new(Range::new(end, end), s.after)]);
    CompletionItem {
        label: s.label,
        detail: (!s.detail.is_empty()).then_some(s.detail),
        text_edit: Some(CompletionTextEdit::Edit(TextEdit::new(Range::new(at(s.replace.start), end), s.insert))),
        additional_text_edits: after,
        ..CompletionItem::default()
    }
}
