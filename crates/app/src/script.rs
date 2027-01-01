//! Draws superscripts and subscripts in the Markdown preview.

use gpui_kit::component::text::{
    InlineElement, InlineRenderContext, MarkdownNode, MarkdownParseContext, MarkdownPlugin, markdown_ast,
};
use gpui_kit::*;
use overglyph_core::render::{SUBSCRIPT, SUPERSCRIPT};

/// The size compared to the text around it.
const SIZE: f32 = 0.72;
/// How far up or down it moves, compared to the size of the text around it.
const UP: f32 = 0.36;
const DOWN: f32 = 0.16;

/// Takes the pictures that stand for them.
pub struct ScriptPlugin;

/// Whether it goes up.
struct Script(bool);

impl MarkdownPlugin for ScriptPlugin {
    fn name(&self) -> &str {
        "script"
    }

    fn parse(&self, node: &markdown_ast::Node, cx: &MarkdownParseContext<'_>) -> Option<MarkdownNode> {
        let markdown_ast::Node::Image(image) = node else { return None };
        let up = image.url == SUPERSCRIPT;
        if !up && image.url != SUBSCRIPT {
            return None;
        }
        let source = cx.node_source(node).unwrap_or(&image.alt).to_owned();
        Some(MarkdownNode::new(self.name().to_owned(), Script(up)).text(image.alt.clone()).markdown(source))
    }

    fn render_inline(
        &self,
        node: &MarkdownNode,
        context: &InlineRenderContext,
        window: &mut Window,
        _: &mut App,
    ) -> Option<InlineElement> {
        let Script(up) = node.data::<Script>()?;
        let (style, around) = (context.text_style(), context.font_size());
        let size = around * SIZE;
        let fonts = window.text_system();
        let font = fonts.resolve_font(&style.font());
        let (above, below) = (fonts.ascent(font, size), fonts.descent(font, size).abs());
        // Where the line of the text around it goes, measured from the top of the small text
        let baseline = above + around * if *up { UP } else { -DOWN };
        let scale = window.scale_factor();
        // Whole screen pixels; if the box ended above the line, the source would be shown instead
        let height = px((f32::from((above + below).max(baseline)) * scale).ceil() / scale);
        let text = div().h(above + below).line_height(above + below).text_size(size).whitespace_nowrap();
        let text = text.font(style.font()).text_color(style.color).child(node.as_text().to_string());
        Some(InlineElement::new(div().h(height).flex_shrink_0().child(text)).with_baseline(baseline))
    }
}
