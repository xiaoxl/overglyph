//! 公式的绘制：RaTeX 排好以后，直接用 GPUI 的字形和路径画，不经过图片。

use std::borrow::Cow;
use std::collections::HashMap;
use std::sync::{Arc, LazyLock, RwLock};

use gpui_kit::component::ActiveTheme as _;
use gpui_kit::component::text::{
    InlineElement, InlineRenderContext, MarkdownNode, MarkdownParseContext, MarkdownPlugin, markdown_ast,
};
use gpui_kit::*;
use overglyph_math::{Color, DisplayItem, DisplayList, Macros};
use ratex_font::FontId as MathFont;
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

/// 登记公式字体；第一次打开预览时才需要。
pub fn load_fonts(cx: &App) -> Result<()> {
    cx.text_system().add_fonts(FONT_FILES.iter().map(|f| Cow::Owned(with_own_name(f, bytes(f)))).collect())
}

/// 只用一个字母区分：Windows 会把名字里的 Italic、Bold 当成样式拆掉，再按全名就找不到了。
fn family(name: &str) -> String {
    let i = FONT_FILES.iter().position(|f| *f == name).expect("FONT_FILES 里有") as u8;
    format!("Overglyph Math {}", char::from(b'A' + i))
}

fn bytes(name: &str) -> &'static [u8] {
    match ratex_katex_fonts::ttf_bytes(&format!("KaTeX_{name}.ttf")) {
        Some(Cow::Borrowed(b)) => b,
        _ => panic!("ratex-katex-fonts 里没有 {name}"),
    }
}

/// 给每个字体文件一个自己的字体名，选字体时不会有歧义。
///
/// KaTeX 的字体文件里斜体没有标成斜体，同名的正体和斜体系统分不清。另外 GPUI 的 Linux 后端不肯用没有字母 m 的字体，
/// 所以给 AMS、花体、大号符号的字符表补一个 m。字形不变。
fn with_own_name(name: &str, font: &[u8]) -> Vec<u8> {
    let mut out = font.to_vec();
    replace_table(&mut out, b"name", &name_table(&family(name)));
    let face = Face::parse(font, 0).expect("内置字体");
    if face.glyph_index('m').is_none() {
        replace_table(&mut out, b"cmap", &cmap_with_m(&face));
    }
    out
}

/// 新的表接在文件末尾，再改目录里的校验和、位置、长度。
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
        // Windows 平台、Unicode、英文（美国）。
        head.extend([3, 1, 0x409, id, utf16.len() as u16, text.len() as u16]);
        text.extend(utf16);
    }
    head.into_iter().flat_map(u16::to_be_bytes).chain(text).collect()
}

/// 原来的字符表加上一个 m，用格式 12，每个字符一段。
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

/// 字符在公式字体里的字形编号。
fn glyph_index(name: &'static str, ch: char) -> Option<u16> {
    static FACES: LazyLock<HashMap<&'static str, Face<'static>>> =
        LazyLock::new(|| FONT_FILES.iter().map(|f| (*f, Face::parse(bytes(f), 0).expect("内置字体"))).collect());
    FACES.get(name)?.glyph_index(ch).map(|g| g.0)
}

/// 文档现在的宏；解析在后台进行，所以要能共用。
pub type SharedMacros = Arc<RwLock<Arc<Macros>>>;

/// 排好的公式，或者错误信息。
struct Formula {
    source: String,
    result: std::result::Result<DisplayList, String>,
}

/// 预览里的公式：行内的和独立的各注册一个。
pub struct MathPlugin {
    /// 文档里定义的宏。
    pub macros: SharedMacros,
    /// 是不是独立一行的公式。
    pub block: bool,
}

impl MathPlugin {
    fn node(&self, value: &str, source: &str, display: bool) -> MarkdownNode {
        let macros = self.macros.read().unwrap().clone();
        let formula = Formula { source: source.to_owned(), result: overglyph_math::typeset(value, &macros, display) };
        MarkdownNode::new(self.name().to_owned(), formula).text(source.to_owned()).markdown(source.to_owned())
    }
}

impl MarkdownPlugin for MathPlugin {
    fn is_block(&self) -> bool {
        self.block
    }

    fn name(&self) -> &str {
        if self.block { "math-block" } else { "math-inline" }
    }

    fn parse(&self, node: &markdown_ast::Node, cx: &MarkdownParseContext<'_>) -> Option<MarkdownNode> {
        use markdown_ast::Node;
        match node {
            Node::Math(m) if self.block => Some(self.node(&m.value, cx.node_source(node).unwrap_or(&m.value), true)),
            // 单独一段的 $$…$$ 写在一行里时，解析出来是行内公式
            Node::Paragraph(p) if self.block => {
                let [only @ Node::InlineMath(m)] = p.children.as_slice() else { return None };
                let source = cx.node_source(only).filter(|source| source.starts_with("$$"))?;
                Some(self.node(&m.value, source, true))
            }
            Node::InlineMath(m) if !self.block => {
                let source = cx.node_source(node).unwrap_or(&m.value);
                Some(self.node(&m.value, source, source.starts_with("$$")))
            }
            _ => None,
        }
    }

    fn render_inline(
        &self,
        node: &MarkdownNode,
        context: &InlineRenderContext,
        window: &mut Window,
        cx: &mut App,
    ) -> Option<InlineElement> {
        let formula = node.data::<Formula>()?;
        Some(match &formula.result {
            Ok(list) => {
                let size = context.font_size();
                let baseline = size * list.height as f32;
                let content = draw(list.clone(), context.text_style().clone(), size, window);
                InlineElement::new(content).with_baseline(baseline)
            }
            Err(e) => InlineElement::new(error(&formula.source, e, cx)),
        })
    }

    fn render(&self, node: &MarkdownNode, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let Some(formula) = node.data::<Formula>() else { return div() };
        let style = window.text_style();
        let size = style.font_size.to_pixels(window.rem_size());
        let content = match &formula.result {
            // 只有宏定义
            Ok(list) if list.items.is_empty() => return div(),
            Ok(list) => draw(list.clone(), style, size, window),
            Err(e) => error(&formula.source, e, cx),
        };
        // 太宽的公式可以横向滚动。居中要放在里面一层，否则左边会被切掉
        div().w_full().py_2().child(
            div()
                .id("formula")
                .w_full()
                .overflow_x_scroll()
                .child(div().flex().min_w_full().child(div().flex_1()).child(content).child(div().flex_1())),
        )
    }
}

fn error(source: &str, message: &str, cx: &App) -> AnyElement {
    div().text_color(cx.theme().danger).child(format!("{source}（{message}）")).into_any_element()
}

/// 公式的宽高刚好是 RaTeX 给的盒子；字形允许画到盒子外面一点。
///
/// 高度进到整个屏幕像素：排版时会四舍五入，盒子要是比基线还矮，行内的公式就会退回原文。
fn draw(list: DisplayList, style: TextStyle, size: Pixels, window: &Window) -> AnyElement {
    let scale = window.scale_factor();
    let (w, h) = (size * list.width as f32, size * list.total_height() as f32);
    let h = px((f32::from(h) * scale).ceil() / scale);
    canvas(|_, _, _| (), move |bounds, (), window, cx| paint(&list, bounds.origin, &style, size, window, cx))
        .w(w.max(px(1.)))
        .h(h.max(px(1.)))
        .flex_shrink_0()
        .into_any_element()
}

fn paint(list: &DisplayList, origin: Point<Pixels>, style: &TextStyle, em: Pixels, window: &mut Window, _cx: &mut App) {
    let at = |x: f64, y: f64| origin + point(em * x as f32, em * y as f32);
    // RaTeX 的黑色是“没有指定颜色”：跟着正文颜色走。
    let tint = |c: &Color| {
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
        // 直接用字形编号，不经过文字整形：更快。
        let font = window.text_system().resolve_font(&gpui_kit::font(family(name)));
        // 画不出一个字不影响其他的
        let _ = window.paint_glyph(at, font, GlyphId(u32::from(glyph)), size, color);
        return;
    }
    // 汉字、emoji 和公式字体里没有的字用正文字体，由系统找后备字体。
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
            let _ = painted;
        }
    }
}

/// 每个子路径单独填充：RaTeX 的伸缩箭头由几段方向相反的路径拼成，合在一起会互相抵消。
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
        if let Ok(path) = b.build() {
            window.paint_path(path, color);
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

    /// 找不到字体时系统会悄悄换一个，字形编号就全错了；宽度对得上才是找对了。
    #[cfg(windows)]
    #[test]
    fn windows_finds_every_font() {
        use gpui_kit::{font, px};
        let wrong = std::rc::Rc::new(std::cell::RefCell::new(None));
        let out = wrong.clone();
        gpui_kit::application().run(move |cx| {
            super::load_fonts(cx).unwrap();
            let text = cx.text_system();
            let bad = |name: &&str| {
                let face = Face::parse(bytes(name), 0).unwrap();
                let id = text.resolve_font(&font(family(name)));
                let em = f32::from(face.units_per_em());
                ('!'..='\u{2fff}').filter_map(|c| Some((c, face.glyph_index(c)?))).any(|(c, glyph)| {
                    let width = f32::from(face.glyph_hor_advance(glyph).unwrap());
                    !text.advance(id, px(em), c).is_ok_and(|a| (f32::from(a.width) - width).abs() < 1.)
                })
            };
            *out.borrow_mut() = Some(FONT_FILES.into_iter().filter(bad).collect::<Vec<_>>());
            cx.quit();
        });
        assert_eq!(wrong.take(), Some(vec![]), "这些字体没有找对");
    }
}
