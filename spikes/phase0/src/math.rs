//! Connects RaTeX to gpui-kit's Markdown view: formulas are laid out in the background and painted directly with GPUI
//! glyphs and paths, without going through images.

use std::borrow::Cow;
use std::collections::HashMap;
use std::sync::LazyLock;

use gpui_kit::component::text::{
    InlineElement, InlineRenderContext, MarkdownNode, MarkdownParseContext, MarkdownPlugin, markdown_ast,
};
use gpui_kit::*;
use ratex_font::FontId as MathFont;
use ratex_layout::{LayoutOptions, layout, to_display_list};
use ratex_types::display_item::{DisplayItem, DisplayList};
use ratex_types::math_style::MathStyle;
use ratex_types::path_command::PathCommand;
use ttf_parser::Face;

const FONT_FILES: [&str; 20] = [
    "AMS-Regular",
    "Caligraphic-Bold",
    "Caligraphic-Regular",
    "Fraktur-Bold",
    "Fraktur-Regular",
    "Main-Bold",
    "Main-BoldItalic",
    "Main-Italic",
    "Main-Regular",
    "Math-BoldItalic",
    "Math-Italic",
    "SansSerif-Bold",
    "SansSerif-Italic",
    "SansSerif-Regular",
    "Script-Regular",
    "Size1-Regular",
    "Size2-Regular",
    "Size3-Regular",
    "Size4-Regular",
    "Typewriter-Regular",
];

pub fn load_fonts(cx: &App) -> Result<()> {
    cx.text_system().add_fonts(FONT_FILES.iter().map(|f| Cow::Owned(with_own_name(f, bytes(f)))).collect())
}

fn family(name: &str) -> String {
    format!("Phase0 Math {name}")
}

fn bytes(name: &str) -> &'static [u8] {
    match ratex_katex_fonts::ttf_bytes(&format!("KaTeX_{name}.ttf")) {
        Some(Cow::Borrowed(b)) => b,
        _ => panic!("ratex-katex-fonts 里没有 {name}"),
    }
}

/// Gives each font file its own family name, so that choosing a font is unambiguous.
///
/// The italics in KaTeX's font files are not marked as italic, and the system can't tell upright and italic fonts with
/// the same name apart. Also, GPUI's Linux backend refuses fonts without the letter m, so an m is added to the
/// character maps of the AMS, calligraphic and large symbol fonts. The glyphs are unchanged.
fn with_own_name(name: &str, font: &[u8]) -> Vec<u8> {
    let mut out = font.to_vec();
    replace_table(&mut out, b"name", &name_table(&family(name)));
    let face = Face::parse(font, 0).expect("内置字体");
    if face.glyph_index('m').is_none() {
        replace_table(&mut out, b"cmap", &cmap_with_m(&face));
    }
    out
}

/// Appends the new table to the end of the file, then updates the checksum, offset and length in the directory.
fn replace_table(font: &mut Vec<u8>, tag: &[u8; 4], table: &[u8]) {
    let mut padded = table.to_vec();
    padded.resize(table.len().next_multiple_of(4), 0);
    let sum = padded.chunks(4).fold(0u32, |s, c| s.wrapping_add(u32::from_be_bytes([c[0], c[1], c[2], c[3]])));
    font.resize(font.len().next_multiple_of(4), 0);
    let start = font.len() as u32;
    font.extend(padded);
    let entry = (12..).step_by(16).find(|&i| &font[i..i + 4] == tag).expect("目录里有这张表");
    for (i, v) in [sum, start, table.len() as u32].into_iter().enumerate() {
        font[entry + 4 + 4 * i..entry + 8 + 4 * i].copy_from_slice(&v.to_be_bytes());
    }
}

fn name_table(family: &str) -> Vec<u8> {
    let postscript = family.replace(' ', "");
    let names = [(1u16, family), (2, "Regular"), (3, family), (4, family), (6, postscript.as_str())];
    let mut head: Vec<u16> = vec![0, names.len() as u16, 6 + 12 * names.len() as u16];
    let mut text: Vec<u8> = Vec::new();
    for (id, s) in names {
        let utf16: Vec<u8> = s.encode_utf16().flat_map(u16::to_be_bytes).collect();
        // Windows platform, Unicode, English (United States).
        head.extend([3, 1, 0x409, id, utf16.len() as u16, text.len() as u16]);
        text.extend(utf16);
    }
    head.into_iter().flat_map(u16::to_be_bytes).chain(text).collect()
}

/// The original character map plus an m, in format 12 with one group per character.
fn cmap_with_m(face: &Face) -> Vec<u8> {
    let mut map = std::collections::BTreeMap::new();
    for table in face.tables().cmap.expect("有字符表").subtables.into_iter().filter(|t| t.is_unicode()) {
        table.codepoints(|c| map.extend(table.glyph_index(c).map(|g| (c, u32::from(g.0)))));
    }
    let any = *map.values().next().expect("字体不是空的");
    map.insert(u32::from('m'), any);
    let n = map.len() as u32;
    let mut out = vec![0, 0, 0, 1, 0, 3, 0, 10, 0, 0, 0, 12, 0, 12, 0, 0];
    let rest = [16 + 12 * n, 0, n].into_iter().chain(map.into_iter().flat_map(|(c, g)| [c, c, g]));
    out.extend(rest.flat_map(u32::to_be_bytes));
    out
}

/// The glyph index of a character in a formula font.
fn glyph_index(name: &'static str, ch: char) -> Option<u16> {
    static FACES: LazyLock<HashMap<&'static str, Face<'static>>> =
        LazyLock::new(|| FONT_FILES.iter().map(|f| (*f, Face::parse(bytes(f), 0).expect("内置字体"))).collect());
    FACES.get(name)?.glyph_index(ch).map(|g| g.0)
}

/// A laid-out formula, or an error message.
struct Formula {
    source: String,
    result: std::result::Result<DisplayList, String>,
}

fn typeset(source: &str, style: MathStyle) -> Formula {
    let result = ratex_parser::parse(source)
        .map(|ast| to_display_list(&layout(&ast, &LayoutOptions { style, ..Default::default() })))
        .map_err(|e| e.message);
    Formula { source: source.to_owned(), result }
}

pub struct InlineMath;
pub struct BlockMath;

impl MarkdownPlugin for InlineMath {
    fn name(&self) -> &str {
        "inline-math"
    }

    fn parse(&self, node: &markdown_ast::Node, cx: &MarkdownParseContext<'_>) -> Option<MarkdownNode> {
        let markdown_ast::Node::InlineMath(m) = node else { return None };
        let source = cx.node_source(node).unwrap_or(&m.value).to_owned();
        Some(MarkdownNode::new("inline-math", typeset(&m.value, MathStyle::Text)).text(source.clone()).markdown(source))
    }

    fn render_inline(
        &self,
        node: &MarkdownNode,
        context: &InlineRenderContext,
        _: &mut Window,
        _: &mut App,
    ) -> Option<InlineElement> {
        let formula = node.data::<Formula>()?;
        match &formula.result {
            Ok(list) => {
                let size = context.font_size();
                let baseline = size * list.height as f32;
                Some(InlineElement::new(draw(list.clone(), context.text_style().clone(), size)).with_baseline(baseline))
            }
            Err(e) => Some(InlineElement::new(error(&formula.source, e))),
        }
    }
}

impl MarkdownPlugin for BlockMath {
    fn is_block(&self) -> bool {
        true
    }

    fn name(&self) -> &str {
        "block-math"
    }

    fn parse(&self, node: &markdown_ast::Node, cx: &MarkdownParseContext<'_>) -> Option<MarkdownNode> {
        let markdown_ast::Node::Math(m) = node else { return None };
        let source = cx.node_source(node).unwrap_or(&m.value).to_owned();
        Some(
            MarkdownNode::new("block-math", typeset(&m.value, MathStyle::Display))
                .text(source.clone())
                .markdown(source),
        )
    }

    fn render(&self, node: &MarkdownNode, window: &mut Window, _: &mut App) -> impl IntoElement {
        let formula = node.data::<Formula>().expect("节点由 BlockMath 产生");
        let style = window.text_style();
        let size = style.font_size.to_pixels(window.rem_size());
        let content = match &formula.result {
            Ok(list) => draw(list.clone(), style, size),
            Err(e) => error(&formula.source, e),
        };
        div().w_full().flex().justify_center().py_2().child(content)
    }
}

fn error(source: &str, message: &str) -> AnyElement {
    div().text_color(rgb(0xb4231e)).child(format!("{source}（{message}）")).into_any_element()
}

/// The formula's width and height are exactly the box given by RaTeX; glyphs may be painted slightly outside it.
fn draw(list: DisplayList, style: TextStyle, size: Pixels) -> AnyElement {
    let (w, h) = (size * list.width as f32, size * list.total_height() as f32);
    canvas(|_, _, _| (), move |bounds, (), window, cx| paint(&list, bounds.origin, &style, size, window, cx))
        .w(w.max(px(1.)))
        .h(h.max(px(1.)))
        .flex_shrink_0()
        .into_any_element()
}

fn paint(list: &DisplayList, origin: Point<Pixels>, style: &TextStyle, em: Pixels, window: &mut Window, _cx: &mut App) {
    let at = |x: f64, y: f64| origin + point(em * x as f32, em * y as f32);
    // Black in RaTeX means "no color specified": follow the body text color.
    let tint = |c: &ratex_types::color::Color| {
        if (c.r, c.g, c.b) == (0., 0., 0.) { style.color } else { Hsla::from(Rgba { r: c.r, g: c.g, b: c.b, a: c.a }) }
    };
    for item in &list.items {
        match item {
            DisplayItem::GlyphPath { x, y, scale, font, char_code, color } => {
                let font = MathFont::parse(font).unwrap_or(MathFont::MainRegular);
                let ch = ratex_font::katex_ttf_glyph_char(font, *char_code);
                paint_char(ch, font, at(*x, *y), em * *scale as f32, tint(color), style, window);
            }
            DisplayItem::Line { x, y, width, thickness, color, dashed: _ } => {
                let t = (em * *thickness as f32).max(px(1.) / window.scale_factor());
                let mut o = at(*x, *y);
                o.y -= t / 2.;
                window.paint_quad(fill(Bounds::new(o, gpui_kit::size(em * *width as f32, t)), tint(color)));
            }
            DisplayItem::Rect { x, y, width, height, color } => {
                let s = gpui_kit::size(em * *width as f32, em * *height as f32);
                window.paint_quad(fill(Bounds::new(at(*x, *y), s), tint(color)));
            }
            DisplayItem::Path { x, y, commands, fill, color } => {
                paint_path(commands, *fill, tint(color), |dx, dy| at(x + dx, y + dy), window);
            }
        }
    }
}

fn paint_char(
    ch: char,
    math: MathFont,
    at: Point<Pixels>,
    size: Pixels,
    color: Hsla,
    style: &TextStyle,
    window: &mut Window,
) {
    let name = math.as_str();
    if let Some(glyph) = glyph_index(name, ch) {
        // Use glyph indices directly and skip text shaping: it is faster.
        let font = window.text_system().resolve_font(&gpui_kit::font(family(name)));
        if let Err(e) = window.paint_glyph(at, font, GlyphId(u32::from(glyph)), size, color) {
            eprintln!("画不出 {ch:?}：{e}");
        }
        return;
    }
    // Chinese characters, emoji and characters missing from the formula fonts use the body font, and the system finds
    // fallback fonts.
    let font = style.font();
    let text = SharedString::from(ch.to_string());
    let run = TextRun { len: text.len(), font, color, background_color: None, underline: None, strikethrough: None };
    let line = window.text_system().shape_line(text, size, &[run], None);
    for run in &line.runs {
        for glyph in run.glyphs.iter() {
            let o = at + glyph.position;
            let painted = if glyph.is_emoji {
                window.paint_emoji(o, run.font_id, glyph.id, size)
            } else {
                window.paint_glyph(o, run.font_id, glyph.id, size, color)
            };
            if let Err(e) = painted {
                eprintln!("画不出 {ch:?}：{e}");
            }
        }
    }
}

/// Fills each subpath separately: RaTeX's stretchy arrows are made of several paths in opposite directions, which would
/// cancel each other out if filled together.
fn paint_path(
    commands: &[PathCommand],
    filled: bool,
    color: Hsla,
    at: impl Fn(f64, f64) -> Point<Pixels>,
    window: &mut Window,
) {
    let starts: Vec<usize> = (0..commands.len())
        .filter(|&i| i == 0 || (filled && matches!(commands[i], PathCommand::MoveTo { .. })))
        .chain([commands.len()])
        .collect();
    for part in starts.windows(2).map(|w| &commands[w[0]..w[1]]) {
        let mut b = if filled { PathBuilder::fill() } else { PathBuilder::stroke(px(1.)) };
        for c in part {
            match *c {
                PathCommand::MoveTo { x, y } => b.move_to(at(x, y)),
                PathCommand::LineTo { x, y } => b.line_to(at(x, y)),
                PathCommand::QuadTo { x1, y1, x, y } => b.curve_to(at(x, y), at(x1, y1)),
                PathCommand::CubicTo { x1, y1, x2, y2, x, y } => {
                    b.cubic_bezier_to(at(x, y), at(x1, y1), at(x2, y2));
                }
                PathCommand::Close => b.close(),
            }
        }
        match b.build() {
            Ok(path) => window.paint_path(path, color),
            Err(e) => eprintln!("画不出路径：{e}"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{FONT_FILES, Face, bytes, family, with_own_name};

    #[test]
    fn renamed_fonts_keep_their_glyphs() {
        for name in FONT_FILES {
            let old = Face::parse(bytes(name), 0).unwrap();
            let data = with_own_name(name, bytes(name));
            let new = Face::parse(&data, 0).unwrap();
            assert!(new.glyph_index('m').is_some(), "{name}");
            for table in old.tables().cmap.unwrap().subtables.into_iter().filter(|t| t.is_unicode()) {
                table.codepoints(|c| {
                    let c = char::from_u32(c).unwrap();
                    assert_eq!(old.glyph_index(c), new.glyph_index(c), "{name} {c:?}");
                });
            }
            let names: Vec<String> =
                new.names().into_iter().filter(|n| n.name_id == 1).filter_map(|n| n.to_string()).collect();
            assert_eq!(names, [family(name)]);
        }
    }
}
