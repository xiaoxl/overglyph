//! All commands, with their shortcuts and menus. Shortcuts match VS Code.

use std::path::PathBuf;

use gpui_kit::component::input::{Copy, Cut, Paste, Redo, Replace, Search, SelectAll, Undo};
use gpui_kit::component::kbd::Kbd;
use gpui_kit::component::{ActiveTheme as _, GlobalState};
use gpui_kit::*;
use i18n::{Msg, t};

use crate::session::Session;

actions!(
    overglyph,
    [
        /// Creates a new file.
        NewFile,
        /// Opens a new window.
        NewWindow,
        /// Picks a file and opens it.
        OpenFile,
        /// Picks a folder and opens it.
        OpenFolder,
        /// Picks a folder and adds it to the references.
        AddReference,
        /// Saves the current file.
        Save,
        /// Saves the current file under another name.
        SaveAs,
        /// Closes the current tab.
        CloseTab,
        /// Next tab in the same group.
        NextTab,
        /// Previous tab in the same group.
        PreviousTab,
        /// Moves the current tab to a new split on the right.
        SplitRight,
        /// Moves the current tab to a new split below.
        SplitDown,
        /// Comments or uncomments the selected lines.
        ToggleComment,
        /// Builds the current project.
        Build,
        /// Stops the build.
        CancelBuild,
        /// Opens the command palette.
        ShowCommands,
        /// Copies the record of recent builds.
        CopyBuildReport,
        /// Builds while typing, and also on save.
        BuildWhileTyping,
        /// Builds only on save.
        BuildOnSave,
        /// Builds only when the user clicks "Build".
        BuildByHand,
        /// Inserts the closing bracket when the opening one is typed.
        ToggleAutoClose,
        /// Finds the line with the cursor in the PDF.
        ShowInPdf,
        /// Shows the picture around the cursor on its own.
        PreviewPicture,
        /// Turns auto save on or off.
        ToggleAutoSave,
        /// Searches in the PDF.
        FindPdf,
        /// Copies the text selected in the PDF.
        CopyPdf,
        /// Opens or closes the Markdown preview.
        ToggleMarkdown,
        /// Searches the whole project.
        FindInFiles,
        /// Opens the Git panel.
        ShowGit,
        /// Clones a Git repository.
        CloneRepository,
        /// Looks for a newer version.
        CheckUpdate,
        /// Lists the earlier versions of the current file.
        ShowHistory,
        /// Shows the file tree.
        ShowFiles,
        /// Opens or closes the Quarto live preview.
        ToggleLive,
        /// Renders to PDF.
        BuildPdf,
        /// Opens or closes the web panel.
        ToggleWeb,
        /// Turns marking of the matching lines on selection on or off.
        ToggleSync,
        /// Shows PDF pages dark or as they are while the app is dark.
        TogglePdfDark,
        /// Shows or hides the problems panel.
        ToggleProblems,
        /// Shows the terminal, or goes back to the text.
        ShowTerminal,
        /// Opens a new R console.
        NewR,
        /// Opens a new Python console.
        NewPython,
        /// Opens a new shell.
        NewShell,
        /// Runs the selected code, or the statement at the cursor.
        RunCode,
        /// Runs the whole code cell or the whole file.
        RunAll,
        /// Shows or hides the sidebar.
        ToggleSidebar,
        /// Turns line wrapping on or off.
        ToggleWrap,
        /// Switches between light and dark.
        ToggleDark,
        /// Opens the settings page.
        OpenSettings,
        /// Opens the settings file, to edit it by hand.
        OpenSettingsFile,
        /// Shows where the tools are, searches for them again, or lets the user set them.
        CheckTools,
        /// The version number in the menu; it can't be clicked.
        Version,
        /// Makes the text larger.
        FontLarger,
        /// Makes the text smaller.
        FontSmaller,
        /// Resets the text to the default size.
        FontReset,
        /// Switches the UI language.
        SwitchLanguage,
        /// Closes all windows and quits.
        Quit,
    ]
);

/// Opens a recent project.
#[derive(Clone, PartialEq, Action)]
#[action(namespace = overglyph, no_json)]
pub struct OpenRecent(pub PathBuf);

/// How many recent projects the menu lists.
const RECENT: usize = 10;

/// The main modifier key: Cmd on macOS, Ctrl elsewhere.
#[cfg(target_os = "macos")]
macro_rules! main {
    ($key:literal) => {
        concat!("cmd-", $key)
    };
}
#[cfg(not(target_os = "macos"))]
macro_rules! main {
    ($key:literal) => {
        concat!("ctrl-", $key)
    };
}

/// Registers the shortcuts.
pub fn bind_keys(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new(main!("n"), NewFile, None),
        KeyBinding::new(main!("shift-n"), NewWindow, None),
        KeyBinding::new(main!("o"), OpenFile, None),
        KeyBinding::new(concat!(main!("k"), " ", main!("o")), OpenFolder, None),
        KeyBinding::new(main!("s"), Save, None),
        KeyBinding::new(main!("shift-s"), SaveAs, None),
        KeyBinding::new(main!("w"), CloseTab, None),
        KeyBinding::new(main!("pagedown"), NextTab, None),
        KeyBinding::new(main!("pageup"), PreviousTab, None),
        KeyBinding::new("ctrl-tab", NextTab, None),
        KeyBinding::new("ctrl-shift-tab", PreviousTab, None),
        KeyBinding::new(main!("\\"), SplitRight, None),
        KeyBinding::new(main!("b"), ToggleSidebar, None),
        KeyBinding::new(main!("alt-b"), Build, None),
        KeyBinding::new(main!("alt-p"), ToggleLive, None),
        KeyBinding::new(main!("shift-b"), BuildPdf, None),
        KeyBinding::new(main!("shift-v"), ToggleMarkdown, None),
        KeyBinding::new(main!("shift-f"), FindInFiles, None),
        KeyBinding::new(main!("shift-g"), ShowGit, None),
        KeyBinding::new(main!("shift-e"), ShowFiles, None),
        KeyBinding::new("f1", ShowCommands, None),
        // The menu shows the last one.
        KeyBinding::new(main!("shift-p"), ShowCommands, None),
        KeyBinding::new(main!("f"), FindPdf, Some("Pdf")),
        KeyBinding::new(main!("c"), CopyPdf, Some("Pdf && !Input")),
        KeyBinding::new(main!("alt-j"), ShowInPdf, None),
        KeyBinding::new(main!("alt-i"), PreviewPicture, None),
        KeyBinding::new(main!("shift-m"), ToggleProblems, None),
        KeyBinding::new("ctrl-`", ShowTerminal, None),
        // On Windows this key is called ~ while Shift is held.
        KeyBinding::new("ctrl-~", NewShell, None),
        KeyBinding::new("ctrl-shift-~", NewShell, None),
        KeyBinding::new("ctrl-shift-`", NewShell, None),
        KeyBinding::new(main!("enter"), RunCode, Some("Document > Input")),
        KeyBinding::new(main!("shift-enter"), RunAll, Some("Document > Input")),
        KeyBinding::new(main!("/"), ToggleComment, None),
        KeyBinding::new(main!(","), OpenSettings, None),
        KeyBinding::new(main!("="), FontLarger, None),
        KeyBinding::new(main!("+"), FontLarger, None),
        KeyBinding::new(main!("-"), FontSmaller, None),
        KeyBinding::new(main!("0"), FontReset, None),
        KeyBinding::new("alt-z", ToggleWrap, None),
        KeyBinding::new(main!("q"), Quit, None),
    ]);
}

/// Rebuilds the menus for the current language and theme. The menu bar of each window still needs a `reload`
/// afterwards.
pub fn set_menus(cx: &mut App) {
    let session = cx.global::<Session>();
    let settings = session.settings();
    let (wrap, sync) = (settings.wrap, settings.sync);
    let auto_save = settings.auto_save;
    let typing = settings.latex_standby && settings.latex_live;
    let (while_typing, on_save) = (settings.auto_build && typing, settings.auto_build && !typing);
    let auto_close = settings.auto_close;
    let recent: Vec<_> = session.projects().iter().take(RECENT).map(|p| p.path.clone()).collect();
    let menus = || {
        let item = |msg, action: &dyn Action| {
            let mut item = MenuItem::action(t(msg), NewFile);
            if let MenuItem::Action { action: a, .. } = &mut item {
                *a = action.boxed_clone();
            }
            item
        };
        let sep = MenuItem::separator;
        // For display only; can't be clicked.
        let version = || {
            let mut item = MenuItem::action(concat!("Overglyph ", env!("CARGO_PKG_VERSION")), Version);
            if let MenuItem::Action { disabled, .. } = &mut item {
                *disabled = true;
            }
            item
        };
        vec![
            Menu::new(t(Msg::MenuFile)).items([
                item(Msg::CommandNewFile, &NewFile),
                item(Msg::CommandNewWindow, &NewWindow),
                sep(),
                item(Msg::CommandOpenFile, &OpenFile),
                item(Msg::CommandOpenFolder, &OpenFolder),
                MenuItem::submenu(
                    Menu::new(t(Msg::CommandRecentProjects))
                        .items(recent.iter().map(|p| MenuItem::action(p.display().to_string(), OpenRecent(p.clone()))))
                        .disabled(recent.is_empty()),
                ),
                item(Msg::CommandAddReference, &AddReference),
                item(Msg::CommandCloneRepository, &CloneRepository),
                sep(),
                item(Msg::CommandSave, &Save),
                item(Msg::CommandSaveAs, &SaveAs),
                item(Msg::CommandAutoSave, &ToggleAutoSave).checked(auto_save),
                item(Msg::CommandSettings, &OpenSettings),
                item(Msg::CommandSettingsFile, &OpenSettingsFile),
                item(Msg::CommandCheckTools, &CheckTools),
                sep(),
                item(Msg::CommandCloseTab, &CloseTab),
                item(Msg::CommandQuit, &Quit),
                sep(),
                item(Msg::CommandCheckUpdate, &CheckUpdate),
                version(),
            ]),
            Menu::new(t(Msg::MenuEdit)).items([
                item(Msg::CommandUndo, &Undo),
                item(Msg::CommandRedo, &Redo),
                sep(),
                item(Msg::CommandCut, &Cut),
                item(Msg::CommandCopy, &Copy),
                item(Msg::CommandPaste, &Paste),
                item(Msg::CommandSelectAll, &SelectAll),
                item(Msg::CommandToggleComment, &ToggleComment),
                item(Msg::CommandAutoClose, &ToggleAutoClose).checked(auto_close),
                sep(),
                item(Msg::CommandFind, &Search),
                item(Msg::CommandFindInFiles, &FindInFiles),
                item(Msg::CommandReplace, &Replace),
            ]),
            Menu::new(t(Msg::MenuBuild)).items([
                item(Msg::CommandBuild, &Build),
                item(Msg::CommandCancelBuild, &CancelBuild),
                item(Msg::CommandLive, &ToggleLive),
                item(Msg::CommandBuildPdf, &BuildPdf),
                sep(),
                item(Msg::CommandBuildWhileTyping, &BuildWhileTyping).checked(while_typing),
                item(Msg::CommandBuildOnSave, &BuildOnSave).checked(on_save),
                item(Msg::CommandBuildByHand, &BuildByHand).checked(!while_typing && !on_save),
                sep(),
                item(Msg::CommandShowInPdf, &ShowInPdf),
                item(Msg::CommandPreviewPicture, &PreviewPicture),
                item(Msg::CommandToggleSync, &ToggleSync).checked(sync),
                sep(),
                item(Msg::CommandCopyBuildReport, &CopyBuildReport),
            ]),
            Menu::new(t(Msg::MenuTerminal)).items([
                item(Msg::CommandRunCode, &RunCode),
                item(Msg::CommandRunAll, &RunAll),
                sep(),
                item(Msg::CommandNewR, &NewR),
                item(Msg::CommandNewPython, &NewPython),
                item(Msg::CommandNewShell, &NewShell),
                sep(),
                item(Msg::CommandShowTerminal, &ShowTerminal),
            ]),
            Menu::new(t(Msg::MenuView)).items([
                item(Msg::CommandShowCommands, &ShowCommands),
                sep(),
                item(Msg::CommandToggleSidebar, &ToggleSidebar),
                item(Msg::PanelProblems, &ToggleProblems),
                item(Msg::CommandShowFiles, &ShowFiles),
                item(Msg::CommandShowGit, &ShowGit),
                item(Msg::CommandShowHistory, &ShowHistory),
                item(Msg::CommandToggleMarkdown, &ToggleMarkdown),
                item(Msg::CommandToggleWeb, &ToggleWeb),
                item(Msg::CommandToggleWrap, &ToggleWrap).checked(wrap),
                item(Msg::CommandToggleDark, &ToggleDark).checked(cx.theme().mode.is_dark()),
                item(Msg::CommandFontLarger, &FontLarger),
                item(Msg::CommandFontSmaller, &FontSmaller),
                item(Msg::CommandFontReset, &FontReset),
                item(Msg::CommandLanguage, &SwitchLanguage),
                sep(),
                item(Msg::CommandNextTab, &NextTab),
                item(Msg::CommandPreviousTab, &PreviousTab),
                item(Msg::CommandSplitRight, &SplitRight),
                item(Msg::CommandSplitDown, &SplitDown),
            ]),
        ]
    };
    let owned = menus().into_iter().map(Menu::owned).collect();
    let native = menus();
    GlobalState::global_mut(cx).set_app_menus(owned);
    cx.set_menus(native);
}

/// The name, followed by the command's shortcut.
pub fn with_keys(name: &str, action: &dyn Action, cx: &App) -> SharedString {
    match keys_of(action, cx) {
        Some(keys) => format!("{name}  {keys}").into(),
        None => name.to_owned().into(),
    }
}

/// The command's shortcut.
pub fn keys_of(action: &dyn Action, cx: &App) -> Option<SharedString> {
    let keymap = cx.key_bindings();
    let keymap = keymap.borrow();
    let binding = keymap.bindings_for_action(action).last()?;
    let keys: Vec<_> = binding.keystrokes().iter().map(|key| Kbd::format(key.inner())).collect();
    Some(keys.join(" ").into())
}
