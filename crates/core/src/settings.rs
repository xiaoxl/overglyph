//! 用户的设置，写在一个可以手动编辑的 TOML 文件里。
//!
//! 程序改一项时只动那一项，用户写的注释和顺序都留着。

use toml_edit::{Decor, Document, DocumentMut, Item, Value, value};

use crate::project::Engine;

/// 界面语言。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Interface {
    /// 跟着系统。
    #[default]
    Auto,
    /// 中文。
    Zh,
    /// 英文。
    En,
}

/// 浅色还是深色。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Look {
    /// 跟着系统。
    #[default]
    Auto,
    /// 浅色。
    Light,
    /// 深色。
    Dark,
}

/// 所有设置。
#[derive(Clone, Debug, PartialEq)]
pub struct Settings {
    /// 界面语言。
    pub language: Interface,
    /// 浅色还是深色。
    pub theme: Look,
    /// 界面的字体；空的是系统字体。
    pub ui_font: String,
    /// 界面的字号。
    pub ui_font_size: f64,
    /// 正文的字体；空的是系统的等宽字体。
    pub editor_font: String,
    /// 正文的字号。
    pub editor_font_size: f64,
    /// 缩进几个空格。
    pub tab_width: usize,
    /// 显示行号。
    pub line_numbers: bool,
    /// 自动换行。
    pub wrap: bool,
    /// 写了左边的括号、`$`、`\begin`，自动补上右边的。
    pub auto_close: bool,
    /// 停止输入后自动保存。
    pub auto_save: bool,
    /// 停下几秒后保存。
    pub auto_save_delay: f64,
    /// 保存后自动编译。
    pub auto_build: bool,
    /// 项目和文件都没有说用哪个引擎时，用这个。
    pub latex_engine: Engine,
    /// 编译完就让引擎读好宏包等着，下次更快，但是占内存。
    pub latex_standby: bool,
    /// 停下来就把没存盘的也排出来。
    pub latex_live: bool,
    /// 粘贴的图片存在哪个文件夹，从主文件或正文所在的地方算起。
    pub picture_folder: String,
    /// 终端里的 R 用哪个程序；空的是自动找。
    pub r: String,
    /// 终端里的 Python 用哪个程序；空的是自动找。
    pub python: String,
    /// 打开 Markdown 时自动显示预览。
    pub preview: bool,
    /// 选中时标出正文和 PDF 里对应的行。
    pub sync: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            language: Interface::Auto,
            theme: Look::Auto,
            ui_font: String::new(),
            ui_font_size: 16.,
            editor_font: String::new(),
            editor_font_size: 14.,
            tab_width: 2,
            line_numbers: true,
            wrap: true,
            auto_close: true,
            auto_save: true,
            auto_save_delay: 2.,
            auto_build: true,
            latex_engine: Engine::LuaLatex,
            latex_standby: true,
            latex_live: true,
            picture_folder: "assets".to_owned(),
            r: String::new(),
            python: String::new(),
            preview: true,
            sync: true,
        }
    }
}

/// 设置的名字，也是文件里的顺序。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[allow(missing_docs)]
pub enum Key {
    Language,
    Theme,
    UiFont,
    UiFontSize,
    EditorFont,
    EditorFontSize,
    TabWidth,
    LineNumbers,
    Wrap,
    AutoClose,
    AutoSave,
    AutoSaveDelay,
    AutoBuild,
    LatexEngine,
    LatexStandby,
    LatexLive,
    PictureFolder,
    /// 终端里的 R。
    R,
    /// 终端里的 Python。
    Python,
    Preview,
    Sync,
}

const INTERFACES: &[(&str, Interface)] = &[("auto", Interface::Auto), ("zh", Interface::Zh), ("en", Interface::En)];
const LOOKS: &[(&str, Look)] = &[("auto", Look::Auto), ("light", Look::Light), ("dark", Look::Dark)];
const ENGINES: &[(&str, Engine)] =
    &[("lualatex", Engine::LuaLatex), ("xelatex", Engine::XeLatex), ("pdflatex", Engine::PdfLatex)];

/// 应该写什么。
#[derive(Clone, Debug, PartialEq)]
pub enum Expected {
    /// `true` 或 `false`。
    Bool,
    /// 引号里的文字。
    Text,
    /// 这个范围里的数。
    Number(f64, f64),
    /// 这个范围里的整数。
    Whole(usize, usize),
    /// 其中一个。
    OneOf(Vec<&'static str>),
}

/// 文件里的一个问题；行号从 0 开始。
#[derive(Clone, Debug, PartialEq)]
pub enum Problem {
    /// 格式不对，整个文件都读不了。
    Syntax {
        /// 第几行。
        line: usize,
        /// 原因，英文。
        message: String,
    },
    /// 没有这项设置。
    Unknown {
        /// 第几行。
        line: usize,
        /// 名字。
        key: String,
    },
    /// 值不对，这一项没有生效。
    Bad {
        /// 第几行。
        line: usize,
        /// 名字。
        key: String,
        /// 应该写什么。
        expected: Expected,
    },
}

impl Problem {
    /// 在第几行，从 0 开始。
    pub fn line(&self) -> usize {
        match self {
            Problem::Syntax { line, .. } | Problem::Unknown { line, .. } | Problem::Bad { line, .. } => *line,
        }
    }
}

impl Key {
    /// 所有设置，按文件里的顺序。
    pub const ALL: [Key; 21] = [
        Key::Language,
        Key::Theme,
        Key::UiFont,
        Key::UiFontSize,
        Key::EditorFont,
        Key::EditorFontSize,
        Key::TabWidth,
        Key::LineNumbers,
        Key::Wrap,
        Key::AutoClose,
        Key::AutoSave,
        Key::AutoSaveDelay,
        Key::AutoBuild,
        Key::LatexEngine,
        Key::LatexStandby,
        Key::LatexLive,
        Key::PictureFolder,
        Key::R,
        Key::Python,
        Key::Preview,
        Key::Sync,
    ];

    /// 文件里的名字。
    pub fn name(self) -> &'static str {
        match self {
            Key::Language => "language",
            Key::Theme => "theme",
            Key::UiFont => "ui_font",
            Key::UiFontSize => "ui_font_size",
            Key::EditorFont => "editor_font",
            Key::EditorFontSize => "editor_font_size",
            Key::TabWidth => "tab_width",
            Key::LineNumbers => "line_numbers",
            Key::Wrap => "wrap",
            Key::AutoClose => "auto_close",
            Key::AutoSave => "auto_save",
            Key::AutoSaveDelay => "auto_save_delay",
            Key::AutoBuild => "auto_build",
            Key::LatexEngine => "latex_engine",
            Key::LatexStandby => "latex_standby",
            Key::LatexLive => "latex_live",
            Key::PictureFolder => "picture_folder",
            Key::R => "r",
            Key::Python => "python",
            Key::Preview => "preview",
            Key::Sync => "sync",
        }
    }
}

fn number(n: f64) -> Value {
    if n.fract() == 0. { Value::from(n as i64) } else { Value::from(n) }
}

fn word<T: PartialEq>(words: &[(&'static str, T)], chosen: &T) -> Value {
    words.iter().find(|(_, other)| other == chosen).map_or("", |(name, _)| *name).into()
}

impl Settings {
    fn get(&self, key: Key) -> Value {
        match key {
            Key::Language => word(INTERFACES, &self.language),
            Key::Theme => word(LOOKS, &self.theme),
            Key::UiFont => self.ui_font.as_str().into(),
            Key::UiFontSize => number(self.ui_font_size),
            Key::EditorFont => self.editor_font.as_str().into(),
            Key::EditorFontSize => number(self.editor_font_size),
            Key::TabWidth => number(self.tab_width as f64),
            Key::LineNumbers => self.line_numbers.into(),
            Key::Wrap => self.wrap.into(),
            Key::AutoClose => self.auto_close.into(),
            Key::AutoSave => self.auto_save.into(),
            Key::AutoSaveDelay => number(self.auto_save_delay),
            Key::AutoBuild => self.auto_build.into(),
            Key::LatexEngine => word(ENGINES, &self.latex_engine),
            Key::LatexStandby => self.latex_standby.into(),
            Key::LatexLive => self.latex_live.into(),
            Key::PictureFolder => self.picture_folder.as_str().into(),
            Key::R => self.r.as_str().into(),
            Key::Python => self.python.as_str().into(),
            Key::Preview => self.preview.into(),
            Key::Sync => self.sync.into(),
        }
    }

    fn put(&mut self, key: Key, from: &Item) -> Result<(), Expected> {
        fn flag(to: &mut bool, from: &Item) -> Result<(), Expected> {
            from.as_bool().map(|on| *to = on).ok_or(Expected::Bool)
        }
        fn text(to: &mut String, from: &Item) -> Result<(), Expected> {
            from.as_str().map(|text| *to = text.trim().to_owned()).ok_or(Expected::Text)
        }
        fn pick<T: Copy>(to: &mut T, from: &Item, words: &[(&'static str, T)]) -> Result<(), Expected> {
            let found = from.as_str().and_then(|text| words.iter().find(|(name, _)| name.eq_ignore_ascii_case(text)));
            found.map(|(_, chosen)| *to = *chosen).ok_or(Expected::OneOf(words.iter().map(|(name, _)| *name).collect()))
        }
        fn amount(to: &mut f64, from: &Item, min: f64, max: f64) -> Result<(), Expected> {
            let n = from.as_float().or(from.as_integer().map(|n| n as f64));
            n.filter(|n| (min..=max).contains(n)).map(|n| *to = n).ok_or(Expected::Number(min, max))
        }
        match key {
            Key::Language => pick(&mut self.language, from, INTERFACES),
            Key::Theme => pick(&mut self.theme, from, LOOKS),
            Key::UiFont => text(&mut self.ui_font, from),
            Key::UiFontSize => amount(&mut self.ui_font_size, from, 10., 32.),
            Key::EditorFont => text(&mut self.editor_font, from),
            Key::EditorFontSize => amount(&mut self.editor_font_size, from, MIN_FONT, MAX_FONT),
            Key::TabWidth => {
                let n = from.as_integer().and_then(|n| usize::try_from(n).ok()).filter(|n| (1..=8).contains(n));
                n.map(|n| self.tab_width = n).ok_or(Expected::Whole(1, 8))
            }
            Key::LineNumbers => flag(&mut self.line_numbers, from),
            Key::Wrap => flag(&mut self.wrap, from),
            Key::AutoClose => flag(&mut self.auto_close, from),
            Key::AutoSave => flag(&mut self.auto_save, from),
            Key::AutoSaveDelay => amount(&mut self.auto_save_delay, from, 0.5, 60.),
            Key::AutoBuild => flag(&mut self.auto_build, from),
            Key::LatexEngine => pick(&mut self.latex_engine, from, ENGINES),
            Key::LatexStandby => flag(&mut self.latex_standby, from),
            Key::LatexLive => flag(&mut self.latex_live, from),
            Key::PictureFolder => text(&mut self.picture_folder, from),
            Key::R => text(&mut self.r, from),
            Key::Python => text(&mut self.python, from),
            Key::Preview => flag(&mut self.preview, from),
            Key::Sync => flag(&mut self.sync, from),
        }
    }

    /// 读文件的内容。没写的用默认值；写错的保持 `self` 里现在的值，整个文件都读不了时什么也不变。
    pub fn read(&self, text: &str) -> (Settings, Vec<Problem>) {
        let line = |at: Option<std::ops::Range<usize>>| {
            text.get(..at.map_or(0, |at| at.start)).map_or(0, |before| before.matches('\n').count())
        };
        let document = match Document::parse(text) {
            Ok(document) => document,
            Err(e) => {
                let message = e.message().lines().next().unwrap_or_default().to_owned();
                return (self.clone(), vec![Problem::Syntax { line: line(e.span()), message }]);
            }
        };
        let (mut out, mut problems) = (Settings::default(), vec![]);
        for (name, item) in document.iter() {
            let line = line(document.key(name).and_then(|key| key.span()).or(item.span()));
            let Some(key) = Key::ALL.into_iter().find(|key| key.name() == name) else {
                problems.push(Problem::Unknown { line, key: name.to_owned() });
                continue;
            };
            if let Err(expected) = out.put(key, item) {
                let _ = out.put(key, &Item::Value(self.get(key)));
                problems.push(Problem::Bad { line, key: name.to_owned(), expected });
            }
        }
        (out, problems)
    }

    /// 把 `changed` 这几项写进文件的内容里；文件里没有的设置也补上，带着 `comment` 给的说明。
    /// 文件读不懂时是 `None`，不能覆盖用户写的东西。
    pub fn write(&self, text: &str, changed: &[Key], comment: impl Fn(Key) -> String) -> Option<String> {
        let mut document: DocumentMut = text.parse().ok()?;
        for key in Key::ALL {
            let name = key.name();
            match document.get_mut(name) {
                Some(item) if changed.contains(&key) => {
                    let decor = item.as_value().map_or_else(Decor::default, |old| old.decor().clone());
                    let mut new = self.get(key);
                    *new.decor_mut() = decor;
                    *item = Item::Value(new);
                }
                Some(_) => {}
                None => {
                    let gap = if document.is_empty() { "" } else { "\n" };
                    document.insert(name, value(self.get(key)));
                    let lines: String = comment(key).lines().map(|line| format!("# {line}\n")).collect();
                    if let Some(mut key) = document.key_mut(name) {
                        key.leaf_decor_mut().set_prefix(format!("{gap}{lines}"));
                    }
                }
            }
        }
        Some(document.to_string())
    }
}

/// 正文的字号最小和最大多少。
pub const MIN_FONT: f64 = 6.;
/// 见 [`MIN_FONT`]。
pub const MAX_FONT: f64 = 60.;

#[cfg(test)]
mod tests {
    use super::*;

    fn write(settings: &Settings, text: &str, changed: &[Key]) -> String {
        settings.write(text, changed, |key| format!("说明 {}", key.name())).unwrap()
    }

    #[test]
    fn a_new_file_lists_everything() {
        let settings = Settings { editor_font: "Fira \"Code\"".into(), auto_save_delay: 1.5, ..Settings::default() };
        let text = write(&settings, "", &[]);
        assert!(text.starts_with("# 说明 language\nlanguage = \"auto\"\n\n# 说明 theme\ntheme = \"auto\"\n"), "{text}");
        assert_eq!(Settings::default().read(&text), (settings.clone(), vec![]));
        assert_eq!(write(&settings, &text, &Key::ALL), text, "再写一遍不变");
    }

    #[test]
    fn changing_one_keeps_what_the_user_wrote() {
        let mine = "# 我的\nwrap   = true # 换行\n\n[extra]\nx = 1\n";
        let text = write(&Settings { wrap: false, sync: false, ..Settings::default() }, mine, &[Key::Wrap]);
        assert!(text.starts_with("# 我的\nwrap   = false # 换行\n"), "{text}");
        assert!(text.contains("sync = false\n") && text.ends_with("\n[extra]\nx = 1\n"), "{text}");
        assert!(!Settings::default().read(&text).0.wrap);
        assert_eq!(Settings::default().write("a = = 1", &[Key::Wrap], |_| String::new()), None);
    }

    #[test]
    fn explains_what_is_wrong() {
        let now = Settings { editor_font_size: 20., ..Settings::default() };
        let (read, problems) =
            now.read("wrap = false\neditor_font_size = 500\ncolour = 1\ntheme = \"Dark\"\nlatex_engine = \"tex\"\ntab_width = 2.5\n");
        assert_eq!((read.wrap, read.editor_font_size, read.theme), (false, 20., Look::Dark));
        let bad = |line, key: &str, expected| Problem::Bad { line, key: key.into(), expected };
        let engines = Expected::OneOf(vec!["lualatex", "xelatex", "pdflatex"]);
        assert_eq!(
            problems,
            [
                bad(1, "editor_font_size", Expected::Number(6., 60.)),
                Problem::Unknown { line: 2, key: "colour".into() },
                bad(4, "latex_engine", engines),
                bad(5, "tab_width", Expected::Whole(1, 8)),
            ]
        );
        let (read, problems) = now.read("wrap = false\ntheme = dark\n");
        assert_eq!(read, now, "读不了时什么也不变");
        assert!(matches!(&problems[..], [Problem::Syntax { line: 1, .. }]), "{problems:?}");
    }
}
