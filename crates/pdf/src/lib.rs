//! 渲染 PDF。
//!
//! 每份文档有自己的线程：`hayro` 的缓存不能跨线程共享，也不能单独清空，文档关掉时线程结束，缓存一起释放。

pub mod text;

use std::cell::RefCell;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::mpsc::{Sender, channel};
use std::sync::{Arc, Condvar, Mutex};

use hayro::hayro_interpret::InterpreterSettings;
use hayro::hayro_interpret::util::TransformExt as _;
use hayro::hayro_syntax::Pdf;
use hayro::hayro_syntax::page::Page;
use hayro::vello_cpu::color::palette::css::WHITE;
use hayro::vello_cpu::kurbo::Affine;
use hayro::vello_cpu::{Pixmap, RasterizerSettings, RenderContext, Resources, TargetInit};
use hayro::{RenderCache, RenderSettings, render_into};

use text::{Entry, PageText, Reader};

/// 一次最多渲染成多少像素，免得占用几百 MB；超过时整页的画面会比要的小。
const MAX_PIXELS: f32 = 16e6;

/// 一页里的一块，单位是像素。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Part {
    /// 左边。
    pub x: u32,
    /// 上边。
    pub y: u32,
    /// 宽。
    pub width: u32,
    /// 高。
    pub height: u32,
}

/// 要渲染什么。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Want {
    /// 第几页，从 0 开始。
    pub page: usize,
    /// 整页有多少像素宽。
    pub width: u32,
    /// 只要这一块；`None` 是整页。
    pub part: Option<Part>,
}

/// 一页或者一块的画面。
pub struct Bitmap {
    /// 要的是什么；整页的画面可能比要的小。
    pub want: Want,
    /// 画面的宽度。
    pub width: u32,
    /// 画面的高度。
    pub height: u32,
    /// 每像素 4 字节，顺序是蓝、绿、红、透明度。
    pub bgra: Vec<u8>,
}

/// 后台线程做好的东西。
pub enum Ready {
    /// 一页的画面。
    Image(Bitmap),
    /// 一页（从 0 开始）的文字和链接。
    Text(usize, PageText),
    /// 文档自带的目录，可能是空的。空闲时给一次。
    Outline(Vec<Entry>),
}

#[derive(Default)]
struct Wanted {
    /// 还要渲染的，先要的在前。
    pages: Vec<Want>,
    /// 没有要渲染的页时，读出所有页的文字。
    text: bool,
    closed: bool,
}

type Shared = Arc<(Mutex<Wanted>, Condvar)>;

/// 打开着的 PDF。
pub struct Document {
    shared: Shared,
    pages: Vec<(f32, f32)>,
}

impl Document {
    /// 打开。会等到读出页数为止，不要在界面线程上调用。之后每做好一页就在后台线程上调用 `done`；
    /// 渲染过的页会接着给出文字。
    pub fn open(bytes: Vec<u8>, done: impl Fn(Ready) + Send + 'static) -> Result<Document, String> {
        let shared = Shared::default();
        let (opened, wait) = channel();
        std::thread::Builder::new()
            .name("pdf".into())
            .spawn({
                let shared = shared.clone();
                move || run(bytes, &shared, &opened, &done)
            })
            .map_err(|e| e.to_string())?;
        // 线程崩溃时通道会断开
        let pages = wait.recv().unwrap_or_else(|_| Err("PDF".into()))?;
        Ok(Document { shared, pages })
    }

    /// 每页的宽和高，单位是点。
    pub fn pages(&self) -> &[(f32, f32)] {
        &self.pages
    }

    /// 现在需要哪些，重要的在前。以前要过、还没开始的不再渲染。
    pub fn want(&self, pages: Vec<Want>) {
        self.shared.0.lock().unwrap().pages = pages;
        self.shared.1.notify_one();
    }

    /// 要所有页的文字，搜索时用。
    pub fn want_text(&self) {
        self.shared.0.lock().unwrap().text = true;
        self.shared.1.notify_one();
    }
}

impl Drop for Document {
    fn drop(&mut self) {
        self.shared.0.lock().unwrap().closed = true;
        self.shared.1.notify_one();
    }
}

fn run(bytes: Vec<u8>, shared: &Shared, opened: &Sender<Result<Vec<(f32, f32)>, String>>, done: &dyn Fn(Ready)) {
    let pdf = match Pdf::new(bytes) {
        Ok(pdf) => pdf,
        Err(e) => {
            let _ = opened.send(Err(format!("{e:?}")));
            return;
        }
    };
    let pages = pdf.pages();
    let _ = opened.send(Ok(pages.iter().map(|p| p.render_dimensions()).collect()));
    let mut cache = RenderCache::new();
    let reader = RefCell::new(Reader::new(&pdf));
    // 还没有给出文字的页
    let mut unread: Vec<bool> = vec![true; pages.len()];
    let mut outlined = false;
    let read = |index: usize, unread: &mut Vec<bool>| {
        if std::mem::replace(&mut unread[index], false) {
            let text = catch_unwind(AssertUnwindSafe(|| reader.borrow_mut().read(&pages[index])));
            done(Ready::Text(index, text.unwrap_or_default()));
        }
    };
    loop {
        let next = {
            let mut state = shared.0.lock().unwrap();
            let more = |state: &Wanted| !outlined || state.text && unread.contains(&true);
            while state.pages.is_empty() && !state.closed && !more(&state) {
                state = shared.1.wait(state).unwrap();
            }
            if state.closed {
                return;
            }
            (!state.pages.is_empty()).then(|| state.pages.remove(0))
        };
        let Some(want) = next else {
            if !std::mem::replace(&mut outlined, true) {
                done(Ready::Outline(
                    catch_unwind(AssertUnwindSafe(|| reader.borrow_mut().outline())).unwrap_or_default(),
                ));
                continue;
            }
            if let Some(index) = unread.iter().position(|unread| *unread) {
                read(index, &mut unread);
            }
            continue;
        };
        let index = want.page;
        let Some(page) = pages.get(index) else { continue };
        let (w, h) = page.render_dimensions();
        if !(w > 0. && h > 0.) {
            continue;
        }
        // 一页有问题不影响其他页
        let drawn = catch_unwind(AssertUnwindSafe(|| draw(page, &cache, want)));
        let Ok(pixmap) = drawn else {
            cache = RenderCache::new();
            continue;
        };
        let mut bgra = pixmap.data_as_u8_slice().to_vec();
        for p in bgra.as_chunks_mut::<4>().0 {
            p.swap(0, 2);
        }
        done(Ready::Image(Bitmap { want, width: u32::from(pixmap.width()), height: u32::from(pixmap.height()), bgra }));
        read(index, &mut unread);
    }
}

/// 画一页或者一块，底色是白的。
fn draw<'a>(page: &'a Page<'a>, cache: &RenderCache<'a>, want: Want) -> Pixmap {
    let (w, h) = page.render_dimensions();
    let mut scale = want.width as f32 / w;
    if want.part.is_none() {
        scale = scale.min((MAX_PIXELS / (w * h)).sqrt());
    }
    let whole = Part { x: 0, y: 0, width: (w * scale) as u32, height: (h * scale) as u32 };
    let part = want.part.unwrap_or(whole);
    let side = |length: u32| length.clamp(1, u32::from(u16::MAX)) as u16;
    let mut context = RenderContext::new(side(part.width), side(part.height));
    let place = Affine::translate((-f64::from(part.x), -f64::from(part.y))) * Affine::scale(f64::from(scale));
    let place = place * page.initial_transform(true).to_kurbo();
    render_into(page, cache, &InterpreterSettings::default(), &RenderSettings::default(), &mut context, place);
    context.flush();
    let mut pixmap = Pixmap::new(context.width(), context.height());
    let settings = RasterizerSettings { target_init: TargetInit::Clear(WHITE), ..Default::default() };
    context.render_with(&mut pixmap, &mut Resources::default(), settings);
    pixmap
}
