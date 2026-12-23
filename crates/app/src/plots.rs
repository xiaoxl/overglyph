//! 图的面板：控制台里画的图，一次看一张，可以翻回去看以前的。

use std::path::PathBuf;
use std::sync::Arc;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::{ActiveTheme as _, Disableable as _, IconName, Sizable as _, h_flex, v_flex};
use gpui_kit::*;
use i18n::{Msg, t};
use overglyph_terminal::plots::Plot;

use crate::dock::{Panel, Zone};

/// 最多留多少张，再多就忘掉最早的。
const KEEP: usize = 200;
/// 四周留的空。
const GAP: f32 = 12.;

/// 面板要窗口做的事。
pub enum PlotsEvent {
    /// 用户关掉了面板。
    Closed,
    /// 把图存到用户选的地方。
    Save(Arc<[u8]>),
}

struct Item {
    /// 哪个控制台的第几张。
    from: (EntityId, u32),
    png: Arc<[u8]>,
}

/// 控制台里画的图。
pub struct PlotsView {
    focus: FocusHandle,
    items: Vec<Item>,
    now: usize,
    /// 准备好的画面；换了图，新的做好以前先留着旧的。
    drawn: Option<Arc<RenderImage>>,
    /// 画面是按多大的地方做的，或者正在做；空的表示要重做。
    space: Option<(u32, u32)>,
    drawing: Option<Task<()>>,
}

impl EventEmitter<PlotsEvent> for PlotsView {}

/// 缩小到能放进 `space`，不放大。直接让显卡缩小，细线会断断续续。
fn draw(png: &[u8], space: (u32, u32)) -> image::ImageResult<RenderImage> {
    let mut picture = image::load_from_memory_with_format(png, image::ImageFormat::Png)?;
    if picture.width() > space.0 || picture.height() > space.1 {
        picture = picture.resize(space.0.max(1), space.1.max(1), image::imageops::FilterType::CatmullRom);
    }
    let mut pixels = picture.into_rgba8();
    // 界面库要的是 BGRA，透明度已经乘进去；图都不透明，所以只换顺序
    pixels.pixels_mut().for_each(|pixel| pixel.0.swap(0, 2));
    Ok(RenderImage::new(vec![image::Frame::new(pixels)]))
}

impl PlotsView {
    /// 空的面板。
    pub fn new(cx: &mut Context<Self>) -> Self {
        cx.on_release(|this, cx| {
            if let Some(image) = this.drawn.take() {
                cx.drop_image(image, None);
            }
        })
        .detach();
        PlotsView { focus: cx.focus_handle(), items: vec![], now: 0, drawn: None, space: None, drawing: None }
    }

    /// 收下控制台送来的图，显示最后一张。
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

    /// 正在看第几张（从 0 开始），一共几张。
    pub fn position(&self) -> (usize, usize) {
        (self.now, self.items.len())
    }

    /// 画出来的有多大；还没有画好时没有。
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

    fn copy(&self, cx: &mut Context<Self>) {
        if let Some(item) = self.items.get(self.now) {
            let image = Image::from_bytes(ImageFormat::Png, item.png.to_vec());
            cx.write_to_clipboard(ClipboardItem::new_image(&image));
        }
    }

    /// 按现在的大小准备画面。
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

/// 存成文件；用户没有写扩展名时补上。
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
                // 改了大小要等下一帧，不能在画的时候改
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
                        // 正在拖边框时先用旧的画面顶着
                        let side = |length: DevicePixels| px(length.0 as f32 / scale);
                        let picture = img(image).object_fit(ObjectFit::ScaleDown).w(side(size.width));
                        let picture = picture.h(side(size.height)).max_w_full().max_h_full();
                        h_flex().absolute().size_full().items_start().justify_center().p(px(GAP)).child(picture)
                    })),
            )
    }
}
