//! hayro: rendering, extracting text and extracting links.

use std::sync::Arc;
use std::time::Instant;

use hayro::hayro_interpret::font::GlyphRun;
use hayro::hayro_interpret::hayro_cmap::BfString;
use hayro::hayro_interpret::hayro_syntax::object::{Array, Dict, Name};
use hayro::hayro_interpret::{
    BlendMode, ClipPath, Context, Device, DrawMode, DrawProps, Image, ImageDrawProps, InterpreterCache,
    InterpreterSettings, SoftMask, interpret_page,
};
use hayro::hayro_syntax::Pdf;
use hayro::kurbo::{Affine, BezPath, Rect};
use hayro::vello_cpu::color::palette::css::WHITE;
use hayro::{PixmapSettings, RenderCache, RenderSettings, render};

/// The image of a page, in BGRA, which GPUI can use directly.
pub struct PageImage {
    pub width: u32,
    pub height: u32,
    pub bgra: Vec<u8>,
}

pub struct Report {
    pub open_ms: f64,
    pub page_ms: Vec<f64>,
    pub text: String,
    /// The number of glyphs without corresponding text, and the total number of glyphs.
    pub unknown_glyphs: usize,
    pub glyphs: usize,
    pub links: usize,
    pub first_pages: Vec<PageImage>,
}

/// Renders every page at a width of `width` pixels; only the images of the first `keep` pages are kept, as the PDF
/// panel does.
pub fn run(bytes: Vec<u8>, width: f32, keep: usize) -> Result<Report, String> {
    let t = Instant::now();
    let pdf = Pdf::new(bytes).map_err(|e| format!("打不开：{e:?}"))?;
    let open_ms = ms(t);
    let cache = RenderCache::new();
    let mut out = Report {
        open_ms,
        page_ms: Vec::new(),
        text: String::new(),
        unknown_glyphs: 0,
        glyphs: 0,
        links: 0,
        first_pages: Vec::new(),
    };
    for page in pdf.pages().iter() {
        let scale = width / page.render_dimensions().0;
        let t = Instant::now();
        let pixmap = render(
            page,
            &cache,
            &InterpreterSettings::default(),
            &RenderSettings::default(),
            &PixmapSettings { x_scale: scale, y_scale: scale, bg_color: WHITE },
        );
        let mut bgra = pixmap.data_as_u8_slice().to_vec();
        for p in bgra.as_chunks_mut::<4>().0 {
            p.swap(0, 2);
        }
        out.page_ms.push(ms(t));
        if out.first_pages.len() < keep {
            out.first_pages.push(PageImage {
                width: u32::from(pixmap.width()),
                height: u32::from(pixmap.height()),
                bgra,
            });
        }

        let mut text = TextDevice::default();
        let (w, h) = page.render_dimensions();
        let mut context = Context::new(
            Affine::IDENTITY,
            Rect::new(0., 0., f64::from(w), f64::from(h)),
            &InterpreterCache::new(),
            page.xref(),
            InterpreterSettings::default(),
        );
        interpret_page(page, &mut context, &mut text);
        out.text.push_str(&text.text);
        out.text.push('\n');
        out.unknown_glyphs += text.unknown;
        out.glyphs += text.glyphs;
        if let Some(annots) = page.raw().get::<Array<'_>>(b"Annots".as_slice()) {
            out.links += annots
                .iter::<Dict<'_>>()
                .filter(|d| {
                    d.get::<Name<'_>>(b"Subtype".as_slice()).is_some_and(|n| AsRef::<[u8]>::as_ref(&n) == b"Link")
                })
                .count();
        }
    }
    Ok(out)
}

fn ms(t: Instant) -> f64 {
    t.elapsed().as_secs_f64() * 1000.
}

#[derive(Default)]
struct TextDevice {
    text: String,
    unknown: usize,
    glyphs: usize,
}

impl<'a> Device<'a> for TextDevice {
    fn draw_glyph_run(&mut self, run: &GlyphRun<'_, 'a>, _: DrawProps<'a>, _: &DrawMode) {
        for g in run.glyphs() {
            self.glyphs += 1;
            match g.as_unicode() {
                Some(BfString::Char(c)) => self.text.push(c),
                Some(BfString::String(s)) => self.text.push_str(&s),
                None => self.unknown += 1,
            }
        }
    }
    fn draw_path(&mut self, _: &BezPath, _: DrawProps<'a>, _: &DrawMode) {}
    fn push_clip_path(&mut self, _: &ClipPath) {}
    fn push_transparency_group(&mut self, _: f32, _: Option<SoftMask<'a>>, _: BlendMode, _: bool, _: bool) {}
    fn draw_image(&mut self, _: Image<'a, '_>, _: ImageDrawProps<'a>) {}
    fn pop_clip(&mut self) {}
    fn pop_transparency_group(&mut self) {}
}

pub fn to_gpui(page: PageImage) -> Arc<gpui_kit::RenderImage> {
    let buf = image::RgbaImage::from_raw(page.width, page.height, page.bgra).expect("大小和像素数一致");
    Arc::new(gpui_kit::RenderImage::new(vec![image::Frame::new(buf)]))
}
