//! UI texts in Chinese and English.
//!
//! The texts are in `lang/zh.toml` and `lang/en.toml`, and the enum [`Msg`] is generated at compile time. A mistyped
//! id, a missing translation or a mismatched placeholder does not compile, so a text can never be missing at run time,
//! and getting one is a single array lookup.
//!
//! ```
//! use i18n::{Lang, Msg, fill, set_lang, t};
//!
//! set_lang(Lang::En);
//! assert_eq!(t(Msg::MenuFile), "File");
//! assert_eq!(fill(t(Msg::StatusPosition), &[("line", &3), ("column", &7)]), "Ln 3, Col 7");
//! ```
//!
//! Adapted from `bg_i18n` in bg-kit (xiaoxl/bg-kit 2d7a6c8); only the parts we need are kept.

use std::fmt::{Display, Write as _};
use std::sync::atomic::{AtomicU8, Ordering};

include!(concat!(env!("OUT_DIR"), "/msg.rs"));

/// The UI language.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum Lang {
    /// Simplified Chinese.
    Zh = 0,
    /// English.
    En = 1,
}

impl Lang {
    /// All languages, in the order of the language menu.
    pub const ALL: [Lang; 2] = [Lang::Zh, Lang::En];

    /// The code stored in the settings.
    pub const fn code(self) -> &'static str {
        match self {
            Lang::Zh => "zh",
            Lang::En => "en",
        }
    }

    /// The name shown in the language menu, written in the language itself.
    pub const fn name(self) -> &'static str {
        match self {
            Lang::Zh => "简体中文",
            Lang::En => "English",
        }
    }

    /// Recognizes a language from a code in the settings or from the system. Only the first part counts: `zh-CN` and
    /// `zh_Hant` are both Chinese; unsupported languages become English.
    pub fn from_code(code: &str) -> Lang {
        let family = code.split(['-', '_', '.']).next().unwrap_or_default();
        if family.eq_ignore_ascii_case("zh") { Lang::Zh } else { Lang::En }
    }
}

static CURRENT: AtomicU8 = AtomicU8::new(Lang::Zh as u8);

/// Returns the current UI language.
pub fn lang() -> Lang {
    if CURRENT.load(Ordering::Relaxed) == Lang::En as u8 { Lang::En } else { Lang::Zh }
}

/// Switches the UI language. The caller has to redraw the windows.
pub fn set_lang(lang: Lang) {
    CURRENT.store(lang as u8, Ordering::Relaxed);
}

/// Returns a text in the current language.
pub fn t(msg: Msg) -> &'static str {
    msg.text(lang())
}

impl Msg {
    /// Returns this text in the given language.
    pub fn text(self, lang: Lang) -> &'static str {
        match lang {
            Lang::Zh => ZH[self as usize],
            Lang::En => EN[self as usize],
        }
    }
}

/// Replaces `{name}` with the arguments; placeholders without an argument stay as they are, so a forgotten one is easy
/// to notice.
pub fn fill(template: &str, args: &[(&str, &dyn Display)]) -> String {
    let mut out = String::with_capacity(template.len() + 16);
    let mut rest = template;
    while let Some(open) = rest.find('{') {
        let Some(len) = rest[open..].find('}') else { break };
        out.push_str(&rest[..open]);
        let name = &rest[open + 1..open + len];
        match args.iter().find(|(k, _)| *k == name) {
            Some((_, v)) => {
                let _ = write!(out, "{v}");
            }
            None => out.push_str(&rest[open..=open + len]),
        }
        rest = &rest[open + len + 1..];
    }
    out.push_str(rest);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recognises_language_codes() {
        for code in ["zh", "zh-CN", "ZH_Hant", "zh_CN.UTF-8"] {
            assert_eq!(Lang::from_code(code), Lang::Zh, "{code}");
        }
        for code in ["en-US", "fr", "", "zhx"] {
            assert_eq!(Lang::from_code(code), Lang::En, "{code}");
        }
        for lang in Lang::ALL {
            assert_eq!(Lang::from_code(lang.code()), lang);
        }
    }

    #[test]
    fn fills_known_arguments_only() {
        assert_eq!(fill("第 {n} 页，共 {all} 页", &[("n", &3)]), "第 3 页，共 {all} 页");
        assert_eq!(fill("{n}{n}", &[("n", &"{n}")]), "{n}{n}", "参数的内容不再展开");
        assert_eq!(fill("没写完 {n", &[("n", &3)]), "没写完 {n");
    }
}
