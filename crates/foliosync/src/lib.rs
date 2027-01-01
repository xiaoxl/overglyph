//! Sync and highlighting between a PDF preview and its LaTeX or Quarto source, without depending on any UI.
//!
//! The core is knowing which source line is where on the page and back ([`synctex`], [`quarto`]). To be a whole preview,
//! it also draws the pages with `hayro` ([`Document`]) and reads their text and links ([`text`]). The window itself
//! (scrolling, zooming, keys) belongs to the program that uses it.
//!
//! Each document has its own thread: the caches in `hayro` cannot be shared between threads or cleared separately. When
//! the document is closed, the thread ends and the caches are freed with it.

mod dark;
mod drag;
pub mod quarto;
pub mod synctex;
pub mod text;

use std::cell::RefCell;
use std::collections::HashMap;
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

pub use dark::Paper;
pub use drag::Drag;
use text::{Area, Entry, PageText, Reader};

/// The most pixels to render at once, to avoid using hundreds of MB; beyond this, the image of a whole page is smaller
/// than requested.
const MAX_PIXELS: f32 = 16e6;

/// A part of a page, in pixels.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Part {
    /// Left edge.
    pub x: u32,
    /// Top edge.
    pub y: u32,
    /// Width.
    pub width: u32,
    /// Height.
    pub height: u32,
}

/// What to render.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Want {
    /// The page, counted from 0.
    pub page: usize,
    /// The width of the whole page in pixels.
    pub width: u32,
    /// Only this part; `None` is the whole page.
    pub part: Option<Part>,
    /// Draw a dark page on this paper instead of the page as it is.
    pub paper: Option<Paper>,
}

/// The image of a page or part of one.
pub struct Bitmap {
    /// What was requested; the image of a whole page may be smaller.
    pub want: Want,
    /// The width of the image.
    pub width: u32,
    /// The height of the image.
    pub height: u32,
    /// 4 bytes per pixel, in the order blue, green, red, alpha.
    pub bgra: Vec<u8>,
}

/// Something the background thread has finished.
pub enum Ready {
    /// The image of a page.
    Image(Bitmap),
    /// The text and links of a page (counted from 0).
    Text(usize, PageText),
    /// The document's own outline, possibly empty. Sent once, when idle.
    Outline(Vec<Entry>),
}

#[derive(Default)]
struct Wanted {
    /// What is still to be rendered, earliest request first.
    pages: Vec<Want>,
    /// Read the text of all pages when there are none to render.
    text: bool,
    closed: bool,
}

type Shared = Arc<(Mutex<Wanted>, Condvar)>;

/// An open PDF.
pub struct Document {
    shared: Shared,
    pages: Vec<(f32, f32)>,
}

impl Document {
    /// Opens a PDF. Blocks until the page count is known, so don't call it on the UI thread. After that, `done` is
    /// called on the background thread for each finished page; the text of a rendered page follows.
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
        // The channel is closed if the thread panics
        let pages = wait.recv().unwrap_or_else(|_| Err("PDF".into()))?;
        Ok(Document { shared, pages })
    }

    /// The width and height of each page, in points.
    pub fn pages(&self) -> &[(f32, f32)] {
        &self.pages
    }

    /// Sets what is needed now, most important first. Earlier requests that have not started are dropped.
    pub fn want(&self, pages: Vec<Want>) {
        self.shared.0.lock().unwrap().pages = pages;
        self.shared.1.notify_one();
    }

    /// Requests the text of all pages, for searching.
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
    // Pages whose text has not been sent yet
    let mut unread: Vec<bool> = vec![true; pages.len()];
    // Where each page has pictures, and whether they are photos once that is known
    type Pictures = Vec<(Area, Option<bool>)>;
    let pictures: RefCell<HashMap<usize, Pictures>> = RefCell::default();
    let mut outlined = false;
    let read = |index: usize, unread: &mut Vec<bool>| {
        if std::mem::replace(&mut unread[index], false) {
            let text = catch_unwind(AssertUnwindSafe(|| reader.borrow_mut().read(&pages[index]))).unwrap_or_default();
            pictures.borrow_mut().insert(index, text.pictures.iter().map(|area| (*area, None)).collect());
            done(Ready::Text(index, text));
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
        // A problem with one page does not affect the others
        let drawn = catch_unwind(AssertUnwindSafe(|| draw(page, &cache, want)));
        let Ok(pixmap) = drawn else {
            cache = RenderCache::new();
            continue;
        };
        let mut bgra = pixmap.data_as_u8_slice().to_vec();
        for p in bgra.as_chunks_mut::<4>().0 {
            p.swap(0, 2);
        }
        let (width, height) = (u32::from(pixmap.width()), u32::from(pixmap.height()));
        if let Some(paper) = want.paper {
            read(index, &mut unread);
            let (wide, high) = (width as usize, height as usize);
            let scale = if want.part.is_some() { want.width as f32 / w } else { width as f32 / w };
            let corner = want.part.map_or((0, 0), |part| (part.x, part.y));
            let mut photos = vec![];
            for (area, photo) in pictures.borrow_mut().get_mut(&index).into_iter().flatten() {
                let place = dark::place(*area, scale, corner, (wide, high));
                if place[0] < place[2]
                    && place[1] < place[3]
                    && *photo.get_or_insert_with(|| dark::is_photo(&bgra, wide, place))
                {
                    photos.push(place);
                }
            }
            dark::darken(&mut bgra, wide, paper, &photos);
        }
        done(Ready::Image(Bitmap { want, width, height, bgra }));
        read(index, &mut unread);
    }
}

/// Draws a page or part of one on a white background.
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
