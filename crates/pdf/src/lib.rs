//! 渲染 PDF。
//!
//! 每份文档有自己的线程：`hayro` 的缓存不能跨线程共享，也不能单独清空，文档关掉时线程结束，缓存一起释放。

pub mod text;

use std::cell::RefCell;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::mpsc::{Sender, channel};
use std::sync::{Arc, Condvar, Mutex};

use hayro::hayro_interpret::InterpreterSettings;
use hayro::hayro_syntax::Pdf;
use hayro::vello_cpu::color::palette::css::WHITE;
use hayro::{PixmapSettings, RenderCache, RenderSettings, render};

use text::{Entry, PageText, Reader};

/// 一页最多渲染成多少像素；放得更大时把画面拉大，免得占用几百 MB。
const MAX_PIXELS: f32 = 16e6;

/// 一页的画面。
pub struct Bitmap {
    /// 第几页，从 0 开始。
    pub page: usize,
    /// 要求的宽度；画面可能比它小。
    pub wanted: u32,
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
    /// 还要渲染的页和宽度，先要的在前。
    pages: Vec<(usize, u32)>,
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

    /// 现在需要哪些页、各多少像素宽，重要的在前。以前要过、还没开始的不再渲染。
    pub fn want(&self, pages: Vec<(usize, u32)>) {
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
        let Some((index, wanted)) = next else {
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
        let Some(page) = pages.get(index) else { continue };
        let (w, h) = page.render_dimensions();
        if !(w > 0. && h > 0.) {
            continue;
        }
        let scale = (wanted as f32 / w).min((MAX_PIXELS / (w * h)).sqrt());
        let size = PixmapSettings { x_scale: scale, y_scale: scale, bg_color: WHITE };
        // 一页有问题不影响其他页
        let drawn = catch_unwind(AssertUnwindSafe(|| {
            render(page, &cache, &InterpreterSettings::default(), &RenderSettings::default(), &size)
        }));
        let Ok(pixmap) = drawn else {
            cache = RenderCache::new();
            continue;
        };
        let mut bgra = pixmap.data_as_u8_slice().to_vec();
        for p in bgra.as_chunks_mut::<4>().0 {
            p.swap(0, 2);
        }
        done(Ready::Image(Bitmap {
            page: index,
            wanted,
            width: u32::from(pixmap.width()),
            height: u32::from(pixmap.height()),
            bgra,
        }));
        read(index, &mut unread);
    }
}
