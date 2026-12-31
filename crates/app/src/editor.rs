//! 一个标签：一份文档和它的编辑器。

use std::cell::RefCell;
use std::ops::{Range, RangeInclusive};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use gpui_kit::component::RopeExt as _;
use gpui_kit::component::button::Button;
use gpui_kit::component::input::{
    Editor, EditorState, GutterDecoration, GutterDecorationCollection, InputEvent, LineDecoration,
    LineDecorationProvider, Rope, highlight_contains,
};
use gpui_kit::component::{ActiveTheme as _, Sizable as _, h_flex, v_flex};
use gpui_kit::*;
use i18n::{Msg, fill, t};
use overglyph_core::file::{Format, Loaded, Stamp};
use overglyph_core::language::Language;
use overglyph_core::recovery::Draft;

use overglyph_git::diff::{self, Lines};

use crate::complete::{Completer, Library, Place};
use crate::dock::{Panel, Zone};
use crate::fault::{self, Fault};
use crate::picture::is_picture;
use crate::preview::mark_color;
use crate::session::Session;
use crate::settings::tab_size;

/// 停止输入多久后写恢复文件。
const DRAFT_DELAY: Duration = Duration::from_secs(1);

/// 停止输入多久后重新看哪些行改过。
const COMPARE_DELAY: Duration = Duration::from_millis(200);

/// 正在实时预览时，停止输入多久后保存，单位是秒。
const LIVE_DELAY: f64 = 0.5;

/// 文档从哪里来。
pub enum Source {
    /// 新文件，带编号。
    New(usize),
    /// 磁盘上的文件。
    File(PathBuf, Loaded),
    /// 上次没保存的内容。
    Draft(Draft, usize),
}

struct Marks(Rc<RefCell<Vec<usize>>>);

impl LineDecorationProvider for Marks {
    fn line_decorations(&self, rows: Range<usize>, cx: &App) -> Vec<LineDecoration> {
        let marks = self.0.borrow();
        let from = marks.partition_point(|row| *row < rows.start);
        let seen = marks[from..].iter().take_while(|row| **row < rows.end);
        seen.map(|row| LineDecoration::new(*row).with_background(mark_color(cx))).collect()
    }
}

/// 哪一次提交里的哪个文件。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Commit {
    /// 提交的编号。
    pub id: String,
    /// 从仓库的根算起。还没有提交过的文件是 `None`。
    pub path: Option<PathBuf>,
}

/// 粘贴进来的一张图片。
#[derive(Clone)]
pub enum Pasted {
    /// 截图之类，只有内容。
    Image(Image),
    /// 在文件管理器里复制的文件。
    File(PathBuf),
}

/// 剪贴板里的图片；同时有文字时（例如从 Word 复制的）算文字。
fn pictures(item: &ClipboardItem) -> Vec<Pasted> {
    let entries = item.entries();
    if entries.iter().any(|entry| matches!(entry, ClipboardEntry::String(text) if !text.text().is_empty())) {
        return vec![];
    }
    let mut found = vec![];
    for entry in entries {
        match entry {
            ClipboardEntry::Image(image) => found.push(Pasted::Image(image.clone())),
            ClipboardEntry::ExternalPaths(paths) if paths.paths().iter().all(|path| is_picture(path)) => {
                found.extend(paths.paths().iter().cloned().map(Pasted::File));
            }
            _ => {}
        }
    }
    // 从文件管理器复制的，文件比缩略图可靠
    if found.iter().any(|one| matches!(one, Pasted::File(_))) {
        found.retain(|one| matches!(one, Pasted::File(_)));
    } else {
        found.truncate(1);
    }
    found
}

/// 标签向窗口报告的事。
pub enum TabEvent {
    /// 编辑器得到焦点。
    Focused,
    /// 在它那一组里显示出来了。
    Shown,
    /// 内容、名字或保存状态变了。
    Changed,
    /// 内容变了。
    Typed,
    /// 用户点了关闭。
    Close,
    /// 粘贴了图片。
    Pictures(Vec<Pasted>),
    /// 停止输入一会儿了，可以自动保存。
    AutoSave,
    /// 用户要改这个参考文件。
    AllowEdit,
}

/// 一个标签。
pub struct Tab {
    /// 编号，也是恢复文件的编号。
    pub id: u64,
    /// 上次编译的错误，和正在写、还没有写对的地方。
    faults: Vec<Fault>,
    half: Option<Fault>,
    /// 上次有几行，用来知道多了几行。
    rows: usize,
    /// 编辑器，内容在里面。
    pub editor: Entity<EditorState>,
    /// 磁盘上的位置；没存过的是 `None`。
    pub path: Option<PathBuf>,
    /// 编码和换行。
    pub format: Format,
    /// 上次读写时文件的样子。
    pub stamp: Option<Stamp>,
    /// 格式。
    pub language: Language,
    /// 正在写文件。
    pub saving: bool,
    /// 已经提醒过文件被别的程序改了。
    pub conflict: bool,
    /// 在当前项目以外。
    pub reference: bool,
    /// 是参考文件，但用户说了要改。
    pub allowed: bool,
    /// 正在实时预览，停下来就尽快保存。
    pub hurry: bool,
    /// 补全要知道的格式和位置。
    place: Rc<RefCell<Place>>,
    /// 要滚到这一行在顶端，还能试几帧。
    scroll: Option<(usize, u8)>,
    /// 和 PDF 上选中的内容对应的行，从 0 开始，已排序。
    marks: Rc<RefCell<Vec<usize>>>,
    /// 上次提交里的内容，和它是哪一次提交的。
    committed: (Option<Commit>, Option<Arc<str>>),
    /// 行号旁边标出的改动。
    changes: Vec<Lines>,
    gutter: Option<GutterDecorationCollection>,
    comparing: Option<Task<()>>,
    /// 磁盘上的内容；`None` 表示磁盘上没有或已经不同，一定要保存。
    saved: Option<Rope>,
    number: usize,
    dirty: bool,
    draft_timer: Option<Task<()>>,
    save_timer: Option<Task<()>>,
    /// 上次自动保存没有成功，已经说过了。
    pub save_failed: bool,
    _subscriptions: Vec<Subscription>,
}

impl EventEmitter<TabEvent> for Tab {}

impl Tab {
    /// 建一个标签。
    pub fn new(source: Source, library: Rc<RefCell<Library>>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let id = cx.global_mut::<Session>().next_id();
        let settings = cx.global::<Session>().settings().clone();
        let recovered = matches!(source, Source::Draft(..));
        let (path, text, format, stamp, number) = match source {
            Source::New(n) => (None, String::new(), Format::default(), None, n),
            Source::File(path, l) => (Some(path), l.text, l.format, Some(l.stamp), 0),
            Source::Draft(d, n) => (d.path, d.text, d.format, d.stamp, n),
        };
        let language = path.as_deref().map_or(Language::Markdown, Language::of);
        let editor = cx.new(|cx| {
            EditorState::new(window, cx)
                .language(language.id())
                .line_number(settings.line_numbers)
                .soft_wrap(settings.wrap)
                .auto_close(settings.auto_close)
                .tab_size(tab_size(&settings))
                .searchable(true)
                .default_value(text)
        });
        let marks = Rc::new(RefCell::new(vec![]));
        let provider = Rc::new(Marks(marks.clone()));
        let place = Rc::new(RefCell::new(Place { language, path: path.clone() }));
        let completer = Rc::new(Completer { library, place: place.clone() });
        editor.update(cx, |e, cx| {
            drop(e.create_line_decorations_collection(provider, cx));
            let lsp = e.lsp_mut();
            lsp.completion_provider = Some(completer);
            lsp.completion_menu.max_width = px(480.);
            lsp.set_completion_highlighter(Rc::new(highlight_contains));
        });
        let subscriptions = vec![cx.subscribe(&editor, |this, _, event, cx| match event {
            InputEvent::Change => this.edited(cx),
            InputEvent::Focus => cx.emit(TabEvent::Focused),
            _ => {}
        })];
        let saved = (!recovered).then(|| editor.read(cx).text().clone());
        let rows = editor.read(cx).text().lines_len();
        let mut tab = Tab {
            id,
            faults: vec![],
            half: None,
            rows,
            editor,
            path,
            format,
            stamp,
            language,
            saving: false,
            conflict: false,
            reference: false,
            allowed: false,
            hurry: false,
            place,
            scroll: None,
            marks,
            committed: (None, None),
            changes: vec![],
            gutter: None,
            comparing: None,
            saved,
            number,
            dirty: false,
            draft_timer: None,
            save_timer: None,
            save_failed: false,
            _subscriptions: subscriptions,
        };
        tab.dirty = tab.differs(cx);
        if tab.dirty {
            tab.write_draft(cx);
        }
        tab
    }

    /// 标签上的名字。
    pub fn name(&self) -> SharedString {
        match self.path.as_deref().and_then(Path::file_name) {
            Some(name) => name.to_string_lossy().into_owned().into(),
            None => fill(t(Msg::DocumentUntitled), &[("n", &self.number)]).into(),
        }
    }

    /// 标出一些行（从 0 开始，已排序），看不到第一行时滚过去。
    pub fn mark(&mut self, lines: Vec<usize>, window: &mut Window, cx: &mut Context<Self>) {
        let first = lines.first().copied();
        if self.marks.replace(lines).is_empty() && first.is_none() {
            return;
        }
        self.editor.update(cx, |_, cx| cx.notify());
        let seen = self.editor.read(cx).visible_row_range();
        if let Some(first) = first.filter(|first| seen.is_some_and(|seen| !seen.contains(first))) {
            // 不动光标：那样会把焦点从 PDF 抢过来
            self.scroll_to_line(first.saturating_sub(5), window, cx);
        }
    }

    /// 滚到这一行（从 0 开始）在顶端，光标不动。
    pub fn scroll_to_line(&mut self, line: usize, window: &mut Window, cx: &mut Context<Self>) {
        self.scroll = Some((line, 8));
        self.scroll_step(window, cx);
    }

    /// 选中了哪些行，从 1 开始；没有选中是 `None`。
    pub fn selected_lines(&self, cx: &App) -> Option<RangeInclusive<usize>> {
        let editor = self.editor.read(cx);
        let range = editor.selected_range();
        if range.is_empty() {
            return None;
        }
        let line = |at| editor.text().offset_to_position(at).line as usize + 1;
        // 选到下一行的开头，不算选中下一行
        let last = if editor.text().char_at(range.end - 1) == Some('\n') { range.end - 1 } else { range.end };
        Some(line(range.start)..=line(last))
    }

    /// 正在滚到某一行。
    pub fn scrolling(&self) -> bool {
        self.scroll.is_some()
    }

    /// 自动换行让各行高度不同，要画出来才知道，所以先估计再校正。
    fn scroll_step(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some((line, left)) = self.scroll else { return };
        let done = self.editor.update(cx, |e, cx| {
            let Some(top) = e.visible_row_range().map(|rows| rows.start) else { return true };
            let Some(area) = e.row_bounds(top).map(|b| (b.origin.y, b.size.height)) else { return true };
            let by = match e.row_bounds(line) {
                Some(row) => row.origin.y - area.0,
                None => area.1 * (line as f32 - top as f32),
            };
            if by.abs() < px(2.) {
                return true;
            }
            let before = e.scroll_y_f64();
            let to = (before - f64::from(f32::from(by))).min(0.);
            e.set_scroll_y_f64(to, cx);
            to == before
        });
        self.scroll = if done { None } else { left.checked_sub(1).map(|left| (line, left)) };
        if self.scroll.is_some() {
            cx.on_next_frame(window, |this, window, cx| this.scroll_step(window, cx));
        }
    }

    /// 标出来的行，从 0 开始。
    pub fn marks(&self) -> Vec<usize> {
        self.marks.borrow().clone()
    }

    /// 有没有没保存的修改。
    pub fn dirty(&self) -> bool {
        self.dirty
    }

    /// 只读：参考文件，用户还没有说要改。
    pub fn locked(&self) -> bool {
        self.reference && !self.allowed
    }

    /// 设定是不是参考文件。已经改过的不能锁上，否则没法继续改。
    pub fn set_reference(&mut self, reference: bool, cx: &mut Context<Self>) {
        self.reference = reference;
        self.allowed |= self.dirty;
        cx.notify();
    }

    /// 现在的内容。
    pub fn text(&self, cx: &App) -> Rope {
        self.editor.read(cx).text().clone()
    }

    fn differs(&self, cx: &App) -> bool {
        let text = self.editor.read(cx).text();
        // 空的新文件不值得问要不要保存
        self.saved.as_ref().map_or(self.path.is_some() || text.len() > 0, |s| s.len() != text.len() || s != text)
    }

    fn edited(&mut self, cx: &mut Context<Self>) {
        self.refresh_dirty(cx);
        self.follow_faults(cx);
        self.compare(COMPARE_DELAY, cx);
        cx.emit(TabEvent::Typed);
        if self.dirty {
            self.draft_timer = Some(cx.spawn(async move |this, cx| {
                cx.background_executor().timer(DRAFT_DELAY).await;
                let _ = this.update(cx, |this, cx| this.write_draft(cx));
            }));
            self.save_later(cx);
        } else {
            self.save_timer = None;
        }
    }

    /// 跟哪一次提交比；`None`：不比。
    pub fn commit(&self) -> Option<&Commit> {
        self.committed.0.as_ref()
    }

    /// 换成跟这次提交比，`text` 是那时候的内容。
    pub fn set_committed(&mut self, commit: Option<Commit>, text: Option<String>, cx: &mut Context<Self>) {
        self.committed = (commit, text.map(Into::into));
        self.compare(Duration::ZERO, cx);
    }

    /// 改过的行，给测试用。
    pub fn changes(&self) -> &[Lines] {
        &self.changes
    }

    /// 过一会儿在后台看哪些行改过。中途又改了的，编辑器自己会把标记挪好，到时重新看。
    fn compare(&mut self, delay: Duration, cx: &mut Context<Self>) {
        let Some(old) = self.committed.1.clone() else {
            self.comparing = None;
            if !self.changes.is_empty() {
                self.show_changes(vec![], cx);
            }
            return;
        };
        self.comparing = Some(cx.spawn(async move |this, cx| {
            if !delay.is_zero() {
                cx.background_executor().timer(delay).await;
            }
            let Ok(text) = this.read_with(cx, |this, cx| this.text(cx)) else { return };
            let found = cx.background_spawn(async move { diff::lines(&old, &text.to_string()) }).await;
            let _ = this.update(cx, |this, cx| this.show_changes(found, cx));
        }));
    }

    /// 主题换了。
    pub fn recolor(&mut self, cx: &mut Context<Self>) {
        if self.gutter.is_some() {
            self.show_changes(self.changes.clone(), cx);
        }
    }

    fn show_changes(&mut self, changes: Vec<Lines>, cx: &mut Context<Self>) {
        let text = self.text(cx);
        let start = |line: usize| if line < text.lines_len() { text.line_start_offset(line) } else { text.len() };
        let colors = cx.theme();
        let mark = |change: &Lines| match change {
            Lines::Added(lines) => (start(lines.start)..start(lines.end), colors.green),
            Lines::Changed(lines) => (start(lines.start)..start(lines.end), colors.blue),
            Lines::Removed(line) => (start(*line)..start(*line), colors.red),
        };
        let marks: Vec<_> = changes.iter().map(mark).collect();
        let marks = marks.into_iter().map(|(range, color)| GutterDecoration::new(range).with_color(color)).collect();
        self.changes = changes;
        match &self.gutter {
            Some(gutter) => gutter.set(marks, cx),
            // 没有用 Git 的文件，行号旁边不留位置
            None => {
                self.gutter = Some(self.editor.update(cx, |e, cx| e.create_gutter_decorations_collection(marks, cx)))
            }
        }
    }

    /// 标出上次编译的错误：第几行（从 1 开始）和说明。
    pub fn set_faults(&mut self, found: Vec<(usize, String)>, cx: &mut Context<Self>) {
        let text = self.text(cx);
        // 一个地方错了，后面可能跟着一大串
        let new = found.into_iter().take(100).filter_map(|(line, message)| Fault::new(&text, line, message));
        let new: Vec<_> = new.collect();
        if self.faults != new {
            self.faults = new;
            self.show_faults(cx);
        }
    }

    /// 标出没有写完的地方；`None`：不标。
    pub fn set_half(&mut self, half: Option<(usize, String)>, cx: &mut Context<Self>) {
        let half = half.and_then(|(line, message)| Fault::new(&self.text(cx), line, message));
        if self.half != half {
            self.half = half;
            self.show_faults(cx);
        }
    }

    /// 正文每次改了，编辑器都会把标记清掉，这里重新画。
    fn follow_faults(&mut self, cx: &mut Context<Self>) {
        let text = self.text(cx);
        let rows = text.lines_len();
        let more = rows as isize - std::mem::replace(&mut self.rows, rows) as isize;
        if self.faults.is_empty() && self.half.is_none() {
            return;
        }
        self.faults.retain_mut(|fault| fault.follow(&text, more));
        // 这个等停下来会重新看
        self.half = None;
        self.show_faults(cx);
    }

    fn show_faults(&self, cx: &mut Context<Self>) {
        let marks = fault::marks(self.faults.iter().chain(&self.half), &self.text(cx));
        self.editor.update(cx, |editor, cx| {
            if let Some(shown) = editor.diagnostics_mut() {
                shown.clear();
                shown.extend(marks);
                cx.notify();
            }
        });
    }

    /// 标出来的错误：第几行（从 0 开始）和说明，给测试用。
    pub fn shown_faults(&self, cx: &App) -> Vec<(usize, String)> {
        let shown = self.editor.read(cx).diagnostics().into_iter().flat_map(|shown| shown.iter());
        // 去掉 Markdown 的转义
        let message = |text: &str| text.replace("\\\\", "\0").replace('\\', "").replace('\0', "\\");
        shown.map(|mark| (mark.diagnostic.range.start.line as usize, message(&mark.diagnostic.message))).collect()
    }

    /// 过一会儿自动保存。
    pub fn save_later(&mut self, cx: &mut Context<Self>) {
        let delay = cx.global::<Session>().settings().auto_save_delay;
        let delay = Duration::from_secs_f64(if self.hurry { delay.min(LIVE_DELAY) } else { delay });
        self.save_timer = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(delay).await;
            let _ = this.update(cx, |_, cx| cx.emit(TabEvent::AutoSave));
        }));
    }

    fn refresh_dirty(&mut self, cx: &mut Context<Self>) {
        self.dirty = self.differs(cx);
        if !self.dirty {
            self.forget_draft(cx);
        }
        cx.emit(TabEvent::Changed);
        cx.notify();
    }

    fn write_draft(&mut self, cx: &mut Context<Self>) {
        if !self.dirty {
            return;
        }
        let draft =
            Draft { path: self.path.clone(), text: self.text(cx).to_string(), format: self.format, stamp: self.stamp };
        if let Some(drafts) = &cx.global::<Session>().recovery {
            drafts.write(self.id, draft);
        }
    }

    /// 不再需要恢复：已经保存，或者用户放弃了。
    pub fn forget_draft(&mut self, cx: &App) {
        self.draft_timer = None;
        if let Some(drafts) = &cx.global::<Session>().recovery {
            drafts.remove(self.id);
        }
    }

    /// 已经把 `text` 存进 `path`。存的过程中用户可能又改了，那时仍然算没保存。
    pub fn saved(&mut self, path: PathBuf, text: Rope, stamp: Stamp, cx: &mut Context<Self>) {
        let language = Language::of(&path);
        if language != self.language {
            self.language = language;
            self.editor.update(cx, |e, cx| e.set_highlighter(language.id(), cx));
        }
        *self.place.borrow_mut() = Place { language, path: Some(path.clone()) };
        self.path = Some(path);
        self.saved = Some(text);
        self.stamp = Some(stamp);
        self.conflict = false;
        self.refresh_dirty(cx);
        if self.dirty {
            self.write_draft(cx);
        }
    }

    /// 文件改了名或换了文件夹，内容没变。
    pub fn moved(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        let language = Language::of(&path);
        if language != self.language {
            self.language = language;
            self.editor.update(cx, |e, cx| e.set_highlighter(language.id(), cx));
        }
        *self.place.borrow_mut() = Place { language, path: Some(path.clone()) };
        self.path = Some(path);
        if self.dirty {
            self.write_draft(cx);
        }
        cx.notify();
    }

    /// 换成磁盘上的新内容，光标尽量留在原处。可以撤销。
    pub fn reload(&mut self, loaded: Loaded, window: &mut Window, cx: &mut Context<Self>) {
        self.editor.update(cx, |e, cx| {
            let (at, scroll) = (e.cursor_position(), e.scroll_offset());
            e.replace_all(loaded.text, window, cx);
            let offset = gpui_kit::component::input::RopeExt::position_to_offset(e.text(), &at);
            e.set_selected_range(offset..offset, cx);
            e.set_scroll_offset(scroll, cx);
        });
        self.format = loaded.format;
        self.stamp = Some(loaded.stamp);
        self.saved = Some(self.text(cx));
        self.conflict = false;
        self.refresh_dirty(cx);
    }

    /// 文件从磁盘上消失了：这里是唯一的一份，要当成没保存。
    pub fn deleted(&mut self, cx: &mut Context<Self>) {
        self.saved = None;
        self.stamp = None;
        self.refresh_dirty(cx);
        self.write_draft(cx);
    }
}

impl Focusable for Tab {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.editor.focus_handle(cx)
    }
}

impl Panel for Tab {
    const ZONE: Zone = Zone::Edit;

    fn title(&self) -> SharedString {
        self.name()
    }

    fn note(&self) -> Option<&'static str> {
        self.reference.then(|| t(Msg::ReferenceMark))
    }

    fn dirty(&self) -> bool {
        self.dirty
    }

    /// 要先问要不要保存，由窗口处理。
    fn on_close(&mut self, cx: &mut Context<Self>) -> bool {
        cx.emit(TabEvent::Close);
        false
    }

    fn on_shown(&mut self, shown: bool, _: &mut Window, cx: &mut Context<Self>) {
        if shown {
            cx.emit(TabEvent::Shown);
        }
    }
}

impl Render for Tab {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let bar = self.locked().then(|| {
            h_flex()
                .flex_none()
                .justify_between()
                .px_3()
                .py_1()
                .border_b_1()
                .border_color(cx.theme().border)
                .bg(cx.theme().muted)
                .text_sm()
                .text_color(cx.theme().muted_foreground)
                .child(t(Msg::ReferenceReadOnly))
                .child(
                    Button::new(("allow-edit", self.id))
                        .small()
                        .label(t(Msg::ReferenceAllowEdit))
                        .on_click(cx.listener(|_, _, _, cx| cx.emit(TabEvent::AllowEdit))),
                )
        });
        let takes = matches!(self.language, Language::Latex | Language::Markdown | Language::Quarto) && !self.locked();
        let this = cx.weak_entity();
        let paste = move |item: &ClipboardItem, _: &mut Window, cx: &mut App| {
            let found = if takes { pictures(item) } else { vec![] };
            !found.is_empty() && this.update(cx, |_, cx| cx.emit(TabEvent::Pictures(found))).is_ok()
        };
        let editor = div().flex_1().min_h_0().child(
            Editor::new(&self.editor)
                .bordered(false)
                .readonly(self.locked())
                .on_paste(paste)
                .h(relative(1.))
                .font_family(cx.theme().mono_font_family.clone())
                .text_size(cx.theme().mono_font_size),
        );
        v_flex().size_full().key_context("Document").bg(cx.theme().background).children(bar).child(editor)
    }
}
