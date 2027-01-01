//! The text and links on a page, for searching, copying and jumping.

use std::collections::HashMap;
use std::ops::Range;

use hayro::hayro_interpret::font::{Glyph, GlyphRun};
use hayro::hayro_interpret::hayro_cmap::BfString;
use hayro::hayro_interpret::{
    BlendMode, ClipPath, Context, Device, DrawMode, DrawProps, Image, ImageDrawProps, InterpreterCache,
    InterpreterSettings, SoftMask, TransformExt as _, interpret_page,
};
use hayro::hayro_syntax::Pdf;
use hayro::hayro_syntax::object::{
    Array, Dict, MaybeRef, Name, Object, ObjectIdentifier, Rect as PdfRect, String as Bytes,
};
use hayro::hayro_syntax::page::Page;
use hayro::kurbo::{Affine, BezPath, Point, Rect, Shape as _};

/// An area on the page, in points from the top left corner.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Area {
    /// Left edge.
    pub x: f32,
    /// Top edge.
    pub y: f32,
    /// Width.
    pub w: f32,
    /// Height.
    pub h: f32,
}

impl Area {
    /// Returns whether it contains this point.
    pub fn contains(&self, x: f32, y: f32) -> bool {
        (self.x..=self.x + self.w).contains(&x) && (self.y..=self.y + self.h).contains(&y)
    }

    fn join(&self, other: &Area) -> Area {
        let (x, y) = (self.x.min(other.x), self.y.min(other.y));
        let right = (self.x + self.w).max(other.x + other.w);
        let bottom = (self.y + self.h).max(other.y + other.h);
        Area { x, y, w: right - x, h: bottom - y }
    }
}

impl From<Rect> for Area {
    fn from(r: Rect) -> Area {
        Area { x: r.x0 as f32, y: r.y0 as f32, w: r.width() as f32, h: r.height() as f32 }
    }
}

/// Where a link points.
#[derive(Clone, Debug, PartialEq)]
pub enum Target {
    /// A web address.
    Url(String),
    /// A page of this document (counted from 0), and the distance from its top.
    Page(usize, f32),
}

/// An entry in the outline.
#[derive(Clone, Debug, PartialEq)]
pub struct Entry {
    /// The level, counted from 0.
    pub level: u8,
    /// The title.
    pub title: String,
    /// Where it points.
    pub target: Option<Target>,
}

/// The most outline entries to read; a damaged file may contain cycles.
const MAX_ENTRIES: usize = 20_000;

/// The text and links on a page.
#[derive(Clone, Debug, Default)]
pub struct PageText {
    text: String,
    /// Where each character starts in `text` and where it is drawn. Spaces and newlines are added by us and have no
    /// position.
    glyphs: Vec<(usize, Area)>,
    /// The positions and targets of links.
    pub links: Vec<(Area, Target)>,
    /// Where the pictures made of pixels are.
    pub pictures: Vec<Area>,
}

impl PageText {
    /// Returns all the text.
    pub fn text(&self) -> &str {
        &self.text
    }

    /// Returns the text selected by dragging from one point to another.
    pub fn between(&self, from: (f32, f32), to: (f32, f32)) -> Range<usize> {
        let (Some(a), Some(b)) = (self.near(from), self.near(to)) else { return 0..0 };
        self.glyphs[a.min(b)].0..self.end(a.max(b))
    }

    /// Returns the character nearest to the point: first the nearest line, then left and right.
    fn near(&self, (x, y): (f32, f32)) -> Option<usize> {
        let away = |from: f32, len: f32, at: f32| (from - at).max(at - from - len).max(0.);
        let far = |area: &Area| away(area.y, area.h, y) * 1000. + away(area.x, area.w, x);
        (0..self.glyphs.len()).min_by(|a, b| far(&self.glyphs[*a].1).total_cmp(&far(&self.glyphs[*b].1)))
    }

    fn end(&self, glyph: usize) -> usize {
        let end = self.glyphs.get(glyph + 1).map_or(self.text.len(), |next| next.0);
        let start = self.glyphs[glyph].0;
        start + self.text[start..end].trim_end().len()
    }

    /// Returns where a range of text is drawn, with one area per line.
    pub fn areas(&self, range: Range<usize>) -> Vec<Area> {
        let from = self.glyphs.partition_point(|(at, _)| *at < range.start);
        let mut found: Vec<Area> = vec![];
        for (_, area) in self.glyphs[from..].iter().take_while(|(at, _)| *at < range.end) {
            match found.last_mut() {
                // Overlapping vertically by more than half and further right means the same line
                Some(last)
                    if (last.y + last.h).min(area.y + area.h) - last.y.max(area.y) > area.h.min(last.h) / 2.
                        && area.x >= last.x =>
                {
                    *last = last.join(area);
                }
                _ => found.push(*area),
            }
        }
        found
    }

    /// Finds text, ignoring case. Newlines count as spaces, and words hyphenated at the end of a line are found too.
    pub fn find(&self, query: &str) -> Vec<Range<usize>> {
        let query: Vec<char> = flat(query).into_iter().map(|(_, c)| c).collect();
        if query.is_empty() {
            return vec![];
        }
        let text = flat(&self.text);
        let (mut found, mut i) = (vec![], 0);
        while i + query.len() <= text.len() {
            if text[i..i + query.len()].iter().map(|(_, c)| c).eq(&query) {
                let last = text[i + query.len() - 1].0;
                let len = self.text[last..].chars().next().map_or(0, char::len_utf8);
                found.push(text[i].0..last + len);
                i += query.len();
            } else {
                i += 1;
            }
        }
        found
    }
}

/// Chinese characters, kana and full-width punctuation, which have no space between them across a line break.
fn wide(c: char) -> bool {
    matches!(c, '\u{2e80}'..='\u{9fff}' | '\u{f900}'..='\u{faff}' | '\u{ff00}'..='\u{ffef}' | '\u{20000}'..='\u{3ffff}')
}

/// Turns the text into characters that are easy to compare, with their original positions. Whitespace next to Chinese
/// characters is ignored.
fn flat(text: &str) -> Vec<(usize, char)> {
    let mut out: Vec<(usize, char)> = vec![];
    for (at, c) in text.trim().char_indices() {
        if c == '\n' && out.last().is_some_and(|(_, c)| *c == '-') {
            out.pop();
        } else if c.is_whitespace() {
            if out.last().is_some_and(|(_, last)| *last != ' ' && !wide(*last)) {
                out.push((at, ' '));
            }
        } else {
            if wide(c) && out.last().is_some_and(|(_, last)| *last == ' ') {
                out.pop();
            }
            out.extend(c.to_lowercase().map(|c| (at, c)));
        }
    }
    let skipped = text.len() - text.trim_start().len();
    out.iter_mut().for_each(|(at, _)| *at += skipped);
    out
}

/// Decodes human-readable text in a PDF: UTF-16, UTF-8, or an encoding close to Latin-1.
fn decode(bytes: &[u8]) -> String {
    let text = match bytes {
        [0xfe, 0xff, rest @ ..] => {
            let units: Vec<_> = rest.as_chunks::<2>().0.iter().map(|pair| u16::from_be_bytes(*pair)).collect();
            String::from_utf16_lossy(&units)
        }
        [0xef, 0xbb, 0xbf, rest @ ..] => String::from_utf8_lossy(rest).into_owned(),
        _ => bytes.iter().map(|byte| special(*byte).unwrap_or(char::from(*byte))).collect(),
    };
    text.split(|c: char| c.is_whitespace() || c.is_control())
        .filter(|word| !word.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

/// Common characters where PDFDocEncoding differs from Latin-1.
fn special(byte: u8) -> Option<char> {
    let table = "•†‡…—–ƒ⁄‹›−‰„“”‘’‚™ﬁﬂŁŒŠŸŽıłœšž";
    table.chars().nth(usize::from(byte.checked_sub(0x80)?))
}

/// Things shared by the whole document.
pub(crate) struct Reader<'a> {
    cache: InterpreterCache<'a>,
    pages: HashMap<ObjectIdentifier, usize>,
    /// Named destinations, read only when the first one is encountered.
    names: Option<HashMap<Vec<u8>, Target>>,
    pdf: &'a Pdf,
}

impl<'a> Reader<'a> {
    pub(crate) fn new(pdf: &'a Pdf) -> Self {
        let ids = pdf.pages().iter().enumerate();
        let pages = ids.filter_map(|(i, page)| Some((page.raw().obj_id()?, i))).collect();
        Reader { cache: InterpreterCache::new(), pages, names: None, pdf }
    }

    /// Returns the document's own outline.
    pub(crate) fn outline(&mut self) -> Vec<Entry> {
        let xref = self.pdf.xref();
        let root = xref.get::<Dict<'_>>(xref.root_id()).and_then(|root| root.get::<Dict<'_>>("Outlines"));
        let mut left: Vec<(Dict<'_>, u8)> =
            root.and_then(|root| root.get("First")).map(|d| (d, 0)).into_iter().collect();
        let mut found = vec![];
        while let Some((item, level)) = left.pop() {
            if found.len() >= MAX_ENTRIES {
                break;
            }
            let action = item.get::<Dict<'_>>("A");
            let place = item.get::<Object<'_>>("Dest").or_else(|| action.as_ref()?.get::<Object<'_>>("D"));
            let url = action.as_ref().and_then(|a| a.get::<Bytes<'_>>("URI"));
            let target = match url {
                Some(url) => Some(Target::Url(String::from_utf8_lossy(&url).into_owned())),
                None => place.and_then(|place| self.target(place)),
            };
            let title = item.get::<Bytes<'_>>("Title").map(|title| decode(&title)).unwrap_or_default();
            found.push(Entry { level, title, target });
            // Last in, first out: the level below comes first, then what follows
            left.extend(item.get("Next").map(|next| (next, level)));
            left.extend(item.get("First").map(|first| (first, level.saturating_add(1))));
        }
        found
    }

    pub(crate) fn read(&mut self, page: &'a Page<'a>) -> PageText {
        let transform = page.initial_transform(true).to_kurbo();
        let (w, h) = page.render_dimensions();
        let settings = InterpreterSettings::default();
        let bounds = Rect::new(0., 0., w.into(), h.into());
        let mut context = Context::new(transform, bounds, &self.cache, page.xref(), settings);
        let mut writer = Writer::default();
        interpret_page(page, &mut context, &mut writer);
        PageText { links: self.links(page, transform), ..writer.page }
    }

    fn links(&mut self, page: &'a Page<'a>, transform: Affine) -> Vec<(Area, Target)> {
        let Some(annotations) = page.raw().get::<Array<'_>>("Annots") else { return vec![] };
        let link = |note: Dict<'a>| {
            if &*note.get::<Name<'_>>("Subtype")? != b"Link" {
                return None;
            }
            let r = note.get::<PdfRect>("Rect")?;
            let area = transform.transform_rect_bbox(Rect::new(r.x0, r.y0, r.x1, r.y1));
            let action = note.get::<Dict<'_>>("A");
            let url = action.as_ref().and_then(|a| a.get::<Bytes<'_>>("URI"));
            let target = match url {
                Some(url) => Target::Url(String::from_utf8_lossy(&url).into_owned()),
                None => self.target(note.get::<Object<'_>>("Dest").or_else(|| action?.get::<Object<'_>>("D"))?)?,
            };
            Some((area.into(), target))
        };
        annotations.filter_iter::<Dict<'_>>().filter_map(link).collect()
    }

    fn target(&mut self, place: Object<'a>) -> Option<Target> {
        let name = match &place {
            Object::String(name) => name.as_bytes().to_vec(),
            Object::Name(name) => name.to_vec(),
            _ => return self.place(place),
        };
        if self.names.is_none() {
            self.names = Some(self.read_names());
        }
        self.names.as_ref()?.get(&name).cloned()
    }

    /// `[page /XYZ x y zoom]`, or a dictionary wrapping it.
    fn place(&self, place: Object<'a>) -> Option<Target> {
        let place = match place {
            Object::Array(place) => place,
            Object::Dict(dict) => dict.get::<Array<'_>>("D")?,
            _ => return None,
        };
        let MaybeRef::Ref(page) = place.raw_iter().next()? else { return None };
        let index = *self.pages.get(&page.into())?;
        let mut rest = place.flex_iter();
        rest.next::<Object<'_>>();
        let kind = rest.next::<Name<'_>>();
        let y = match kind.as_deref() {
            Some(b"XYZ") => {
                rest.next::<Object<'_>>();
                rest.next::<f32>()
            }
            Some(b"FitH" | b"FitBH") => rest.next::<f32>(),
            _ => None,
        };
        let page = &self.pdf.pages()[index];
        let top = y.map_or(0., |y| (page.initial_transform(true).to_kurbo() * Point::new(0., y.into())).y as f32);
        Some(Target::Page(index, top.max(0.)))
    }

    fn read_names(&self) -> HashMap<Vec<u8>, Target> {
        let mut found = HashMap::new();
        let xref = self.pdf.xref();
        let Some(root) = xref.get::<Dict<'_>>(xref.root_id()) else { return found };
        for (name, place) in root.get::<Dict<'_>>("Dests").iter().flat_map(|dests| dests.entries()) {
            if let Some(target) = self.resolve(place).and_then(|place| self.place(place)) {
                found.insert(name.to_vec(), target);
            }
        }
        let tree = root.get::<Dict<'_>>("Names").and_then(|names| names.get::<Dict<'_>>("Dests"));
        let mut nodes: Vec<Dict<'_>> = tree.into_iter().collect();
        // A damaged file may contain cycles
        let mut left = 100_000;
        while let Some(node) = nodes.pop() {
            left -= 1;
            if left == 0 {
                break;
            }
            nodes.extend(node.get::<Array<'_>>("Kids").iter().flat_map(|kids| kids.filter_iter::<Dict<'_>>()));
            let Some(pairs) = node.get::<Array<'_>>("Names") else { continue };
            let mut pairs = pairs.flex_iter();
            while let (Some(name), Some(place)) = (pairs.next::<Bytes<'_>>(), pairs.next::<Object<'_>>()) {
                if let Some(target) = self.place(place) {
                    found.insert(name.to_vec(), target);
                }
            }
        }
        found
    }

    fn resolve(&self, object: MaybeRef<Object<'a>>) -> Option<Object<'a>> {
        match object {
            MaybeRef::Ref(id) => self.pdf.xref().get(id.into()),
            MaybeRef::NotRef(object) => Some(object),
        }
    }
}

/// Draws nothing and only records the text.
#[derive(Default)]
struct Writer {
    page: PageText,
    /// The baseline origin, right edge and font size of the previous character.
    last: Option<(Point, f64, f64)>,
    /// The previous character is a Chinese character or Chinese punctuation.
    wide: bool,
    /// The right edge of each glyph, in thousandths of the font size.
    widths: HashMap<u128, f64>,
}

impl Writer {
    fn width(&mut self, glyph: &Glyph<'_>) -> f64 {
        match glyph {
            Glyph::Outline(glyph) => {
                *self.widths.entry(glyph.identifier().glyph_key()).or_insert_with(|| glyph.outline().bounding_box().x1)
            }
            Glyph::Type3(glyph) => glyph.advance_width().unwrap_or(500.).into(),
        }
    }

    fn glyph(&mut self, glyph: &Glyph<'_>, transform: Affine) {
        let text = match glyph.as_unicode() {
            Some(BfString::Char(c)) => c.to_string(),
            Some(BfString::String(text)) => text,
            None => return,
        };
        // Type 3 fonts define their own glyph units, which cannot be converted to the font size, so use only the origin
        let unit = if matches!(glyph, Glyph::Outline(_)) { 1. } else { 0. };
        let width = self.width(glyph).max(1.) * unit;
        let at = transform * Point::ORIGIN;
        let size = (transform * Point::new(0., 1000. * unit) - at).hypot().max(1.);
        let end = (transform * Point::new(width, 0.)).x;
        // Punctuation may be squeezed or padded; that is not a space
        let text_is_wide = text.starts_with(|c| wide(c) || matches!(c, '‘' | '’' | '“' | '”' | '—' | '…' | '·'));
        if let Some((from, right, old)) = self.last {
            let em = size.max(old);
            let text = &mut self.page.text;
            if (at.y - from.y).abs() > em * 0.7 || at.x < from.x - em * 2. {
                while text.ends_with(' ') {
                    text.pop();
                }
                text.push('\n');
            } else if at.x - right > em * 0.16 && !(self.wide && text_is_wide) && !text.ends_with([' ', '\n']) {
                text.push(' ');
            }
        }
        self.wide = text_is_wide;
        self.last = Some((at, end, size));
        let start = self.page.text.len();
        for c in text.chars() {
            match c {
                'ﬀ' => self.page.text.push_str("ff"),
                'ﬁ' => self.page.text.push_str("fi"),
                'ﬂ' => self.page.text.push_str("fl"),
                'ﬃ' => self.page.text.push_str("ffi"),
                'ﬄ' => self.page.text.push_str("ffl"),
                c if c.is_whitespace() => {
                    if !self.page.text.ends_with([' ', '\n']) {
                        self.page.text.push(' ');
                    }
                }
                c if c.is_control() => {}
                c => self.page.text.push(c),
            }
        }
        if self.page.text.len() > start && !text.trim().is_empty() {
            let area = transform.transform_rect_bbox(Rect::new(0., -220., width, 780.));
            self.page.glyphs.push((start, area.into()));
        }
    }
}

impl<'a> Device<'a> for Writer {
    fn draw_glyph_run(&mut self, run: &GlyphRun<'_, 'a>, props: DrawProps<'a>, _: &DrawMode) {
        for glyph in run.glyphs() {
            self.glyph(glyph, props.transform * glyph.transform());
        }
    }

    fn draw_path(&mut self, _: &BezPath, _: DrawProps<'a>, _: &DrawMode) {}
    fn push_clip_path(&mut self, _: &ClipPath) {}
    fn push_transparency_group(&mut self, _: f32, _: Option<SoftMask<'a>>, _: BlendMode, _: bool, _: bool) {}
    fn draw_image(&mut self, image: Image<'a, '_>, props: ImageDrawProps<'a>) {
        // A stencil is a shape in one color, like text
        if let Image::Raster(_) = image {
            let whole = Rect::new(0., 0., image.width().into(), image.height().into());
            self.page.pictures.push(props.transform.transform_rect_bbox(whole).into());
        }
    }
    fn pop_clip(&mut self) {}
    fn pop_transparency_group(&mut self) {}
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_titles() {
        assert_eq!(decode(b"\xfe\xff\x4e\x2d\x00 \x00\r\x65\x87"), "中 文");
        assert_eq!(decode(b"\xef\xbb\xbf\xe4\xb8\xad"), "中");
        assert_eq!(decode(b"\x8dx\x8e \x85 \xe9 \x93x"), "“x” – é ﬁx");
    }

    #[test]
    fn finds_across_lines() {
        let page = PageText { text: "A theo-\nrem on\nlimits 中心\n极限 定理".into(), ..Default::default() };
        let found = |query: &str| page.find(query).into_iter().map(|r| &page.text[r]).collect::<Vec<_>>();
        assert_eq!(found("Theorem"), ["theo-\nrem"]);
        assert_eq!(found("on limits"), ["on\nlimits"]);
        assert_eq!(found("中心极限"), ["中心\n极限"]);
        assert_eq!(found("极限定理"), ["极限 定理"]);
        assert_eq!(found("limits中心 极"), ["limits 中心\n极"]);
        assert!(found("").is_empty() && found("x").is_empty());
    }
}
