//! 按文件名判断是什么格式。

use std::path::Path;

/// 文档的格式。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Language {
    /// LaTeX，包括宏包和文档类。
    Latex,
    /// Markdown。
    Markdown,
    /// Quarto。
    Quarto,
    /// YAML。
    Yaml,
    /// CSS，也用来显示 SCSS。
    Css,
    /// HTML。
    Html,
    /// JavaScript。
    JavaScript,
    /// JSON。
    Json,
    /// TOML。
    Toml,
    /// Python。
    Python,
    /// R。
    R,
    /// 其他，不高亮。
    #[default]
    Plain,
}

impl Language {
    /// 所有格式。
    pub const ALL: [Language; 12] = [
        Language::Latex,
        Language::Markdown,
        Language::Quarto,
        Language::Yaml,
        Language::Css,
        Language::Html,
        Language::JavaScript,
        Language::Json,
        Language::Toml,
        Language::Python,
        Language::R,
        Language::Plain,
    ];

    /// 按扩展名判断，不分大小写。
    pub fn of(path: &Path) -> Language {
        let ext = path.extension().and_then(|e| e.to_str()).unwrap_or_default().to_ascii_lowercase();
        match ext.as_str() {
            "tex" | "ltx" | "sty" | "cls" | "tikz" | "def" => Language::Latex,
            "md" | "markdown" => Language::Markdown,
            "qmd" => Language::Quarto,
            "yml" | "yaml" => Language::Yaml,
            "css" | "scss" => Language::Css,
            "html" | "htm" => Language::Html,
            "js" | "mjs" => Language::JavaScript,
            "json" => Language::Json,
            "toml" => Language::Toml,
            "py" => Language::Python,
            "r" => Language::R,
            _ => Language::Plain,
        }
    }

    /// 高亮用的名字。
    pub fn id(self) -> &'static str {
        match self {
            Language::Latex => "latex",
            Language::Markdown => "markdown",
            Language::Quarto => "quarto",
            Language::Yaml => "yaml",
            Language::Css => "css",
            Language::Html => "html",
            Language::JavaScript => "javascript",
            Language::Json => "json",
            Language::Toml => "toml",
            Language::Python => "python",
            Language::R => "r",
            Language::Plain => "text",
        }
    }

    /// 显示给用户的名字；没有格式时是 `None`。
    pub fn name(self) -> Option<&'static str> {
        Some(match self {
            Language::Latex => "LaTeX",
            Language::Markdown => "Markdown",
            Language::Quarto => "Quarto",
            Language::Yaml => "YAML",
            Language::Css => "CSS",
            Language::Html => "HTML",
            Language::JavaScript => "JavaScript",
            Language::Json => "JSON",
            Language::Toml => "TOML",
            Language::Python => "Python",
            Language::R => "R",
            Language::Plain => return None,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recognizes_extensions() {
        for (name, language) in [
            ("a.TEX", Language::Latex),
            ("论文.sty", Language::Latex),
            ("README.md", Language::Markdown),
            ("a.b.qmd", Language::Quarto),
            ("_quarto.yml", Language::Yaml),
            ("model.R", Language::R),
            ("Makefile", Language::Plain),
            (".tex", Language::Plain),
        ] {
            assert_eq!(Language::of(Path::new(name)), language, "{name}");
        }
    }
}
