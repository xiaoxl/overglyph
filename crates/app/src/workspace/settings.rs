//! Operations in the window that concern settings.

use overglyph_core::settings::{Key, MAX_FONT, MIN_FONT, Problem, Settings};
use overglyph_tex::warmtex::Keep;
use overglyph_tex::warmtex::desk::Allowed;

use super::*;
use crate::settings;

/// The notice about problems in the settings file; a new one replaces the old one.
struct SettingsProblems;

impl Workspace {
    /// Changes some settings, saves them to the file, and makes all windows follow.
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
        // The settings file may be open right now
        self.check_disk(false, window, cx);
    }

    /// The user may have edited the settings file; reads it again.
    pub(super) fn reload_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let old = cx.global::<Session>().settings().clone();
        let Some(problems) = cx.global_mut::<Session>().load_settings() else { return };
        settings::changed(old, cx);
        self.report_settings(&problems, window, cx);
    }

    /// Tells the user what is wrong in the settings file; if everything is right, dismisses the earlier notice.
    pub fn report_settings(&mut self, problems: &[Problem], window: &mut Window, cx: &mut Context<Self>) {
        window.remove_notification::<SettingsProblems>(cx);
        if !problems.is_empty() {
            let note = Notification::new().id::<SettingsProblems>().message(settings::explain(problems));
            window.push_notification(note.with_type(NotificationType::Warning).autohide(false), cx);
        }
    }

    /// Opens the settings file; if there is none yet, creates one that lists all settings.
    pub(super) fn open_settings_file(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(path) = cx.global::<Session>().settings_file().map(Path::to_owned) else { return };
        self.change_settings(&[], |_| {}, window, cx);
        if path.exists() {
            self.go_to(path, None, window, cx);
        }
    }

    /// Increases or decreases the editor font size; `None` goes back to the default.
    pub(super) fn zoom(&mut self, by: Option<f64>, window: &mut Window, cx: &mut Context<Self>) {
        let change = |settings: &mut Settings| {
            settings.editor_font_size = match by {
                Some(by) => (settings.editor_font_size + by).clamp(MIN_FONT, MAX_FONT),
                None => Settings::default().editor_font_size,
            };
        };
        self.change_settings(&[Key::EditorFontSize], change, window, cx);
    }

    /// Passes on which standby engines the settings allow; the others end.
    pub(super) fn follow_standby(&mut self, cx: &App) {
        let settings = cx.global::<Session>().settings();
        let (standby, live) = (Self::speeds_latex(cx), settings.latex_live);
        let keep = Keep {
            near: settings.latex_standby_edit,
            saving: settings.latex_standby_save,
            busy: false,
            rest: Duration::from_secs(settings.latex_standby_minutes as u64 * 60),
        };
        self.desk.allow(Allowed { standby, live, keep });
        if !standby {
            // This also ends the standby engines inside
            self.typesetter = None;
        }
        let keep = self.desk.keep();
        self.typesetter.iter_mut().for_each(|typesetter| typesetter.keep(keep));
    }

    /// The settings changed; makes this window follow.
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
        self.follow_standby(cx);
        if new.quarto != old.quarto {
            self.restart_live(window, cx);
        }
        if (new.pdf_dark, new.theme) != (old.pdf_dark, old.theme) {
            self.pdfs.iter().chain(self.sketch()).for_each(|pdf| pdf.update(cx, |_, cx| cx.notify()));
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
