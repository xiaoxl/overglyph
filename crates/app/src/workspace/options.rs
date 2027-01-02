//! The settings page. It changes the same settings file that can be edited by hand.

use std::rc::Rc;

use gpui_kit::component::dialog::DialogId;
use gpui_kit::component::setting::{
    NumberFieldOptions, SelectIndex, SettingField, SettingGroup, SettingItem, SettingPage, Settings as Pages,
    SettingsState,
};
use overglyph_core::project::Engine;
use overglyph_core::settings::{Interface, Key, Look, MAX_FONT, MIN_FONT, Quarto, Settings};

use super::tools::ToolsView;
use super::update::{Step, Updater};
use super::*;

/// The pages, in order.
#[derive(Clone, Copy)]
pub(super) enum Page {
    Look,
    Tools = 4,
    Update,
}

/// The content of the window.
pub struct SettingsView {
    at: At,
    state: Entity<SettingsState>,
    tools: Entity<ToolsView>,
    updater: Entity<Updater>,
    fonts: Vec<(SharedString, SharedString)>,
}

/// The window that gets the changes.
#[derive(Clone)]
struct At {
    workspace: WeakEntity<Workspace>,
    window: AnyWindowHandle,
}

impl At {
    fn change(&self, key: Key, change: impl FnOnce(&mut Settings) + 'static, cx: &mut App) {
        let at = self.clone();
        // This comes from inside that window, which can't be updated until it is done
        cx.defer(move |cx| {
            let _ = at.window.update(cx, |_, window, cx| {
                let _ = at.workspace.update(cx, |this, cx| this.change_settings(&[key], change, window, cx));
            });
        });
    }

    fn switch(&self, key: Key, of: fn(&mut Settings) -> &mut bool) -> SettingItem {
        let at = self.clone();
        let get = move |cx: &App| *of(&mut now(cx));
        let set = move |on, cx: &mut App| at.change(key, move |settings| *of(settings) = on, cx);
        item(key, SettingField::switch(get, set))
    }

    fn number(
        &self,
        key: Key,
        (min, max, step): (f64, f64, f64),
        get: fn(&Settings) -> f64,
        put: fn(&mut Settings, f64),
    ) -> SettingItem {
        let at = self.clone();
        let set = move |n, cx: &mut App| at.change(key, move |settings| put(settings, n), cx);
        let options = NumberFieldOptions { min, max, step };
        item(key, SettingField::number_input(options, move |cx| get(&now(cx)), set))
    }

    fn text(&self, key: Key, of: fn(&mut Settings) -> &mut String) -> SettingItem {
        let at = self.clone();
        let get = move |cx: &App| of(&mut now(cx)).clone().into();
        let set = move |text: SharedString, cx: &mut App| {
            at.change(key, move |settings| *of(settings) = text.trim().to_owned(), cx);
        };
        item(key, SettingField::input(get, set).w(px(190.)))
    }

    fn font(
        &self,
        key: Key,
        fonts: &[(SharedString, SharedString)],
        of: fn(&mut Settings) -> &mut String,
    ) -> SettingItem {
        let at = self.clone();
        let get = move |cx: &App| of(&mut now(cx)).clone().into();
        let set = move |name: SharedString, cx: &mut App| {
            at.change(key, move |settings| *of(settings) = name.to_string(), cx);
        };
        item(key, SettingField::scrollable_dropdown(fonts.to_vec(), get, set))
    }

    /// One of a few choices.
    fn pick<T: Copy + PartialEq + 'static>(
        &self,
        key: Key,
        choices: Vec<(T, &'static str)>,
        of: fn(&mut Settings) -> &mut T,
    ) -> SettingItem {
        let at = self.clone();
        let shown = choices.iter().map(|(_, name)| (SharedString::from(*name), SharedString::from(*name))).collect();
        let choices = Rc::new(choices);
        let all = choices.clone();
        let get = move |cx: &App| {
            let chosen = *of(&mut now(cx));
            all.iter().find(|(choice, _)| *choice == chosen).map_or("", |(_, name)| *name).into()
        };
        let set = move |name: SharedString, cx: &mut App| {
            if let Some((choice, _)) = choices.iter().find(|(_, other)| *other == name.as_ref()) {
                let choice = *choice;
                at.change(key, move |settings| *of(settings) = choice, cx);
            }
        };
        item(key, SettingField::dropdown(shown, get, set))
    }
}

fn now(cx: &App) -> Settings {
    cx.global::<Session>().settings().clone()
}

/// A short name, and below it what the settings file says too, unless the name already says everything.
fn item<T: 'static>(key: Key, field: SettingField<T>) -> SettingItem
where
    SettingField<T>: gpui_kit::component::setting::AnySettingField,
{
    let item = SettingItem::new(title(key), field).id(key.name()).keywords([key.name()]);
    match key {
        Key::Language | Key::Theme | Key::UiFont | Key::EditorFont | Key::LineNumbers | Key::Wrap | Key::AutoSave => {
            item
        }
        Key::UiFontSize | Key::AutoSaveDelay | Key::TabWidth | Key::Preview | Key::Quarto => item,
        Key::EditorFontSize | Key::Sync => item,
        // The text in the file names other settings the way the file does
        Key::PdfDark => item.description(t(Msg::DescribePdfDark)),
        Key::LatexEngine => item.description(t(Msg::DescribeLatexEngine)),
        Key::LatexLive => item.description(t(Msg::DescribeLatexLive)),
        Key::LatexStandby => item.description(t(Msg::DescribeLatexStandby)),
        Key::AutoBuild => item.description(t(Msg::DescribeAutoBuild)),
        Key::R => item.description(t(Msg::DescribeR)),
        _ => item.description(crate::settings::help(key)),
    }
}

fn title(key: Key) -> &'static str {
    t(match key {
        Key::Language => Msg::OptionLanguage,
        Key::Theme => Msg::OptionTheme,
        Key::UiFont => Msg::OptionUiFont,
        Key::UiFontSize => Msg::OptionUiFontSize,
        Key::EditorFont => Msg::OptionEditorFont,
        Key::EditorFontSize => Msg::OptionEditorFontSize,
        Key::TabWidth => Msg::OptionTabWidth,
        Key::LineNumbers => Msg::OptionLineNumbers,
        Key::Wrap => Msg::OptionWrap,
        Key::AutoClose => Msg::OptionAutoClose,
        Key::AutoSave => Msg::OptionAutoSave,
        Key::AutoSaveDelay => Msg::OptionAutoSaveDelay,
        Key::AutoBuild => Msg::OptionAutoBuild,
        Key::LatexEngine => Msg::OptionLatexEngine,
        Key::LatexStandby => Msg::OptionLatexStandby,
        Key::LatexStandbyEdit => Msg::OptionLatexStandbyEdit,
        Key::LatexStandbySave => Msg::OptionLatexStandbySave,
        Key::LatexStandbyPicture => Msg::OptionLatexStandbyPicture,
        Key::LatexStandbyMinutes => Msg::OptionLatexStandbyMinutes,
        Key::LatexLive => Msg::OptionLatexLive,
        Key::PictureFolderLatex => Msg::OptionPictureFolderLatex,
        Key::PictureFolder => Msg::OptionPictureFolder,
        Key::PictureName => Msg::OptionPictureName,
        Key::Quarto => Msg::OptionQuarto,
        Key::R => Msg::OptionR,
        // Chosen in the list of tools
        Key::Python => return "Python",
        Key::Preview => Msg::OptionPreview,
        Key::Sync => Msg::OptionSync,
        Key::PdfDark => Msg::OptionPdfDark,
    })
}

/// No Quarto was found, or not the one the user settled on.
pub(super) fn no_quarto(only: Option<warmtex_quarto::Tool>) -> String {
    let choice = match only {
        None => return t(Msg::NoticeNoQuarto).to_owned(),
        Some(warmtex_quarto::Tool::Q2) => Quarto::Q2,
        Some(warmtex_quarto::Tool::Quarto1) => Quarto::Quarto1,
    };
    fill(t(Msg::ToolsQuartoMissing), &[("name", &quarto_name(choice))])
}

/// What the choices of Quarto are called.
fn quarto_name(choice: Quarto) -> &'static str {
    t(match choice {
        Quarto::Auto => Msg::ChoiceQuartoAuto,
        Quarto::Q2 => Msg::ChoiceQuartoQ2,
        Quarto::Quarto1 => Msg::ChoiceQuartoQuarto1,
    })
}

impl SettingsView {
    fn new(page: Page, window: &mut Window, cx: &mut Context<Self>, workspace: WeakEntity<Workspace>) -> Self {
        let handle = window.window_handle();
        let state = cx.new(|cx| SettingsState::new(window, cx));
        let tools = cx.new(|cx| ToolsView::new(workspace.clone(), handle, cx));
        cx.observe(&tools, |_, _, cx| cx.notify()).detach();
        let updater = Updater::global(cx);
        cx.observe(&updater, |_, _, cx| cx.notify()).detach();
        let mut names = cx.text_system().all_font_names();
        names.retain(|name| !name.starts_with(['.', '@']));
        names.sort_unstable_by_key(|name| name.to_lowercase());
        names.dedup();
        let own = (SharedString::default(), SharedString::from(t(Msg::ChoiceSystemFont)));
        let fonts = std::iter::once(own).chain(names.into_iter().map(|name| (name.clone().into(), name.into())));
        let view = Self { at: At { workspace, window: handle }, state, tools, updater, fonts: fonts.collect() };
        view.show(page, cx);
        view
    }

    fn show(&self, page: Page, cx: &mut Context<Self>) {
        let index = SelectIndex { page_ix: page as usize, group_ix: None };
        self.state.update(cx, |state, cx| state.set_selected_index(index, cx));
    }

    /// The part about the installed programs.
    pub fn tools(&self) -> &Entity<ToolsView> {
        &self.tools
    }

    fn pages(&self, cx: &App) -> [SettingPage; 6] {
        let (at, fonts) = (&self.at, &self.fonts[..]);
        let system = |name| (name, t(Msg::ChoiceAuto));
        let look = SettingGroup::new()
            .item(at.pick(
                Key::Language,
                vec![system(Interface::Auto), (Interface::Zh, "中文"), (Interface::En, "English")],
                |s| &mut s.language,
            ))
            .item(at.pick(
                Key::Theme,
                vec![
                    (Look::Auto, t(Msg::ChoiceAuto)),
                    (Look::Light, t(Msg::ChoiceLight)),
                    (Look::Dark, t(Msg::ChoiceDark)),
                ],
                |s| &mut s.theme,
            ))
            .item(at.switch(Key::PdfDark, |s| &mut s.pdf_dark))
            .item(at.font(Key::UiFont, fonts, |s| &mut s.ui_font))
            .item(at.number(Key::UiFontSize, (10., 32., 1.), |s| s.ui_font_size, |s, n| s.ui_font_size = n))
            .item(at.font(Key::EditorFont, fonts, |s| &mut s.editor_font))
            .item(at.number(
                Key::EditorFontSize,
                (MIN_FONT, MAX_FONT, 1.),
                |s| s.editor_font_size,
                |s, n| s.editor_font_size = n,
            ));
        let writing = SettingGroup::new()
            .item(at.switch(Key::LineNumbers, |s| &mut s.line_numbers))
            .item(at.switch(Key::Wrap, |s| &mut s.wrap))
            .item(at.number(Key::TabWidth, (1., 8., 1.), |s| s.tab_width as f64, |s, n| s.tab_width = n as usize))
            .item(at.switch(Key::AutoClose, |s| &mut s.auto_close))
            .item(at.switch(Key::Sync, |s| &mut s.sync))
            .item(at.text(Key::PictureFolderLatex, |s| &mut s.picture_folder_latex))
            .item(at.text(Key::PictureFolder, |s| &mut s.picture_folder))
            .item(at.text(Key::PictureName, |s| &mut s.picture_name));
        let saving = SettingGroup::new()
            .title(t(Msg::OptionSaving))
            .item(at.switch(Key::AutoSave, |s| &mut s.auto_save))
            .item(at.number(Key::AutoSaveDelay, (0.5, 60., 0.5), |s| s.auto_save_delay, |s, n| s.auto_save_delay = n))
            .item(at.switch(Key::AutoBuild, |s| &mut s.auto_build));
        let engines =
            vec![(Engine::LuaLatex, "LuaLaTeX"), (Engine::XeLatex, "XeLaTeX"), (Engine::PdfLatex, "pdfLaTeX")];
        let latex = SettingGroup::new()
            .item(at.pick(Key::LatexEngine, engines, |s| &mut s.latex_engine))
            .item(at.switch(Key::LatexLive, |s| &mut s.latex_live));
        // These have no effect without the first one
        let off = !cx.global::<Session>().settings().latex_standby;
        let waiting = SettingGroup::new()
            .title(t(Msg::OptionWaiting))
            .item(at.switch(Key::LatexStandby, |s| &mut s.latex_standby))
            .item(at.switch(Key::LatexStandbyEdit, |s| &mut s.latex_standby_edit).disabled(off))
            .item(at.switch(Key::LatexStandbySave, |s| &mut s.latex_standby_save).disabled(off))
            .item(at.switch(Key::LatexStandbyPicture, |s| &mut s.latex_standby_picture).disabled(off))
            .item(
                at.number(
                    Key::LatexStandbyMinutes,
                    (1., 1440., 1.),
                    |s| s.latex_standby_minutes as f64,
                    |s, n| s.latex_standby_minutes = n as usize,
                )
                .disabled(off),
            );
        let choices = [Quarto::Auto, Quarto::Q2, Quarto::Quarto1].map(|choice| (choice, quarto_name(choice)));
        let quarto = || at.pick(Key::Quarto, choices.to_vec(), |s| &mut s.quarto);
        let documents = SettingGroup::new().item(quarto()).item(at.switch(Key::Preview, |s| &mut s.preview));
        let which = SettingGroup::new().item(quarto().id("quarto-too"));
        let console = SettingGroup::new().item(at.text(Key::R, |s| &mut s.r));
        let page = |name| SettingPage::new(t(name)).resettable(false);
        [
            page(Msg::OptionLook).group(look),
            page(Msg::OptionEditing).group(writing).group(saving),
            page(Msg::OptionLatex).group(latex).group(waiting),
            page(Msg::OptionDocuments).group(documents),
            page(Msg::OptionTools).group(which).group(ToolsView::group(&self.tools, cx)).group(console),
            page(Msg::OptionUpdate).group(Updater::group(&self.updater)),
        ]
    }
}

impl Render for SettingsView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let file = Button::new("settings-file").ghost().small().label(t(Msg::OptionFile));
        let workspace = self.at.workspace.clone();
        let file = file.on_click(move |_, window, cx| {
            let workspace = workspace.clone();
            window.close_dialog(cx);
            window.defer(cx, move |window, cx| {
                let _ = workspace.update(cx, |this, cx| this.open_settings_file(window, cx));
            });
        });
        let pages = Pages::new("settings").sidebar_width(px(190.)).state(&self.state).pages(self.pages(cx));
        v_flex()
            .h(px(560.))
            .child(div().flex_1().min_h_0().child(pages))
            .child(h_flex().pt_2().justify_end().child(file))
    }
}

impl Workspace {
    /// Opens the settings page.
    pub(super) fn open_settings(
        &mut self,
        page: Page,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> (Option<DialogId>, Entity<SettingsView>) {
        if let Some(view) = self.options.upgrade() {
            view.update(cx, |view, cx| view.show(page, cx));
            return (None, view);
        }
        let workspace = cx.weak_entity();
        let view = cx.new(|cx| SettingsView::new(page, window, cx, workspace));
        self.options = view.downgrade();
        let shown = view.clone();
        let id = window.open_dialog(cx, move |dialog, _, _| {
            dialog.w(px(860.)).title(t(Msg::CommandSettings).trim_end_matches('…')).child(shown.clone())
        });
        (Some(id), view)
    }

    /// Asks for a newer version and shows the answer on the settings page.
    pub(super) fn check_update(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.open_settings(Page::Update, window, cx);
        Updater::global(cx).update(cx, |updater, cx| {
            if matches!(updater.step(), Step::Idle | Step::Newest | Step::Failed(_)) {
                updater.ask(cx);
            }
        });
    }

    /// Opens the settings page where the tools are.
    pub fn check_tools(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Entity<ToolsView> {
        self.open_settings(Page::Tools, window, cx).1.read(cx).tools().clone()
    }
}
