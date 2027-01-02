//! Draws pages without a thread of its own.

use std::collections::HashMap;
use std::panic::{AssertUnwindSafe, catch_unwind};

use hayro::hayro_interpret::InterpreterSettings;
use hayro::hayro_interpret::util::TransformExt as _;
use hayro::hayro_syntax::Pdf;
use hayro::hayro_syntax::page::Page;
use hayro::vello_cpu::color::palette::css::WHITE;
use hayro::vello_cpu::kurbo::Affine;
use hayro::vello_cpu::{Pixmap, RasterizerSettings, RenderContext, Resources, TargetInit};
use hayro::{RenderCache, RenderSettings, render_into};

use crate::text::{Area, Entry, PageText, Reader};
use crate::{Bitmap, MAX_PIXELS, Part, Want, dark};

/// The order of the colors in a pixel; the last one is alpha.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Order {
    /// Blue, green, red.
    Bgra,
    /// Red, green, blue.
    Rgba,
}

/// Draws and reads the pages of one PDF, for programs with their own idea of threads; others use
/// [`Document`](crate::Document).
pub struct Painter<'a> {
    pdf: &'a Pdf,
    cache: RenderCache<'a>,
    reader: Reader<'a>,
    /// Where each page has pictures, and whether they are photos once that is known.
    pictures: HashMap<usize, Vec<(Area, Option<bool>)>>,
}

impl<'a> Painter<'a> {
    /// Nothing is drawn yet.
    pub fn new(pdf: &'a Pdf) -> Self {
        Painter { pdf, cache: RenderCache::new(), reader: Reader::new(pdf), pictures: HashMap::new() }
    }

    /// The width and height of each page, in points.
    pub fn pages(&self) -> Vec<(f32, f32)> {
        self.pdf.pages().iter().map(|page| page.render_dimensions()).collect()
    }

    /// The text and links of a page; empty if it can't be read.
    pub fn text(&mut self, page: usize) -> PageText {
        let Some(found) = self.pdf.pages().get(page) else { return PageText::default() };
        let text = catch_unwind(AssertUnwindSafe(|| self.reader.read(found))).unwrap_or_default();
        self.pictures.insert(page, text.pictures.iter().map(|area| (*area, None)).collect());
        text
    }

    /// The document's own outline.
    pub fn outline(&mut self) -> Vec<Entry> {
        catch_unwind(AssertUnwindSafe(|| self.reader.outline())).unwrap_or_default()
    }

    /// Draws a page or part of one; `None` if there is no such page or something is wrong with it.
    pub fn paint(&mut self, want: Want, order: Order) -> Option<Bitmap> {
        let page = self.pdf.pages().get(want.page)?;
        let (w, h) = page.render_dimensions();
        if !(w > 0. && h > 0.) {
            return None;
        }
        // A problem with one page does not affect the others
        let drawn = catch_unwind(AssertUnwindSafe(|| draw(page, &self.cache, want)));
        let Ok(pixmap) = drawn else {
            self.cache = RenderCache::new();
            return None;
        };
        let (width, height) = (u32::from(pixmap.width()), u32::from(pixmap.height()));
        let mut pixels = pixmap.data_as_u8_slice().to_vec();
        if let Some(paper) = want.paper {
            swap(&mut pixels);
            if !self.pictures.contains_key(&want.page) {
                self.text(want.page);
            }
            let (wide, high) = (width as usize, height as usize);
            let scale = if want.part.is_some() { want.width as f32 / w } else { width as f32 / w };
            let corner = want.part.map_or((0, 0), |part| (part.x, part.y));
            let mut photos = vec![];
            for (area, photo) in self.pictures.get_mut(&want.page).into_iter().flatten() {
                let place = dark::place(*area, scale, corner, (wide, high));
                if place[0] < place[2]
                    && place[1] < place[3]
                    && *photo.get_or_insert_with(|| dark::is_photo(&pixels, wide, place))
                {
                    photos.push(place);
                }
            }
            dark::darken(&mut pixels, wide, paper, &photos);
        }
        if (order == Order::Bgra) != want.paper.is_some() {
            swap(&mut pixels);
        }
        Some(Bitmap { want, width, height, pixels })
    }
}

/// Red and blue trade places.
fn swap(pixels: &mut [u8]) {
    for pixel in pixels.as_chunks_mut::<4>().0 {
        pixel.swap(0, 2);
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
