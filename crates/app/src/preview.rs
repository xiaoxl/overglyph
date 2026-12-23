//! PDF 面板：滚动、缩放、在 PDF 上选中几行，以及标出和正文对应的行。

use std::collections::HashMap;
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::dock::{BasePanel, Panel, PanelControl, PanelEvent};
use gpui_kit::component::input::{Escape, Input, InputEvent, InputState};
use gpui_kit::component::list::ListItem;
use gpui_kit::component::{ActiveTheme as _, IconName, Selectable as _, Sizable as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use i18n::{Msg, fill, t};
use overglyph_pdf::text::{Area, Entry, PageText, Target};
use overglyph_pdf::{Bitmap, Document, Ready};
use overglyph_tex::synctex::{Spot, SyncTex};

use crate::actions::{CopyPdf, FindPdf, ToggleSync};
use crate::session::Session;
use crate::sidebar::display_name;

/// 页与页之间、页与边缘之间的空隙。
const GAP: f32 = 12.;
/// 100% 时一点有多少像素。
const PIXELS_PER_POINT: f32 = 96. / 72.;
const ZOOM: Range<f32> = 0.25..5.;

/// 用户在 PDF 上做的事。
pub enum PdfEvent {
    /// 跳到源码的这一行（从 1 开始）。
    Jump(PathBuf, usize),
    /// 选中的内容来自这些行；空的表示取消选中。
    Selected(Vec<(PathBuf, Vec<usize>)>),
    /// 用户关掉了面板。
    Closed,
}

/// 显示一份 PDF。
pub struct PdfView {
    path: PathBuf,
    focus: FocusHandle,
    scroll: ScrollHandle,
    document: Option<Document>,
    error: Option<String>,
    /// 编译出错，显示的可能不是最新的内容。
    outdated: bool,
    pages: Vec<(f32, f32)>,
    /// 渲染好的页，和它是按多宽要的；宽度是 0 表示内容已经过时，先顶着。
    images: HashMap<usize, (u32, Arc<RenderImage>)>,
    wanted: Vec<(usize, u32)>,
    /// `None` 是适合宽度。
    zoom: Option<f32>,
    /// 正在用滚轮缩放，鼠标在面板里的位置。
    zoom_at: Option<Point<f32>>,
    /// 上次画的布局，用来在大小改变时留在原处。
    layout: Option<Rc<Layout>>,
    sync: Option<Arc<SyncTex>>,
    marks: Vec<Spot>,
    /// 正在拖动选择：页、起点、现在的位置。
    drag: Option<(usize, Point<f32>, Point<f32>)>,
    /// 读出来的文字和链接。
    texts: HashMap<usize, PageText>,
    /// 选中的文字：页和文字里的位置。
    selected: Option<(usize, Range<usize>)>,
    find: Option<FindBar>,
    /// 文档自带的目录，和要不要显示它。
    outline: Vec<Entry>,
    show_outline: bool,
    /// 刚在目录里点的一条，和跳到的位置；再滚动就不算了。
    chosen: Option<(usize, Point<Pixels>)>,
    /// 鼠标在链接上。
    on_link: bool,
    /// 点链接之前的位置。
    back: Option<Point<Pixels>>,
    _pages: Option<Task<()>>,
    _opening: Option<Task<()>>,
}

/// 搜索栏。
struct FindBar {
    input: Entity<InputState>,
    /// 正在找的。
    query: SharedString,
    /// 找到的地方：页和文字里的位置，按顺序。
    found: Vec<(usize, Range<usize>)>,
    now: usize,
    /// 找到第一处时滚过去。
    jump: bool,
    _subscription: Subscription,
}

impl EventEmitter<PdfEvent> for PdfView {}
impl EventEmitter<PanelEvent> for PdfView {}

/// 各页放在哪里。
#[derive(Debug, PartialEq)]
struct Layout {
    /// 一点有多少像素。
    scale: f32,
    /// 每页的上边、宽、高。
    pages: Vec<(f32, f32, f32)>,
    width: f32,
    height: f32,
}

impl Layout {
    fn new(pages: &[(f32, f32)], zoom: Option<f32>, viewport: f32) -> Layout {
        let widest = pages.iter().map(|p| p.0).fold(1., f32::max);
        let fit = ((viewport - 2. * GAP) / widest).max(0.05);
        let scale = zoom.map_or(fit, |zoom| zoom * PIXELS_PER_POINT);
        let mut top = GAP;
        let pages = pages
            .iter()
            .map(|(w, h)| {
                let page = (top, w * scale, h * scale);
                top += page.2 + GAP;
                page
            })
            .collect();
        Layout { scale, pages, width: viewport.max(widest * scale + 2. * GAP), height: top }
    }

    /// 从上到下 `range` 里能看到哪些页。
    fn visible(&self, range: Range<f32>) -> Range<usize> {
        let from = self.pages.partition_point(|(top, _, h)| top + h <= range.start);
        let to = self.pages.partition_point(|(top, ..)| *top < range.end);
        from..to.max(from)
    }

    fn left(&self, page: usize) -> f32 {
        (self.width - self.pages[page].1) / 2.
    }

    /// 内容里的一点在哪一页的什么位置（单位是点）。页外的算最近的一页。
    fn locate(&self, x: f32, y: f32) -> Option<(usize, Point<f32>)> {
        let page = self.pages.partition_point(|(top, ..)| *top <= y).saturating_sub(1);
        let (top, ..) = self.pages.get(page)?;
        Some((page, point((x - self.left(page)) / self.scale, (y - top) / self.scale)))
    }

    /// 原来在 (x, y) 的内容，换成新布局后在哪里。
    fn carry(&self, new: &Layout, x: f32, y: f32) -> (f32, f32) {
        let page = self.pages.partition_point(|(from, ..)| *from <= y).saturating_sub(1);
        match (self.pages.get(page), new.pages.get(page)) {
            (Some(old), Some(to)) if old.1 > 0. && old.2 > 0. => {
                (new.left(page) + (x - self.left(page)) / old.1 * to.1, to.0 + (y - old.0) / old.2 * to.2)
            }
            _ => (x, y),
        }
    }
}

impl PdfView {
    /// 打开 `path`。`sync` 是已经知道的对应关系，没有就看它旁边的 SyncTeX 文件。
    pub fn new(path: PathBuf, sync: Option<SyncTex>, cx: &mut Context<Self>) -> Self {
        let mut view = PdfView {
            path,
            focus: cx.focus_handle(),
            scroll: ScrollHandle::new(),
            document: None,
            error: None,
            outdated: false,
            pages: vec![],
            images: HashMap::new(),
            wanted: vec![],
            zoom: None,
            zoom_at: None,
            layout: None,
            sync: None,
            marks: vec![],
            drag: None,
            texts: HashMap::new(),
            selected: None,
            find: None,
            outline: vec![],
            show_outline: false,
            chosen: None,
            on_link: false,
            back: None,
            _pages: None,
            _opening: None,
        };
        view.reload(false, sync, cx);
        view
    }

    /// 文件的位置。
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// 和源码的对应关系。
    pub fn sync(&self) -> Option<&Arc<SyncTex>> {
        self.sync.as_ref()
    }

    /// 标出来的行。
    pub fn marks(&self) -> &[Spot] {
        &self.marks
    }

    /// 页数；还没打开时是 0。
    pub fn page_count(&self) -> usize {
        self.pages.len()
    }

    /// 重新读文件，留在原来的位置。新的内容画好以前，先显示旧的。
    pub fn reload(&mut self, outdated: bool, sync: Option<SyncTex>, cx: &mut Context<Self>) {
        let (send, bitmaps) = async_channel::unbounded();
        let path = self.path.clone();
        let work = cx.background_spawn(async move {
            // 整个读进内存，不占住文件，否则 Windows 上下次编译写不进去
            let bytes = std::fs::read(&path).map_err(|e| e.to_string())?;
            let document = Document::open(bytes, move |ready| {
                let _ = send.send_blocking(ready);
            })?;
            // 没有对应关系也能看
            Ok::<_, String>((document, sync.or_else(|| SyncTex::open(&path).ok().flatten())))
        });
        self._opening = Some(cx.spawn(async move |this, cx| {
            let opened = work.await;
            let _ = this.update(cx, |this, cx| {
                cx.notify();
                this.outdated = outdated;
                match opened {
                    // 写到一半时常常只排出前面几页，这时接着显示完整的那一份
                    Ok((document, _)) if outdated && document.pages().len() < this.pages.len() => {}
                    Ok((document, sync)) => {
                        this.pages = document.pages().to_vec();
                        this.document = Some(document);
                        this.sync = sync.map(Arc::new);
                        this.error = None;
                        this.marks.clear();
                        this.texts.clear();
                        this.selected = None;
                        this.search(false, cx);
                        this.wanted.clear();
                        for image in this.images.values_mut() {
                            image.0 = 0;
                        }
                        // 换了文档才换接收画面的任务，否则旧的往下滚时没有人画
                        this.receive(bitmaps, cx);
                    }
                    // 有旧的就接着显示旧的
                    Err(_) if this.document.is_some() => this.outdated = true,
                    Err(e) => this.error = Some(e),
                }
            });
        }));
    }

    fn receive(&mut self, bitmaps: async_channel::Receiver<Ready>, cx: &mut Context<Self>) {
        self._pages = Some(cx.spawn(async move |this, cx| {
            while let Ok(ready) = bitmaps.recv().await {
                let update = this.update(cx, |this, cx| match ready {
                    Ready::Image(bitmap) => this.drawn(bitmap, cx),
                    Ready::Text(page, text) => this.read(page, text, cx),
                    Ready::Outline(outline) => {
                        this.outline = outline;
                        cx.notify();
                    }
                });
                if update.is_err() {
                    return;
                }
            }
        }));
    }

    fn drawn(&mut self, bitmap: Bitmap, cx: &mut Context<Self>) {
        // 画的时候已经滚到别处
        if !self.wanted.iter().any(|(page, _)| *page == bitmap.page) {
            return;
        }
        let Some(buffer) = image::RgbaImage::from_raw(bitmap.width, bitmap.height, bitmap.bgra) else { return };
        let image = Arc::new(RenderImage::new(vec![image::Frame::new(buffer)]));
        if let Some((_, old)) = self.images.insert(bitmap.page, (bitmap.wanted, image)) {
            cx.drop_image(old, None);
        }
        cx.notify();
    }

    fn read(&mut self, page: usize, text: PageText, cx: &mut Context<Self>) {
        if let Some(find) = &mut self.find {
            let query = find.query.clone();
            let before = find.found.partition_point(|(other, _)| *other < page);
            let new: Vec<_> = text.find(&query).into_iter().map(|range| (page, range)).collect();
            // 前面多了几处，现在这一处的编号跟着变
            if !find.jump && before <= find.now {
                find.now += new.len();
            }
            find.found.splice(before..before, new);
            let jump = find.jump && !find.found.is_empty();
            find.jump &= !jump;
            self.texts.insert(page, text);
            if jump {
                self.show_found(cx);
            }
            cx.notify();
        } else {
            self.texts.insert(page, text);
        }
    }

    /// 打开搜索栏。
    pub fn open_find(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.find.is_none() {
            let input = cx.new(|cx| InputState::new(window, cx).placeholder(t(Msg::PdfFind)));
            let subscription = cx.subscribe(&input, |this, _, event, cx| match event {
                InputEvent::Change => {
                    // 内容没变时也会收到
                    if this.find.as_ref().is_some_and(|find| find.query != find.input.read(cx).value()) {
                        this.search(true, cx);
                    }
                }
                InputEvent::PressEnter { shift, .. } => this.step(!shift, cx),
                _ => {}
            });
            let bar = FindBar {
                input,
                query: SharedString::default(),
                found: vec![],
                now: 0,
                jump: true,
                _subscription: subscription,
            };
            self.find = Some(bar);
        }
        let Some(find) = &self.find else { return };
        find.input.update(cx, |input, cx| {
            input.focus(window, cx);
            input.select_all(window, cx);
        });
        cx.notify();
    }

    fn close_find(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.find = None;
        self.focus.focus(window, cx);
        cx.notify();
    }

    /// 文档自带的目录。
    pub fn outline(&self) -> &[Entry] {
        &self.outline
    }

    /// 已经往下滚了多少。
    pub fn place(&self) -> f32 {
        -f32::from(self.scroll.offset().y)
    }

    /// 显示或收起目录。
    pub fn toggle_outline(&mut self, cx: &mut Context<Self>) {
        self.show_outline = !self.show_outline;
        cx.notify();
    }

    /// 跳到目录里的一条。
    pub fn go_to_entry(&mut self, ix: usize, cx: &mut Context<Self>) {
        if let Some(target) = self.outline.get(ix).and_then(|entry| entry.target.clone()) {
            self.follow(target, cx);
            self.chosen = Some((ix, self.scroll.offset()));
        }
    }

    /// 正在看目录里的哪一条：刚点的，或者最后一个已经滚到上半部分的。
    fn current_entry(&self, layout: &Layout) -> Option<usize> {
        // 靠近末尾的滚不到上半部分
        if let Some((ix, at)) = self.chosen.filter(|(ix, _)| *ix < self.outline.len())
            && at == self.scroll.offset()
        {
            return Some(ix);
        }
        let line = f32::from(self.scroll.bounds().size.height) / 3. - f32::from(self.scroll.offset().y);
        let above = |entry: &Entry| match entry.target {
            Some(Target::Page(page, y)) => {
                layout.pages.get(page).is_some_and(|(top, ..)| top + y * layout.scale <= line)
            }
            _ => false,
        };
        self.outline.iter().rposition(above)
    }

    fn outline_panel(&self, layout: &Layout, cx: &mut Context<Self>) -> impl IntoElement {
        let current = self.current_entry(layout);
        let rows = move |this: &mut Self, range: Range<usize>, _: &mut Window, cx: &mut Context<Self>| {
            let row = |ix: usize| {
                let entry = &this.outline[ix];
                ListItem::new(ix)
                    .w_full()
                    .py_0p5()
                    .pl(px(8. + 12. * f32::from(entry.level.min(8))))
                    .text_sm()
                    .selected(current == Some(ix))
                    .child(div().truncate().child(entry.title.clone()))
                    .on_click(cx.listener(move |this, _, _, cx| this.go_to_entry(ix, cx)))
            };
            range.map(row).collect::<Vec<_>>()
        };
        div()
            .flex_none()
            .w(px(200.))
            .max_w(relative(0.4))
            .h_full()
            .border_r_1()
            .border_color(cx.theme().border)
            .bg(cx.theme().background)
            .child(uniform_list("pdf-outline", self.outline.len(), cx.processor(rows)).size_full())
    }

    /// 找到了几处，现在是第几处。
    pub fn found(&self) -> Option<(usize, usize)> {
        self.find.as_ref().map(|find| (find.found.len(), find.now))
    }

    /// 重新找一遍；`jump` 时滚到第一处。
    fn search(&mut self, jump: bool, cx: &mut Context<Self>) {
        let Some(find) = &mut self.find else { return };
        let query = find.input.read(cx).value();
        find.query = query.clone();
        let mut pages: Vec<_> = self.texts.iter().collect();
        pages.sort_by_key(|(page, _)| **page);
        find.found =
            pages.into_iter().flat_map(|(page, text)| text.find(&query).into_iter().map(|r| (*page, r))).collect();
        find.now = if jump { 0 } else { find.now.min(find.found.len().saturating_sub(1)) };
        find.jump = jump && find.found.is_empty();
        if let Some(document) = self.document.as_ref().filter(|_| !query.is_empty()) {
            document.want_text();
        }
        if jump {
            self.show_found(cx);
        }
        cx.notify();
    }

    fn step(&mut self, forward: bool, cx: &mut Context<Self>) {
        let Some(find) = self.find.as_mut().filter(|find| !find.found.is_empty()) else { return };
        let n = find.found.len();
        find.now = (find.now + if forward { 1 } else { n - 1 }) % n;
        self.show_found(cx);
    }

    fn show_found(&mut self, cx: &mut Context<Self>) {
        let Some((page, range)) = self.find.as_ref().and_then(|find| find.found.get(find.now)) else { return };
        if let Some(area) = self.texts.get(page).and_then(|text| text.areas(range.clone()).first().copied()) {
            self.reveal(*page, area.y, area.h);
        }
        cx.notify();
    }

    /// 选中的文字。
    pub fn selected_text(&self) -> Option<&str> {
        let (page, range) = self.selected.as_ref()?;
        self.texts.get(page)?.text().get(range.clone()).filter(|text| !text.is_empty())
    }

    fn copy(&mut self, _: &CopyPdf, _: &mut Window, cx: &mut Context<Self>) {
        if let Some(text) = self.selected_text() {
            cx.write_to_clipboard(ClipboardItem::new_string(text.to_owned()));
        }
    }

    fn link_at(&self, page: usize, at: Point<f32>) -> Option<&Target> {
        let links = &self.texts.get(&page)?.links;
        links.iter().find(|(area, _)| area.contains(at.x, at.y)).map(|(_, target)| target)
    }

    fn follow(&mut self, target: Target, cx: &mut Context<Self>) {
        match target {
            Target::Url(url) => {
                // 文档里也可能写着打开程序的链接
                if ["http://", "https://", "mailto:"].iter().any(|scheme| url.starts_with(scheme)) {
                    cx.open_url(&url);
                }
            }
            Target::Page(page, y) => {
                let Some(layout) = &self.layout else { return };
                let Some((top, ..)) = layout.pages.get(page) else { return };
                let to = (top + (y - 20.).max(0.) * layout.scale).min(self.lowest(layout));
                self.back = Some(self.scroll.offset());
                self.scroll.set_offset(point(self.scroll.offset().x, px(-to)));
                cx.notify();
            }
        }
    }

    fn lowest(&self, layout: &Layout) -> f32 {
        (layout.height - f32::from(self.scroll.bounds().size.height)).max(0.)
    }

    /// 看不到这一处就滚过去。
    fn reveal(&self, page: usize, y: f32, h: f32) {
        let Some(layout) = &self.layout else { return };
        let Some((top, ..)) = layout.pages.get(page) else { return };
        let y = top + y * layout.scale;
        let height = f32::from(self.scroll.bounds().size.height);
        let now = -f32::from(self.scroll.offset().y);
        if y < now || y + h * layout.scale > now + height {
            let to = (y - height / 3.).clamp(0., self.lowest(layout));
            self.scroll.set_offset(point(self.scroll.offset().x, px(-to)));
        }
    }

    /// 释放显卡里的画面。
    fn release(&mut self, cx: &mut App) {
        for (_, (_, image)) in self.images.drain() {
            cx.drop_image(image, None);
        }
        self.document = None;
        self._pages = None;
    }

    /// 标出一些行；`reveal` 时，看不到第一行就滚过去。
    pub fn mark(&mut self, marks: Vec<Spot>, reveal: bool, cx: &mut Context<Self>) {
        if let Some(spot) = marks.first().filter(|_| reveal) {
            self.reveal(spot.page, spot.y, spot.h);
        }
        if self.marks != marks {
            self.marks = marks;
        }
        cx.notify();
    }

    fn set_zoom(&mut self, zoom: Option<f32>, cx: &mut Context<Self>) {
        self.zoom = zoom.map(|z| z.clamp(ZOOM.start, ZOOM.end));
        cx.notify();
    }

    fn zoom_by(&mut self, factor: f32, cx: &mut Context<Self>) {
        self.set_zoom(Some(self.current_zoom() * factor), cx);
    }

    fn current_zoom(&self) -> f32 {
        self.layout.as_ref().map_or(1., |l| l.scale / PIXELS_PER_POINT)
    }

    fn locate(&self, at: Point<Pixels>) -> Option<(usize, Point<f32>)> {
        let at = at - self.scroll.bounds().origin - self.scroll.offset();
        self.layout.as_ref()?.locate(at.x.into(), at.y.into())
    }

    fn mouse_down(&mut self, event: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        self.focus.focus(window, cx);
        let Some((page, at)) = self.locate(event.position) else { return };
        if event.modifiers.secondary(cx) || event.click_count == 2 {
            if let Some((file, line)) = self.sync.as_ref().and_then(|s| s.at(page, at.x, at.y)) {
                cx.emit(PdfEvent::Jump(file.to_owned(), line));
            }
            return;
        }
        self.drag = Some((page, at, at));
        self.selected = None;
        cx.notify();
        if !self.marks.is_empty() {
            self.mark(vec![], false, cx);
            cx.emit(PdfEvent::Selected(vec![]));
        }
    }

    fn mouse_move(&mut self, event: &MouseMoveEvent, _: &mut Window, cx: &mut Context<Self>) {
        let Some((now, to)) = self.locate(event.position) else { return };
        let on_link = self.link_at(now, to).is_some();
        if on_link != self.on_link {
            self.on_link = on_link;
            cx.notify();
        }
        let Some((page, from, _)) = self.drag else { return };
        if event.pressed_button != Some(MouseButton::Left) {
            self.drag = None;
            return;
        }
        // 只在一页里选；拖出这一页时停在边上
        let to = match now.cmp(&page) {
            std::cmp::Ordering::Less => point(to.x, 0.),
            std::cmp::Ordering::Equal => to,
            std::cmp::Ordering::Greater => point(to.x, f32::MAX),
        };
        self.drag = Some((page, from, to));
        // 手抖一下不算选中
        if (to.x - from.x).abs() + (to.y - from.y).abs() < 3. {
            return;
        }
        if let Some(text) = self.texts.get(&page) {
            let selected = Some((page, text.between((from.x, from.y), (to.x, to.y.min(1e6)))));
            if selected != self.selected {
                self.selected = selected;
                cx.notify();
            }
        }
        let Some(sync) = self.sync.clone() else { return };
        let (x, y) = (from.x.min(to.x), from.y.min(to.y));
        let (marks, files) =
            sync.within(Spot { page, x, y, w: (from.x - to.x).abs(), h: (from.y - to.y).abs().min(1e6) });
        if marks != self.marks {
            self.mark(marks, false, cx);
            cx.emit(PdfEvent::Selected(files.into_iter().map(|(file, lines)| (file.to_owned(), lines)).collect()));
        }
    }

    fn mouse_up(&mut self, _: &MouseUpEvent, _: &mut Window, cx: &mut Context<Self>) {
        let Some((page, from, to)) = self.drag.take() else { return };
        // 没有拖动，就是点了一下
        if from == to
            && let Some(target) = self.link_at(page, from).cloned()
        {
            self.follow(target, cx);
        }
    }

    fn find_bar(&self, find: &FindBar, cx: &mut Context<Self>) -> impl IntoElement {
        let button = |id: &'static str, icon| Button::new(id).ghost().xsmall().icon(icon);
        let count = if find.found.is_empty() { 0 } else { find.now + 1 };
        h_flex()
            .flex_none()
            .gap_1()
            .px_2()
            .py_1()
            .bg(cx.theme().background)
            .border_b_1()
            .border_color(cx.theme().border)
            .text_xs()
            .on_action(cx.listener(|this, _: &Escape, window, cx| this.close_find(window, cx)))
            .child(div().flex_1().min_w_0().child(Input::new(&find.input).xsmall()))
            .child(div().text_color(cx.theme().muted_foreground).child(format!("{count} / {}", find.found.len())))
            .child(
                button("pdf-previous", IconName::ChevronUp)
                    .on_click(cx.listener(|this, _, _, cx| this.step(false, cx))),
            )
            .child(
                button("pdf-next", IconName::ChevronDown).on_click(cx.listener(|this, _, _, cx| this.step(true, cx))),
            )
            .child(
                button("pdf-find-close", IconName::Close)
                    .on_click(cx.listener(|this, _, window, cx| this.close_find(window, cx))),
            )
    }

    /// 按现在的大小和位置，决定要渲染哪些页。
    fn prepare(&mut self, window: &mut Window, cx: &mut Context<Self>) -> (Rc<Layout>, Range<usize>) {
        let bounds = self.scroll.bounds();
        let layout = Rc::new(Layout::new(&self.pages, self.zoom, bounds.size.width.into()));
        let offset = self.scroll.offset();
        let mut top = -f32::from(offset.y);
        // 用滚轮缩放时鼠标下面的内容不动，否则上边和左右中间不动
        let still = self.zoom_at.take().unwrap_or(point(f32::from(bounds.size.width) / 2., 0.));
        if let Some(old) = self.layout.as_ref().filter(|old| ***old != *layout) {
            let (x, y) = old.carry(&layout, still.x - f32::from(offset.x), still.y + top);
            let left = (x - still.x).clamp(0., layout.width - f32::from(bounds.size.width));
            top = (y - still.y).clamp(0., (layout.height - f32::from(bounds.size.height)).max(0.));
            self.scroll.set_offset(point(px(-left), px(-top)));
        }
        self.layout = Some(layout.clone());

        let seen = layout.visible(top..top + f32::from(bounds.size.height));
        // 前后各多准备一页；看得到的先画
        let near = seen.start.saturating_sub(1)..(seen.end + 1).min(self.pages.len());
        let width = |page: usize| (layout.pages[page].1 * window.scale_factor()).round() as u32;
        let wanted: Vec<_> =
            seen.clone().chain(near.clone().filter(|p| !seen.contains(p))).map(|page| (page, width(page))).collect();
        if bounds.size.width > px(0.) && wanted != self.wanted {
            let missing = |(page, width): &&(usize, u32)| self.images.get(page).is_none_or(|(w, _)| w != width);
            let missing = wanted.iter().filter(missing).copied().collect();
            if let Some(document) = &self.document {
                document.want(missing);
                self.wanted = wanted;
            }
            let far: Vec<_> = self.images.keys().filter(|page| !near.contains(page)).copied().collect();
            for page in far {
                if let Some((_, image)) = self.images.remove(&page) {
                    cx.drop_image(image, Some(window));
                }
            }
        }
        (layout, near)
    }

    fn toolbar(&self, seen: usize, cx: &mut Context<Self>) -> impl IntoElement {
        let button = |id: &'static str| Button::new(id).ghost().xsmall();
        let muted = cx.theme().muted_foreground;
        h_flex()
            .flex_none()
            .gap_1()
            .px_2()
            .py_1()
            .bg(cx.theme().background)
            .border_b_1()
            .border_color(cx.theme().border)
            .text_xs()
            .when(!self.outline.is_empty(), |bar| {
                let button = button("pdf-outline").label(t(Msg::PdfOutline)).selected(self.show_outline);
                bar.child(button.on_click(cx.listener(|this, _, _, cx| this.toggle_outline(cx))))
            })
            .child(div().text_color(muted).child(format!("{seen} / {}", self.pages.len())))
            .when(self.outdated, |d| d.child(div().px_2().text_color(cx.theme().warning).child(t(Msg::PdfOutdated))))
            .when_some(self.back, |bar, back| {
                let button = button("pdf-back").icon(IconName::ArrowLeft).tooltip(t(Msg::WebBack));
                bar.child(button.on_click(cx.listener(move |this, _, _, cx| {
                    this.scroll.set_offset(back);
                    this.back = None;
                    cx.notify();
                })))
            })
            .child(div().flex_1())
            .child(
                button("pdf-find")
                    .icon(IconName::Search)
                    .tooltip(t(Msg::PdfFind))
                    .on_click(cx.listener(|this, _, window, cx| this.open_find(window, cx))),
            )
            .child(
                button("pdf-sync")
                    .label(t(Msg::PdfSync))
                    .selected(cx.global::<Session>().settings().sync)
                    .on_click(|_, window, cx| window.dispatch_action(Box::new(ToggleSync), cx)),
            )
            .child(
                button("pdf-fit")
                    .label(t(Msg::PdfFitWidth))
                    .selected(self.zoom.is_none())
                    .on_click(cx.listener(|this, _, _, cx| this.set_zoom(None, cx))),
            )
            .child(
                button("pdf-smaller")
                    .icon(IconName::Minus)
                    .on_click(cx.listener(|this, _, _, cx| this.zoom_by(1. / 1.2, cx))),
            )
            .child(
                button("pdf-zoom")
                    .label(format!("{:.0}%", self.current_zoom() * 100.))
                    .on_click(cx.listener(|this, _, _, cx| this.set_zoom(Some(1.), cx))),
            )
            .child(
                button("pdf-larger").icon(IconName::Plus).on_click(cx.listener(|this, _, _, cx| this.zoom_by(1.2, cx))),
            )
    }

    fn page(&self, page: usize, layout: &Layout, cx: &App) -> Div {
        let (top, w, h) = layout.pages[page];
        let marks = self.marks.iter().filter(|m| m.page == page).map(|m| {
            div()
                .absolute()
                .left(px(m.x * layout.scale))
                .top(px((m.y - 1.) * layout.scale))
                .w(px(m.w * layout.scale))
                .h(px((m.h + 2.) * layout.scale))
                .bg(mark_color(cx))
        });
        let area = |area: Area, color: Hsla| {
            let (x, y, w, h) =
                (area.x * layout.scale, area.y * layout.scale, area.w * layout.scale, area.h * layout.scale);
            div().absolute().left(px(x)).top(px(y)).w(px(w)).h(px(h)).bg(color)
        };
        let text = self.texts.get(&page);
        let areas = |range: &Range<usize>| text.map(|text| text.areas(range.clone())).unwrap_or_default();
        let selected = self.selected.as_ref().filter(|(other, _)| *other == page).map(|(_, range)| areas(range));
        let blue = cx.theme().blue;
        let selected = selected.into_iter().flatten().map(|a| area(a, blue.opacity(0.3))).collect::<Vec<_>>();
        let mut found = vec![];
        if let Some(find) = &self.find {
            let from = find.found.partition_point(|(other, _)| *other < page);
            for (i, (_, range)) in find.found.iter().enumerate().skip(from).take_while(|(_, (other, _))| *other == page)
            {
                let color = cx.theme().warning.opacity(if i == find.now { 0.6 } else { 0.25 });
                found.extend(areas(range).into_iter().map(|a| area(a, color)));
            }
        }
        div()
            .absolute()
            .left(px(layout.left(page)))
            .top(px(top))
            .w(px(w))
            .h(px(h))
            .overflow_hidden()
            .bg(white())
            .children(self.images.get(&page).map(|(_, image)| img(image.clone()).size_full()))
            .children(marks)
            .children(found)
            .children(selected)
    }
}

/// 两边标出对应行用的颜色。
pub fn mark_color(cx: &App) -> Hsla {
    cx.theme().yellow.opacity(0.3)
}

impl Focusable for PdfView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl BasePanel for PdfView {
    fn panel_name(&self) -> &'static str {
        "Pdf"
    }

    fn zoomable(&self, _: &App) -> bool {
        false
    }

    fn on_removed(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        self.release(cx);
        cx.emit(PdfEvent::Closed);
    }
}

impl Panel for PdfView {
    fn title(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        display_name(&self.path)
    }

    fn zoom_control(&self, _: &App) -> Option<PanelControl> {
        None
    }

    fn inner_padding(&self, _: &App) -> bool {
        false
    }
}

impl Render for PdfView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let base = v_flex().size_full().track_focus(&self.focus).key_context("Pdf").bg(cx.theme().muted);
        let base = base
            .on_action(cx.listener(Self::copy))
            .on_action(cx.listener(|this, _: &FindPdf, window, cx| this.open_find(window, cx)));
        if let Some(error) = &self.error {
            let text = fill(t(Msg::NoticeOpenFailed), &[("name", &display_name(&self.path)), ("error", error)]);
            return base.child(div().p_3().text_sm().child(text));
        }
        let (layout, near) = self.prepare(window, cx);
        // 占了一半以上的那页算当前页
        let middle = f32::from(self.scroll.bounds().size.height) / 2. - f32::from(self.scroll.offset().y);
        let seen = layout.locate(0., middle).map_or(0, |(page, _)| page + 1);
        let pages: Vec<_> = near.map(|page| self.page(page, &layout, cx)).collect();
        // 大小要画过才知道，变了就再画一次
        let (this, known) = (cx.weak_entity(), self.scroll.bounds().size);
        let measure = canvas(
            move |bounds, _, cx| {
                if bounds.size != known {
                    cx.defer(move |cx| {
                        let _ = this.update(cx, |_, cx| cx.notify());
                    });
                }
            },
            |_, _, _, _| {},
        );
        let bar = self.find.as_ref().map(|find| self.find_bar(find, cx).into_any_element());
        let show = self.show_outline && !self.outline.is_empty();
        let outline = show.then(|| self.outline_panel(&layout, cx).into_any_element());
        base.child(self.toolbar(seen, cx)).children(bar).child(
            div().flex().flex_1().min_h_0().children(outline).child(
                div().relative().flex_1().min_w_0().h_full().child(measure.absolute().size_full()).child(
                    div()
                        .id("pdf-pages")
                        .size_full()
                        .overflow_scroll()
                        .track_scroll(&self.scroll)
                        .on_mouse_down(MouseButton::Left, cx.listener(Self::mouse_down))
                        .on_mouse_move(cx.listener(Self::mouse_move))
                        .on_mouse_up(MouseButton::Left, cx.listener(Self::mouse_up))
                        .map(|pages| if self.on_link { pages.cursor_pointer() } else { pages.cursor_text() })
                        .child(
                            div()
                                .relative()
                                .w(px(layout.width))
                                .h(px(layout.height))
                                .children(pages)
                                // 按住 Ctrl 滚动是缩放。里面的先收到，外面就不会再滚动
                                .on_scroll(cx.listener(|this, event: &ScrollEvent, _, cx| {
                                    if event.modifiers.secondary(cx) {
                                        // 一格是 10%，不管系统设成一格滚几行
                                        let steps = match event.delta {
                                            ScrollDelta::Lines(by) | ScrollDelta::Pages(by) => by.y.clamp(-1., 1.),
                                            ScrollDelta::Pixels(pixels) => f32::from(pixels.y) / 50.,
                                        };
                                        let at = event.position - this.scroll.bounds().origin;
                                        this.zoom_at = Some(point(at.x.into(), at.y.into()));
                                        this.zoom_by(1.1f32.powf(steps), cx);
                                        cx.stop_propagation();
                                    }
                                })),
                        ),
                ),
            ),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::Layout;

    #[test]
    fn layout_keeps_the_place() {
        let pages = [(100., 200.), (50., 100.), (100., 200.)];
        let fit = Layout::new(&pages, None, 224.);
        assert_eq!(fit.scale, 2.);
        assert_eq!(fit.pages, [(12., 200., 400.), (424., 100., 200.), (636., 200., 400.)]);
        assert_eq!((fit.width, fit.height), (224., 1048.));
        assert_eq!(fit.visible(0. ..100.), 0..1);
        assert_eq!(fit.visible(415. ..640.), 1..3);
        assert_eq!(Layout::new(&[], None, 0.).visible(0. ..10.), 0..0);

        let (page, at) = fit.locate(72., 444.).unwrap();
        assert_eq!((page, at.x, at.y), (1, 5., 10.));
        assert!(Layout::new(&[], None, 0.).locate(1., 1.).is_none());

        let big = Layout::new(&pages, Some(3.), 224.);
        assert_eq!(big.scale, 4.);
        assert_eq!(fit.carry(&big, 12. + 50., 12. + 100.), (12. + 100., 12. + 200.), "放大以后还是同一个地方");
        assert_eq!(fit.carry(&Layout::new(&pages[..1], None, 224.), 5., 700.), (5., 700.));
    }
}
