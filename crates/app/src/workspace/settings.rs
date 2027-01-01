//! 窗口里和设置有关的操作。

use overglyph_core::settings::{Key, MAX_FONT, MIN_FONT, Problem, Settings};

use super::*;
use crate::settings;

/// 设置文件有问题的提示，新的换掉旧的。
struct SettingsProblems;

impl Workspace {
    /// 改几项设置，存进文件，并让所有窗口跟上。
    pub(super) fn change_settings(
        &mut self,
        keys: &[Key],
        change: impl FnOnce(&mut Settings),
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let old = cx.global::<Session>().settings().clone();
        let result = cx.global_mut::<Session>().change_settings(keys, change);
        if let Err(e) = result {
            let text = fill(t(Msg::SettingsFailed), &[("error", &e)]);
            self.notify_user(NotificationType::Warning, text, window, cx);
        }
        settings::changed(old, cx);
        // 设置文件可能正打开着
        self.check_disk(false, window, cx);
    }

    /// 用户可能改过设置文件，重新读。
    pub(super) fn reload_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let old = cx.global::<Session>().settings().clone();
        let Some(problems) = cx.global_mut::<Session>().load_settings() else { return };
        settings::changed(old, cx);
        self.report_settings(&problems, window, cx);
    }

    /// 告诉用户设置文件哪里不对；都对了就收起以前的提示。
    pub fn report_settings(&mut self, problems: &[Problem], window: &mut Window, cx: &mut Context<Self>) {
        window.remove_notification::<SettingsProblems>(cx);
        if !problems.is_empty() {
            let note = Notification::new().id::<SettingsProblems>().message(settings::explain(problems));
            window.push_notification(note.with_type(NotificationType::Warning).autohide(false), cx);
        }
    }

    /// 打开设置文件；还没有就先建一个，列出所有设置。
    pub(super) fn open_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(path) = cx.global::<Session>().settings_file().map(Path::to_owned) else { return };
        self.change_settings(&[], |_| {}, window, cx);
        if path.exists() {
            self.go_to(path, None, window, cx);
        }
    }

    /// 正文的字号加减；`None` 回到默认。
    pub(super) fn zoom(&mut self, by: Option<f64>, window: &mut Window, cx: &mut Context<Self>) {
        let change = |settings: &mut Settings| {
            settings.editor_font_size = match by {
                Some(by) => (settings.editor_font_size + by).clamp(MIN_FONT, MAX_FONT),
                None => Settings::default().editor_font_size,
            };
        };
        self.change_settings(&[Key::EditorFontSize], change, window, cx);
    }

    /// 设置变了，让这个窗口跟上。
    pub(crate) fn follow_settings(&mut self, old: &Settings, window: &mut Window, cx: &mut Context<Self>) {
        let new = cx.global::<Session>().settings().clone();
        for tab in &self.tabs {
            let editor = tab.read(cx).editor.clone();
            editor.update(cx, |e, cx| {
                if new.wrap != old.wrap {
                    e.set_soft_wrap(new.wrap, window, cx);
                }
                if new.auto_close != old.auto_close {
                    e.set_auto_close(new.auto_close, window, cx);
                }
                if new.line_numbers != old.line_numbers {
                    e.set_line_number(new.line_numbers, window, cx);
                }
                if new.tab_width != old.tab_width {
                    e.set_tab_size(settings::tab_size(&new), cx);
                }
            });
        }
        if new.theme != old.theme {
            for tab in &self.tabs {
                tab.update(cx, |tab, cx| tab.recolor(cx));
            }
        }
        if !Self::speeds_latex(cx) {
            // 里面等着的引擎也就结束了
            self.latex = None;
            self.typesetter = None;
        }
        if new.sync != old.sync {
            self.sync_changed(new.sync, window, cx);
        }
        if (&new.python, &new.r) != (&old.python, &old.r) {
            self.find_programs(window, cx);
        }
        self.reload_menu(cx);
        cx.notify();
    }
}
