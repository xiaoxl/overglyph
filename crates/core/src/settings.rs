//! The user's settings, kept in a TOML file that can be edited by hand.
//!
//! When the app changes a setting it touches only that one; the user's comments and ordering are kept.

use toml_edit::{Decor, Document, DocumentMut, Item, Value, value};

use crate::project::Engine;

/// The UI language.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Interface {
    /// Follow the system.
    #[default]
    Auto,
    /// Chinese.
    Zh,
    /// English.
    En,
}

/// Light or dark.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Look {
    /// Follow the system.
    #[default]
    Auto,
    /// Light.
    Light,
    /// Dark.
    Dark,
}

/// Which Quarto to use.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Quarto {
    /// q2, and Quarto 1 for what q2 can't do or when it isn't installed.
    #[default]
    Auto,
    /// Only Quarto 2.
    Q2,
    /// Only Quarto 1.
    Quarto1,
}

/// All settings.
#[derive(Clone, Debug, PartialEq)]
pub struct Settings {
    /// The UI language.
    pub language: Interface,
    /// Light or dark.
    pub theme: Look,
    /// The UI font; empty means the system font.
    pub ui_font: String,
    /// The UI font size.
    pub ui_font_size: f64,
    /// The editor font; empty means the system monospace font.
    pub editor_font: String,
    /// The editor font size.
    pub editor_font_size: f64,
    /// The number of spaces per indent.
    pub tab_width: usize,
    /// Show line numbers.
    pub line_numbers: bool,
    /// Wrap long lines.
    pub wrap: bool,
    /// Insert the closing bracket, `$` or `\end` after the opening one is typed.
    pub auto_close: bool,
    /// Save automatically when typing stops.
    pub auto_save: bool,
    /// Seconds without typing before saving.
    pub auto_save_delay: f64,
    /// Build after saving.
    pub auto_build: bool,
    /// The engine to use when neither the project nor the file names one.
    pub latex_engine: Engine,
    /// After a build, have an engine load the packages and stand by; the next build is faster, but this takes memory.
    pub latex_standby: bool,
    /// Of those engines, also keep one stopped shortly before the place being edited.
    pub latex_standby_edit: bool,
    /// Of those engines, also keep one only for saving while the machine is busy.
    pub latex_standby_save: bool,
    /// While a picture is previewed on its own, keep an engine for it.
    pub latex_standby_picture: bool,
    /// Minutes until an engine that isn't used ends.
    pub latex_standby_minutes: usize,
    /// Typeset unsaved changes too whenever typing pauses.
    pub latex_live: bool,
    /// The folder for pasted pictures in LaTeX, relative to the main file. `{workspace}` is the project folder, and
    /// `{date}` and `{time}` are replaced too.
    pub picture_folder_latex: String,
    /// The same for Quarto and Markdown, relative to the document.
    pub picture_folder: String,
    /// What pasted pictures without a name are called.
    pub picture_name: String,
    /// Which Quarto to use.
    pub quarto: Quarto,
    /// The program to use for R in the terminal; empty means find it automatically.
    pub r: String,
    /// The program to use for Python in the terminal; empty means find it automatically.
    pub python: String,
    /// Show the preview automatically when a Markdown file is opened.
    pub preview: bool,
    /// Highlight the matching lines in the text and the PDF on selection.
    pub sync: bool,
    /// Show PDF pages dark too when the app is dark.
    pub pdf_dark: bool,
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
            latex_standby_edit: true,
            latex_standby_save: true,
            latex_standby_picture: true,
            latex_standby_minutes: 10,
            latex_live: true,
            picture_folder_latex: "{workspace}/assets/pics/{date}".to_owned(),
            picture_folder: "assets/pics/{date}".to_owned(),
            picture_name: "{time}".to_owned(),
            quarto: Quarto::Auto,
            r: String::new(),
            python: String::new(),
            preview: true,
            sync: true,
            pdf_dark: true,
        }
    }
}

/// The names of the settings, in the order used in the file.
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
    LatexStandbyEdit,
    LatexStandbySave,
    LatexStandbyPicture,
    LatexStandbyMinutes,
    LatexLive,
    PictureFolderLatex,
    PictureFolder,
    PictureName,
    Quarto,
    /// R in the terminal.
    R,
    /// Python in the terminal.
    Python,
    Preview,
    Sync,
    PdfDark,
}

const INTERFACES: &[(&str, Interface)] = &[("auto", Interface::Auto), ("zh", Interface::Zh), ("en", Interface::En)];
const LOOKS: &[(&str, Look)] = &[("auto", Look::Auto), ("light", Look::Light), ("dark", Look::Dark)];
const QUARTOS: &[(&str, Quarto)] = &[("auto", Quarto::Auto), ("q2", Quarto::Q2), ("quarto1", Quarto::Quarto1)];
const ENGINES: &[(&str, Engine)] =
    &[("lualatex", Engine::LuaLatex), ("xelatex", Engine::XeLatex), ("pdflatex", Engine::PdfLatex)];

/// What should have been written.
#[derive(Clone, Debug, PartialEq)]
pub enum Expected {
    /// `true` or `false`.
    Bool,
    /// Text in quotes.
    Text,
    /// A number in this range.
    Number(f64, f64),
    /// A whole number in this range.
    Whole(usize, usize),
    /// One of these.
    OneOf(Vec<&'static str>),
}

/// A problem in the file; lines are counted from 0.
#[derive(Clone, Debug, PartialEq)]
pub enum Problem {
    /// Invalid syntax; the whole file cannot be read.
    Syntax {
        /// The line.
        line: usize,
        /// The reason, in English.
        message: String,
    },
    /// There is no such setting.
    Unknown {
        /// The line.
        line: usize,
        /// The name.
        key: String,
    },
    /// The value is wrong, so this setting was not applied.
    Bad {
        /// The line.
        line: usize,
        /// The name.
        key: String,
        /// What should have been written.
        expected: Expected,
    },
}

impl Problem {
    /// The line it is on, counted from 0.
    pub fn line(&self) -> usize {
        match self {
            Problem::Syntax { line, .. } | Problem::Unknown { line, .. } | Problem::Bad { line, .. } => *line,
        }
    }
}

impl Key {
    /// All settings, in the order used in the file.
    pub const ALL: [Key; 29] = [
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
        Key::LatexStandbyEdit,
        Key::LatexStandbySave,
        Key::LatexStandbyPicture,
        Key::LatexStandbyMinutes,
        Key::LatexLive,
        Key::PictureFolderLatex,
        Key::PictureFolder,
        Key::PictureName,
        Key::Quarto,
        Key::R,
        Key::Python,
        Key::Preview,
        Key::Sync,
        Key::PdfDark,
    ];

    /// The name used in the file.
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
            Key::LatexStandbyEdit => "latex_standby_edit",
            Key::LatexStandbySave => "latex_standby_save",
            Key::LatexStandbyPicture => "latex_standby_picture",
            Key::LatexStandbyMinutes => "latex_standby_minutes",
            Key::LatexLive => "latex_live",
            Key::PictureFolderLatex => "picture_folder_latex",
            Key::PictureFolder => "picture_folder",
            Key::PictureName => "picture_name",
            Key::Quarto => "quarto",
            Key::R => "r",
            Key::Python => "python",
            Key::Preview => "preview",
            Key::Sync => "sync",
            Key::PdfDark => "pdf_dark",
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
            Key::LatexStandbyEdit => self.latex_standby_edit.into(),
            Key::LatexStandbySave => self.latex_standby_save.into(),
            Key::LatexStandbyPicture => self.latex_standby_picture.into(),
            Key::LatexStandbyMinutes => number(self.latex_standby_minutes as f64),
            Key::LatexLive => self.latex_live.into(),
            Key::PictureFolderLatex => self.picture_folder_latex.as_str().into(),
            Key::PictureFolder => self.picture_folder.as_str().into(),
            Key::PictureName => self.picture_name.as_str().into(),
            Key::Quarto => word(QUARTOS, &self.quarto),
            Key::R => self.r.as_str().into(),
            Key::Python => self.python.as_str().into(),
            Key::Preview => self.preview.into(),
            Key::Sync => self.sync.into(),
            Key::PdfDark => self.pdf_dark.into(),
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
        fn whole(to: &mut usize, from: &Item, min: usize, max: usize) -> Result<(), Expected> {
            let n = from.as_integer().and_then(|n| usize::try_from(n).ok()).filter(|n| (min..=max).contains(n));
            n.map(|n| *to = n).ok_or(Expected::Whole(min, max))
        }
        match key {
            Key::Language => pick(&mut self.language, from, INTERFACES),
            Key::Theme => pick(&mut self.theme, from, LOOKS),
            Key::UiFont => text(&mut self.ui_font, from),
            Key::UiFontSize => amount(&mut self.ui_font_size, from, 10., 32.),
            Key::EditorFont => text(&mut self.editor_font, from),
            Key::EditorFontSize => amount(&mut self.editor_font_size, from, MIN_FONT, MAX_FONT),
            Key::TabWidth => whole(&mut self.tab_width, from, 1, 8),
            Key::LineNumbers => flag(&mut self.line_numbers, from),
            Key::Wrap => flag(&mut self.wrap, from),
            Key::AutoClose => flag(&mut self.auto_close, from),
            Key::AutoSave => flag(&mut self.auto_save, from),
            Key::AutoSaveDelay => amount(&mut self.auto_save_delay, from, 0.5, 60.),
            Key::AutoBuild => flag(&mut self.auto_build, from),
            Key::LatexEngine => pick(&mut self.latex_engine, from, ENGINES),
            Key::LatexStandby => flag(&mut self.latex_standby, from),
            Key::LatexStandbyEdit => flag(&mut self.latex_standby_edit, from),
            Key::LatexStandbySave => flag(&mut self.latex_standby_save, from),
            Key::LatexStandbyPicture => flag(&mut self.latex_standby_picture, from),
            Key::LatexStandbyMinutes => whole(&mut self.latex_standby_minutes, from, 1, 1440),
            Key::LatexLive => flag(&mut self.latex_live, from),
            Key::PictureFolderLatex => text(&mut self.picture_folder_latex, from),
            Key::PictureFolder => text(&mut self.picture_folder, from),
            Key::PictureName => text(&mut self.picture_name, from),
            Key::Quarto => pick(&mut self.quarto, from, QUARTOS),
            Key::R => text(&mut self.r, from),
            Key::Python => text(&mut self.python, from),
            Key::Preview => flag(&mut self.preview, from),
            Key::Sync => flag(&mut self.sync, from),
            Key::PdfDark => flag(&mut self.pdf_dark, from),
        }
    }

    /// Reads the contents of the file. Missing settings get their defaults; invalid ones keep their current value from
    /// `self`. If the whole file cannot be read, nothing changes.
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

    /// Writes the settings in `changed` into the contents of the file. Settings missing from the file are added too,
    /// with the description given by `comment`. Returns `None` if the file cannot be parsed, since what the user wrote
    /// must not be overwritten.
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

/// The name of the settings file.
pub const FILE: &str = "settings.toml";

/// The smallest editor font size; [`MAX_FONT`] is the largest.
pub const MIN_FONT: f64 = 6.;
/// See [`MIN_FONT`].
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
