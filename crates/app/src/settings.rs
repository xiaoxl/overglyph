//! 让程序跟上用户的设置，以及向用户解释设置文件。

use std::fmt::Write as _;

use gpui_kit::component::input::TabSize;
use gpui_kit::component::{Theme, ThemeMode};
use gpui_kit::*;
use i18n::{Lang, Msg, fill, t};
use overglyph_core::settings::{Expected, Interface, Key, Look, Problem, Settings};

use crate::session::Session;

/// 设置文件的名字。
pub const FILE: &str = "settings.toml";

/// 一次最多说几个问题。
const MAX_PROBLEMS: usize = 5;

/// 语言、明暗和字体。
pub fn apply_look(cx: &mut App) {
    let settings = cx.global::<Session>().settings().clone();
    crate::set_language(match settings.language {
        Interface::Zh => Lang::Zh,
        Interface::En => Lang::En,
        Interface::Auto => sys_locale::get_locale().map_or(Lang::Zh, |l| Lang::from_code(&l)),
    });
    let mode = match settings.theme {
        Look::Light => ThemeMode::Light,
        Look::Dark => ThemeMode::Dark,
        Look::Auto => cx.window_appearance().into(),
    };
    Theme::change(mode, None, cx);
    let standard = Theme::default();
    let font = |name: &str, or: SharedString| if name.is_empty() { or } else { name.to_owned().into() };
    Theme::update(cx, |theme| {
        // 半透明，才不会盖住这一行上的同步标记
        let ink = theme.foreground.opacity(0.05);
        std::sync::Arc::make_mut(&mut theme.highlight_theme).style.editor_active_line = Some(ink);
        // 自带的深色主题里表头几乎看不清
        theme.table_head_foreground = theme.muted_foreground;
        theme.font_family = font(&settings.ui_font, standard.font_family);
        theme.font_size = px(settings.ui_font_size as f32);
        theme.mono_font_family = font(&settings.editor_font, standard.mono_font_family);
        theme.mono_font_size = px(settings.editor_font_size as f32);
    });
}

/// 设置变了以后，让所有窗口跟上。
pub fn changed(old: Settings, cx: &mut App) {
    if *cx.global::<Session>().settings() == old {
        return;
    }
    // 更新途中不能再更新同一个窗口，等这一步做完
    cx.defer(move |cx| {
        apply_look(cx);
        crate::actions::set_menus(cx);
        for (handle, workspace) in cx.global::<Session>().windows.clone() {
            let _ = handle.update(cx, |_, window, cx| {
                let _ = workspace.update(cx, |w, cx| w.follow_settings(&old, window, cx));
            });
        }
        cx.refresh_windows();
    });
}

/// 缩进多宽。
pub fn tab_size(settings: &Settings) -> TabSize {
    TabSize { tab_size: settings.tab_width, hard_tabs: false }
}

/// 设置文件里每一项上面的说明。
pub fn help(key: Key) -> String {
    let msg = match key {
        Key::Language => Msg::SettingLanguage,
        Key::Theme => Msg::SettingTheme,
        Key::UiFont => Msg::SettingUiFont,
        Key::UiFontSize => Msg::SettingUiFontSize,
        Key::EditorFont => Msg::SettingEditorFont,
        Key::EditorFontSize => Msg::SettingEditorFontSize,
        Key::TabWidth => Msg::SettingTabWidth,
        Key::LineNumbers => Msg::SettingLineNumbers,
        Key::Wrap => Msg::SettingWrap,
        Key::AutoSave => Msg::SettingAutoSave,
        Key::AutoSaveDelay => Msg::SettingAutoSaveDelay,
        Key::AutoBuild => Msg::SettingAutoBuild,
        Key::LatexEngine => Msg::SettingLatexEngine,
        Key::LatexStandby => Msg::SettingLatexStandby,
        Key::LatexLive => Msg::SettingLatexLive,
        Key::AutoClose => Msg::SettingAutoClose,
        Key::PictureFolder => Msg::SettingPictureFolder,
        Key::R => Msg::SettingR,
        Key::Python => Msg::SettingPython,
        Key::Preview => Msg::SettingPreview,
        Key::Sync => Msg::SettingSync,
    };
    t(msg).to_owned()
}

/// 告诉用户设置文件哪里不对。
pub fn explain(problems: &[Problem]) -> String {
    let mut text = t(Msg::SettingsProblems).to_owned();
    for problem in problems.iter().take(MAX_PROBLEMS) {
        let what = match problem {
            Problem::Syntax { message, .. } => fill(t(Msg::SettingsSyntax), &[("error", message)]),
            Problem::Unknown { key, .. } => fill(t(Msg::SettingsUnknown), &[("key", key)]),
            Problem::Bad { key, expected, .. } => {
                let expected = match expected {
                    Expected::Bool => t(Msg::SettingsBool).to_owned(),
                    Expected::Text => t(Msg::SettingsText).to_owned(),
                    Expected::Number(min, max) => fill(t(Msg::SettingsNumber), &[("min", min), ("max", max)]),
                    Expected::Whole(min, max) => fill(t(Msg::SettingsWhole), &[("min", min), ("max", max)]),
                    Expected::OneOf(names) => {
                        let names: Vec<_> = names.iter().map(|name| format!("\"{name}\"")).collect();
                        fill(t(Msg::SettingsOneOf), &[("names", &names.join(" / "))])
                    }
                };
                fill(t(Msg::SettingsBad), &[("key", key), ("expected", &expected)])
            }
        };
        let line = fill(t(Msg::SettingsLine), &[("line", &(problem.line() + 1)), ("problem", &what)]);
        let _ = write!(text, "\n{line}");
    }
    text
}
