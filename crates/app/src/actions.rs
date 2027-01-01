//! 所有命令，以及它们的快捷键和菜单。快捷键与 VS Code 一致。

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
        /// 新建文件。
        NewFile,
        /// 新建窗口。
        NewWindow,
        /// 选择文件并打开。
        OpenFile,
        /// 选择文件夹并打开。
        OpenFolder,
        /// 选择文件夹，加进参考。
        AddReference,
        /// 保存当前文件。
        Save,
        /// 换个名字保存当前文件。
        SaveAs,
        /// 关闭当前标签。
        CloseTab,
        /// 同一组的下一个标签。
        NextTab,
        /// 同一组的上一个标签。
        PreviousTab,
        /// 把当前标签移到右边的新分区。
        SplitRight,
        /// 把当前标签移到下边的新分区。
        SplitDown,
        /// 给选中的行加上或去掉注释。
        ToggleComment,
        /// 编译当前项目。
        Build,
        /// 停止编译。
        CancelBuild,
        /// 打开命令面板。
        ShowCommands,
        /// 复制最近编译的记录。
        CopyBuildReport,
        /// 边写边编译，保存时也编译。
        BuildWhileTyping,
        /// 只在保存时编译。
        BuildOnSave,
        /// 点了“编译”才编译。
        BuildByHand,
        /// 写了左边的括号，自动补右边。
        ToggleAutoClose,
        /// 在 PDF 里找到光标所在的行。
        ShowInPdf,
        /// 开关自动保存。
        ToggleAutoSave,
        /// 在 PDF 里搜索。
        FindPdf,
        /// 复制 PDF 里选中的文字。
        CopyPdf,
        /// 打开或关闭 Markdown 预览。
        ToggleMarkdown,
        /// 在整个项目里搜索。
        FindInFiles,
        /// 打开 Git 面板。
        ShowGit,
        /// 显示文件树。
        ShowFiles,
        /// 打开或关闭 Quarto 的实时预览。
        ToggleLive,
        /// 渲染成 PDF。
        BuildPdf,
        /// 打开或关闭网页面板。
        ToggleWeb,
        /// 开关选中时标出对应的行。
        ToggleSync,
        /// 显示或隐藏问题面板。
        ToggleProblems,
        /// 显示终端，或者回到正文。
        ShowTerminal,
        /// 新建 R 控制台。
        NewR,
        /// 新建 Python 控制台。
        NewPython,
        /// 新建命令行。
        NewShell,
        /// 运行选中的代码，或者光标所在的语句。
        RunCode,
        /// 运行整个代码块或整个文件。
        RunAll,
        /// 显示或隐藏侧栏。
        ToggleSidebar,
        /// 开关自动换行。
        ToggleWrap,
        /// 切换浅色和深色。
        ToggleDark,
        /// 打开设置文件。
        OpenSettings,
        /// 看看各种工具在哪里，重新找，或者指定。
        CheckTools,
        /// 菜单里的版本号，点不了。
        Version,
        /// 正文的字大一点。
        FontLarger,
        /// 正文的字小一点。
        FontSmaller,
        /// 正文的字号回到默认。
        FontReset,
        /// 切换界面语言。
        SwitchLanguage,
        /// 关闭所有窗口并退出。
        Quit,
    ]
);

/// 打开一个最近的项目。
#[derive(Clone, PartialEq, Action)]
#[action(namespace = overglyph, no_json)]
pub struct OpenRecent(pub PathBuf);

/// 菜单里列出几个最近的项目。
const RECENT: usize = 10;

/// 主修饰键：macOS 上是 Cmd，别的系统上是 Ctrl。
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

/// 登记快捷键。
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
        // 菜单里显示最后一个
        KeyBinding::new(main!("shift-p"), ShowCommands, None),
        KeyBinding::new(main!("f"), FindPdf, Some("Pdf")),
        KeyBinding::new(main!("c"), CopyPdf, Some("Pdf && !Input")),
        KeyBinding::new(main!("alt-j"), ShowInPdf, None),
        KeyBinding::new(main!("shift-m"), ToggleProblems, None),
        KeyBinding::new("ctrl-`", ShowTerminal, None),
        // Windows 上按着 Shift 时，这个键叫 ~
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

/// 按现在的语言和主题重建菜单。之后各窗口的菜单栏还要 `reload`。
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
        // 只给人看的，点不了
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
                sep(),
                item(Msg::CommandSave, &Save),
                item(Msg::CommandSaveAs, &SaveAs),
                item(Msg::CommandAutoSave, &ToggleAutoSave).checked(auto_save),
                item(Msg::CommandSettings, &OpenSettings),
                item(Msg::CommandCheckTools, &CheckTools),
                sep(),
                item(Msg::CommandCloseTab, &CloseTab),
                item(Msg::CommandQuit, &Quit),
                sep(),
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

/// 名字，后面是这个命令的快捷键。
pub fn with_keys(name: &str, action: &dyn Action, cx: &App) -> SharedString {
    match keys_of(action, cx) {
        Some(keys) => format!("{name}  {keys}").into(),
        None => name.to_owned().into(),
    }
}

/// 这个命令的快捷键。
pub fn keys_of(action: &dyn Action, cx: &App) -> Option<SharedString> {
    let keymap = cx.key_bindings();
    let keymap = keymap.borrow();
    let binding = keymap.bindings_for_action(action).last()?;
    let keys: Vec<_> = binding.keystrokes().iter().map(|key| Kbd::format(key.inner())).collect();
    Some(keys.join(" ").into())
}
