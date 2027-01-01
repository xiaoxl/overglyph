//! Syntax highlighting: adds LaTeX and Quarto to the UI library's built-in grammars, and colors the math in Markdown.

use gpui_kit::component::highlighter::{LanguageConfig, LanguageRegistry};
use gpui_kit::component::input::language_config::LanguageConfig as Rules;
use gpui_kit::component::input::{AutoClosingPair, set_language_config};
use gpui_kit::gpui::App;

const LATEX: &str = r#"
[(line_comment) (block_comment) (comment_environment)] @comment
[(command_name) (todo_command_name)] @function
["\\begin" "\\end"] @keyword
(begin name: (curly_group_text) @type)
(end name: (curly_group_text) @type)
(chapter text: (curly_group) @title)
(part text: (curly_group) @title)
(section text: (curly_group) @title)
(subsection text: (curly_group) @title)
(subsubsection text: (curly_group) @title)
(paragraph text: (curly_group) @title)
(subparagraph text: (curly_group) @title)
[(inline_formula) (displayed_equation) (math_environment)] @number
(label) @link_text
(citation keys: (_) @link_text)
[(path) (uri)] @link_uri
"#;

/// Quarto code chunks are written ```` ```{python} ````, and the syntax tree takes the language name with the braces
/// included, so the languages are registered again under those names. With options (`{python echo=false}`) the name
/// breaks off at the space, without a closing brace.
const CHUNKS: [(&str, &str); 10] = [
    ("{python}", "python"),
    ("{python", "python"),
    ("{r}", "r"),
    ("{r", "r"),
    ("{=latex}", "latex"),
    ("{=tex}", "latex"),
    ("{=html}", "html"),
    ("{css}", "css"),
    ("{js}", "javascript"),
    ("{ojs}", "javascript"),
];

/// Closing halves added automatically when writing LaTeX. Longer ones come first, so that `\left(` is not treated as
/// just `(`.
const PAIRS: [(&str, &str); 11] = [
    ("\\left(", "\\right)"),
    ("\\left[", "\\right]"),
    ("\\left\\{", "\\right\\}"),
    ("\\left|", "\\right|"),
    ("\\[", "\\]"),
    ("\\(", "\\)"),
    ("\\{", "\\}"),
    ("{", "}"),
    ("[", "]"),
    ("(", ")"),
    ("$", "$"),
];

/// The rules for auto-closing pairs; call once at startup.
pub fn register_pairs(cx: &mut App) {
    let pairs = PAIRS.map(|(open, close)| AutoClosingPair::new(open, close));
    // Closing should also work inside `$|$`
    let rules = Rules::default().auto_closing_pairs(pairs).auto_close_before(";:.,=}])>$\\");
    set_language_config("latex", rules, cx);
}

/// Registers our own grammars; call once at startup.
pub fn register() {
    let registry = LanguageRegistry::singleton();
    let latex = LanguageConfig::new("latex", codebook_tree_sitter_latex::LANGUAGE.into(), vec![], LATEX, "", "");
    registry.register("latex", &latex);
    registry.register("tex", &latex);
    let r = tree_sitter_r::HIGHLIGHTS_QUERY;
    registry.register("r", &LanguageConfig::new("r", tree_sitter_r::LANGUAGE.into(), vec![], r, "", ""));

    if let Some(mut inline) = registry.language("markdown_inline") {
        inline.highlights = format!("{}\n(latex_block) @number\n", inline.highlights).into();
        registry.register("markdown_inline", &inline);
    }
    if let Some(mut quarto) = registry.language("markdown") {
        quarto.name = "quarto".into();
        registry.register("quarto", &quarto);
    }
    for (chunk, language) in CHUNKS {
        if let Some(config) = registry.language(language) {
            registry.register(chunk, &config);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui_kit::component::highlighter::SyntaxHighlighter;
    use gpui_kit::component::input::Rope;
    use overglyph_core::language::Language;

    #[test]
    fn every_language_has_a_working_query() {
        register();
        let registry = LanguageRegistry::singleton();
        for language in Language::ALL.into_iter().filter(|l| *l != Language::Plain) {
            let config = registry.language(language.id()).unwrap_or_else(|| panic!("没有登记 {}", language.id()));
            let grammar = config.language.unwrap_or_else(|| panic!("{} 没有语法", language.id()));
            tree_sitter::Query::new(&grammar, &config.highlights).unwrap_or_else(|e| panic!("{}：{e}", language.id()));
        }
    }

    /// Whether any part of `needle` has a color of its own.
    fn styled(text: &str, language: Language, needle: &str) -> bool {
        register();
        let rope = Rope::from(text);
        let mut highlighter = SyntaxHighlighter::new(language.id());
        highlighter.update(None, &rope, None);
        let at = text.find(needle).unwrap();
        let theme = gpui_kit::component::highlighter::HighlightTheme::default_light();
        highlighter
            .styles(&(at..at + needle.len()), &*theme)
            .iter()
            .any(|(range, style)| !range.is_empty() && style.color.is_some())
    }

    #[test]
    fn highlights_what_people_write() {
        for (language, text, needle) in [
            (Language::Latex, "\\section{引言}\n正文 $x^2$ % 注释\n", "引言"),
            (Language::Latex, "\\section{引言}\n正文 $x^2$ % 注释\n", "注释"),
            (Language::Latex, "正文 \\cite{knuth} 正文\n", "knuth"),
            (Language::Markdown, "# 标题\n\n正文 `code` 和 $x^2$\n", "标题"),
            (Language::Markdown, "# 标题\n\n正文 `code` 和 $x^2$\n", "x^2"),
            (Language::Quarto, "---\ntitle: 1.5\n---\n\n正文\n", "title"),
            (Language::Quarto, "```{python}\nimport os\n```\n", "import"),
            (Language::Quarto, "```{r}\nx <- \"a\"\n```\n", "\"a\""),
            (Language::R, "f <- function(x) x # c\n", "function"),
            (Language::Quarto, "```{python echo=false}\nimport os\n```\n", "import"),
            (Language::Quarto, "```{=latex}\n\\foo\n```\n", "foo"),
            (Language::Yaml, "title: 1\n", "title"),
            (Language::Css, "a { color: red; }\n", "color"),
            (Language::Html, "<p class=\"a\">x</p>\n", "class"),
            (Language::Html, "<style>a { color: red; }</style>\n", "color"),
        ] {
            assert!(styled(text, language, needle), "{language:?} 里的 {needle} 没有颜色");
        }
        assert!(!styled("普通 正文\n", Language::Latex, "普通"));
    }
}
