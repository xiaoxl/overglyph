//! 界面文字：中文和英文。
//!
//! 文字写在 `lang/zh.toml` 和 `lang/en.toml`，编译时生成枚举 [`Msg`]。ID 写错、漏翻译、占位符对不上都编译不过，
//! 所以运行时没有“缺文字”这种情况，取一条文字就是取一次数组下标。
//!
//! ```
//! use i18n::{Lang, Msg, fill, set_lang, t};
//!
//! set_lang(Lang::En);
//! assert_eq!(t(Msg::MenuFile), "File");
//! assert_eq!(fill(t(Msg::StatusPosition), &[("line", &3), ("column", &7)]), "Ln 3, Col 7");
//! ```
//!
//! 改自 bg-kit 的 `bg_i18n`（xiaoxl/bg-kit 2d7a6c8）；只留下我们需要的部分。

use std::fmt::{Display, Write as _};
use std::sync::atomic::{AtomicU8, Ordering};

include!(concat!(env!("OUT_DIR"), "/msg.rs"));

/// 界面语言。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum Lang {
    /// 简体中文。
    Zh = 0,
    /// 英文。
    En = 1,
}

impl Lang {
    /// 全部语言，按语言菜单里的顺序。
    pub const ALL: [Lang; 2] = [Lang::Zh, Lang::En];

    /// 记在设置里的代码。
    pub const fn code(self) -> &'static str {
        match self {
            Lang::Zh => "zh",
            Lang::En => "en",
        }
    }

    /// 语言菜单里显示的名字，用这种语言自己写。
    pub const fn name(self) -> &'static str {
        match self {
            Lang::Zh => "简体中文",
            Lang::En => "English",
        }
    }

    /// 从设置或系统的语言代码认出语言。只看第一段：`zh-CN`、`zh_Hant` 都是中文；不支持的语言用英文。
    pub fn from_code(code: &str) -> Lang {
        let family = code.split(['-', '_', '.']).next().unwrap_or_default();
        if family.eq_ignore_ascii_case("zh") { Lang::Zh } else { Lang::En }
    }
}

static CURRENT: AtomicU8 = AtomicU8::new(Lang::Zh as u8);

/// 当前的界面语言。
pub fn lang() -> Lang {
    if CURRENT.load(Ordering::Relaxed) == Lang::En as u8 { Lang::En } else { Lang::Zh }
}

/// 切换界面语言。调用方负责重画窗口。
pub fn set_lang(lang: Lang) {
    CURRENT.store(lang as u8, Ordering::Relaxed);
}

/// 一条文字，用当前语言。
pub fn t(msg: Msg) -> &'static str {
    msg.text(lang())
}

impl Msg {
    /// 这条文字在某种语言里的写法。
    pub fn text(self, lang: Lang) -> &'static str {
        match lang {
            Lang::Zh => ZH[self as usize],
            Lang::En => EN[self as usize],
        }
    }
}

/// 把 `{名字}` 换成参数；没有给的参数原样留着，方便发现漏传。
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
