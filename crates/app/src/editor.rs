//! A tab: a document and its editor.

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
use crate::preview::mark_color;
use crate::session::Session;
use crate::settings::tab_size;
use overglyph_core::picture::is_picture;

/// How long after typing stops to write the recovery file.
const DRAFT_DELAY: Duration = Duration::from_secs(1);

/// How long after typing stops to check again which lines changed.
const COMPARE_DELAY: Duration = Duration::from_millis(200);

/// How long after typing stops to save during a live preview, in seconds.
const LIVE_DELAY: f64 = 0.5;

/// Where the document comes from.
pub enum Source {
    /// A new file, with a number.
    New(usize),
    /// A file on disk.
    File(PathBuf, Loaded),
    /// Content that wasn't saved last time.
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

/// Which file in which commit.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Commit {
    /// The commit ID.
    pub id: String,
    /// Relative to the repository root. `None` for a file that has never been committed.
    pub path: Option<PathBuf>,
}

/// A pasted picture.
#[derive(Clone)]
pub enum Pasted {
    /// A screenshot or the like, which has only content.
    Image(Image),
    /// A file copied in the file manager.
    File(PathBuf),
}

/// The pictures on the clipboard; if there is text as well (e.g. copied from Word), it counts as text.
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
    // When copied from a file manager, the file is more reliable than the thumbnail.
    if found.iter().any(|one| matches!(one, Pasted::File(_))) {
        found.retain(|one| matches!(one, Pasted::File(_)));
    } else {
        found.truncate(1);
    }
    found
}

/// What a tab reports to the window.
pub enum TabEvent {
    /// The editor got the focus.
    Focused,
    /// It came into view in its group.
    Shown,
    /// The content, the name or the saved state changed.
    Changed,
    /// The content changed.
    Typed,
    /// The user clicked close.
    Close,
    /// Pictures were pasted.
    Pictures(Vec<Pasted>),
    /// Typing stopped a while ago; it can be auto saved.
    AutoSave,
    /// The user wants to edit this reference file.
    AllowEdit,
}

/// A tab.
pub struct Tab {
    /// The ID, also used for the recovery file.
    pub id: u64,
    /// Errors from the last build, and the place being written that isn't correct yet.
    faults: Vec<Fault>,
    half: Option<Fault>,
    /// How many lines there were last time, to tell how many were added.
    rows: usize,
    /// The editor, which holds the content.
    pub editor: Entity<EditorState>,
    /// The location on disk; `None` if it was never saved.
    pub path: Option<PathBuf>,
    /// Encoding and line endings.
    pub format: Format,
    /// What the file looked like when last read or written.
    pub stamp: Option<Stamp>,
    /// The format.
    pub language: Language,
    /// The file is being written.
    pub saving: bool,
    /// The user has already been told that another program changed the file.
    pub conflict: bool,
    /// Outside the current project.
    pub reference: bool,
    /// A reference file, but the user said they want to edit it.
    pub allowed: bool,
    /// In a live preview: save soon after typing stops.
    pub hurry: bool,
    /// The format and location that completion needs to know.
    place: Rc<RefCell<Place>>,
    /// Scroll this line to the top, and how many more frames to try.
    scroll: Option<(usize, u8)>,
    /// The lines matching the selection in the PDF, from 0, sorted.
    marks: Rc<RefCell<Vec<usize>>>,
    /// The content in the last commit, and which commit that is.
    committed: (Option<Commit>, Option<Arc<str>>),
    /// The changes marked next to the line numbers.
    changes: Vec<Lines>,
    gutter: Option<GutterDecorationCollection>,
    comparing: Option<Task<()>>,
    /// The content on disk; `None` means it isn't on disk or already differs, so it must be saved.
    saved: Option<Rope>,
    number: usize,
    dirty: bool,
    draft_timer: Option<Task<()>>,
    save_timer: Option<Task<()>>,
    /// The last auto save failed, and the user has been told.
    pub save_failed: bool,
    _subscriptions: Vec<Subscription>,
}

impl EventEmitter<TabEvent> for Tab {}

impl Tab {
    /// Creates a tab.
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

    /// The name on the tab.
    pub fn name(&self) -> SharedString {
        match self.path.as_deref().and_then(Path::file_name) {
            Some(name) => name.to_string_lossy().into_owned().into(),
            None => fill(t(Msg::DocumentUntitled), &[("n", &self.number)]).into(),
        }
    }

    /// Marks some lines (from 0, sorted), and scrolls to the first one if it isn't visible.
    pub fn mark(&mut self, lines: Vec<usize>, window: &mut Window, cx: &mut Context<Self>) {
        let first = lines.first().copied();
        if self.marks.replace(lines).is_empty() && first.is_none() {
            return;
        }
        self.editor.update(cx, |_, cx| cx.notify());
        let seen = self.editor.read(cx).visible_row_range();
        if let Some(first) = first.filter(|first| seen.is_some_and(|seen| !seen.contains(first))) {
            // Leave the cursor alone: moving it would take the focus away from the PDF.
            self.scroll_to_line(first.saturating_sub(5), window, cx);
        }
    }

    /// Scrolls this line (from 0) to the top without moving the cursor.
    pub fn scroll_to_line(&mut self, line: usize, window: &mut Window, cx: &mut Context<Self>) {
        self.scroll = Some((line, 8));
        self.scroll_step(window, cx);
    }

    /// Which lines are selected, from 1; `None` without a selection.
    pub fn selected_lines(&self, cx: &App) -> Option<RangeInclusive<usize>> {
        let editor = self.editor.read(cx);
        let range = editor.selected_range();
        if range.is_empty() {
            return None;
        }
        let line = |at| editor.text().offset_to_position(at).line as usize + 1;
        // A selection that ends at the start of the next line doesn't include that line.
        let last = if editor.text().char_at(range.end - 1) == Some('\n') { range.end - 1 } else { range.end };
        Some(line(range.start)..=line(last))
    }

    /// It is scrolling to some line.
    pub fn scrolling(&self) -> bool {
        self.scroll.is_some()
    }

    /// Wrapping gives lines different heights that are only known once drawn, so estimate first and then correct.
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

    /// The marked lines, from 0.
    pub fn marks(&self) -> Vec<usize> {
        self.marks.borrow().clone()
    }

    /// Whether there are unsaved changes.
    pub fn dirty(&self) -> bool {
        self.dirty
    }

    /// Read-only: a reference file that the user hasn't asked to edit.
    pub fn locked(&self) -> bool {
        self.reference && !self.allowed
    }

    /// Sets whether it is a reference file. One that has already been changed can't be locked, or the user couldn't go
    /// on editing.
    pub fn set_reference(&mut self, reference: bool, cx: &mut Context<Self>) {
        self.reference = reference;
        self.allowed |= self.dirty;
        cx.notify();
    }

    /// The current content.
    pub fn text(&self, cx: &App) -> Rope {
        self.editor.read(cx).text().clone()
    }

    fn differs(&self, cx: &App) -> bool {
        let text = self.editor.read(cx).text();
        // An empty new file isn't worth asking about saving.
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

    /// Which commit it is compared with; `None`: no comparison.
    pub fn commit(&self) -> Option<&Commit> {
        self.committed.0.as_ref()
    }

    /// Compares with this commit from now on; `text` is the content at that time.
    pub fn set_committed(&mut self, commit: Option<Commit>, text: Option<String>, cx: &mut Context<Self>) {
        self.committed = (commit, text.map(Into::into));
        self.compare(Duration::ZERO, cx);
    }

    /// The changed lines, for tests.
    pub fn changes(&self) -> &[Lines] {
        &self.changes
    }

    /// Checks in the background, a little later, which lines changed. If there are more edits meanwhile, the editor
    /// moves the marks itself and the check runs again.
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

    /// The theme changed.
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
            // Files not under Git get no space next to the line numbers.
            None => {
                self.gutter = Some(self.editor.update(cx, |e, cx| e.create_gutter_decorations_collection(marks, cx)))
            }
        }
    }

    /// Marks the errors of the last build: line number (from 1) and message.
    pub fn set_faults(&mut self, found: Vec<(usize, String)>, cx: &mut Context<Self>) {
        let text = self.text(cx);
        // One mistake can be followed by a long string of errors.
        let new = found.into_iter().take(100).filter_map(|(line, message)| Fault::new(&text, line, message));
        let new: Vec<_> = new.collect();
        if self.faults != new {
            self.faults = new;
            self.show_faults(cx);
        }
    }

    /// Marks the half-written place; `None`: no mark.
    pub fn set_half(&mut self, half: Option<(usize, String)>, cx: &mut Context<Self>) {
        let half = half.and_then(|(line, message)| Fault::new(&self.text(cx), line, message));
        if self.half != half {
            self.half = half;
            self.show_faults(cx);
        }
    }

    /// The editor clears the marks on every change to the text; this draws them again.
    fn follow_faults(&mut self, cx: &mut Context<Self>) {
        let text = self.text(cx);
        let rows = text.lines_len();
        let more = rows as isize - std::mem::replace(&mut self.rows, rows) as isize;
        if self.faults.is_empty() && self.half.is_none() {
            return;
        }
        self.faults.retain_mut(|fault| fault.follow(&text, more));
        // This one is checked again when typing stops.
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

    /// The marked errors: line number (from 0) and message, for tests.
    pub fn shown_faults(&self, cx: &App) -> Vec<(usize, String)> {
        let shown = self.editor.read(cx).diagnostics().into_iter().flat_map(|shown| shown.iter());
        // Remove the Markdown escapes.
        let message = |text: &str| text.replace("\\\\", "\0").replace('\\', "").replace('\0', "\\");
        shown.map(|mark| (mark.diagnostic.range.start.line as usize, message(&mark.diagnostic.message))).collect()
    }

    /// Auto saves a little later.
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

    /// Recovery is no longer needed: it was saved, or the user discarded it.
    pub fn forget_draft(&mut self, cx: &App) {
        self.draft_timer = None;
        if let Some(drafts) = &cx.global::<Session>().recovery {
            drafts.remove(self.id);
        }
    }

    /// `text` has been saved to `path`. The user may have made more changes during the save; then it still counts as
    /// unsaved.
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

    /// The file was renamed or moved to another folder; the content is the same.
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

    /// Replaces the content with the new one on disk, keeping the cursor where it was if possible. Can be undone.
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

    /// The file disappeared from disk: this is the only copy, so treat it as unsaved.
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

    /// It first has to ask whether to save; the window handles that.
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
