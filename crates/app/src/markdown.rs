//! The Markdown preview panel: updates and scrolls along with the file being written.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::Rope;
use gpui_kit::component::text::{CaretAffinity, MarkdownExtensions, RangeHighlight, TextView, TextViewState};
use gpui_kit::component::{ActiveTheme as _, Selectable as _, Sizable as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use i18n::{Msg, t};
use overglyph_core::language::Language;
use overglyph_core::render::{self, Prepared, Words};
use overglyph_math::Macros;

use crate::actions::{Build, ToggleSync};
use crate::dock::{Panel, Zone};
use crate::math::{self, MathPlugin, SharedMacros};
use crate::photos::Photos;
use crate::preview::mark_color;
use crate::script::ScriptPlugin;
use crate::session::Session;
use crate::web::decode;

/// How long after typing stops to update.
const UPDATE_DELAY: Duration = Duration::from_millis(30);
/// How far from the top an aligned line is.
const TOP_GAP: Pixels = px(12.);
/// Places that haven't been drawn must be scrolled to before their height is known; try at most this many frames.
const MAX_ALIGN_FRAMES: u8 = 20;

/// What the user does in the preview. All positions are byte positions in the source.
pub enum MarkdownEvent {
    /// Jump to this position in the source.
    Jump(usize),
    /// The preview scrolled to here.
    Scrolled(usize),
    /// This range was selected; an empty one means the selection was cleared.
    Selected(std::ops::Range<usize>),
    /// Open this file.
    Open(PathBuf),
    /// The user closed the panel.
    Closed,
}

/// The Markdown preview panel.
pub struct MarkdownView {
    focus: FocusHandle,
    /// Which tab is being previewed, and which folder it is in.
    source: Option<EntityId>,
    name: SharedString,
    folder: Option<PathBuf>,
    quarto: bool,
    text: Rope,
    prepared: Arc<Prepared>,
    state: Entity<TextViewState>,
    macros: SharedMacros,
    photos: Entity<Photos>,
    /// Incremented when the macros change, to make the preview typeset again.
    revision: u64,
    /// The position to align to the top (in the preview text), and how many more tries are left.
    align: Option<(usize, u8)>,
    update: Option<Task<()>>,
    _observe: [Subscription; 2],
}

impl EventEmitter<MarkdownEvent> for MarkdownView {}

fn words() -> Words {
    let own = |list: &[(&'static str, Msg)]| list.iter().map(|(k, m)| (*k, t(*m).to_owned())).collect();
    Words {
        kinds: own(&[
            ("fig", Msg::RenderFigure),
            ("tbl", Msg::RenderTable),
            ("eq", Msg::RenderEquation),
            ("sec", Msg::RenderSection),
            ("lst", Msg::RenderListing),
            ("thm", Msg::RenderTheorem),
            ("lem", Msg::RenderLemma),
            ("cor", Msg::RenderCorollary),
            ("prp", Msg::RenderProposition),
            ("def", Msg::RenderDefinition),
            ("exm", Msg::RenderExample),
            ("exr", Msg::RenderExercise),
        ]),
        callouts: own(&[
            ("note", Msg::RenderNote),
            ("tip", Msg::RenderTip),
            ("warning", Msg::RenderWarning),
            ("caution", Msg::RenderCaution),
            ("important", Msg::RenderImportant),
        ]),
    }
}

/// Relative paths of images and links start from the document's folder. Returns `None` for URLs.
fn local(folder: Option<&Path>, url: &str) -> Option<PathBuf> {
    // `C:` is a drive letter, not a URL.
    if url.split_once(':').is_some_and(|(scheme, _)| scheme.len() > 1 && !scheme.contains(['/', '.'])) {
        return None;
    }
    let path = url.split(['#', '?']).next().filter(|path| !path.is_empty())?;
    let path = decode(path);
    Some(folder.map_or_else(|| PathBuf::from(&path), |folder| folder.join(&path)))
}

impl MarkdownView {
    /// An empty preview.
    pub fn new(cx: &mut Context<Self>) -> Self {
        if let Err(e) = math::load_fonts(cx) {
            // Formulas are then drawn in the text font: readable, but not pretty.
            eprintln!("{e}");
        }
        let state = cx.new(|cx| TextViewState::markdown("", cx).scrollable(true).selectable(true).hit_testable(true));
        let photos = cx.new(|_| Photos::default());
        let observe = [cx.observe(&state, |_, _, cx| cx.notify()), cx.observe(&photos, |this, _, cx| this.redraw(cx))];
        cx.on_release(|this, cx| this.photos.update(cx, |photos, cx| photos.clear(cx))).detach();
        MarkdownView {
            focus: cx.focus_handle(),
            source: None,
            name: "".into(),
            folder: None,
            quarto: false,
            text: Rope::new(),
            prepared: Arc::default(),
            state,
            macros: SharedMacros::default(),
            photos,
            revision: 0,
            align: None,
            update: None,
            _observe: observe,
        }
    }

    /// The images that have been shown.
    pub fn photos(&self) -> &Entity<Photos> {
        &self.photos
    }

    /// Once an image is decoded its height changes, so everything has to be measured again.
    fn redraw(&mut self, cx: &mut Context<Self>) {
        self.state.update(cx, |_, cx| cx.notify());
        cx.notify();
    }

    /// Which tab is being previewed.
    pub fn source(&self) -> Option<EntityId> {
        self.source
    }

    /// The text given to the preview widget, and how it maps to the source.
    pub fn prepared(&self) -> &Prepared {
        &self.prepared
    }

    /// Previews the current content of this tab; does nothing if nothing changed.
    pub fn set(
        &mut self,
        source: EntityId,
        name: SharedString,
        path: Option<&Path>,
        language: Language,
        text: Rope,
        cx: &mut Context<Self>,
    ) {
        let quarto = language == Language::Quarto;
        let other = self.source != Some(source);
        self.folder = path.and_then(Path::parent).map(Path::to_owned);
        if !other && self.quarto == quarto && self.text == text {
            return;
        }
        (self.source, self.name, self.quarto, self.text) = (Some(source), name, quarto, text.clone());
        cx.notify();
        let words = words();
        self.update = Some(cx.spawn(async move |this, cx| {
            if !other {
                cx.background_executor().timer(UPDATE_DELAY).await;
            }
            let work = cx.background_spawn(async move {
                let text = text.to_string();
                (render::prepare(&text, quarto, &words), Macros::collect(&text))
            });
            let (prepared, macros) = work.await;
            let _ = this.update(cx, |this, cx| {
                if **this.macros.read().unwrap() != macros {
                    *this.macros.write().unwrap() = Arc::new(macros);
                    this.revision += 1;
                }
                this.prepared = Arc::new(prepared);
                let prepared = this.prepared.clone();
                this.state.update(cx, |state, cx| {
                    state.clear_range_highlights(cx);
                    state.set_text(&prepared.text, cx);
                    if other {
                        state.list_state().scroll_to(ListOffset::default());
                    }
                });
                cx.notify();
            });
        }));
    }

    /// Aligns this position in the source to the top.
    pub fn scroll_to(&mut self, source: usize, cx: &mut Context<Self>) {
        self.align = Some((self.prepared.from_source(source), MAX_ALIGN_FRAMES));
        cx.notify();
    }

    /// Marks this range of the source; an empty one means no mark.
    pub fn mark(&mut self, source: std::ops::Range<usize>, cx: &mut Context<Self>) {
        let range = self.prepared.from_source(source.start)..self.prepared.from_source(source.end);
        let color = mark_color(cx);
        self.state.update(cx, |state, cx| {
            state.clear_range_highlights(cx);
            let shown = state.rendered_text().range_for_source(range).filter(|r| !r.is_empty());
            if let Some(range) = shown {
                // While it is being parsed again in the background, the positions may not match; then there is no mark.
                let _ = state.set_range_highlights([RangeHighlight::new(range, color)], cx);
            }
        });
    }

    /// Called after drawing: moves the position to align to the top. If it isn't drawn yet, it is scrolled into view
    /// first and aligned in the next frame.
    fn follow(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some((at, left)) = self.align else { return };
        self.align = left.checked_sub(1).map(|left| (at, left));
        let done = self.state.update(cx, |state, cx| {
            if let Some(line) = state.bounds_for_source_offset(at, CaretAffinity::Downstream) {
                state.list_state().scroll_by(line.origin.y - state.bounds().origin.y - TOP_GAP);
                cx.notify();
                return true;
            }
            if let Some(range) = state.rendered_text().range_for_source(at..at) {
                let _ = state.reveal_range(range, cx);
            }
            false
        });
        if done {
            self.align = None;
        } else if self.align.is_some() {
            cx.on_next_frame(window, |_, _, cx| cx.notify());
        }
    }

    /// Which position in the source is at the top.
    fn top(&self, cx: &App) -> Option<usize> {
        let state = self.state.read(cx);
        let corner = state.bounds().origin + point(TOP_GAP, TOP_GAP);
        Some(self.prepared.to_source(state.source_offset_for_point(corner)?.offset()))
    }

    fn clicked_link(&mut self, url: &str, cx: &mut Context<Self>) {
        if let Some(label) = url.strip_prefix('#') {
            if let Some(&at) = self.prepared.labels.get(label) {
                self.scroll_to(at, cx);
            }
        } else if let Some(path) = local(self.folder.as_deref(), url) {
            cx.emit(MarkdownEvent::Open(path));
        } else if ["http:", "https:", "mailto:"].iter().any(|scheme| url.starts_with(scheme)) {
            cx.open_url(url);
        }
    }

    fn extensions(&self, cx: &App) -> MarkdownExtensions {
        let theme = cx.theme();
        let colors = [
            ("note", theme.blue),
            ("tip", theme.green),
            ("warning", theme.warning),
            ("caution", theme.warning),
            ("important", theme.danger),
        ];
        let extensions = MarkdownExtensions::default()
            .plugin(MathPlugin { macros: self.macros.clone(), block: false })
            .plugin(MathPlugin { macros: self.macros.clone(), block: true })
            .plugin(ScriptPlugin);
        colors
            .into_iter()
            .fold(extensions, |extensions, (name, color)| {
                extensions.block_surface(name, move |_, _| {
                    div().my_2().px_3().py_2().border_l_4().border_color(color).bg(color.opacity(0.08))
                })
            })
            .parser_revision(self.revision)
    }

    fn toolbar(&self, cx: &App) -> impl IntoElement {
        let button = |id: &'static str| Button::new(id).ghost().xsmall();
        h_flex()
            .flex_none()
            .gap_1()
            .px_2()
            .py_1()
            .border_b_1()
            .border_color(cx.theme().border)
            .text_xs()
            .child(div().flex_1().truncate().text_color(cx.theme().muted_foreground).child(t(Msg::RenderApproximate)))
            .when(self.quarto, |bar| {
                let render = button("render").label(t(Msg::RenderRun));
                bar.child(render.on_click(|_, window, cx| window.dispatch_action(Box::new(Build), cx)))
            })
            .child(
                button("markdown-sync")
                    .label(t(Msg::PdfSync))
                    .selected(cx.global::<Session>().settings().sync)
                    .on_click(|_, window, cx| window.dispatch_action(Box::new(ToggleSync), cx)),
            )
    }
}

impl Focusable for MarkdownView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Panel for MarkdownView {
    const ZONE: Zone = Zone::Preview;

    fn title(&self) -> SharedString {
        i18n::fill(t(Msg::RenderTitle), &[("name", &self.name)]).into()
    }

    fn on_closed(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        cx.emit(MarkdownEvent::Closed);
    }
}

impl Render for MarkdownView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.align.is_some() {
            cx.on_next_frame(window, |this, window, cx| this.follow(window, cx));
        }
        let folder = self.folder.clone();
        let weak = cx.weak_entity();
        let photos = self.photos.clone();
        let (view, scale) = (self.state.read(cx).bounds().size.width, window.scale_factor());
        let width = (f32::from(view) * scale).ceil() as u32;
        let view = TextView::new(&self.state)
            .scrollable(true)
            .selectable(true)
            .markdown_extensions(self.extensions(cx))
            .image_source(move |url| match local(folder.as_deref(), url) {
                Some(path) if Photos::takes(&path) => {
                    let photos = photos.clone();
                    let get = move |_: &mut Window, cx: &mut App| {
                        photos.update(cx, |photos, cx| photos.get(&path, width, cx))
                    };
                    get.into()
                }
                Some(path) => path.into(),
                None => url.clone().into(),
            })
            .on_link_click(move |url, _, _, cx| {
                let _ = weak.update(cx, |this, cx| this.clicked_link(url, cx));
            })
            .size_full()
            .px_4()
            .py_2();
        v_flex().size_full().track_focus(&self.focus).bg(cx.theme().background).child(self.toolbar(cx)).child(
            div()
                .id("markdown-content")
                .flex_1()
                .min_h_0()
                .child(view)
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, event: &MouseDownEvent, _, cx| {
                        if !event.modifiers.secondary(cx) && event.click_count != 2 {
                            return;
                        }
                        if let Some(hit) = this.state.read(cx).source_offset_for_point(event.position) {
                            cx.emit(MarkdownEvent::Jump(this.prepared.to_source(hit.offset())));
                        }
                    }),
                )
                .on_mouse_up(
                    MouseButton::Left,
                    cx.listener(|_, _: &MouseUpEvent, window, cx| {
                        // The selection is only final after the widget has handled this mouse release.
                        cx.on_next_frame(window, |this, _, cx| {
                            let range = this.state.read(cx).selected_source_range().filter(|range| !range.is_empty());
                            let at = |i| this.prepared.to_source(i);
                            cx.emit(MarkdownEvent::Selected(
                                range.map_or(0..0, |range| at(range.start)..at(range.end)),
                            ));
                        });
                    }),
                )
                .on_scroll(cx.listener(|this, _: &ScrollEvent, window, cx| {
                    this.align = None;
                    // The position after scrolling is only known in the next frame.
                    cx.on_next_frame(window, |this, _, cx| {
                        if let Some(at) = this.top(cx) {
                            cx.emit(MarkdownEvent::Scrolled(at));
                        }
                    });
                })),
        )
    }
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};

    use super::local;

    #[test]
    fn finds_local_files() {
        let folder = Some(Path::new("/d"));
        assert_eq!(local(folder, "a%20b/%E5%9B%BE.png#x"), Some(PathBuf::from("/d/a b/图.png")));
        assert_eq!(local(folder, "/x/y.png"), Some(PathBuf::from("/x/y.png")));
        assert!(local(folder, "C:/x.png").is_some());
        assert_eq!(local(folder, "100%"), Some(PathBuf::from("/d/100%")));
        for url in ["https://a.b/c", "data:image/png;base64,xx", "mailto:a@b.c", ""] {
            assert_eq!(local(folder, url), None, "{url}");
        }
    }
}
