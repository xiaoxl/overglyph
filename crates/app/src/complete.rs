//! 把补全接到编辑器上。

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

/// 一个窗口的标签共用的：项目里有哪些名字和文件。
#[derive(Default)]
pub struct Library {
    /// 标签、文献和文件。
    pub index: Arc<Index>,
    /// LaTeX 主文件所在的文件夹。
    pub base: Option<PathBuf>,
    /// LaTeX 的标签指的是什么，例如“公式 (2.4)”。
    pub numbers: Arc<HashMap<String, String>>,
}

/// 标签现在的格式和位置，改名后会变。
#[derive(Default)]
pub struct Place {
    /// 格式。
    pub language: Language,
    /// 磁盘上的位置。
    pub path: Option<PathBuf>,
}

/// 给一个编辑器用的补全。
pub struct Completer {
    /// 所在窗口的项目。
    pub library: Rc<RefCell<Library>>,
    /// 正在写的文件。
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
        let (index, base, numbers) = {
            let library = self.library.borrow();
            (library.index.clone(), library.base.clone(), library.numbers.clone())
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
            let found =
                complete(&Document { text: &text, cursor: offset, language, path, base, unit, numbers }, &index);
            Ok(CompletionResponse::Array(found.into_iter().map(|s| item(s, &rope)).collect()))
        })
    }

    fn is_completion_trigger(&self, _: usize, new_text: &str, _: &mut App) -> bool {
        // 粘贴进来一大段时不用补全
        let mut chars = new_text.chars();
        let typed = |c: char| c.is_alphanumeric() || "\\{@,:-_./(* ".contains(c);
        match (chars.next(), chars.next()) {
            // 输入左括号时，编辑器会同时补上右括号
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
