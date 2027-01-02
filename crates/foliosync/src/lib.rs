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
mod paint;
pub mod quarto;
pub mod synctex;
pub mod text;

use std::sync::mpsc::{Sender, channel};
use std::sync::{Arc, Condvar, Mutex};

pub use dark::Paper;
pub use drag::Drag;
pub use hayro::hayro_syntax::Pdf;
pub use paint::{Order, Painter};
use text::{Entry, PageText};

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
    /// 4 bytes per pixel, in the requested order.
    pub pixels: Vec<u8>,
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
    let mut painter = Painter::new(&pdf);
    let _ = opened.send(Ok(painter.pages()));
    // Pages whose text has not been sent yet
    let mut unread: Vec<bool> = vec![true; pdf.pages().len()];
    let mut outlined = false;
    let read = |painter: &mut Painter<'_>, index: usize, unread: &mut Vec<bool>| {
        if std::mem::replace(&mut unread[index], false) {
            done(Ready::Text(index, painter.text(index)));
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
                done(Ready::Outline(painter.outline()));
            } else if let Some(index) = unread.iter().position(|unread| *unread) {
                read(&mut painter, index, &mut unread);
            }
            continue;
        };
        if want.page >= unread.len() {
            continue;
        }
        // A dark page needs to know where its pictures are
        if want.paper.is_some() {
            read(&mut painter, want.page, &mut unread);
        }
        if let Some(bitmap) = painter.paint(want, Order::Bgra) {
            done(Ready::Image(bitmap));
            read(&mut painter, want.page, &mut unread);
        }
    }
}
