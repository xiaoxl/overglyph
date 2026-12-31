//! Overglyph 的界面。

pub mod actions;
pub mod complete;
pub mod console;
pub mod dock;
pub mod editor;
mod fault;
pub mod find;
pub mod git;
pub mod markdown;
pub mod math;
mod pace;
pub mod palette;
pub mod photos;
pub mod picture;
pub mod plots;
pub mod preview;
pub mod problems;
pub mod run;
pub mod session;
pub mod settings;
pub mod sidebar;
pub mod syntax;
pub mod watch;
pub mod web;
pub mod workspace;

use std::path::PathBuf;

use gpui_kit::component::notification::NotificationType;
use gpui_kit::component::{Theme, TitleBar};
use gpui_kit::*;
use i18n::{Lang, Msg, fill, t};
use overglyph_core::recovery::{Orphan, Recovery};
use overglyph_core::settings::Problem;

use session::{Session, path_from};
use workspace::Workspace;

gpui_kit::assets::icon_assets!(MoreIcons, [Regex, FilePlus, FolderPlus, Files, GitBranch, Plus]);

/// 界面库默认的图标，加上我们另外用到的。
pub struct Icons;

impl AssetSource for Icons {
    fn load(&self, path: &str) -> Result<Option<std::borrow::Cow<'static, [u8]>>> {
        match MoreIcons.load(path)? {
            Some(icon) => Ok(Some(icon)),
            None => gpui_kit::assets::Assets.load(path),
        }
    }

    fn list(&self, path: &str) -> Result<Vec<SharedString>> {
        let mut found = gpui_kit::assets::Assets.list(path)?;
        found.extend(MoreIcons.list(path)?);
        Ok(found)
    }
}

/// 换界面语言，界面库自带的文字也一起换。
pub fn set_language(lang: Lang) {
    i18n::set_lang(lang);
    gpui_kit::component::set_locale(if lang == Lang::Zh { "zh-CN" } else { "en" });
}

/// 准备好命令、语法、主题和共用的状态。要在 `gpui_kit::init` 之后调用。
pub fn init(session: Session, cx: &mut App) {
    syntax::register();
    syntax::register_pairs(cx);
    cx.set_global(session);
    settings::apply_look(cx);
    // 网页会盖住右边的提示
    Theme::global_mut(cx).notification.placement = Anchor::BottomLeft;
    actions::bind_keys(cx);
    actions::set_menus(cx);

    cx.on_action(|_: &actions::NewWindow, cx| open_window(cx, |_, _, _| {}));
    cx.on_action(|_: &actions::Quit, cx| quit(cx));
    cx.on_window_closed(|cx, closed| {
        cx.global_mut::<Session>().windows.retain(|(handle, _)| handle.window_id() != closed);
        if cx.windows().is_empty() {
            cx.quit();
        }
    })
    .detach();
    cx.on_app_quit(|cx| {
        cx.global_mut::<Session>().stop_previews();
        if let Some(drafts) = &cx.global::<Session>().recovery {
            drafts.flush();
        }
        async {}
    })
    .detach();
}

/// 逐个关窗口；用户在哪个窗口取消，就停在哪里。
fn quit(cx: &mut App) {
    let windows = cx.global::<Session>().windows.clone();
    cx.spawn(async move |cx| {
        for (handle, workspace) in windows {
            let closed = handle.update(cx, |_, window, cx| {
                window.activate_window();
                workspace.update(cx, |w, cx| w.close_window(window, cx))
            });
            if let Ok(Ok(closed)) = closed
                && !closed.await
            {
                return;
            }
        }
    })
    .detach();
}

/// 开一个窗口，建好后调用 `ready`。
pub fn open_window(cx: &mut App, ready: impl FnOnce(&mut Workspace, &mut Window, &mut Context<Workspace>) + 'static) {
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::centered(None, size(px(1200.), px(800.)), cx)),
        window_min_size: Some(size(px(480.), px(320.))),
        ..TitleBar::window_options()
    };
    gpui_kit::open_window(options, cx, move |window, cx| {
        let workspace = cx.new(|cx| Workspace::new(window, cx));
        // 要等窗口的根节点建好，才能显示提示
        window.defer(cx, {
            let workspace = workspace.clone();
            move |window, cx| workspace.update(cx, |w, cx| ready(w, window, cx))
        });
        workspace
    })
    .detach_and_log_err(cx);
}

/// 第一个窗口：找回上次没保存的内容，再打开命令行给的文件；没给就打开上次的。
pub fn start(paths: Vec<PathBuf>, orphans: Vec<Orphan>, errors: Vec<String>, problems: Vec<Problem>, cx: &mut App) {
    pace::start(cx);
    open_window(cx, move |workspace, window, cx| {
        workspace.report_settings(&problems, window, cx);
        for error in errors {
            let text = fill(t(Msg::NoticeStateFailed), &[("error", &error)]);
            workspace.notify_user(NotificationType::Warning, text, window, cx);
        }
        let drafts: Vec<_> = orphans.iter().flat_map(|o| o.drafts.clone()).collect();
        let (n, damaged) = (drafts.len(), orphans.iter().map(|o| o.damaged).sum::<usize>());
        for draft in drafts {
            workspace.restore(draft, window, cx);
        }
        if n > 0 {
            let text = fill(t(Msg::NoticeRecovered), &[("n", &n)]);
            workspace.notify_user(NotificationType::Info, text, window, cx);
        }
        if damaged > 0 {
            let path = host::dirs::app_dirs().map(|d| recovery_dir(&d)).unwrap_or_default();
            let text = fill(t(Msg::NoticeRecoveryDamaged), &[("n", &damaged), ("path", &path.display())]);
            workspace.notify_user(NotificationType::Warning, text, window, cx);
        }
        let session = cx.global::<Session>();
        if let Some(drafts) = &session.recovery {
            drafts.clean(orphans);
        }
        let mut paths = paths;
        if paths.is_empty() {
            // 上次的文件可能已经删了，那就不提了。项目自己记得打开过哪些文件
            let folder = session.get("folder").and_then(path_from).filter(|p| p.is_dir());
            let files = session.get("files").and_then(|v| v.as_array()).into_iter().flatten();
            let files = || files.filter_map(path_from).filter(|p| p.exists()).collect();
            paths = folder.map_or_else(files, |folder| vec![folder]);
        }
        workspace.open_paths(paths, window, cx);
    });
}

/// 恢复文件放在哪里。
pub fn recovery_dir(dirs: &host::dirs::AppDirs) -> PathBuf {
    dirs.data.join("recovery")
}

/// 读程序状态和恢复文件。出错时程序照样能用，只把原因告诉用户。
pub fn load_session() -> (Session, Vec<Orphan>, Vec<String>, Vec<Problem>) {
    let Some(dirs) = host::dirs::app_dirs() else {
        return (Session::new(None, None), vec![], vec![], vec![]);
    };
    let mut errors = vec![];
    let state = match host::state::State::load(dirs.data.join(host::dirs::STATE)) {
        Ok(loaded) => {
            if let Some(path) = loaded.damaged {
                errors.push(path.display().to_string());
            }
            if let Some(tools) = loaded.state.get(workspace::tools::STATE) {
                host::tools::remember(host::tools::Tools::from_json(tools));
            }
            Some(loaded.state)
        }
        Err(e) => {
            errors.push(e.to_string());
            None
        }
    };
    let (recovery, orphans) = match Recovery::open(&recovery_dir(&dirs)) {
        Ok((recovery, orphans)) => (Some(recovery), orphans),
        Err(e) => {
            errors.push(e.to_string());
            (None, vec![])
        }
    };
    let mut session = Session::new(state, recovery);
    session.watch = true;
    session.ask = true;
    let problems = session.use_settings(dirs.config.join(settings::FILE));
    (session, orphans, errors, problems)
}
