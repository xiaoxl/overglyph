//! The plots panel: plots drawn in the consoles, one at a time, with a way back to earlier ones.

use std::path::PathBuf;
use std::sync::Arc;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::{ActiveTheme as _, Disableable as _, IconName, Sizable as _, h_flex, v_flex};
use gpui_kit::*;
use i18n::{Msg, t};
use overglyph_terminal::plots::Plot;

use crate::dock::{Panel, Zone};
use crate::photos::shrink;

/// How many to keep at most; beyond that the oldest are forgotten.
const KEEP: usize = 200;
/// Space left on all sides.
const GAP: f32 = 12.;

/// What the panel asks the window to do.
pub enum PlotsEvent {
    /// The user closed the panel.
    Closed,
    /// Save the plot where the user chooses.
    Save(Arc<[u8]>),
}

struct Item {
    /// Which console it is from, and its number there.
    from: (EntityId, u32),
    png: Arc<[u8]>,
}

/// Plots drawn in the consoles.
pub struct PlotsView {
    focus: FocusHandle,
    items: Vec<Item>,
    now: usize,
    /// The prepared picture; after switching plots, the old one stays until the new one is ready.
    drawn: Option<Arc<RenderImage>>,
    /// The space the picture was made for, or is being made for; empty means it has to be made again.
    space: Option<(u32, u32)>,
    drawing: Option<Task<()>>,
}

impl EventEmitter<PlotsEvent> for PlotsView {}

fn draw(png: &[u8], space: (u32, u32)) -> Result<RenderImage, String> {
    let picture = image::load_from_memory_with_format(png, image::ImageFormat::Png).map_err(|e| e.to_string())?;
    shrink(picture, space.0, space.1)
}

impl PlotsView {
    /// An empty panel.
    pub fn new(cx: &mut Context<Self>) -> Self {
        cx.on_release(|this, cx| {
            if let Some(image) = this.drawn.take() {
                cx.drop_image(image, None);
            }
        })
        .detach();
        PlotsView { focus: cx.focus_handle(), items: vec![], now: 0, drawn: None, space: None, drawing: None }
    }

    /// Takes the plots sent by a console and shows the last one.
    pub fn add(&mut self, console: EntityId, plots: Vec<Plot>, cx: &mut Context<Self>) {
        for plot in plots {
            let from = (console, plot.number);
            let png = plot.png.into();
            match self.items.iter().rposition(|item| item.from == from) {
                Some(at) => {
                    self.items[at].png = png;
                    self.now = at;
                }
                None => {
                    self.items.push(Item { from, png });
                    self.now = self.items.len() - 1;
                }
            }
        }
        let extra = self.items.len().saturating_sub(KEEP);
        self.items.drain(..extra);
        self.now = self.now.saturating_sub(extra);
        self.space = None;
        cx.notify();
    }

    /// Which one is being viewed (from 0), and how many there are.
    pub fn position(&self) -> (usize, usize) {
        (self.now, self.items.len())
    }

    /// How large it is as drawn; none until it is drawn.
    pub fn drawn(&self) -> Option<(i32, i32)> {
        let size = self.drawn.as_ref().filter(|_| self.space.is_some() && self.drawing.is_none())?.size(0);
        Some((size.width.0, size.height.0))
    }

    fn turn(&mut self, by: isize, cx: &mut Context<Self>) {
        let to = self.now.saturating_add_signed(by).min(self.items.len().saturating_sub(1));
        if to != self.now {
            self.now = to;
            self.space = None;
            cx.notify();
        }
    }

    fn remove(&mut self, cx: &mut Context<Self>) {
        if self.now < self.items.len() {
            self.items.remove(self.now);
            self.now = self.now.min(self.items.len().saturating_sub(1));
            self.space = None;
            cx.notify();
        }
    }

    /// Puts the plot being viewed on the clipboard.
    pub fn copy(&self, cx: &mut Context<Self>) {
        if let Some(item) = self.items.get(self.now) {
            let image = Image::from_bytes(ImageFormat::Png, item.png.to_vec());
            cx.write_to_clipboard(ClipboardItem::new_image(&image));
        }
    }

    /// Prepares the picture for the current size.
    fn prepare(&mut self, space: (u32, u32), cx: &mut Context<Self>) {
        let Some(item) = self.items.get(self.now) else {
            if let Some(old) = self.drawn.take() {
                cx.drop_image(old, None);
                cx.notify();
            }
            return;
        };
        if self.space.replace(space) == Some(space) {
            return;
        }
        let png = item.png.clone();
        let work = cx.background_spawn(async move { draw(&png, space) });
        self.drawing = Some(cx.spawn(async move |this, cx| {
            let image = work.await;
            let _ = this.update(cx, |this, cx| {
                if let Some(old) = std::mem::replace(&mut this.drawn, image.ok().map(Arc::new)) {
                    cx.drop_image(old, None);
                }
                this.drawing = None;
                cx.notify();
            });
        }));
    }

    fn toolbar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let button = |id: &'static str| Button::new(id).ghost().xsmall();
        let (now, count) = self.position();
        let none = count == 0;
        h_flex()
            .flex_none()
            .gap_1()
            .px_2()
            .py_1()
            .border_b_1()
            .border_color(cx.theme().border)
            .text_xs()
            .child(
                button("plot-back")
                    .icon(IconName::ArrowLeft)
                    .tooltip(t(Msg::PlotBack))
                    .disabled(now == 0)
                    .on_click(cx.listener(|this, _, _, cx| this.turn(-1, cx))),
            )
            .child(
                button("plot-next")
                    .icon(IconName::ArrowRight)
                    .tooltip(t(Msg::PlotNext))
                    .disabled(now + 1 >= count)
                    .on_click(cx.listener(|this, _, _, cx| this.turn(1, cx))),
            )
            .child(div().flex_1().text_color(cx.theme().muted_foreground).child(if none {
                String::new()
            } else {
                format!("{} / {count}", now + 1)
            }))
            .child(
                button("plot-copy")
                    .label(t(Msg::PlotCopy))
                    .disabled(none)
                    .on_click(cx.listener(|this, _, _, cx| this.copy(cx))),
            )
            .child(button("plot-save").label(t(Msg::PlotSave)).disabled(none).on_click(cx.listener(
                |this, _, _, cx| {
                    if let Some(item) = this.items.get(this.now) {
                        cx.emit(PlotsEvent::Save(item.png.clone()));
                    }
                },
            )))
            .child(
                button("plot-remove")
                    .label(t(Msg::PlotRemove))
                    .disabled(none)
                    .on_click(cx.listener(|this, _, _, cx| this.remove(cx))),
            )
    }
}

/// Saves it to a file; adds the extension if the user didn't type one.
pub fn save(path: PathBuf, png: &[u8]) -> std::io::Result<()> {
    let path = if path.extension().is_none() { path.with_extension("png") } else { path };
    std::fs::write(path, png)
}

impl Focusable for PlotsView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Panel for PlotsView {
    const ZONE: Zone = Zone::Preview;

    fn title(&self) -> SharedString {
        t(Msg::PlotTitle).into()
    }

    fn on_closed(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        cx.emit(PlotsEvent::Closed);
    }
}

impl Render for PlotsView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let this = cx.weak_entity();
        let scale = window.scale_factor();
        let picture = self.drawn.clone().map(|image| (image.clone(), image.size(0)));
        let measure = canvas(
            move |bounds, window, cx| {
                let scale = window.scale_factor();
                let fit = |side: Pixels| ((f32::from(side) - 2. * GAP).max(1.) * scale).round() as u32;
                let space = (fit(bounds.size.width), fit(bounds.size.height));
                // A new size has to wait for the next frame; it can't be changed while drawing.
                cx.defer(move |cx| {
                    let _ = this.update(cx, |this, cx| this.prepare(space, cx));
                });
            },
            |_, (), _, _| {},
        );
        v_flex()
            .size_full()
            .track_focus(&self.focus)
            .bg(cx.theme().background)
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, _, cx| match event.keystroke.key.as_str() {
                "left" | "up" => this.turn(-1, cx),
                "right" | "down" => this.turn(1, cx),
                _ => {}
            }))
            .child(self.toolbar(cx))
            .child(
                div()
                    .id("plot")
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .on_click(cx.listener(|this, _, window, cx| this.focus.focus(window, cx)))
                    .child(measure.absolute().size_full())
                    .children(picture.map(|(image, size)| {
                        // While a border is being dragged, make do with the old picture.
                        let side = |length: DevicePixels| px(length.0 as f32 / scale);
                        let picture = img(image).object_fit(ObjectFit::ScaleDown).w(side(size.width));
                        let picture = picture.h(side(size.height)).max_w_full().max_h_full();
                        h_flex().absolute().size_full().items_start().justify_center().p(px(GAP)).child(picture)
                    })),
            )
    }
}
